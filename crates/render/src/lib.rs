//! L3: the CPU map renderer.
//!
//! [`render`] draws a [`Map`] (basemap, graticule, layers, selection) into a premultiplied RGBA
//! `tiny_skia::Pixmap` and places labels without collisions. The desktop app shows the pixmap
//! as a texture and draws the placed labels with its own text engine; [`render_png`] rasterises
//! the labels too, for export and the command line.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

mod approximations;
mod area_labels;
mod bands;
mod block;
pub mod cancel;
mod canvas;
mod diagrams;
mod effects;
pub mod families;
pub mod fonts;
mod glyphs;
pub mod gpu_scene;
mod gradient_fill;
mod guide_labels;
mod label_places;
pub mod layout;
mod line_labels;
mod line_markers;
pub mod logo;
mod mapgrid;
mod mesh;
mod mesh_tiles;
mod native_tiles;
mod pattern_fill;
pub mod pdf;
mod picture;
pub mod png;
mod point_marks;
pub mod post;
mod raster;
pub mod raster_export;
pub mod report;
mod single_image;
mod square_labels;
mod stroke_paths;
pub mod svg;
pub mod terrain;
/// Test rasters, for this crate's tests and, with the `testing` feature, those over it.
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod text;
mod value_mask;
pub use text::CALLOUT_WIDTH;
mod frame_cache;
mod layer_meshes;
mod tile_errors;
pub mod tile_mesh;
mod tiles;
pub mod vector;
pub use tile_errors::{tile_error_kind, tile_error_notices};
pub use tiles::{Live, live as live_tiles};

pub use rustgis_tiles;
pub use tiles::{draws_pictures as tile_draws_pictures, source_layers as tile_source_layers, spec as tile_spec, style_view};

/// Drops what is kept only to draw again sooner, for a system short of memory: the tile cache
/// with everything read through it ([`rustgis_tiles::cache::clear`]), and the pictures and meshes
/// kept from one frame to the next. Each is made or fetched again when next wanted.
pub fn release_memory() {
    rustgis_tiles::cache::clear();
    frame_cache::release();
    layer_meshes::release();
    tile_mesh::release();
}

/// Natural Earth 1:110m sample data (public domain), fetched by `build.rs` from rustgis-assets.
/// The countries in another worldview are downloaded when one is chosen, never built in.
pub mod sample_data {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU8, Ordering};

    pub const COUNTRIES: &str = include_str!(concat!(env!("OUT_DIR"), "/countries.geojson"));
    pub const CITIES: &str = include_str!(concat!(env!("OUT_DIR"), "/cities.geojson"));
    pub const RIVERS: &str = include_str!(concat!(env!("OUT_DIR"), "/rivers.geojson"));
    pub const LAKES: &str = include_str!(concat!(env!("OUT_DIR"), "/lakes.geojson"));

    /// Where the worldviews' countries are downloaded from (source.coop): `original/countries_<code>.geojson`
    /// and `countries_<code>.geojson`, made from Natural Earth's points of view by rustgis-assets'
    /// `scripts/worldviews.py`.
    pub const WORLDVIEWS_URL: &str = "https://data.source.coop/opengeos/data/rustgis/worldviews";

    /// How detailed a downloaded worldview's borders are.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Detail {
        /// Natural Earth's 1:10m shapes, every island kept (about 10 MB, a 3 MB gzip download).
        Original,
        /// Simplified to the built-in countries' 1:110m size (about 250 KB), the default.
        #[default]
        Simplified,
    }

    impl Detail {
        /// The code settings and `--worldview-detail` use.
        pub fn code(self) -> &'static str {
            match self {
                Detail::Original => "original",
                Detail::Simplified => "simplified",
            }
        }

        pub fn from_code(code: &str) -> Option<Detail> {
            match code.trim().to_ascii_lowercase().as_str() {
                "original" => Some(Detail::Original),
                "simplified" => Some(Detail::Simplified),
                _ => None,
            }
        }

        /// The most bytes a worldview's file may be at this detail.
        pub fn max_bytes(self) -> usize {
            match self {
                Detail::Original => 64 << 20,
                Detail::Simplified => 8 << 20,
            }
        }
    }

    /// A worldview at a detail. The default worldview at the simplified detail is built in; every
    /// other view is downloaded, the default's original one included.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct View {
        pub worldview: Worldview,
        pub detail: Detail,
    }

    impl Default for View {
        fn default() -> Self {
            View::DEFAULT
        }
    }

    impl View {
        /// The built-in countries.
        pub const DEFAULT: View = View { worldview: Worldview::DEFAULT, detail: Detail::Simplified };

        pub fn new(worldview: Worldview, detail: Detail) -> View {
            View { worldview, detail }
        }

        /// Whether it is built in (the default worldview, simplified).
        pub fn built_in(self) -> bool {
            self == View::DEFAULT
        }

        /// Its place among the views' slots.
        pub const fn index(self) -> usize {
            self.worldview.0 as usize * 2 + matches!(self.detail, Detail::Simplified) as usize
        }

        /// Its file's path in the cache folder (the GeoJSON itself).
        pub fn file(self) -> String {
            match self.detail {
                Detail::Original => format!("original/countries_{}.geojson", self.worldview.code()),
                Detail::Simplified => format!("countries_{}.geojson", self.worldview.code()),
            }
        }

        /// The address its countries are downloaded from (none for the built-in one): below
        /// [`WORLDVIEWS_URL`], gzipped for the original detail.
        pub fn url(self) -> Option<String> {
            let gz = if self.detail == Detail::Original { ".gz" } else { "" };
            (!self.built_in()).then(|| format!("{WORLDVIEWS_URL}/{}{gz}", self.file()))
        }

        /// The most bytes its GeoJSON may be (once inflated).
        pub fn max_bytes(self) -> usize {
            self.detail.max_bytes()
        }
    }

    /// How many worldviews there are.
    pub const WORLDVIEW_COUNT: usize = VIEWS.len();

    /// Each worldview's code (Natural Earth's) and English name; the first is the built-in one.
    const VIEWS: [(&str, &str); 32] = [
        ("default", "Default"),
        ("arg", "Argentina"),
        ("bdg", "Bangladesh"),
        ("bra", "Brazil"),
        ("chn", "China"),
        ("egy", "Egypt"),
        ("fra", "France"),
        ("deu", "Germany"),
        ("grc", "Greece"),
        ("ind", "India"),
        ("idn", "Indonesia"),
        ("isr", "Israel"),
        ("ita", "Italy"),
        ("jpn", "Japan"),
        ("mar", "Morocco"),
        ("nep", "Nepal"),
        ("nld", "Netherlands"),
        ("pak", "Pakistan"),
        ("pse", "Palestine"),
        ("pol", "Poland"),
        ("prt", "Portugal"),
        ("rus", "Russia"),
        ("sau", "Saudi Arabia"),
        ("kor", "South Korea"),
        ("esp", "Spain"),
        ("swe", "Sweden"),
        ("twn", "Taiwan"),
        ("tur", "Turkey"),
        ("ukr", "Ukraine"),
        ("gbr", "United Kingdom"),
        ("usa", "United States"),
        ("vnm", "Vietnam"),
    ];

    /// Whose view of disputed borders the built-in countries and world outline show: Natural
    /// Earth's de facto borders (built in), or one of its points of view (downloaded).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Worldview(u8);

    impl Worldview {
        /// Natural Earth's de facto borders, built in.
        pub const DEFAULT: Worldview = Worldview(0);
        /// China's view (required for maps shown in China), the one chosen automatically.
        pub const CHINA: Worldview = Worldview(4);

        /// Every worldview, the default first, then by English name.
        pub fn all() -> impl Iterator<Item = Worldview> {
            (0..VIEWS.len() as u8).map(Worldview)
        }

        /// Its position in [`Worldview::all`].
        pub fn index(self) -> usize {
            usize::from(self.0)
        }

        /// The code settings, `RUSTGIS_WORLDVIEW` and `--worldview` use (Natural Earth's, such as `ind`).
        pub fn code(self) -> &'static str {
            VIEWS.get(self.index()).map_or("default", |v| v.0)
        }

        /// Its English name: the country whose view it is.
        pub fn name(self) -> &'static str {
            VIEWS.get(self.index()).map_or("Default", |v| v.1)
        }

        /// The worldview a code names: Natural Earth's code, the ISO 3166-1 alpha-3 one where it
        /// differs, or the country's English name, in any case; `china` and `cn` are China.
        pub fn from_code(code: &str) -> Option<Worldview> {
            let code = code.trim().to_ascii_lowercase();
            let code = match code.as_str() {
                "cn" => "chn",
                "bgd" => "bdg",
                "npl" => "nep",
                c => c,
            };
            Worldview::all().find(|w| w.code() == code || w.name().eq_ignore_ascii_case(code))
        }

        /// Whether it is the default worldview (Natural Earth's de facto borders), the one built
        /// in at the simplified detail.
        pub fn built_in(self) -> bool {
            self == Worldview::DEFAULT
        }

        /// The worldview for a system in time zone `tz` (IANA, such as `Asia/Shanghai`) whose
        /// preferred locales are `locales` (such as `zh-CN`, `zh_CN.UTF-8`): China when the time
        /// zone is one of mainland China's or the first locale is mainland Chinese.
        pub fn detect<'a>(tz: Option<&str>, locales: impl IntoIterator<Item = &'a str>) -> Worldview {
            let china_tz = tz.is_some_and(|tz| {
                matches!(
                    tz.trim(),
                    "Asia/Shanghai" | "Asia/Chongqing" | "Asia/Chungking" | "Asia/Harbin" | "Asia/Urumqi" | "Asia/Kashgar" | "PRC"
                )
            });
            let china_locale = locales.into_iter().next().is_some_and(|tag| {
                let base = tag.split(['.', '@']).next().unwrap_or("").replace('_', "-").to_ascii_lowercase();
                let mut parts = base.split('-');
                parts.next() == Some("zh") && parts.any(|p| p == "cn")
            });
            if china_tz || china_locale { Worldview::CHINA } else { Worldview::DEFAULT }
        }
    }

    /// How many views there are (each worldview at each detail).
    pub const VIEW_COUNT: usize = VIEWS.len() * 2;

    /// The downloaded countries of each view (the built-in one's slot stays empty), and each view's
    /// countries read. Both are kept for the rest of the run, deliberately: a view is downloaded
    /// only when chosen, so they hold the views a session has shown (an original one is about
    /// 10 MB of text and as much read), and switching back to one costs nothing.
    static TEXTS: [OnceLock<String>; VIEW_COUNT] = [const { OnceLock::new() }; VIEW_COUNT];
    static SETS: [OnceLock<Option<rustgis_data::Dataset>>; VIEW_COUNT] = [const { OnceLock::new() }; VIEW_COUNT];

    /// The view shown, as its index.
    static VIEW: AtomicU8 = AtomicU8::new(View::DEFAULT.index() as u8);

    /// Keeps a view's downloaded countries for the rest of the run, once they are checked: at
    /// most [`View::max_bytes`], GeoJSON polygons of at least 100 countries with the built-in
    /// countries' fields. A view that already has its countries keeps them.
    pub fn install(v: View, text: String) -> Result<(), String> {
        let w = v.worldview;
        if v.built_in() {
            return Ok(());
        }
        let max = v.max_bytes();
        if text.len() > max {
            return Err(format!("the {} worldview's countries are {} bytes, more than the {max} allowed", w.name(), text.len()));
        }
        let ds = check(&text).map_err(|e| format!("the {} worldview's countries aren't usable: {e}", w.name()))?;
        let (Some(texts), Some(sets)) = (TEXTS.get(v.index()), SETS.get(v.index())) else {
            return Err("unknown worldview".into());
        };
        // Read once: the check's dataset is the one shown. It goes in first, so a view whose text
        // is at hand (what `view` and `set_view` go by) always has its countries read.
        if texts.get().is_none() {
            let _ = sets.set(Some(ds));
            let _ = texts.set(text);
        }
        Ok(())
    }

    /// Checks that `text` can stand in for the built-in countries and returns it read. It reads the
    /// whole file, once per view and run: a few milliseconds for a simplified one, about 85 ms for
    /// an original one, which the desktop app checks on the download's thread. A file the reader
    /// skips features of is refused: a worldview missing countries isn't usable.
    fn check(text: &str) -> Result<rustgis_data::Dataset, String> {
        use rustgis_data::Geometry;
        let names = |d: &rustgis_data::Dataset| d.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        // The built-in countries' fields, read once.
        static BUILT_IN: OnceLock<Vec<String>> = OnceLock::new();
        let built_in =
            BUILT_IN.get_or_init(|| rustgis_data::io::read_geojson(COUNTRIES, "Countries").map(|(d, _)| names(&d)).unwrap_or_default());
        let (ds, report) = rustgis_data::io::read_geojson(text, "Countries").map_err(|e| e.to_string())?;
        if report.skipped > 0 {
            return Err(format!("{} of its features can't be read", report.skipped));
        }
        if ds.features.len() < 100 {
            return Err(format!("{} countries, fewer than 100", ds.features.len()));
        }
        if built_in.is_empty() || names(&ds) != *built_in {
            return Err("its fields aren't the built-in countries'".into());
        }
        if !ds.features.iter().all(|f| matches!(f.geometry, Some(Geometry::Polygon(_)))) {
            return Err("not every country is a polygon".into());
        }
        Ok(ds)
    }

    /// A view's countries read as a layer's dataset, once per view and run (a few milliseconds
    /// simplified, about 85 ms for an original view, which the desktop app reads on the
    /// download's thread): `None` until its countries are at hand.
    pub fn dataset(v: View) -> Option<&'static rustgis_data::Dataset> {
        let slot = SETS.get(v.index())?;
        if v.built_in() {
            return slot.get_or_init(|| rustgis_data::io::read_geojson(COUNTRIES, "Countries").ok().map(|(d, _)| d)).as_ref();
        }
        // A downloaded view's dataset is kept by `install`, which read it.
        slot.get()?.as_ref()
    }

    /// A view's countries GeoJSON, if it is built in or has been downloaded.
    pub fn text(v: View) -> Option<&'static str> {
        if v.built_in() { Some(COUNTRIES) } else { TEXTS.get(v.index()).and_then(|t| t.get()).map(String::as_str) }
    }

    /// Shows a view in the countries sample and the basemap's world outline, if its countries are
    /// at hand ([`text`]); otherwise nothing changes and it says so with `false`.
    pub fn set_view(v: View) -> bool {
        let v = View::new(v.worldview, v.detail);
        if text(v).is_none() {
            return false;
        }
        VIEW.store(u8::try_from(v.index()).unwrap_or(0), Ordering::Relaxed);
        true
    }

    /// The view shown.
    pub fn view() -> View {
        let i = usize::from(VIEW.load(Ordering::Relaxed));
        let worldview = Worldview::all().nth(i / 2).unwrap_or_default();
        let detail = if i % 2 == 1 { Detail::Simplified } else { Detail::Original };
        let v = View::new(worldview, detail);
        if text(v).is_some() { v } else { View::DEFAULT }
    }

    /// The worldview shown.
    pub fn worldview() -> Worldview {
        view().worldview
    }

    /// The countries GeoJSON in the current worldview.
    pub fn countries() -> &'static str {
        text(view()).unwrap_or(COUNTRIES)
    }
}

use std::sync::OnceLock;

pub use block::{FlatWalls, flat_walls};
pub(crate) use canvas::Canvas;
use rustgis_data::capped::Limit;
use rustgis_data::query::Env;
use rustgis_data::{Dataset, Geometry, GeometryType};
use rustgis_geom::{Coord, Extent, extent_to_merc, lonlat_to_merc};
use rustgis_map::globe::{V3, densify};
use rustgis_map::layout::TextAlign;
use rustgis_map::{Camera, Globe, LabelPlacement, LineStroke, Map, Marker, Rgba, Symbol};
pub use text::{covers_quietly, halo_reach};
/// The image type pages and maps are drawn into.
pub use tiny_skia::Pixmap;
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, Paint, PathBuilder, PixmapPaint, Point, RadialGradient, SpreadMode, Stroke, Transform,
};
use unicode_segmentation::UnicodeSegmentation;

/// Selection highlight (cyan, as desktop GIS users expect).
pub const SELECTION: Rgba = Rgba::rgb(0x00, 0xE5, 0xFF);

/// Largest raster rendered (pixels per side).
pub const MAX_SIDE: u32 = 8192;

/// How far past each side of the view (a fraction of its size) features are still drawn.
pub const CULL_MARGIN: f64 = 0.05;

/// How far past each side of the view (a fraction of its size) a streamed layer's view is read
/// when it is kept for the frames after ([`rustgis_map::source::SourceLayer::kept_view`]): a pan
/// of a fifth of the view still draws from it.
const KEEP_MARGIN: f64 = 0.25;

/// The share of a streamed layer's extent a view's box covers past which the whole layer is read
/// in file order rather than through its index ([`covers_most`]).
const READ_ALL_OVER: f64 = 0.5;

/// The wider margin the GPU backend tessellates vector layers out to: while the map moves,
/// its meshes are moved rather than rebuilt, so they hold the ground a pan of half the view
/// or zooming out to twice the extent reveals (as MapLibre keeps the tiles around the view).
pub const GPU_CULL_MARGIN: f64 = 0.5;

/// How far past its ground (a share of the tilted view's longer side, at its centre's scale) a
/// band's tile on the ground's edge holds features ([`mesh_tiles::Tiling::margin`]). A quarter
/// of it is the room a kept tilted scene is panned in before it is made again
/// ([`band_pan_room`]), the rest how far the ground may move off an edge tile before it is made
/// again. Less than a flat view's
/// [`GPU_CULL_MARGIN`]: at a steep pitch much of a band's tiles lie off its ground, and what an
/// edge tile holds past it is meshed for nothing. An eighth was quickest at 60–85° on the
/// benchmark's sheet, its pans a quarter of the view a frame.
pub const BAND_EDGE_MARGIN: f64 = 0.125;

/// How far (map units) a kept tilted scene of a `width` × `height` view at `res` map units a
/// point is panned before it is made again: the share of [`BAND_EDGE_MARGIN`] its bands' tiles
/// keep for a pan (`SceneBuffers::fits`, in the desktop and browser apps), as what lies past it
/// is left out.
pub fn band_pan_room(width: f64, height: f64, res: f64) -> f64 {
    mesh_tiles::pan_room(BAND_EDGE_MARGIN * width.max(height) * res)
}

/// The map extent a frame drawn for `view` holds features for: the view grown by `margin`
/// ([`CULL_MARGIN`], or [`GPU_CULL_MARGIN`] for GPU meshes) on every side.
pub fn cull_extent(view: &View, margin: f64) -> Extent {
    view.camera.extent(view.width, view.height).padded(margin, 0.0)
}

/// What to draw and at which size.
#[derive(Clone, Copy, Debug)]
pub struct View {
    /// Size in logical points.
    pub width: f64,
    pub height: f64,
    /// Physical pixels per logical point.
    pub pixels_per_point: f64,
    pub camera: Camera,
    /// The interactive view: the globe sits in dark, starry space. Exports and layouts leave it
    /// off and get a light space that suits paper (a dark one only on the Midnight basemap).
    pub sky: bool,
}

impl View {
    /// Display error budget in map units, with one device pixel independent of device density.
    fn lod_tolerance(&self) -> f64 {
        self.camera.res / self.pixels_per_point.max(0.01) * rustgis_map::lod::THIN_PX
    }

    pub fn pixel_size(&self) -> (u32, u32) {
        let w = (self.width * self.pixels_per_point).round().clamp(1.0, MAX_SIDE as f64) as u32;
        let h = (self.height * self.pixels_per_point).round().clamp(1.0, MAX_SIDE as f64) as u32;
        (w, h)
    }
    /// Logical screen position of a Web Mercator point.
    pub fn to_screen(&self, p: Coord) -> (f64, f64) {
        self.camera.to_screen(p, self.width, self.height)
    }
}

/// A placed label in logical points (centre of the text).
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedLabel {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: Rgba,
    pub halo: Option<Rgba>,
    /// How far the halo reaches beyond the letters (points), as a label class sets it; `None` is
    /// the thin halo every label had before.
    pub halo_width: Option<f32>,
    pub bold: bool,
    /// An icon placed with the label (a tile style's `icon-image`), drawn into the map.
    pub icon: Option<PlacedIcon>,
    /// Which part of the text is at `x`: 0 its centre, -0.5 its left edge, 0.5 its right edge.
    /// Each renderer lines the text up with its own measure of the width, so text set beside an
    /// icon keeps clear of it whatever the font.
    pub align: f32,
    /// Framed in the selection colour: a selected text graphic. Each renderer frames the text as
    /// it lays it out.
    pub framed: bool,
    /// Slanted, and the letter spacing in points: a text graphic's (#535); other labels are
    /// upright with no spacing.
    pub italic: bool,
    pub spacing: f32,
    /// The installed family it is drawn in, by its place in [`families::installed`] (a label
    /// class's font); `None` is the label font.
    pub font: Option<u16>,
    /// How the lines line up in their block (a text graphic's, #535); the block itself sits where
    /// `align` puts it.
    pub line_align: TextAlign,
    /// Turned with the map (a tile label along a street): the text's angle in radians,
    /// clockwise, about its centre (`align` is then 0), kept upright. `None` is upright on the
    /// screen.
    pub angle: Option<f32>,
    /// How it collides with other labels (padding, optional text or icon, overlaps).
    pub collide: rustgis_tiles::Collide,
    /// Curved along a line: its characters one by one, each placed and turned where the line
    /// takes it (`text` is all of them). Empty for a label drawn as one block.
    pub glyphs: Vec<LabelGlyph>,
    /// A rectangle behind the text (a label class's background, its sizes in points as the
    /// class's grown by a reference scale); none draws the text alone. A curved label has none.
    pub background: Option<rustgis_map::LabelBackground>,
}

/// One character of a label curved along a line: its text, and its centre and angle (radians,
/// clockwise, kept upright) relative to the label's `x`, `y`.
#[derive(Clone, Debug, PartialEq)]
pub struct LabelGlyph {
    pub text: String,
    pub dx: f32,
    pub dy: f32,
    pub angle: f32,
}

impl PlacedLabel {
    /// The centre of the text, by this crate's measure of its width.
    pub fn center_x(&self) -> f32 {
        self.x - self.align * text::label_width(self)
    }
}

/// An icon in logical points: its picture and centre.
#[derive(Clone, Debug, PartialEq)]
pub struct PlacedIcon {
    pub image: std::sync::Arc<Pixmap>,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Turned with the map (an arrow along a street), in radians clockwise; `None` is upright.
    pub angle: Option<f32>,
    /// How much of it shows, 0 to 1: a tile layer's opacity fades its icons as it fades its
    /// fills and lines (#1358). 1 draws it as it is.
    pub alpha: f32,
}

pub struct Rendered {
    /// The frame's pixels; 1 × 1 and empty when it was kept as vectors (`recorded`).
    pub pixmap: Pixmap,
    pub labels: Vec<PlacedLabel>,
    /// Labels that didn't fit, when the map shows unplaced labels (drawn in red).
    pub unplaced: Vec<PlacedLabel>,
    /// The credits the map's tile layers ask for.
    pub attribution: Vec<String>,
    /// Tiles are still on their way: drawing again later shows more.
    pub tiles_pending: bool,
    /// Streamed layers are still reading the view: drawing again later shows them.
    pub data_pending: bool,
    /// Layers that couldn't be drawn in full, or whose server has none of their tiles in view, and why.
    pub tile_errors: Vec<String>,
    /// Those of `tile_errors` that say a layer's server has none of its tiles in view: a view drawn
    /// in parts says one only when every part does.
    pub absent: Vec<String>,
    /// Raster layers read in place drawn from less than the view needs (a coarser level, tiles
    /// they couldn't read), by id, each with its error (also in `tile_errors`): an export refuses them.
    pub partial: Vec<(u32, String)>,
    /// Raster layers read in place whose tiles are still on their way, by id: drawn again as
    /// they land; an export that can't wait refuses them.
    pub pending_in_place: Vec<u32>,
    /// The frame kept as vectors, when it was recorded ([`render_complete_recorded`]).
    pub(crate) recorded: Option<Canvas>,
    /// For exports, the layer that supplied each label, for [`draw_labels`].
    pub(crate) label_layers: LabelLayers,
}

#[derive(Default)]
pub(crate) struct LabelLayers {
    /// `u32::MAX` marks graphics text and graticule labels, which have no label layer.
    placed: Vec<u32>,
    unplaced: Vec<u32>,
}

impl LabelLayers {
    fn of(placement: &Placement, keep: bool) -> Self {
        if !keep {
            return Self::default();
        }
        let fixed = placement.labels.len().saturating_sub(placement.keys.len());
        Self {
            placed: std::iter::repeat_n(u32::MAX, fixed).chain(placement.keys.iter().map(|(key, _)| key.0)).collect(),
            unplaced: placement.unplaced_layers.clone(),
        }
    }
}

/// Which rasteriser [`render_backend`] targets: the tiny-skia CPU pixmap (the default, and the
/// only path for exports, the globe and effect-heavy frames) or a lyon-tessellated GPU scene
/// drawn by the UI inside egui's wgpu pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    #[default]
    Cpu,
    Gpu,
    /// A GPU scene whose raster tile layers, on a flat north-up map, are left for the GPU map to
    /// place for every frame it shows ([`gpu_scene::DrawCmd::LiveTiles`], #635).
    GpuLive,
}

impl Backend {
    /// Whether this is a GPU scene.
    pub fn is_gpu(self) -> bool {
        matches!(self, Backend::Gpu | Backend::GpuLive)
    }
}

/// A finished render in either backend.
pub enum RenderOutput {
    Cpu(Rendered),
    Gpu(gpu_scene::GpuScene),
}

/// Renders the map for the screen in the chosen backend. `Backend::Cpu` is exactly
/// [`render`]; `Backend::Gpu` draws what it can as tessellated meshes and everything else
/// (basemap, tiles, rasters, masked/blended/transparent layers) as CPU-rasterized images in
/// the same z-order.
/// A pass spanning a linked archive reload returns `None`; redraw against the new source.
pub fn render_backend(map: &mut Map, view: &View, backend: Backend) -> Option<RenderOutput> {
    render_with_backend(map, view, false, backend)
}

/// Decodes PNG bytes into a pixmap.
pub fn decode_png(png: &[u8]) -> Option<Pixmap> {
    Pixmap::decode_png(png).ok()
}

/// The pixel size of a base64 PNG or JPEG picture, `None` when it can't be decoded.
pub fn picture_size(b64: &str) -> Option<(u32, u32)> {
    picture::size(b64)
}

/// The pixel size a base64 picture is drawn from, `None` when a layout draws a placeholder instead.
/// Decodes the whole image, as drawing it does, or finds the copy drawing it decoded:
/// [`picture_size`] reads only the header.
pub fn picture_drawn_size(b64: &str) -> Option<(u32, u32)> {
    picture::decoded(b64).map(|pm| (pm.width(), pm.height()))
}

/// Lets go the decoded pictures the calling thread keeps for layouts and map graphics, up to
/// the cache's budget: for when the project they were drawn for is gone. One drawn again is
/// decoded again, once.
pub fn forget_decoded_pictures() {
    picture::forget_decoded();
}

pub use picture::{MARKER_PIXELS, MARKER_PIXELS_SIDE, MarkerRefusal, RUN_MARKER_BYTES, RUN_MARKER_PIXELS, SVG_DEPTH, SVG_XML_NODES};

/// Base64 `b64` as a picture marker's image (one kept already, or one before it is set): its
/// height for its width when it draws (a PNG or JPEG within [`MARKER_PIXELS`], an SVG with as much
/// to draw and no filters, within what the run has left of [`RUN_MARKER_PIXELS`] and
/// [`RUN_MARKER_BYTES`], that decodes), or why it would be drawn
/// as a circle. Decoded once for the run, where drawing it finds it.
pub fn picture_marker_check(b64: &str) -> Result<f32, MarkerRefusal> {
    picture::check(b64)
}

/// Base64 `b64`, an SVG marker's image from a style that sets its colours, with its `param(…)`
/// values set from `colours`, or `None` for an image with none; to be checked after
/// ([`picture_marker_check`]).
pub fn picture_marker_with_params(b64: &str, colours: &rustgis_map::qgis::SvgColours) -> Result<Option<String>, MarkerRefusal> {
    picture::with_params(b64, colours)
}

/// [`picture_marker_check`] for picture marker `p` (one a file gives).
pub fn picture_marker_kept_check(p: rustgis_map::Picture) -> Result<f32, MarkerRefusal> {
    picture::marker_drawn(p)
}

/// Why kept picture marker `p` can't be given again, by command or by a symbol editor: a refusal
/// for the image itself. `None` where it draws, or is drawn as a circle only until a restart (past
/// what the run decodes), and is kept as it is.
pub fn picture_marker_kept_refusal(p: rustgis_map::Picture) -> Option<MarkerRefusal> {
    picture::marker_kept_refusal(p)
}

/// Whether base64 `b64`, a picture marker's image, starts as an SVG does (whether or not it then
/// reads): what a reader of PNG and JPEG markers only can't draw.
pub fn picture_marker_is_svg(b64: &str) -> bool {
    picture::is_svg(b64)
}

/// Whether picture marker `p` draws rather than a circle ([`picture_marker_kept_check`]).
pub fn picture_marker_draws(p: rustgis_map::Picture) -> bool {
    picture_marker_kept_check(p).is_ok()
}

/// Picture marker `p`'s image at most `side` pixels per side (a preview's), and its height for its
/// width from before it was scaled down; `None` where the map draws a circle. Scaled from the
/// run's decoded copy on every call: the caller keeps it.
pub fn picture_marker_image(p: rustgis_map::Picture, side: u32) -> Option<(Pixmap, f32)> {
    picture::marker_image(p, side)
}

/// The colour unplaced labels are drawn in.
pub const UNPLACED: Rgba = Rgba::rgb(0xD0, 0x1C, 0x1C);

/// The distance (metres) a viewer of a flat map at a ground resolution would see it from: the
/// view's height seen through a 60° field of view.
pub fn viewing_distance(ground_res: f64, view_height: f64) -> f64 {
    ground_res * view_height * 0.866
}

/// The built-in world outline used by every basemap (Natural Earth 1:110m, public domain), in the
/// current worldview (the renderer reads the worldview once a frame and calls `world_of`).
#[cfg(test)]
fn world() -> &'static Vec<Geometry> {
    world_of(sample_data::view())
}

/// The world outline in view `wv`, in Web Mercator.
fn world_of(wv: sample_data::View) -> &'static Vec<Geometry> {
    static W: [OnceLock<Vec<Geometry>>; sample_data::VIEW_COUNT] = [const { OnceLock::new() }; sample_data::VIEW_COUNT];
    static NONE: Vec<Geometry> = Vec::new();
    let Some(cell) = W.get(wv.index()) else { return &NONE };
    // A view whose countries aren't at hand draws no outline and caches none, so its slot fills
    // once they arrive.
    let Some(ds) = sample_data::dataset(wv) else {
        log::warn!("the world outline of a worldview not at hand was asked for");
        return &NONE;
    };
    cell.get_or_init(|| ds.features.iter().filter_map(|f| f.geometry.as_ref()).map(|g| g.map_coords(&lonlat_to_merc)).collect())
}

/// Reads a view's countries and builds its world outline for the flat map and the globe ahead of
/// time (the desktop app does it on the download's thread), so none of it is done on the UI
/// thread when the view is shown. A map in another projection still projects the outline once,
/// on the first frame drawn in it.
///
/// A detailed outline's levels of detail are built here too, eagerly: a flat map shown at any zoom
/// then finds its level ready, never building one on the UI thread. They are independent, so they
/// are built on several threads (the user's thread setting, [`rustgis_data::threads::max`]; one in
/// the browser), about 280 ms and 15 MB on one thread for a 1:10m worldview.
pub fn prepare_world(v: sample_data::View) {
    let _ = sample_data::dataset(v);
    let _ = world_of(v);
    let _ = world_lonlat_of(v);
    // An outline small enough to draw whole has no levels: no threads for it.
    if outline_level(v, 0).is_none() {
        return;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        loop {
            let level = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if level > OUTLINE_LEVELS {
                break;
            }
            let _ = outline_level(v, level);
        }
    };
    let threads = if cfg!(target_arch = "wasm32") { 1 } else { rustgis_data::threads::max().min(OUTLINE_LEVELS + 1) };
    std::thread::scope(|scope| {
        // A thread the system refuses costs speed: the others, and this one, build its levels.
        for _ in 1..threads {
            let _ = std::thread::Builder::new().name("rustgis-outline-levels".into()).spawn_scoped(scope, work);
        }
        work();
    });
}

/// How many simplified levels a detailed world outline has, after its full-detail one (level 0):
/// level `k` is simplified to `2^(OUTLINE_FINEST + k - 1)` metres.
const OUTLINE_LEVELS: usize = 7;

/// The tolerance (log2 metres) of the finest simplified outline level: 512 m, a device pixel at
/// regional zoom. Finer levels would keep most of a 1:10m outline's vertices for their memory;
/// zoomed in further the outline is drawn at full detail, only its parts in view.
const OUTLINE_FINEST: i32 = 9;

/// A world outline with more vertices than this is drawn from levels of detail, part by part
/// (#1750); a smaller one (the built-in 1:110m countries, every simplified worldview) is drawn
/// whole, as it is.
const OUTLINE_LEVELS_ABOVE: usize = rustgis_map::lod::THIN_ABOVE;

/// One country of a world outline level: its extent, each part's, and its parts simplified
/// (`None` at full detail, drawn from the outline itself).
struct OutlineCountry {
    index: usize,
    extent: Extent,
    parts: Vec<Extent>,
    simplified: Option<Vec<Vec<Vec<Coord>>>>,
}

/// A detailed world outline at one level of detail: level 0 is full detail, level `k` is
/// simplified with Douglas–Peucker to `2^(OUTLINE_FINEST + k - 1)` metres. `None` for an outline
/// small enough to draw whole (or not at hand). Each level is built once per view, on first use;
/// the desktop app builds them all on the download's thread ([`prepare_world`]).
fn outline_level(wv: sample_data::View, level: usize) -> Option<&'static [OutlineCountry]> {
    type Levels = [OnceLock<Vec<OutlineCountry>>; OUTLINE_LEVELS + 1];
    static L: [Levels; sample_data::VIEW_COUNT] = [const { [const { OnceLock::new() }; OUTLINE_LEVELS + 1] }; sample_data::VIEW_COUNT];
    static BIG: [OnceLock<bool>; sample_data::VIEW_COUNT] = [const { OnceLock::new() }; sample_data::VIEW_COUNT];
    let world = world_of(wv);
    if world.is_empty() {
        return None;
    }
    let big = BIG.get(wv.index())?;
    if !*big.get_or_init(|| world.iter().map(rustgis_map::lod::vertices).sum::<usize>() > OUTLINE_LEVELS_ABOVE) {
        return None;
    }
    let cell = L.get(wv.index())?.get(level)?;
    let tol = (level > 0).then(|| 2f64.powi(OUTLINE_FINEST + level as i32 - 1));
    Some(cell.get_or_init(|| {
        world
            .iter()
            .enumerate()
            .filter_map(|(index, g)| {
                let simplified = match tol {
                    Some(t) => match rustgis_map::lod::simplify(g, t) {
                        Geometry::Polygon(p) => Some(p),
                        _ => return None,
                    },
                    None => None,
                };
                let polys = match (&simplified, g) {
                    (Some(p), _) => p,
                    (None, Geometry::Polygon(p)) => p,
                    _ => return None,
                };
                // A part's outer ring bounds it.
                let parts: Vec<Extent> = polys
                    .iter()
                    .map(|rings| {
                        let mut e = Extent::EMPTY;
                        rings.first().into_iter().flatten().filter(|c| c.is_finite()).for_each(|c| e.expand(*c));
                        e
                    })
                    .collect();
                let extent = parts.iter().fold(Extent::EMPTY, |e, p| e.union(p));
                Some(OutlineCountry { index, extent, parts, simplified })
            })
            .collect()
    }))
}

/// The level of a detailed world outline to draw at `map_per_px` metres a device pixel: the most
/// simplified one whose tolerance is within [`rustgis_map::lod::THIN_PX`] device pixels.
fn outline_level_for(map_per_px: f64) -> usize {
    match rustgis_map::lod::level(map_per_px * rustgis_map::lod::THIN_PX) {
        Some(l) if l >= OUTLINE_FINEST => ((l - OUTLINE_FINEST + 1) as usize).min(OUTLINE_LEVELS),
        _ => 0,
    }
}

/// The world outline in view `wv`, in longitude/latitude.
fn world_lonlat_of(wv: sample_data::View) -> &'static Vec<Geometry> {
    static W: [OnceLock<Vec<Geometry>>; sample_data::VIEW_COUNT] = [const { OnceLock::new() }; sample_data::VIEW_COUNT];
    static NONE: Vec<Geometry> = Vec::new();
    let Some(cell) = W.get(wv.index()) else { return &NONE };
    // As `world_of`: nothing is cached until the view's countries are at hand.
    if sample_data::dataset(wv).is_none() {
        return &NONE;
    }
    cell.get_or_init(|| world_of(wv).iter().map(|g| g.map_coords(&rustgis_geom::merc_to_lonlat)).collect())
}

thread_local! {
    /// The world outline in each custom projection used so far.
    static WORLD_IN: std::cell::RefCell<std::collections::HashMap<String, std::rc::Rc<Vec<Geometry>>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The built-in world outline in a custom projection's coordinates (kept per projection).
fn world_in(wv: sample_data::View, flat: &rustgis_map::projection::Flat, key: &str) -> std::rc::Rc<Vec<Geometry>> {
    WORLD_IN.with(|cell| {
        let lonlat = world_lonlat_of(wv);
        // An outline not at hand yet is drawn empty, not kept.
        if lonlat.is_empty() {
            return std::rc::Rc::new(Vec::new());
        }
        cell.borrow_mut()
            .entry(format!("{}:{key}", wv.index()))
            .or_insert_with(|| std::rc::Rc::new(lonlat.iter().map(|g| flat.project(g)).collect()))
            .clone()
    })
}

/// Largest angle between globe vertices before edges are bent along great circles (2°).
const GLOBE_STEP: f64 = 0.035;

/// The built-in world dataset (lon/lat), for the sample project.
pub fn world_dataset(name: &str, text: &str) -> Option<Dataset> {
    rustgis_data::io::read_geojson(text, name).ok().map(|(d, _)| d)
}

thread_local! {
    /// Antialiasing for the map being drawn (off in the fast display type).
    static ANTIALIAS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Sets antialiasing for one render and puts it back on when dropped, however the render ends.
struct Antialias;

impl Antialias {
    fn set(on: bool) -> Antialias {
        ANTIALIAS.with(|a| a.set(on));
        Antialias
    }
}

impl Drop for Antialias {
    fn drop(&mut self) {
        ANTIALIAS.with(|a| a.set(true));
    }
}

/// Whether the map being drawn is antialiased.
fn antialiased() -> bool {
    ANTIALIAS.with(|a| a.get())
}

fn paint(c: Rgba, opacity: f32) -> Paint<'static> {
    let mut p = Paint::default();
    let a = (c.a() as f32 * opacity).round().clamp(0.0, 255.0) as u8;
    p.set_color_rgba8(c.r(), c.g(), c.b(), a);
    p.anti_alias = ANTIALIAS.with(|a| a.get());
    p
}

/// The size, in device pixels across, up to which a filled polygon's outline is mitred
/// (`Ctx::fill_outline`).
const SMALL_POLYGON_PX: f32 = 4.0;

/// The widest outline, in device pixels, mitred on a small polygon: the default 0.7 pt outline on
/// a 2× screen (1.4 px), not one at print resolution, whose corners would show.
const THIN_OUTLINE_PX: f32 = 2.0;

/// How far, in outline widths, a mitred corner may reach (`Ctx::outline_px`). A limit of 2 bevels
/// corners sharper than 60°, whose mitres would stand out as spikes on a polygon a few pixels
/// across; a 90° corner, the commonest, reaches 0.7 widths past its vertex and stays mitred.
const MITRE_LIMIT: f32 = 2.0;

/// The most dashes a dashed stroke is cut into along one path (`Ctx::dash`).
const MAX_DASHES: f32 = 100_000.0;

/// A dash pattern in pixels for `path` at `ppp` pixels a point, or `None` to draw it solid: a
/// pattern under a pixel a round, or one that would cut the path into more than [`MAX_DASHES`]
/// dashes (each is a path of its own), would only cost time. The whole path counts, on screen or
/// not: the dashing doesn't skip what's off screen.
pub(crate) fn dash_steps(d: &rustgis_map::symbology::Dash, ppp: f32, path: &tiny_skia::Path) -> Option<Vec<f32>> {
    let steps: Vec<f32> = d.even_steps().iter().map(|v| v * ppp).collect();
    let period: f32 = steps.iter().sum();
    // Each round of the pattern draws one dash per pair of steps.
    let dashes = path_length(path) / period * (steps.len() / 2) as f32;
    if !(period >= 1.0 && dashes <= MAX_DASHES) {
        return None;
    }
    Some(steps)
}

struct Ctx<'a> {
    view: &'a View,
    ppp: f32,
    /// Polygons drawn as outlines only.
    wireframe: bool,
    /// Visible Mercator extent with a margin, for culling.
    cull: Extent,
    /// Set when drawing the globe; coordinates are then longitude/latitude, not Web Mercator.
    globe: Option<Globe>,
    /// Point marker sprites drawn so far, by symbol and quarter-pixel offset.
    sprites: std::cell::RefCell<Sprites>,
    /// The pixels the frame's shapeburst fills have worked on (`gradient_fill::FRAME_BURST_PX`),
    /// shared by a layer's scaled context (a reference scale's) with the frame's.
    bursts: std::rc::Rc<std::cell::Cell<f32>>,
}

/// A marker sprite's symbol and quarter-pixel offset.
type SpriteKey = (Rgba, Rgba, u32, u32, Marker, u8, u8);

/// Pixels and the character replaced by a circle when these pixels were drawn. Reusing the
/// pixels must repeat the omission under the using layer's name, even if fonts have since changed.
#[derive(Clone)]
struct CachedSprite {
    pixmap: std::sync::Arc<Pixmap>,
    missing: Option<char>,
}

/// The marker sprites a frame has drawn ([`Ctx::sprites`]).
type Sprites = std::collections::HashMap<SpriteKey, Option<CachedSprite>>;

/// The stroke a stacked line's `st` is drawn with, `width` device pixels wide: its cap and join.
pub(crate) fn line_stroke(st: &LineStroke, width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: match st.cap {
            rustgis_map::LineCap::Round => LineCap::Round,
            rustgis_map::LineCap::Butt => LineCap::Butt,
            rustgis_map::LineCap::Square => LineCap::Square,
        },
        line_join: match st.join {
            rustgis_map::LineJoin::Round => LineJoin::Round,
            rustgis_map::LineJoin::Miter => LineJoin::Miter,
            rustgis_map::LineJoin::Bevel => LineJoin::Bevel,
        },
        ..Stroke::default()
    }
}

impl Ctx<'_> {
    /// Logical screen position of a coordinate, `None` when it is behind the globe.
    fn screen(&self, c: Coord) -> Option<(f64, f64)> {
        match &self.globe {
            Some(g) => g.forward(c),
            None => Some(self.view.to_screen(c)),
        }
    }

    fn px(&self, c: Coord) -> (f32, f32) {
        match self.screen(c) {
            Some((x, y)) => ((x * self.view.pixels_per_point) as f32, (y * self.view.pixels_per_point) as f32),
            None => (f32::NAN, f32::NAN),
        }
    }

    fn vpx(&self, g: &Globe, v: V3) -> (f32, f32) {
        let (x, y) = g.project(v);
        ((x * self.view.pixels_per_point) as f32, (y * self.view.pixels_per_point) as f32)
    }

    /// View vectors of a ring or line, with long edges bent along great circles.
    fn globe_vectors(g: &Globe, pts: &[Coord]) -> Vec<V3> {
        let mut out: Vec<V3> = Vec::with_capacity(pts.len());
        for c in pts {
            if !c.is_finite() {
                continue;
            }
            let v = g.to_view(*c);
            match out.last().copied() {
                Some(prev) => out.extend(densify(prev, v, GLOBE_STEP)),
                None => out.push(v),
            }
        }
        out
    }

    /// A polygon ring on the globe, as it is filled and as its labels read it. Hidden vertices
    /// are moved radially onto the horizon circle at their own bearing, so the hidden part of the
    /// ring runs along the limb in its true order and encloses no area; empty for a ring that is
    /// wholly hidden or has fewer than three places.
    fn globe_ring_vectors(g: &Globe, ring: &[Coord]) -> Vec<V3> {
        let vs = Self::globe_vectors(g, ring);
        let h = g.horizon();
        if vs.len() < 3 || vs.iter().all(|v| v[2] <= h) {
            return Vec::new();
        }
        let r = (1.0 - h * h).sqrt();
        let limb = |v: V3| {
            let a = v[1].atan2(v[0]);
            [r * a.cos(), r * a.sin(), h]
        };
        let mut out: Vec<V3> = Vec::with_capacity(vs.len() + 8);
        let push_limb = |out: &mut Vec<V3>, p: V3| {
            // Follow the limb between hidden points that are far apart in bearing.
            if let Some(last) = out.last().copied()
                && last[2] <= h + 1e-9
            {
                out.extend(g.horizon_arc(last, p));
            }
            out.push(p);
        };
        let mut prev: Option<V3> = None;
        for v in vs {
            let vis = v[2] > h;
            if let Some(p) = prev
                && (p[2] > h) != vis
            {
                push_limb(&mut out, g.horizon_crossing(p, v));
            }
            if vis {
                out.push(v)
            } else {
                push_limb(&mut out, limb(v))
            }
            prev = Some(v);
        }
        // A ring that ends and starts behind the horizon closes along the limb, not across it.
        if let (Some(first), Some(last)) = (out.first().copied(), out.last().copied())
            && first[2] <= h + 1e-9
            && last[2] <= h + 1e-9
        {
            out.extend(g.horizon_arc(last, first));
        }
        out
    }

    /// A polygon ring's path on the globe ([`Self::globe_ring_vectors`]).
    fn globe_ring(&self, g: &Globe, pb: &mut PathBuilder, ring: &[Coord]) {
        let out = Self::globe_ring_vectors(g, ring);
        for (i, v) in out.iter().enumerate() {
            let (x, y) = self.vpx(g, *v);
            if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        if !out.is_empty() {
            pb.close();
        }
    }

    /// A line on the globe, broken where it goes behind the horizon.
    fn globe_line(&self, g: &Globe, pb: &mut PathBuilder, part: &[Coord]) {
        let vs = Self::globe_vectors(g, part);
        let h = g.horizon();
        let mut prev: Option<V3> = None;
        for v in vs {
            let vis = v[2] > h;
            match prev {
                Some(p) if p[2] > h && vis => {
                    let (x, y) = self.vpx(g, v);
                    pb.line_to(x, y);
                }
                Some(p) if p[2] > h => {
                    let (x, y) = self.vpx(g, g.horizon_crossing(p, v));
                    pb.line_to(x, y);
                }
                Some(p) if vis => {
                    let (x, y) = self.vpx(g, g.horizon_crossing(p, v));
                    pb.move_to(x, y);
                    let (x, y) = self.vpx(g, v);
                    pb.line_to(x, y);
                }
                None if vis => {
                    let (x, y) = self.vpx(g, v);
                    pb.move_to(x, y);
                }
                _ => {}
            }
            prev = Some(v);
        }
    }

    fn ring_path(&self, pb: &mut PathBuilder, ring: &[Coord], close: bool) {
        self.ring_path_at(pb, ring, close, &mut DashStarts::default());
    }

    /// [`Self::ring_path`], noting in `starts` how far along its line each piece it adds begins,
    /// so a dash pattern can carry on across a cut.
    fn ring_path_at(&self, pb: &mut PathBuilder, ring: &[Coord], close: bool, starts: &mut DashStarts) {
        if let Some(g) = &self.globe {
            if close {
                self.globe_ring(g, pb, ring)
            } else {
                self.globe_line(g, pb, ring)
            }
            return;
        }
        let ppp = self.view.pixels_per_point;
        let dev = |c: &Coord| {
            let (x, y) = self.view.to_screen(*c);
            (x * ppp, y * ppp)
        };
        // Each run of points the projection can show; a point it can't breaks the line rather
        // than being bridged.
        let clip = self.clip_box();
        for run in ring.split(|c| !c.is_finite()) {
            let mut b = Extent::EMPTY;
            for c in run {
                let (x, y) = dev(c);
                if x.is_finite() && y.is_finite() {
                    b.expand(Coord::new(x, y));
                }
            }
            if b.is_empty() || !b.intersects(&clip) {
                continue; // wholly off the image
            }
            if clip.contains(Coord::new(b.min_x, b.min_y)) && clip.contains(Coord::new(b.max_x, b.max_y)) {
                emit_run(pb, run.iter().map(dev), close);
                starts.push(0.0);
            } else if close {
                // Zoomed in on a big polygon: its far vertices would be millions of pixels away,
                // which the rasteriser can't take (and needn't walk). Clipping each ring to a box
                // well beyond the image keeps the even-odd fill the same inside it.
                let pts: Vec<(f64, f64)> = run.iter().map(dev).collect();
                emit_run(pb, clip_ring(&pts, &clip).into_iter(), true);
                starts.push(0.0);
            } else {
                let pts: Vec<(f64, f64)> = run.iter().map(dev).collect();
                for (start, part) in clip_line(&pts, &clip) {
                    emit_run(pb, part.into_iter(), false);
                    starts.push(start as f32);
                }
            }
        }
    }

    /// The box, in device pixels, paths are clipped to: the image with a wide margin, so a cut
    /// edge and its stroke stay out of sight.
    fn clip_box(&self) -> Extent {
        let (w, h) = self.view.pixel_size();
        let (w, h) = (w as f64, h as f64);
        let m = w.max(h) / 2.0 + 64.0;
        Extent { min_x: -m, min_y: -m, max_x: w + m, max_y: h + m }
    }

    /// Draws polygons' rings, filled even-odd with `fill`, outlined with `stroke` (its paint and
    /// width in points).
    fn polygon(&self, pm: &mut Canvas, polys: &[Vec<Vec<Coord>>], fill: Option<Paint>, stroke: Option<(Paint, f32)>) {
        let Some(path) = self.polygon_path(polys) else { return };
        if let Some(f) = fill {
            pm.fill_path(&path, &f, FillRule::EvenOdd, Transform::identity(), None);
        }
        if let Some((s, w)) = stroke {
            self.outline(pm, &path, &s, w);
        }
    }

    /// A polygon's rings as one path (its holes cut out by the even-odd rule); `None` for one
    /// with nothing to draw.
    pub(crate) fn polygon_path(&self, polys: &[Vec<Vec<Coord>>]) -> Option<tiny_skia::Path> {
        let mut pb = PathBuilder::new();
        for rings in polys {
            for r in rings {
                self.ring_path(&mut pb, r, true);
            }
        }
        pb.finish()
    }

    /// A polygon's outline `w` points wide (round joins); none for no width.
    pub(crate) fn outline(&self, pm: &mut Canvas, path: &tiny_skia::Path, p: &Paint, w: f32) {
        self.outline_px(pm, path, p, w * self.ppp, LineJoin::Round);
    }

    /// A polygon's outline `w` device pixels wide, with the given `line_join`; none for no width.
    /// Mitred corners sharper than 60° are bevelled ([`MITRE_LIMIT`]), so they don't grow spikes.
    fn outline_px(&self, pm: &mut Canvas, path: &tiny_skia::Path, p: &Paint, w: f32, line_join: LineJoin) {
        if w > 0.0 {
            // Only mitred joins read the limit.
            let st = Stroke { width: w, line_join, miter_limit: MITRE_LIMIT, ..Stroke::default() };
            pm.stroke_path(path, p, &st, Transform::identity(), None);
        }
    }

    /// A filled polygon's outline `w` points wide: with mitred joins (#1064) when the polygon is at
    /// most [`SMALL_POLYGON_PX`] across and the outline at most [`THIN_OUTLINE_PX`] wide, round
    /// otherwise. Round joins are curves the stroker builds at every vertex, which takes most of
    /// the time a layer of many small polygons draws in; at that size a mitred corner covers nearly
    /// the same pixels (a corner pixel may differ a little; the layer's tone doesn't). A wider
    /// outline (an export at print resolution, a thick line) or a larger polygon keeps its round
    /// corners.
    fn fill_outline(&self, pm: &mut Canvas, path: &tiny_skia::Path, p: &Paint, w: f32) {
        let px = w * self.ppp;
        let b = path.bounds();
        let small = b.width().max(b.height()) <= SMALL_POLYGON_PX && px <= THIN_OUTLINE_PX;
        self.outline_px(pm, path, p, px, if small { LineJoin::Miter } else { LineJoin::Round });
    }

    /// Strokes a line's parts `w` points wide (half a pixel at least), with round caps and joins.
    fn line(&self, pm: &mut Canvas, parts: &[Vec<Coord>], p: &Paint, w: f32) {
        let mut pb = PathBuilder::new();
        for part in parts {
            self.ring_path(&mut pb, part, false);
        }
        let Some(path) = pb.finish() else { return };
        let st = Stroke { width: (w * self.ppp).max(0.5), line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, p, &st, Transform::identity(), None);
    }

    /// A line drawn as its stacked strokes (`Layer::strokes`), bottom first, each
    /// shifted sideways by its offset.
    fn stacked_line(&self, pm: &mut Canvas, parts: &[Vec<Coord>], s: &Symbol, strokes: &[LineStroke], pass: line_markers::Pass) {
        let (mut pb, mut starts) = (PathBuilder::new(), DashStarts::default());
        for part in parts {
            self.ring_path_at(&mut pb, part, false, &mut starts);
        }
        let Some(path) = pb.finish() else { return };
        self.stacked_path(pm, &path, s, strokes, &starts, parts, pass);
    }

    /// A stroke's dash pattern in pixels for `path`, or `None` to draw it solid: a pattern under a
    /// pixel a round, or one that would cut the path into more than [`MAX_DASHES`] dashes (each
    /// is a path of its own), would only cost time. The whole path counts, on screen or not: the
    /// dashing doesn't skip what's off screen.
    /// Drawn solid, [`Self::stacked_path`] says so for the layer being drawn, once a line
    /// ([`approximations::dashes_drawn_solid`]).
    fn dash(&self, d: &rustgis_map::symbology::Dash, path: &tiny_skia::Path) -> Option<Vec<f32>> {
        dash_steps(d, self.ppp, path)
    }

    /// `starts`: where along its line each of `path`'s pieces begins ([`Self::ring_path_at`]), so a
    /// line cut at the clip box keeps its dashes where they'd be uncut. An offset stroke takes the
    /// same starts: exact on a straight line, a little off after bends, where the shifted line is
    /// longer or shorter than the line.
    ///
    /// `parts` is the line `path` was made from: markers along it are placed along the line as a
    /// whole ([`line_markers`]). `pass`: the line, or its halo as selected, drawn under it.
    #[expect(clippy::too_many_arguments, reason = "a line's path, what it was made from and how it is drawn")]
    fn stacked_path(
        &self,
        pm: &mut Canvas,
        path: &tiny_skia::Path,
        s: &Symbol,
        strokes: &[LineStroke],
        starts: &DashStarts,
        parts: &[Vec<Coord>],
        pass: line_markers::Pass,
    ) {
        // Shifted once per offset: a casing and its core usually share one.
        let mut shifted: Vec<(f32, Option<tiny_skia::Path>)> = Vec::new();
        // The line in device pixels, made for the first stroke of markers.
        let mut runs: Option<Vec<line_markers::Run>> = None;
        // Whether a dashed stroke of the line was drawn solid: said once for the line.
        let mut solid = false;
        for st in strokes {
            let (c, w) = st.resolve(s);
            if let Some(m) = &st.markers {
                let runs = runs.get_or_insert_with(|| self.marker_runs(parts));
                line_markers::draw(pm, runs, m, c, if w.is_nan() { 0.0 } else { w }, st.offset, self.ppp, pass);
                continue;
            }
            if w.is_nan() || w <= 0.0 || c.a() == 0 {
                continue;
            }
            if st.offset != 0.0 && !shifted.iter().any(|(o, _)| *o == st.offset) {
                shifted.push((st.offset, offset_path(path, st.offset * self.ppp)));
            }
            let drawn = match st.offset {
                0.0 => Some(path),
                o => shifted.iter().find(|(x, _)| *x == o).and_then(|(_, p)| p.as_ref()),
            };
            let Some(drawn) = drawn else { continue };
            let stroke = line_stroke(st, (w * self.ppp).max(0.5));
            let steps = st.dash.and_then(|d| self.dash(&d, drawn));
            solid |= st.dash.is_some() && steps.is_none();
            let period: f32 = steps.iter().flatten().sum();
            // A dashed line cut into pieces: each piece starts its pattern where its line is. Only
            // while every piece has its start: one off would shift every later piece's dashes.
            let pieces: Vec<(tiny_skia::Path, f32)> = match (&steps, starts.of(drawn)) {
                (Some(_), Some(at)) => {
                    let c = contours(drawn);
                    if c.len() == at.len() { c.into_iter().zip(at.iter().copied()).collect() } else { Vec::new() }
                }
                _ => Vec::new(),
            };
            match steps {
                Some(steps) if !pieces.is_empty() => {
                    for (piece, at) in &pieces {
                        let dash = tiny_skia::StrokeDash::new(steps.clone(), at.rem_euclid(period));
                        pm.stroke_path(piece, &paint(c, 1.0), &Stroke { dash, ..stroke.clone() }, Transform::identity(), None);
                    }
                }
                steps => {
                    let dash = steps.and_then(|steps| tiny_skia::StrokeDash::new(steps, 0.0));
                    pm.stroke_path(drawn, &paint(c, 1.0), &Stroke { dash, ..stroke }, Transform::identity(), None);
                }
            }
        }
        if solid {
            approximations::dashes_drawn_solid();
        }
    }

    /// A line's parts in device pixels, for markers along it: each broken where the projection
    /// can't show a point, as the line is drawn.
    fn marker_runs(&self, parts: &[Vec<Coord>]) -> Vec<line_markers::Run> {
        let ppp = self.view.pixels_per_point;
        let mut runs = Vec::new();
        if let Some(g) = &self.globe {
            // On the globe, along the same bent, horizon-cut points as `globe_line` draws.
            let h = g.horizon();
            let px = |v: V3| {
                let (x, y) = g.project(v);
                (x * ppp, y * ppp)
            };
            for part in parts {
                let mut run: Vec<(f64, f64)> = Vec::new();
                let mut prev: Option<V3> = None;
                for v in Self::globe_vectors(g, part) {
                    let vis = v[2] > h;
                    match prev {
                        Some(p) if p[2] > h && !vis => {
                            run.push(px(g.horizon_crossing(p, v)));
                            runs.extend(line_markers::Run::new(std::mem::take(&mut run)));
                        }
                        Some(p) if p[2] <= h && vis => run.extend([px(g.horizon_crossing(p, v)), px(v)]),
                        _ if vis => run.push(px(v)),
                        _ => {}
                    }
                    prev = Some(v);
                }
                runs.extend(line_markers::Run::new(run));
            }
            return runs;
        }
        for part in parts {
            let pts: Vec<Option<(f64, f64)>> = part.iter().map(|c| self.screen(*c).map(|(x, y)| (x * ppp, y * ppp))).collect();
            for run in pts.split(|p| p.is_none_or(|(x, y)| !x.is_finite() || !y.is_finite())) {
                runs.extend(line_markers::Run::new(run.iter().flatten().copied()));
            }
        }
        runs
    }

    /// Draws `s`'s marker at `c`, at `opacity`, ringed by `halo` (a selection); nothing off the image.
    fn marker(&self, pm: &mut Canvas, c: Coord, s: &Symbol, opacity: f32, halo: Option<Rgba>) {
        let (x, y) = self.px(c);
        if !x.is_finite() || !y.is_finite() {
            return; // behind the globe
        }
        // Off the image by more than any marker's reach: nothing to draw.
        let reach = (s.size.max(1.0) * marker_reach(s.marker).max(0.6) + s.stroke_width.max(0.0) + 4.0) * self.ppp;
        if x < -reach || y < -reach || x > pm.width() as f32 + reach || y > pm.height() as f32 + reach {
            return;
        }
        let _ = draw_marker(pm, x, y, s, opacity, halo, self.ppp);
    }

    /// A layer's point marker, stamped from a sprite drawn once per symbol and quarter-pixel
    /// offset: a dense point layer otherwise fills and strokes a path for every point.
    fn stamp(&self, pm: &mut Canvas, c: Coord, s: &Symbol) {
        let (x, y) = self.px(c);
        if !x.is_finite() || !y.is_finite() {
            return; // behind the globe
        }
        let (fx, fy) = (x.floor(), y.floor());
        let (qx, qy) = (((x - fx) * 4.0).round(), ((y - fy) * 4.0).round());
        let (ix, iy) = (fx as i64 + (qx >= 4.0) as i64, fy as i64 + (qy >= 4.0) as i64);
        let (qx, qy) = ((qx as u8) % 4, (qy as u8) % 4);
        let reach = ((s.size.max(1.0) * marker_reach(s.marker) + s.stroke_width.max(0.0)) * self.ppp).ceil() as i64 + 3;
        if ix < -reach || iy < -reach || ix > pm.width() as i64 + reach || iy > pm.height() as i64 + reach {
            return;
        }
        // A recording keeps the marker itself, not a sprite's pixels.
        if pm.is_recording() {
            let _ = draw_marker(pm, x, y, s, 1.0, None, self.ppp);
            return;
        }
        let key = (s.fill, s.stroke, s.stroke_width.to_bits(), s.size.to_bits(), s.marker, qx, qy);
        let mut sprites = self.sprites.borrow_mut();
        if !sprites.contains_key(&key) {
            // Many symbols (sizes by value, say) would each make a sprite used once: draw directly.
            if sprites.len() >= MAX_SPRITES || reach > MAX_SPRITE_REACH {
                drop(sprites);
                let _ = draw_marker(pm, x, y, s, 1.0, None, self.ppp);
                return;
            }
            let side = (2 * reach + 1) as u32;
            let sprite = Canvas::new(side, side).map(|mut sp| {
                let c = reach as f32 + qx as f32 / 4.0;
                let d = reach as f32 + qy as f32 / 4.0;
                let missing = draw_marker(&mut sp, c, d, s, 1.0, None, self.ppp);
                CachedSprite { pixmap: std::sync::Arc::new(sp.into_pixmap()), missing }
            });
            sprites.insert(key, sprite);
        }
        if let Some(Some(sprite)) = sprites.get(&key) {
            if let Some(ch) = sprite.missing {
                approximations::missing_glyphs([ch]);
            }
            pm.pixel_op(bands::PixelOp::Sprite { pixmap: sprite.pixmap.clone(), x: ix - reach, y: iy - reach });
        }
    }

    /// Draws a geometry with a plain symbol: points stamped, lines stroked, polygons filled and
    /// outlined (outlined only in a wireframe view).
    fn feature(&self, pm: &mut Canvas, g: &Geometry, s: &Symbol) {
        match g {
            Geometry::Point(c) => self.stamp(pm, *c, s),
            Geometry::MultiPoint(v) => v.iter().for_each(|c| self.stamp(pm, *c, s)),
            Geometry::Line(parts) => self.line(pm, parts, &paint(s.stroke, 1.0), s.stroke_width),
            Geometry::Polygon(polys) if self.wireframe => {
                self.polygon(pm, polys, None, Some((paint(s.stroke.with_alpha(255), 1.0), s.stroke_width.max(1.0))))
            }
            // A small filled polygon's outline may be mitred; one without a fill is its outline
            // alone, which keeps its round joins.
            Geometry::Polygon(polys) if s.fill.a() > 0 => {
                let Some(path) = self.polygon_path(polys) else { return };
                pm.fill_path(&path, &paint(s.fill, 1.0), FillRule::EvenOdd, Transform::identity(), None);
                self.fill_outline(pm, &path, &paint(s.stroke, 1.0), s.stroke_width);
            }
            Geometry::Polygon(polys) => self.polygon(pm, polys, None, Some((paint(s.stroke, 1.0), s.stroke_width))),
        }
    }

    /// Draws a line or polygon smaller than a device pixel across as the coverage its fill and
    /// outline would have, spread over the pixels around its centre. `false` (nothing drawn) for
    /// a bigger feature or a point.
    fn splat(&self, pm: &mut Canvas, e: &Extent, g: &Geometry, s: &Symbol) -> bool {
        // A recording keeps even the smallest feature as its shape.
        if pm.is_recording() {
            return false;
        }
        let k = self.view.pixels_per_point / self.view.camera.res.max(1e-12);
        let (sx, sy) = ((e.width() * k) as f32, (e.height() * k) as f32);
        if !(sx.is_finite() && sy.is_finite()) || sx > 1.0 || sy > 1.0 || e.is_empty() {
            return false;
        }
        let (stroke, width, fill) = match g {
            Geometry::Point(_) | Geometry::MultiPoint(_) => return false,
            Geometry::Line(_) => (s.stroke, (s.stroke_width * self.ppp).max(0.5), None),
            Geometry::Polygon(_) if self.wireframe => (s.stroke.with_alpha(255), s.stroke_width.max(1.0) * self.ppp, None),
            Geometry::Polygon(_) => (s.stroke, if s.stroke.a() > 0 { s.stroke_width.max(0.0) * self.ppp } else { 0.0 }, Some(s.fill)),
        };
        // With its outline, still about a pixel: a thick outline drawn as a dot would lose its ink.
        if sx + width > 2.0 || sy + width > 2.0 {
            return false;
        }
        let (cx, cy) = self.px(Coord::new((e.min_x + e.max_x) / 2.0, (e.min_y + e.max_y) / 2.0));
        // The outline covers the shape grown by half its width all round (round joins); the
        // fill shows inside it.
        let inner = (sx - width).max(0.0) * (sy - width).max(0.0);
        let outer = if width > 0.0 {
            let hw = width / 2.0;
            match g {
                Geometry::Line(_) => (sx.hypot(sy) + width) * width,
                _ => (sx + width) * (sy + width) - (4.0 - std::f32::consts::PI) * hw * hw,
            }
        } else {
            0.0
        };
        if let Some(f) = fill {
            let area = if width > 0.0 { inner } else { sx * sy };
            pm.pixel_op(bands::PixelOp::Splat { cx, cy, color: f, coverage: area });
        }
        if width > 0.0 {
            pm.pixel_op(bands::PixelOp::Splat { cx, cy, color: stroke, coverage: outer - inner });
        }
        true
    }

    /// Draw a near-rectangular filled polygon up to 1.5 px (a rectangle up to 2 px) by coverage.
    /// Other shapes keep their paths: an extent is not a substitute for a hole or an inset.
    fn small_polygon(&self, pm: &mut Canvas, e: &Extent, g: &Geometry, s: &Symbol) -> bool {
        let Geometry::Polygon(polys) = g else { return false };
        if pm.is_recording()
            || self.wireframe
            || self.globe.is_some()
            || self.view.camera.bearing != 0.0
            || self.view.camera.pitch != 0.0
            || s.fill.a() != 255
            || s.stroke.a() != 255
            || !self.ppp.is_finite()
            || self.ppp <= 0.0
            || !self.view.camera.res.is_finite()
            || self.view.camera.res <= 0.0
            || e.is_empty()
        {
            return false;
        }
        let k = self.view.pixels_per_point / self.view.camera.res.max(1e-12);
        let (sx, sy) = (e.width() * k, e.height() * k);
        let width = s.stroke_width.max(0.0) * self.ppp;
        // Hairlines use a different rasterizer; unoutlined shapes already draw cheaply.
        if !(sx.is_finite() && sy.is_finite() && width.is_finite())
            // `emit_run` can drop an edge this short; use the real path in that case.
            || sx <= 0.35
            || sy <= 0.35
            || sx > 2.0
            || sy > 2.0
            || width <= 1.0
            || width > 2.0
        {
            return false;
        }
        if !antialiased() {
            return false;
        }
        let [rings] = polys.as_slice() else { return false };
        let [ring] = rings.as_slice() else { return false };
        let Some(first) = ring.first().copied() else { return false };
        if ring.len() < 4 || ring.last() != Some(&first) {
            return false;
        }
        // Work relative to one vertex: small rings in projected coordinates can be far from zero.
        let (mut twice_area, mut perimeter, mut on_box) = (0.0, 0.0, true);
        let (mut left, mut right, mut bottom, mut top) = (false, false, false, false);
        // Each segment must stay near one box edge, including short diagonals from thinning.
        let margin = e.width().min(e.height()) * 0.15;
        let inside = |p: Coord| p.x >= e.min_x && p.x <= e.max_x && p.y >= e.min_y && p.y <= e.max_y;
        for pair in ring.windows(2) {
            let [a, b] = pair else { continue };
            if !a.is_finite() || !b.is_finite() {
                return false;
            }
            let shares_edge = (a.x - e.min_x <= margin && b.x - e.min_x <= margin)
                || (e.max_x - a.x <= margin && e.max_x - b.x <= margin)
                || (a.y - e.min_y <= margin && b.y - e.min_y <= margin)
                || (e.max_y - a.y <= margin && e.max_y - b.y <= margin);
            if !inside(*a) || !inside(*b) || !shares_edge {
                return false;
            }
            let (l, r, bot, t) = (a.x == e.min_x, a.x == e.max_x, a.y == e.min_y, a.y == e.max_y);
            left |= l;
            right |= r;
            bottom |= bot;
            top |= t;
            on_box &= l || r || bot || t;
            twice_area += (a.x - first.x) * (b.y - first.y) - (b.x - first.x) * (a.y - first.y);
            perimeter += (a.x - b.x).abs() + (a.y - b.y).abs();
        }
        let box_area = e.width() * e.height();
        let share = twice_area.abs() / (2.0 * box_area);
        // Extents come from the unthinned geometry; don't draw a box bigger than this ring.
        if !(left && right && bottom && top) {
            return false;
        }
        // Keep at least 80% of the box's area and at most 20% extra perimeter.
        if !share.is_finite() || !(0.8..=1.0).contains(&share) || perimeter > 2.4 * (e.width() + e.height()) {
            return false;
        }
        // At the larger size, an inset in an outline can be visible: use a full box only.
        if (sx > 1.5 || sy > 1.5) && (!on_box || share < 1.0 - 1e-10) {
            return false;
        }
        let (x0, y0) = self.px(Coord::new(e.min_x, e.max_y));
        let (x1, y1) = self.px(Coord::new(e.max_x, e.min_y));
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return false;
        }
        let b = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        pm.pixel_op(bands::PixelOp::SmallPolygon { b, width, fill: s.fill, stroke: s.stroke, share: share as f32 });
        true
    }

    /// A point's marks, or its marker turned ([`point_marks::draw`]), unless it lies off the picture.
    fn marks(&self, pm: &mut Canvas, c: Coord, s: &Symbol, strokes: &[LineStroke], turn: f32, halo: Option<Rgba>) {
        let (x, y) = self.px(c);
        let reach = (point_marks::reach(s, strokes) + 4.0) * self.ppp;
        if !(x.is_finite() && y.is_finite()) || x < -reach || y < -reach || x > pm.width() as f32 + reach || y > pm.height() as f32 + reach
        {
            return;
        }
        point_marks::draw(pm, x, y, s, strokes, turn, halo, self.ppp);
    }

    /// Draws a selected feature in the selection colour: a halo under its strokes or marks, or
    /// its outline.
    fn highlight(&self, pm: &mut Canvas, g: &Geometry, s: &Symbol, strokes: &[LineStroke], turn: f32) {
        // The feature is drawn already: what its highlight draws solid isn't counted again.
        let _highlighting = approximations::Highlighting::start();
        let cyan = paint(SELECTION, 1.0);
        match g {
            Geometry::Line(parts) if !strokes.is_empty() => {
                // A halo around each stroke that shows, under them all.
                let halo: Vec<LineStroke> = strokes
                    .iter()
                    .filter(|st| {
                        let (c, w) = st.resolve(s);
                        // A hollow marker shows by its outline alone.
                        let outlined = w > 0.0
                            && st
                                .markers
                                .is_some_and(|m| !matches!(m.mark, rustgis_map::LineMark::Hash) && m.outline.is_some_and(|o| o.a() > 0));
                        // An image shows whatever its colour.
                        let image = st.markers.is_some_and(|m| line_markers::drawn_picture(&m).is_some());
                        let shown = w > 0.0 || st.markers.is_some_and(|m| !matches!(m.mark, rustgis_map::LineMark::Hash));
                        image || (shown && (c.a() > 0 || outlined))
                    })
                    .map(|st| LineStroke {
                        // A hollow marker's halo is its outline alone, so it stays hollow.
                        color: Some(if st.markers.is_some() && st.resolve(s).0.a() == 0 { Rgba::new(0, 0, 0, 0) } else { SELECTION }),
                        width: Some(st.resolve(s).1.max(0.0) + 3.0),
                        // A marker's halo is its outline.
                        markers: st.markers.map(|m| rustgis_map::LineMarkers { outline: Some(SELECTION), ..m }),
                        ..*st
                    })
                    .collect();
                self.stacked_line(pm, parts, s, &halo, line_markers::Pass::Halo);
                self.stacked_line(pm, parts, s, strokes, line_markers::Pass::Ink);
            }
            Geometry::Point(c) if !point_marks::plain(strokes, turn) => self.marks(pm, *c, s, strokes, turn, Some(SELECTION)),
            Geometry::MultiPoint(v) if !point_marks::plain(strokes, turn) => {
                v.iter().for_each(|c| self.marks(pm, *c, s, strokes, turn, Some(SELECTION)))
            }
            Geometry::Point(c) => self.marker(pm, *c, s, 1.0, Some(SELECTION)),
            Geometry::MultiPoint(v) => v.iter().for_each(|c| self.marker(pm, *c, s, 1.0, Some(SELECTION))),
            Geometry::Line(parts) => {
                self.line(pm, parts, &cyan, s.stroke_width + 3.0);
                self.line(pm, parts, &paint(s.stroke, 1.0), s.stroke_width);
            }
            Geometry::Polygon(polys) => self.polygon(pm, polys, Some(paint(SELECTION.with_alpha(40), 1.0)), Some((cyan, 2.0))),
        }
    }
}

/// The length of `path` in pixels, at most a little over: a curve counts as its control polygon,
/// which is never shorter than the curve.
fn path_length(path: &tiny_skia::Path) -> f32 {
    let (mut len, mut last, mut start) = (0.0, None, None);
    for seg in path.segments() {
        let pts = match seg {
            tiny_skia::PathSegment::MoveTo(p) => {
                (last, start) = (Some(p), Some(p));
                continue;
            }
            tiny_skia::PathSegment::LineTo(p) => [p, p, p],
            tiny_skia::PathSegment::QuadTo(a, p) => [a, p, p],
            tiny_skia::PathSegment::CubicTo(a, b, p) => [a, b, p],
            tiny_skia::PathSegment::Close => match start {
                Some(p) => [p, p, p],
                None => continue,
            },
        };
        if let Some(mut q) = last {
            for p in pts {
                len += q.distance(p);
                q = p;
            }
        }
        last = Some(pts[2]);
    }
    len
}

/// `path`'s polylines shifted `d` pixels to the right of their direction (screen y down).
fn offset_path(path: &tiny_skia::Path, d: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let mut run: Vec<(f32, f32)> = Vec::new();
    let mut flush = |run: &mut Vec<(f32, f32)>| {
        let pts = offset_polyline(run, d);
        if let Some((first, rest)) = pts.split_first() {
            pb.move_to(first.0, first.1);
            for p in rest {
                pb.line_to(p.0, p.1);
            }
        }
        run.clear();
    };
    for seg in path.segments() {
        match seg {
            tiny_skia::PathSegment::MoveTo(p) => {
                flush(&mut run);
                run.push((p.x, p.y));
            }
            tiny_skia::PathSegment::LineTo(p) | tiny_skia::PathSegment::QuadTo(_, p) | tiny_skia::PathSegment::CubicTo(_, _, p) => {
                run.push((p.x, p.y))
            }
            tiny_skia::PathSegment::Close => {}
        }
    }
    flush(&mut run);
    pb.finish()
}

/// A polyline shifted `d` to the right of its direction (screen y down; negative `d` shifts
/// it left). Corners are mitred, and cut back to a bevel where the mitre would reach beyond
/// four times the offset (a sharp turn). Repeated points are skipped; fewer than two distinct
/// points give nothing.
/// Like any offset that moves each vertex on its own, an offset larger than the segments on the
/// inside of a bend can fold back into a small loop there.
fn offset_polyline(pts: &[(f32, f32)], d: f32) -> Vec<(f32, f32)> {
    let mut p: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
    for &q in pts.iter().filter(|q| q.0.is_finite() && q.1.is_finite()) {
        if p.last().is_none_or(|l: &(f32, f32)| (l.0 - q.0).hypot(l.1 - q.1) > 1e-3) {
            p.push(q);
        }
    }
    // The unit normal to the right of a → b.
    let normal = |a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = dx.hypot(dy);
        (-dy / l, dx / l)
    };
    let mut out = Vec::with_capacity(p.len() + 4);
    let (Some(&[a, b]), Some(&z)) = (p.first_chunk::<2>(), p.last()) else { return out };
    // Carry the previous segment normal forward; each segment is evaluated once.
    let mut n = normal(a, b);
    out.push((a.0 + n.0 * d, a.1 + n.1 * d));
    for w in p.windows(3) {
        let [v, b] = [w.get(1), w.get(2)].map(|x| x.copied().unwrap_or_default());
        let (na, nb) = (n, normal(v, b));
        n = nb;
        let (sx, sy) = (na.0 + nb.0, na.1 + nb.1);
        let s2 = sx * sx + sy * sy;
        if s2 >= 0.25 {
            // The mitre: along the bisector, 2d / |na + nb|² times na + nb.
            let k = 2.0 * d / s2;
            out.push((v.0 + sx * k, v.1 + sy * k));
        } else {
            out.push((v.0 + na.0 * d, v.1 + na.1 * d));
            out.push((v.0 + nb.0 * d, v.1 + nb.1 * d));
        }
    }
    out.push((z.0 + n.0 * d, z.1 + n.1 * d));
    out
}

/// Adds one run of device-pixel points to a path, dropping points closer than ~0.35 px to the
/// last one kept (a big speed-up zoomed out), but always the last.
fn emit_run(pb: &mut PathBuilder, pts: impl ExactSizeIterator<Item = (f64, f64)>, close: bool) {
    let n = pts.len();
    let mut last: Option<(f32, f32)> = None;
    for (i, (x, y)) in pts.enumerate() {
        let (x, y) = (x as f32, y as f32);
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        match last {
            None => pb.move_to(x, y),
            Some((lx, ly)) => {
                if (x - lx).abs() + (y - ly).abs() < 0.35 && i + 1 != n {
                    continue;
                }
                pb.line_to(x, y)
            }
        }
        last = Some((x, y));
    }
    if close && last.is_some() {
        pb.close();
    }
}

/// A ring clipped to a box (Sutherland–Hodgman): the part inside it, closed along its edges.
fn clip_ring(pts: &[(f64, f64)], b: &Extent) -> Vec<(f64, f64)> {
    let mut cur: Vec<(f64, f64)> = pts.to_vec();
    // Each edge: is a point inside, and where a segment crosses it.
    for edge in 0..4 {
        if cur.is_empty() {
            break;
        }
        let inside = |p: (f64, f64)| match edge {
            0 => p.0 >= b.min_x,
            1 => p.0 <= b.max_x,
            2 => p.1 >= b.min_y,
            _ => p.1 <= b.max_y,
        };
        let cross = |p: (f64, f64), q: (f64, f64)| {
            let (v, t) = match edge {
                0 => (b.min_x, (b.min_x - p.0) / (q.0 - p.0)),
                1 => (b.max_x, (b.max_x - p.0) / (q.0 - p.0)),
                2 => (b.min_y, (b.min_y - p.1) / (q.1 - p.1)),
                _ => (b.max_y, (b.max_y - p.1) / (q.1 - p.1)),
            };
            if edge < 2 { (v, p.1 + (q.1 - p.1) * t) } else { (p.0 + (q.0 - p.0) * t, v) }
        };
        let mut out = Vec::with_capacity(cur.len() + 4);
        let mut prev = cur.last().copied().unwrap_or((0.0, 0.0));
        for &p in &cur {
            match (inside(prev), inside(p)) {
                (true, true) => out.push(p),
                (true, false) => out.push(cross(prev, p)),
                (false, true) => {
                    out.push(cross(prev, p));
                    out.push(p);
                }
                (false, false) => {}
            }
            prev = p;
        }
        cur = out;
    }
    if cur.len() < 3 { Vec::new() } else { cur }
}

/// The parts of a line inside a box (each segment clipped by Liang–Barsky), each with how far
/// along the line it starts.
fn clip_line(pts: &[(f64, f64)], b: &Extent) -> Vec<(f64, Vec<(f64, f64)>)> {
    let mut parts: Vec<(f64, Vec<(f64, f64)>)> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    // Length of the line before this segment, and where the part being built starts.
    let (mut along, mut start) = (0.0f64, 0.0f64);
    for w in pts.windows(2) {
        let (Some(&p), Some(&q)) = (w.first(), w.get(1)) else { continue };
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let len = dx.hypot(dy);
        let before = along;
        along += len;
        let (mut t0, mut t1) = (0.0f64, 1.0f64);
        let mut keep = true;
        for (num, den) in [(p.0 - b.min_x, -dx), (b.max_x - p.0, dx), (p.1 - b.min_y, -dy), (b.max_y - p.1, dy)] {
            if den == 0.0 {
                if num < 0.0 {
                    keep = false;
                    break;
                }
            } else {
                let t = num / den;
                if den < 0.0 {
                    t0 = t0.max(t);
                } else {
                    t1 = t1.min(t);
                }
            }
        }
        if !keep || t0 > t1 {
            if cur.len() > 1 {
                parts.push((start, std::mem::take(&mut cur)));
            }
            cur.clear();
            continue;
        }
        let a = (p.0 + dx * t0, p.1 + dy * t0);
        let z = (p.0 + dx * t1, p.1 + dy * t1);
        if cur.is_empty() || t0 > 0.0 {
            if cur.len() > 1 {
                parts.push((start, std::mem::take(&mut cur)));
            }
            cur = vec![a];
            start = before + len * t0;
        }
        cur.push(z);
        if t1 < 1.0 {
            parts.push((start, std::mem::take(&mut cur)));
        }
    }
    if cur.len() > 1 {
        parts.push((start, cur));
    }
    parts
}

/// Where along its line each piece of a path begins, in device pixels, as [`Ctx::ring_path_at`]
/// adds them. Nothing is kept while every piece begins at its line's start (nothing was cut):
/// pieces starting at 0, 0 keep `at` empty; a third starting at 41 makes it [0, 0, 41]. `pieces`
/// counts every piece pushed, so the zeros before the first cut can be filled in then.
#[derive(Default)]
pub(crate) struct DashStarts {
    pieces: usize,
    at: Vec<f32>,
}

impl DashStarts {
    fn push(&mut self, at: f32) {
        if self.at.is_empty() && at != 0.0 {
            self.at.resize(self.pieces, 0.0);
        }
        if !self.at.is_empty() || at != 0.0 {
            self.at.push(at);
        }
        self.pieces += 1;
    }

    /// The starts for `path`'s pieces, when some piece doesn't begin at its line's start and they
    /// match the path's pieces one to one.
    fn of(&self, path: &tiny_skia::Path) -> Option<&[f32]> {
        let n = path.segments().filter(|s| matches!(s, tiny_skia::PathSegment::MoveTo(_))).count();
        (!self.at.is_empty() && self.at.len() == n).then_some(self.at.as_slice())
    }
}

/// A path's pieces (from each move-to), each a path of its own.
fn contours(path: &tiny_skia::Path) -> Vec<tiny_skia::Path> {
    let mut out = Vec::new();
    let mut pb = PathBuilder::new();
    for seg in path.segments() {
        match seg {
            tiny_skia::PathSegment::MoveTo(p) => {
                if let Some(done) = std::mem::replace(&mut pb, PathBuilder::new()).finish() {
                    out.push(done);
                }
                pb.move_to(p.x, p.y);
            }
            tiny_skia::PathSegment::LineTo(p) => pb.line_to(p.x, p.y),
            tiny_skia::PathSegment::QuadTo(a, p) => pb.quad_to(a.x, a.y, p.x, p.y),
            tiny_skia::PathSegment::CubicTo(a, b, p) => pb.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            tiny_skia::PathSegment::Close => pb.close(),
        }
    }
    if let Some(done) = pb.finish() {
        out.push(done);
    }
    out
}

/// Blends `color` at `coverage` (in pixels, spread bilinearly) around (`cx`, `cy`) device pixels.
fn splat_color(pm: &mut tiny_skia::PixmapMut, cx: f32, cy: f32, color: Rgba, coverage: f32) {
    if color.a() == 0 || coverage.is_nan() || coverage <= 0.0 || !cx.is_finite() || !cy.is_finite() {
        return;
    }
    let (x, y) = (cx - 0.5, cy - 0.5);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let (ix, iy) = (x.floor() as i64, y.floor() as i64);
    let (w, h) = (pm.width() as i64, pm.height() as i64);
    let data = pm.data_mut();
    for (dx, dy, wt) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
        let (px, py) = (ix + dx, iy + dy);
        if px < 0 || py < 0 || px >= w || py >= h {
            continue;
        }
        let a = (color.a() as f32 * (coverage * wt).min(1.0)).round() as u16;
        if a == 0 {
            continue;
        }
        let i = ((py * w + px) * 4) as usize;
        let Some(d) = data.get_mut(i..i + 4) else { continue };
        let inv = 255 - a;
        let src = [color.r(), color.g(), color.b()];
        for (dc, sc) in d.iter_mut().zip(src) {
            *dc = ((sc as u16 * a + *dc as u16 * inv + 127) / 255) as u8;
        }
        d[3] = (a + (d[3] as u16 * inv + 127) / 255).min(255) as u8;
    }
}

/// Coverage of a tiny box and its mitred outline in each touched device pixel, on `pm` whose first
/// row is the frame's row `top` (a band, [`bands`]). Snapped in the frame's own coordinates, then
/// moved up: a band's pixels are the whole frame's.
fn small_polygon_pixels(pm: &mut tiny_skia::PixmapMut, top: u32, b: [f32; 4], width: f32, fill: Rgba, stroke: Rgba, share: f32) {
    let t = top as f32;
    if b[2] + width < 0.0 || b[3] + width < t || b[0] - width >= pm.width() as f32 || b[1] - width >= t + pm.height() as f32 {
        return;
    }
    // tiny-skia's path rasterizer samples at quarter-pixel intervals.
    fn snap(b: [f32; 4]) -> [f32; 4] {
        b.map(|n| (n * 4.0).round() / 4.0)
    }
    fn coverage(b: [f32; 4], x: f32, y: f32) -> f32 {
        (b[2].min(x + 1.0) - b[0].max(x)).max(0.0) * (b[3].min(y + 1.0) - b[1].max(y)).max(0.0)
    }
    fn blend(d: &mut [u8], color: Rgba, coverage: f32) {
        let a = (color.a() as f32 * coverage.clamp(0.0, 1.0)).round() as u16;
        let inv = 255 - a;
        for (dc, sc) in d.iter_mut().zip([color.r(), color.g(), color.b()]) {
            *dc = ((sc as u16 * a + *dc as u16 * inv + 127) / 255) as u8;
        }
        d[3] = (a + (d[3] as u16 * inv + 127) / 255).min(255) as u8;
    }
    // Quarter pixels, moved by whole rows: exact.
    let up = |b: [f32; 4]| [b[0], b[1] - t, b[2], b[3] - t];
    let hw = width / 2.0;
    let outer = up(snap([b[0] - hw, b[1] - hw, b[2] + hw, b[3] + hw]));
    let inner = up(snap([b[0] + hw, b[1] + hw, b[2] - hw, b[3] - hw]));
    let b = up(snap(b));
    let (w, h) = (pm.width() as i64, pm.height() as i64);
    let (x0, y0) = ((outer[0].floor() as i64).clamp(0, w), (outer[1].floor() as i64).clamp(0, h));
    let (x1, y1) = ((outer[2].ceil() as i64).clamp(0, w), (outer[3].ceil() as i64).clamp(0, h));
    let data = pm.data_mut();
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            let Some(d) = data.get_mut(i..i + 4) else { continue };
            let (x, y) = (x as f32, y as f32);
            blend(d, fill, coverage(b, x, y) * share);
            blend(d, stroke, coverage(outer, x, y) - coverage(inner, x, y));
        }
    }
}

/// Most marker sprites one render keeps.
const MAX_SPRITES: usize = 1024;

/// Largest marker reach (device pixels from its centre) drawn from a sprite: a bigger marker
/// gains little from one. With [`MAX_SPRITES`], the cache stays under about 10 MB.
const MAX_SPRITE_REACH: i64 = 24;

/// A marker's outline at (`x`, `y`), `r` its radius in pixels.
pub(crate) fn marker_path(x: f32, y: f32, r: f32, marker: Marker) -> Option<tiny_skia::Path> {
    marker_path_report(x, y, r, marker).0
}

/// Keeps the omission alongside the actual outline, so a sprite records exactly what it drew.
fn marker_path_report(x: f32, y: f32, r: f32, marker: Marker) -> (Option<tiny_skia::Path>, Option<char>) {
    let mut pb = PathBuilder::new();
    let mut missing = None;
    match marker {
        Marker::Circle => pb.push_circle(x, y, r),
        Marker::Square => {
            if let Some(rect) = tiny_skia::Rect::from_xywh(x - r * 0.9, y - r * 0.9, r * 1.8, r * 1.8) {
                pb.push_rect(rect)
            }
        }
        Marker::Triangle => {
            pb.move_to(x, y - r * 1.1);
            pb.line_to(x + r, y + r * 0.75);
            pb.line_to(x - r, y + r * 0.75);
            pb.close();
        }
        Marker::Diamond => {
            pb.move_to(x, y - r * 1.15);
            pb.line_to(x + r * 0.9, y);
            pb.line_to(x, y + r * 1.15);
            pb.line_to(x - r * 0.9, y);
            pb.close();
        }
        Marker::Star => {
            for i in 0..10 {
                let a = std::f32::consts::PI * (i as f32) / 5.0 - std::f32::consts::FRAC_PI_2;
                let rr = if i % 2 == 0 { r * 1.2 } else { r * 0.5 };
                let (px, py) = (x + rr * a.cos(), y + rr * a.sin());
                if i == 0 { pb.move_to(px, py) } else { pb.line_to(px, py) }
            }
            pb.close();
        }
        Marker::Char(g) => match glyphs::shape(g) {
            Some(s) => {
                let em = 2.0 * r;
                return (s.path.clone().transform(Transform::from_row(em, 0.0, 0.0, em, x, y)), None);
            }
            // A space draws nothing; a character no font here has, a circle of its size, so the
            // point still shows.
            None if g.ch.is_whitespace() => return (None, None),
            None => {
                approximations::missing_glyphs([g.ch]);
                missing = Some(g.ch);
                pb.push_circle(x, y, r);
            }
        },
        // An image has no outline (`picture_marker` draws it): where only an outline is drawn, a
        // circle of its size.
        Marker::Picture(_) => pb.push_circle(x, y, r),
    }
    (pb.finish(), missing)
}

/// Draws picture marker `p` `width` pixels wide, centred at `t`'s origin and turned with it, at
/// `opacity`, ringed by `halo` (a selection); only its halo with `image` false. False when its
/// image doesn't decode, for it to be drawn as a circle.
#[expect(clippy::too_many_arguments, reason = "a picture marker is drawn where a shape is, with what each place gives it")]
pub(crate) fn picture_marker(
    pm: &mut Canvas,
    p: rustgis_map::Picture,
    width: f32,
    t: Transform,
    opacity: f32,
    halo: Option<Rgba>,
    image: bool,
    ppp: f32,
) -> bool {
    // A width past what a view holds (from a crafted file) is drawn as the circle too.
    if !(width.is_finite() && width > 0.0 && width < 1e5) {
        return false;
    }
    let Some(aspect) = picture::marker_aspect(p) else { return false };
    let height = width * aspect;
    if let Some(h) = halo
        && let Some(rect) = tiny_skia::Rect::from_xywh(-width / 2.0, -height / 2.0, width, height)
    {
        let st = Stroke { width: 3.5 * ppp, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&PathBuilder::from_rect(rect), &paint(h, 1.0), &st, t, None);
    }
    !image || picture::draw_marker(pm, p, width, t, opacity)
}

/// Picture marker `p`'s height for its width; `None` where it is drawn as a circle.
pub(crate) fn picture_marker_height(p: rustgis_map::Picture) -> Option<f32> {
    picture::marker_aspect(p)
}

/// How far a `marker` reaches from its centre, in its sizes: a shape (a star's points) 0.6, a
/// character as far as its outline does.
pub(crate) fn marker_reach(marker: Marker) -> f32 {
    match marker {
        Marker::Char(g) => glyphs::shape(g).map_or(0.6, |s| s.reach),
        // To its corners, however it's turned.
        Marker::Picture(p) => picture::marker_aspect(p).map_or(0.6, |a| 0.5 * (1.0 + a * a).sqrt()),
        _ => 0.6,
    }
}

/// A marker centred at (`x`, `y`) device pixels; returns the character replaced by a circle.
fn draw_marker(pm: &mut Canvas, x: f32, y: f32, s: &Symbol, opacity: f32, halo: Option<Rgba>, ppp: f32) -> Option<char> {
    let r = (s.size.max(1.0) * ppp) / 2.0;
    if let Marker::Picture(p) = s.marker
        && picture_marker(pm, p, 2.0 * r, Transform::from_translate(x, y), opacity, halo, true, ppp)
    {
        return None;
    }
    let (path, missing) = marker_path_report(x, y, r, s.marker);
    let Some(path) = path else { return missing };
    if let Some(h) = halo {
        let st = Stroke { width: 3.5 * ppp, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint(h, 1.0), &st, Transform::identity(), None);
    }
    pm.fill_path(&path, &paint(s.fill, opacity), FillRule::Winding, Transform::identity(), None);
    if s.stroke_width > 0.0 && s.stroke.a() > 0 {
        let st = Stroke { width: s.stroke_width * ppp, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&path, &paint(s.stroke, opacity), &st, Transform::identity(), None);
    }
    missing
}

/// Composites premultiplied `src` over `dst` with its top left corner at (`x`, `y`).
fn blend_over(dst: &mut tiny_skia::PixmapMut, src: &Pixmap, x: i64, y: i64) {
    let (dw, dh) = (dst.width() as i64, dst.height() as i64);
    let (sw, sh) = (src.width() as i64, src.height() as i64);
    let (x0, x1) = (x.max(0), (x + sw).min(dw));
    let (y0, y1) = (y.max(0), (y + sh).min(dh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (s, d) = (src.data(), dst.data_mut());
    let n = ((x1 - x0) * 4) as usize;
    for row in y0..y1 {
        let si = (((row - y) * sw + (x0 - x)) * 4) as usize;
        let di = ((row * dw + x0) * 4) as usize;
        let (Some(sr), Some(dr)) = (s.get(si..si + n), d.get_mut(di..di + n)) else { continue };
        for (sp, dp) in sr.as_chunks::<4>().0.iter().zip(dr.as_chunks_mut::<4>().0.iter_mut()) {
            let sa = sp[3];
            if sa == 0 {
                continue;
            }
            if sa == 255 {
                dp.copy_from_slice(sp);
                continue;
            }
            let inv = 255 - sa as u16;
            for (dc, sc) in dp.iter_mut().zip(sp) {
                *dc = (*sc as u16 + (*dc as u16 * inv + 127) / 255).min(255) as u8;
            }
        }
    }
}

/// What a view shows in map units, for streamed layers in the map's own system to read by
/// ([`Map::sync_sources_in`]); `None` on the globe.
pub fn view_own(map: &Map, view: &View) -> Option<Extent> {
    (!map.projection.is_globe()).then(|| view.camera.extent(view.width, view.height))
}

/// The longitude/latitude extent a view shows (the whole world on the globe, or when the
/// projection can't say).
pub fn view_lonlat(map: &Map, view: &View) -> Extent {
    if map.projection.is_globe() {
        return Extent::WORLD_LONLAT;
    }
    lonlat_box(&map.flat(), &view.camera.extent(view.width, view.height)).unwrap_or(Extent::WORLD_LONLAT)
}

/// The longitude/latitude box around the flat map's extent `e`, from points along its edges and
/// any pole inside it; `None` when the projection can't place one of them.
fn lonlat_box(flat: &rustgis_map::projection::Flat, e: &Extent) -> Option<Extent> {
    let mut out = Extent::EMPTY;
    const N: usize = 8;
    for i in 0..=N {
        let t = i as f64 / N as f64;
        let (x, y) = (e.min_x + t * e.width(), e.min_y + t * e.height());
        for c in [Coord::new(x, e.min_y), Coord::new(x, e.max_y), Coord::new(e.min_x, y), Coord::new(e.max_x, y)] {
            match flat.inverse(c) {
                Some(p) if p.is_finite() => out.expand(p),
                _ => return None,
            }
        }
    }
    // A pole inside the view lies beyond every edge sample (a polar projection): reach it.
    for pole in [Coord::new(0.0, 90.0), Coord::new(0.0, -90.0)] {
        if let Some(p) = flat.forward(pole)
            && p.is_finite()
            && e.contains(p)
        {
            out = Extent::new(-180.0, out.min_y.min(pole.y), 180.0, out.max_y.max(pole.y));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A source-specific render revision, independent of ordinary tile arrivals.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArchiveRevision(u64);

impl ArchiveRevision {
    /// Checks against the same maps whose linked archives were captured.
    pub fn current<'a>(self, maps: impl IntoIterator<Item = &'a Map>) -> bool {
        self.0 == archive_revisions(maps).0
    }

    /// Refuses a spanning render before reporting a drawing failure. `failed_source` is the
    /// live layer identity returned by the read that stopped this render, never a retained
    /// error chosen from another layer or an earlier render.
    pub(crate) fn finish<T>(self, map: &Map, failed_source: Option<u64>, result: Option<T>, failure: &str) -> Result<T, String> {
        let source_error = failed_source.filter(|_| result.is_none()).and_then(|id| {
            let layer = map.layers.iter().find(|layer| layer.instance_id() == id)?;
            layer.source.as_ref()?.read_error().map(|why| format!("{}: {why}", layer.name))
        });
        let current = archive_revisions([map]);
        self.finish_revision(current, result, source_error.as_deref().unwrap_or(failure))
    }

    /// Checks a composed output against a newly captured revision of the same source set.
    pub fn finish_revision<T>(self, current: Self, result: Option<T>, failure: &str) -> Result<T, String> {
        if self.0 != current.0 {
            return Err("a tile archive changed during rendering; export again after the reload finishes".to_string());
        }
        // A frame cut short by Cancel (see `drape_terrain`) says it was cancelled.
        result.ok_or_else(|| rustgis_data::progress::check().err().map_or_else(|| failure.to_string(), |e| e.to_string()))
    }
}

/// Captures only linked tile archives used by these maps, before styles or tiles are read.
/// The token is allocation-free; retain the maps for a check at worker publication.
pub fn archive_revisions<'a>(maps: impl IntoIterator<Item = &'a Map>) -> ArchiveRevision {
    ArchiveRevision(rustgis_tiles::cache::archive_revision(maps.into_iter().flat_map(|map| {
        map.tiles
            .iter()
            .filter(|t| t.draws() && t.opacity > 0.0 && matches!(t.kind, rustgis_map::TileKind::PmTiles | rustgis_map::TileKind::MbTiles))
            .map(|t| t.url.as_str())
    })))
}

/// Draws the map for the screen. Layers are drawn bottom-up (the last layer in the list first).
/// On high-density screens rasters are computed at logical-pixel resolution, for speed.
/// A pass spanning a linked archive reload returns `None`, without publishing its mixed pixels.
pub fn render(map: &mut Map, view: &View) -> Option<Rendered> {
    render_with(map, view, false)
}

/// [`render_with_backend`] on the CPU, as pixels.
fn render_with(map: &mut Map, view: &View, full_res_rasters: bool) -> Option<Rendered> {
    render_cpu(map, view, full_res_rasters, false, &mut None, &Env::default())
}

/// [`render_with`] on the CPU, kept as vectors where it can be (`record`, see
/// [`render_frame`]).
fn render_cpu(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    record: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<Rendered> {
    match render_any(map, view, full_res_rasters, Backend::Cpu, record, failed_source, env) {
        Some(RenderOutput::Cpu(r)) => Some(r),
        // The Cpu backend never produces RenderOutput::Gpu.
        Some(RenderOutput::Gpu(_)) | None => None,
    }
}

/// How many pictures a GPU scene would hold with its see-through layers composited into the
/// picture being drawn rather than drawn alone ([`GPU_ALONE`]), as they were before they could
/// be: what the CPU fallback counts, so the same scenes stay on the GPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Runs {
    pub count: usize,
    /// A layer drawn alone since the last flush: composited, it would have left the picture
    /// being drawn something to flush.
    pub pending: bool,
}

/// Flushes the GPU pass's CPU accumulator pixmap as an Image draw command and resets it to
/// transparent. Basemap, tiles, rasters and tiny-skia-only layers draw into the accumulator
/// between GPU mesh commands, preserving the exact painter's-algorithm order. Counts in `runs`
/// what the flush would have flushed with the layers alone composited instead.
pub(crate) fn flush_acc(pm: &mut Pixmap, cmds: &mut Vec<gpu_scene::DrawCmd>, dirty: &mut bool, runs: &mut Runs) -> Option<()> {
    if *dirty || runs.pending {
        runs.count += 1;
        runs.pending = false;
    }
    if *dirty {
        // Move the pixmap into the command (no full-screen copy) and start a fresh transparent
        // accumulator.
        let old = std::mem::replace(pm, Pixmap::new(pm.width(), pm.height())?);
        cmds.push(gpu_scene::DrawCmd::Image { pixmap: std::sync::Arc::new(old), opacity: 1.0 });
        *dirty = false;
    }
    Some(())
}

/// Places a see-through layer's own picture over what is drawn so far, at its `opacity`
/// ([`GPU_ALONE`]): the accumulator flushed first, which `runs` doesn't count, as the layer would
/// have been composited into it.
fn place_alone(
    pm: &mut Pixmap,
    cmds: &mut Vec<gpu_scene::DrawCmd>,
    dirty: &mut bool,
    runs: &mut Runs,
    picture: std::sync::Arc<Pixmap>,
    opacity: f32,
) -> Option<()> {
    flush_acc(pm, cmds, dirty, &mut Runs::default())?;
    cmds.push(gpu_scene::DrawCmd::Image { pixmap: picture, opacity });
    runs.pending = true;
    Some(())
}

/// The shared render body behind [`render`], [`render_backend`] and the export paths.
/// `full_res_rasters` renders rasters at full resolution (exports); `backend` selects the CPU
/// pixmap or a GPU scene (see [`Backend`]).
fn render_with_backend(map: &mut Map, view: &View, full_res_rasters: bool, backend: Backend) -> Option<RenderOutput> {
    render_any(map, view, full_res_rasters, backend, false, &mut None, &Env::default())
}

/// [`render_with_backend`], `record` keeping a flat, north-up frame as vectors where it can
/// ([`render_frame`]).
/// `failed_source` carries only a fatal source read's live layer identity to the caller.
fn render_any(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    backend: Backend,
    record: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<RenderOutput> {
    let revisions = archive_revisions([&*map]);
    let output = held_reads_counted(map, |map| render_pass(map, view, full_res_rasters, backend, record, failed_source, env));
    // A frame stopped part-way (see `cancel`) is no frame.
    if cancel::requested() {
        return None;
    }
    revisions.current([&*map]).then_some(output).flatten()
}

/// The scales a frame of `view` from `camera` (normalised) draws layers at: its centre's, and each
/// tilt band's when it is tilted (not on a globe). A layer drawn at any of them is drawn.
fn drawn_scales(map: &Map, camera: &Camera, view: &View) -> Vec<f64> {
    let mut scales = vec![map.ground_res_at(camera) / rustgis_geom::PIXEL_M];
    if camera.pitch != 0.0 && !map.projection.is_globe() {
        scales.extend(camera.tilt_bands(view.width, view.height).iter().map(|b| map.ground_res_at(&b.camera) / rustgis_geom::PIXEL_M));
    }
    scales
}

/// One entire pass, including all bands and backend fallbacks, under `render_any`'s guard.
fn render_pass(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    backend: Backend,
    record: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<RenderOutput> {
    *failed_source = None;
    // A bearing or pitch set directly on the camera may be unnormalised (or no number, which
    // faces north and looks straight down).
    let mut camera = view.camera;
    camera.bearing = rustgis_map::camera::normalize_bearing(camera.bearing);
    camera.pitch = rustgis_map::camera::normalize_pitch(camera.pitch);
    // A persisted Shapefile has no chunk handle until it opens. Preflight required local
    // sources in every view so an open failure cannot become a successful incomplete export.
    let complete_layers: std::collections::HashSet<u32> = {
        let scales = drawn_scales(map, &camera, view);
        map.layers
            .iter()
            .filter(|l| scales.iter().any(|scale| map.draws_at(l, *scale)))
            .flat_map(|l| {
                let mask = l
                    .mask
                    .as_ref()
                    .and_then(|name| {
                        map.layers.iter().find(|m| m.name.eq_ignore_ascii_case(name) && m.geometry_type() == GeometryType::Polygon)
                    })
                    .map(|m| m.id);
                std::iter::once(l.id).chain(mask)
            })
            .collect()
    };
    if !complete_layers.is_empty() {
        for layer in &mut map.layers {
            if !complete_layers.contains(&layer.id) {
                continue;
            }
            if let Some(source) = &mut layer.source
                && !source.is_open()
                && is_local_shapefile(source)
            {
                if let Err(e) = source.open() {
                    source.error = Some(e);
                    *failed_source = Some(layer.instance_id());
                    return None;
                }
                if layer.dataset.fields.is_empty()
                    && let Some(info) = source.info()
                {
                    layer.dataset.fields = info.fields.clone();
                }
            }
        }
    }
    let depth_scale = map.ground_res_at(&camera) / rustgis_geom::PIXEL_M;
    // Perspective markers and extrusions have a global depth pass. Preserve that complete
    // upstream path using an isolated full-source snapshot until it has a chunk-aware sorter.
    // The owning interaction window, selection and editing provider are never replaced.
    if camera.pitch != 0.0
        && !map.projection.is_globe()
        && map.layers.iter().any(|l| needs_tilted_snapshot(map, l, &complete_layers, depth_scale))
    {
        // Keep asynchronous windows and pending work on their owner, never a disposable copy.
        let bands = camera.tilt_bands(view.width, view.height);
        let data_pending = sync_tilted(map, &View { camera, ..*view }, &bands, full_res_rasters, env);
        let mut snapshot = map.clone();
        let mut snapshot_budget = SnapshotBudget::new(complete_snapshot_limit());
        for layer in &mut snapshot.layers {
            if !complete_layers.contains(&layer.id) {
                layer.source = None;
                continue;
            }
            if layer.source.as_ref().and_then(|s| s.chunk_source()).is_none() {
                // Keep a window's row-position proof or refusal, without sharing its pending read.
                if let Some(source) = &mut layer.source {
                    source.detach_read();
                }
                continue;
            }
            if !needs_tilted_snapshot(map, layer, &complete_layers, depth_scale) {
                // Plain fills/lines keep their complete per-band traversal, outside the
                // global depth-order snapshot and its feature-storage budget.
                continue;
            }
            let Some(source) = layer.source.as_ref().and_then(|s| s.chunk_source()) else { continue };
            let ids: std::collections::HashSet<u64> =
                layer.selection.iter().filter_map(|r| layer.dataset.features.get(*r).map(|f| f.id)).collect();
            let mut features = Vec::new();
            let result = visit_complete(source.as_ref(), &mut |chunk| snapshot_budget.append(&mut features, chunk));
            if let Err(e) = result {
                if let Some(s) = map.layer_mut(layer.id).and_then(|l| l.source.as_mut()) {
                    s.error = Some(e.to_string());
                }
                *failed_source = Some(layer.instance_id());
                return None;
            }
            if let Some(source) = map.layer_mut(layer.id).and_then(|l| l.source.as_mut()) {
                source.clear_whole_draw_error();
            }
            layer.selection = features.iter().enumerate().filter_map(|(r, f)| ids.contains(&f.id).then_some(r)).collect();
            layer.source = None;
            layer.dataset.features = features.into();
            // Held as the source gives them, in its own system.
            layer.dataset.held_in = source.coord_crs();
            layer.clear_cache();
            layer.touch_geometry();
        }
        let view = View { camera, ..*view };
        // Owner synchronization has already run. Repeating it on the copy could consume a
        // shared pending result before its owner installs it, even for a plain chunk source.
        let mut output = if backend.is_gpu() {
            let counted = approximations::obstacles_counted();
            gpu_turned(&mut snapshot, &view, full_res_rasters, true, failed_source, env).map(RenderOutput::Gpu).or_else(|| {
                // The bands are drawn again: what the attempt left out is counted once.
                approximations::obstacles_uncount(counted);
                render_tilted(&mut snapshot, &view, full_res_rasters, true, failed_source, env).map(RenderOutput::Cpu)
            })
        } else {
            render_tilted(&mut snapshot, &view, full_res_rasters, true, failed_source, env).map(RenderOutput::Cpu)
        };
        map.adopt_caches(&snapshot);
        if let Some(output) = &mut output {
            match output {
                RenderOutput::Cpu(rendered) => rendered.data_pending |= data_pending,
                RenderOutput::Gpu(scene) => scene.data_pending |= data_pending,
            }
        }
        return output;
    }
    // The globe turns and tilts itself (`Globe`): one frame.
    if map.projection.is_globe() {
        let view = View { camera, ..*view };
        return render_frame(map, &view, full_res_rasters, backend, Labels::Own, false, failed_source, env);
    }
    {
        let view = View { camera, ..*view };
        let counted = approximations::obstacles_counted();
        if backend.is_gpu()
            && (camera.pitch != 0.0 || camera.bearing != 0.0)
            && let Some(scene) = gpu_turned(map, &view, full_res_rasters, false, failed_source, env)
        {
            return Some(RenderOutput::Gpu(scene));
        }
        // A frame gone to the CPU draws its bands again: what the GPU's attempt left out is counted once.
        approximations::obstacles_uncount(counted);
        if camera.pitch != 0.0 {
            return render_tilted(map, &view, full_res_rasters, false, failed_source, env).map(RenderOutput::Cpu);
        }
        if camera.bearing != 0.0 {
            return render_turned(map, &view, full_res_rasters, record, failed_source, env).map(RenderOutput::Cpu);
        }
    }
    render_frame(map, view, full_res_rasters, backend, Labels::Own, record, failed_source, env)
}

/// Persisted local Shapefiles can require complete traversal before a handle is opened.
/// Converted, embedded, remote and database sources retain their own provider behavior.
pub(crate) fn is_local_shapefile(source: &rustgis_map::source::SourceLayer) -> bool {
    source.embedded.is_none()
        && source.gdal.is_none()
        && source.duckdb.is_none()
        && source.postgis.is_none()
        && source.mysql.is_none()
        && source.sqlserver.is_none()
        && source.path.as_ref().is_some_and(|p| {
            !rustgis_data::source::is_remote_name(p) && std::path::Path::new(p).extension().is_some_and(|e| e.eq_ignore_ascii_case("shp"))
        })
}

/// Layers whose perspective painter needs complete globally depth-ordered features.
/// Ordinary fills/lines and their masks stay on the complete per-band chunk path.
fn needs_tilted_snapshot(map: &Map, layer: &rustgis_map::Layer, complete_layers: &std::collections::HashSet<u32>, scale: f64) -> bool {
    complete_layers.contains(&layer.id)
        && map.draws_at(layer, scale)
        && layer.source.as_ref().and_then(|s| s.chunk_source()).is_some()
        && (stands_up(map, layer) || (layer.geometry_type() == GeometryType::Polygon && layer.extrusion.is_some()))
}

// Separate from the interaction budget: this limits retained complete-source feature storage
// across the perspective snapshot. Raster targets, derived caches and decoding scratch are extra.
const COMPLETE_SNAPSHOT_BYTES: usize = rustgis_map::source::VIEW_BYTES * 4;
/// Owned-storage target for a complete traversal; distinct from interaction and depth budgets.
const COMPLETE_CHUNK_BYTES: usize = 8 * 1024 * 1024;

#[cfg(test)]
thread_local! {
    /// The layers meshed on this test thread, in order (`mesh::collect_layer`), and whether each
    /// came back too dense to mesh.
    pub(crate) static MESHED: std::cell::RefCell<Vec<(String, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    static SNAPSHOT_TEST_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn complete_snapshot_limit() -> usize {
    #[cfg(test)]
    if let Some(limit) = SNAPSHOT_TEST_LIMIT.with(|s| s.get()) {
        return limit;
    }
    COMPLETE_SNAPSHOT_BYTES
}

/// Account owned rows and actual vector capacity across all materialized chunk sources.
/// Exceeding the budget fails the entire frame; no source is sampled or truncated.
struct SnapshotBudget {
    limit: usize,
    used: usize,
}

impl SnapshotBudget {
    fn new(limit: usize) -> Self {
        Self { limit, used: 0 }
    }

    fn append(&mut self, features: &mut Vec<rustgis_data::Feature>, mut chunk: Vec<rustgis_data::Feature>) -> rustgis_data::Result<()> {
        let bad =
            || rustgis_data::DataError::Format(format!("complete perspective snapshot exceeds its {} byte feature budget", self.limit));
        let row_size = std::mem::size_of::<rustgis_data::Feature>();
        let heap = chunk.iter().fold(0usize, |n, f| n.saturating_add(rustgis_data::source::chunk_memory::feature_bytes(f)));
        let needed = features.len().checked_add(chunk.len()).ok_or_else(bad)?;
        let old_capacity = features.capacity();
        let extra = needed.saturating_sub(old_capacity).saturating_mul(row_size);
        if self.used.saturating_add(heap).saturating_add(extra) > self.limit {
            return Err(bad());
        }
        features
            .try_reserve_exact(chunk.len())
            .map_err(|e| rustgis_data::DataError::Format(format!("complete perspective snapshot: {e}")))?;
        let extra = features.capacity().saturating_sub(old_capacity).saturating_mul(row_size);
        let used = self.used.saturating_add(heap).saturating_add(extra);
        if used > self.limit {
            return Err(bad());
        }
        self.used = used;
        features.append(&mut chunk);
        Ok(())
    }
}

/// A capable source must explicitly finish the traversal; an incomplete summary must never
/// publish an apparently successful frame, even if it already delivered some chunks.
fn visit_complete(
    source: &dyn rustgis_data::source::FeatureSource,
    visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
) -> rustgis_data::Result<rustgis_data::source::Batch> {
    visit_within(source, None, visit)
}

/// What a streamed layer's frame reads to draw its view ([`visit_within`]).
enum ViewRead {
    /// The features a request gives: those whose boxes meet its extent, or its box in the
    /// source's own system.
    Request(rustgis_data::source::Request),
    /// The features with these ids, in order, found by their boxes as drawn (#2788).
    Ids(Vec<u64>),
}

/// `e` rounded outward to f32, as an index of boxes keeps them.
fn f32_box(e: &Extent) -> [f32; 4] {
    let down = |v: f64| {
        let f = v as f32;
        if f64::from(f) > v { f.next_down() } else { f }
    };
    let up = |v: f64| {
        let f = v as f32;
        if f64::from(f) < v { f.next_up() } else { f }
    };
    [down(e.min_x), down(e.min_y), up(e.max_x), up(e.max_y)]
}

/// As [`visit_complete`], for the features a read gives, or every feature for `None`.
fn visit_within(
    source: &dyn rustgis_data::source::FeatureSource,
    read: Option<&ViewRead>,
    visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
) -> rustgis_data::Result<rustgis_data::source::Batch> {
    let result = match read {
        Some(ViewRead::Request(req)) => source.visit_request_chunks(req, COMPLETE_CHUNK_BYTES, visit)?,
        Some(ViewRead::Ids(ids)) => source.visit_ids_chunks(ids, COMPLETE_CHUNK_BYTES, visit)?,
        None => source.visit_chunks(None, COMPLETE_CHUNK_BYTES, visit)?,
    };
    if !result.complete {
        return Err(rustgis_data::DataError::Format("source traversal was incomplete".into()));
    }
    Ok(result)
}

/// Whether `e`, a Web Mercator extent, stays short of the northing Web Mercator clamps latitudes
/// past ±85.05° to: there every place further north or south is drawn too, so a box of
/// longitude/latitude around it leaves out features drawn in it.
fn within_mercator_lats(e: &Extent) -> bool {
    let edge = rustgis_geom::lonlat_to_merc(Coord::new(0.0, 90.0)).y;
    !e.is_empty() && e.max_y < edge && e.min_y > -edge
}

/// Whether `b` covers at least [`READ_ALL_OVER`] of the area of `layer`, a layer's extent (never
/// for one without area: unknown, or a single point).
fn covers_most(b: &Extent, layer: &Extent) -> bool {
    let area = |e: &Extent| if e.is_empty() { 0.0 } else { e.width() * e.height() };
    let whole = area(layer);
    let shared = Extent::new(b.min_x.max(layer.min_x), b.min_y.max(layer.min_y), b.max_x.min(layer.max_x), b.max_y.min(layer.max_y));
    whole > 0.0 && area(&shared) >= whole * READ_ALL_OVER
}

/// Whether a streamed layer, drawn upright on a flat map, draws nothing from a feature whose box
/// misses the frame's cull extent, so that it can read only the features near the view (#1065).
/// The draw loop draws a polygon, a line without stacked strokes, and a point without marks or an
/// image only when its box meets the cull extent (`marked_in`). Labels, diagrams, aggregation
/// bins, extrusions, graphics, a shore band and a selection's outline, as wide as the layer's
/// lines, reach in from beyond the view, so a layer with any of them reads every feature. The
/// layer's geometry type stands for each feature's: the sources drawn this way
/// ([`FeatureSource::streams_chunks`](rustgis_data::source::FeatureSource::streams_chunks),
/// Shapefiles) hold one kind of shape.
fn draws_in_view_only(layer: &rustgis_map::Layer, labels_drawn: bool, shore: bool) -> bool {
    // (A layer with only an obstacle weight reads its view alone: its plain markers, the ones this
    // reads by, count as obstacles where the drawing's cull has their point.)
    let plain = !(labels_drawn && layer.labels.enabled)
        && !shore
        && layer.aggregation.is_none()
        && layer.extrusion.is_none()
        && layer.diagram.is_none()
        && !layer.graphics
        && layer.selection.is_empty()
        && !numbers_rows(layer);
    plain
        && match layer.geometry_type() {
            GeometryType::Polygon => true,
            GeometryType::Polyline => !layer.has_strokes(),
            GeometryType::Point => !layer.has_strokes() && !layer.has_picture_markers() && layer.symbol_by.is_empty(),
            GeometryType::None => false,
        }
}

/// Whether an expression the layer is drawn by may read `@row_number`, a row's place among the
/// rows read with it, which a read of only the view would number otherwise: any mention, quoted
/// or not, in its definition query, display filters, classes by expression, sizes by field or
/// symbols by expression.
fn numbers_rows(layer: &rustgis_map::Layer) -> bool {
    let says = |t: &str| t.to_ascii_lowercase().contains("@row_number");
    layer.definition_query.as_deref().is_some_and(says)
        || layer.display_filters.iter().any(|f| says(&f.where_))
        || layer.renderer.expression().is_some_and(says)
        || layer.size_by.as_ref().is_some_and(|b| says(&b.field))
        || (!layer.symbol_by.is_empty() && serde_json::to_string(&layer.symbol_by).is_ok_and(|t| says(&t)))
}

/// A label waiting to be placed: the label, its priority and its key, and where else it may go
/// when its own place is taken: position, angle and curved glyphs, tried in order. Whatever
/// moves the label on its way to the screen moves each place's geometry too.
#[derive(Clone, Debug)]
struct Candidate {
    label: PlacedLabel,
    /// Its class's weight (#2803), [`PLACED_FIRST`] for a label moved by hand or fixed: placed
    /// before any lighter one, whatever its priority.
    weight: u8,
    priority: f64,
    key: rustgis_map::LabelKey,
    // Ready slots and deferred curve positions are mutually exclusive. Slot 0 is the
    // own place; alternatives keep slots 1.. even when invalid (locks name these slots).
    alternatives: Vec<LabelPlace>,
    curves: Option<label_places::Curves>,
    line: Option<LinePlaces>,
    /// Offered row hint (a streamed chunk's row), verified against the feature id before use;
    /// `usize::MAX` when no row is known.
    row: usize,
    /// Its class removes duplicates (#2847): left out within this many points of a label placed
    /// before it for another feature of its layer and class with the same text. None keeps it.
    remove_duplicates: Option<f32>,
    /// Its feature is a point: it goes over an obstacle where that point is, whichever layer
    /// holds it (#3526: an annotation on its source's point).
    marks_point: bool,
}

impl Candidate {
    /// About how many bytes `candidates` take, with what they hold beside them (their text, glyphs,
    /// places and positions to try), for a budget (`frame_cache::MAX_LABEL_BYTES`).
    fn bytes(candidates: &[Candidate]) -> usize {
        let glyphs = |g: &[LabelGlyph]| g.iter().map(|g| size_of::<LabelGlyph>() + g.text.len()).sum::<usize>();
        candidates
            .iter()
            .map(|c| {
                let line = c.line.as_ref().map_or(0, |l| l.anchors.len() * size_of::<Option<Coord>>() + Candidate::bytes(&l.fallbacks));
                size_of::<Candidate>()
                    + c.label.text.len()
                    + glyphs(&c.label.glyphs)
                    + c.alternatives.iter().map(|a| size_of::<LabelPlace>() + glyphs(&a.glyphs)).sum::<usize>()
                    + c.curves.as_ref().map_or(0, label_places::Curves::bytes)
                    + line
            })
            .sum()
    }
}

/// A point labels keep off (#3526): a feature of a layer with an obstacle weight, where its
/// marker is drawn. Whatever moves the labels on their way to the screen moves it too.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Obstacle {
    /// Its layer and feature, as a label's key names them: its own label may go over it.
    owner: (u32, u64),
    x: f32,
    y: f32,
    /// How far its marker reaches from it, in points.
    r: f32,
    /// Its layer's obstacle weight: labels of a class weighing no more keep off it.
    weight: u8,
}

/// What layers give a frame to place its labels by.
#[derive(Clone, Debug, Default)]
struct Gathered {
    candidates: Vec<Candidate>,
    obstacles: Vec<Obstacle>,
    /// A tilted view's standing-up markers, where they stand in that view already: not moved by
    /// it again, nor lifted onto its ground, as `obstacles` are.
    raised: Vec<Obstacle>,
    /// Where each layer's `obstacles` are in the view, as its bands add to them (a tilted view's
    /// bands overlap, and share what the frame may hold).
    merges: std::collections::HashMap<u32, ObstacleMerge>,
}

impl From<Vec<Candidate>> for Gathered {
    /// Labels with nothing to keep off but each other.
    fn from(candidates: Vec<Candidate>) -> Gathered {
        Gathered { candidates, ..Default::default() }
    }
}

impl Gathered {
    /// About how many bytes it takes, for a budget (`frame_cache::MAX_LABEL_BYTES`).
    fn bytes(candidates: &[Candidate], obstacles: &[Obstacle]) -> usize {
        Candidate::bytes(candidates) + size_of_val(obstacles)
    }
}

/// Alternatives from one line stretch; band siblings retain one top-level candidate slot.
#[derive(Clone, Debug, Default)]
struct LinePlaces {
    anchors: Vec<Option<Coord>>,
    deduplicate: bool,
    // Other camera bands for the same key, each retaining its own placement slots.
    fallbacks: Vec<Candidate>,
}

/// Geometry of a possible text placement; style and the stationary icon belong to the candidate.
#[derive(Clone, Debug, PartialEq)]
struct LabelPlace {
    x: f32,
    y: f32,
    angle: Option<f32>,
    glyphs: Vec<LabelGlyph>,
}

/// Point places only: these labels stay upright and never carry an angle or curved glyphs.
impl From<(f32, f32)> for LabelPlace {
    fn from((x, y): (f32, f32)) -> Self {
        Self { x, y, angle: None, glyphs: Vec::new() }
    }
}

impl LabelPlace {
    #[cfg(test)]
    fn of(l: &PlacedLabel) -> Self {
        Self { x: l.x, y: l.y, angle: l.angle, glyphs: l.glyphs.clone() }
    }

    /// Move glyph ownership out; the label has no glyphs until a place is swapped back in.
    fn take(l: &mut PlacedLabel) -> Self {
        Self { x: l.x, y: l.y, angle: l.angle, glyphs: std::mem::take(&mut l.glyphs) }
    }

    fn swap(&mut self, l: &mut PlacedLabel) {
        std::mem::swap(&mut self.x, &mut l.x);
        std::mem::swap(&mut self.y, &mut l.y);
        std::mem::swap(&mut self.angle, &mut l.angle);
        std::mem::swap(&mut self.glyphs, &mut l.glyphs);
    }

    /// Transform this place using the candidate's font metrics, without moving its icon.
    fn transform(&mut self, l: &mut PlacedLabel, at: &impl Fn(f32, f32) -> Option<(f32, f32)>) -> bool {
        let Some((x, y)) = at(self.x, self.y) else { return false };
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        // A character left in the source view would be drawn at a stale offset. Reject the
        // whole place, including a missing baseline direction, before mutating the template.
        if self
            .glyphs
            .iter()
            .any(|g| at(self.x + g.dx, self.y + g.dy).is_none() || turned_angle(self.x + g.dx, self.y + g.dy, g.angle, at).is_none())
        {
            return false;
        }
        let icon = l.icon.take();
        self.swap(l);
        turn_with(l, at);
        (l.x, l.y) = (x, y);
        self.swap(l);
        l.icon = icon;
        true
    }
}

/// A label with no alternatives.
impl From<(PlacedLabel, f64, rustgis_map::LabelKey)> for Candidate {
    fn from((label, priority, key): (PlacedLabel, f64, rustgis_map::LabelKey)) -> Candidate {
        let weight = rustgis_map::symbology::DEFAULT_LABEL_WEIGHT;
        Candidate {
            label,
            weight,
            priority,
            key,
            alternatives: Vec::new(),
            curves: None,
            line: None,
            row: usize::MAX,
            remove_duplicates: None,
            marks_point: false,
        }
    }
}

/// The weight of a label moved by hand or fixed (a graphic's text): above any class's, so the
/// others keep off it.
const PLACED_FIRST: u8 = u8::MAX;

/// A fixed label (a graphic's text) as a tilted view places it: before every other.
fn fixed_candidate(label: PlacedLabel) -> Candidate {
    Candidate { weight: PLACED_FIRST, ..(label, f64::MAX, (u32::MAX, u64::MAX, 0, 0)).into() }
}

/// A tile style's label, placed after every layer's own: the lightest weight, and a priority
/// below any layer's.
fn tile_candidate(label: PlacedLabel, priority: f64, i: usize) -> Candidate {
    Candidate { weight: 0, ..(label, priority - 1e13, (u32::MAX, i as u64, 0, 0)).into() }
}

/// The order labels are placed in: the heavier first, then the higher priority; a priority of no
/// number last, not first (`total_cmp` puts NaN above everything).
fn placed_first(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    let rank = |p: f64| if p.is_nan() { f64::NEG_INFINITY } else { p };
    b.weight.cmp(&a.weight).then_with(|| rank(b.priority).total_cmp(&rank(a.priority)))
}

/// Keep exactly the candidates the upstream placement limit can consider, with stable ties.
fn compact_label_candidates(candidates: &mut Vec<Candidate>) {
    if candidates.len() > 40_000 {
        candidates.sort_by(placed_first);
        candidates.truncate(20_000);
    }
}

/// Where a frame's labels go.
enum Labels<'a> {
    /// Placed in the frame.
    Own,
    /// Placed in the turned view the north-up frame stands in for ([`render_turned`]).
    Turned(&'a View),
    /// Handed back unplaced, at their places in a tilted view ([`render_tilted`]), whose
    /// bands share one read of the streamed layers.
    Tilted(&'a View, &'a mut Gathered),
    /// Placed in the frame, a band of a tilted view's drape ([`render_tilt_drape`]), which
    /// shares the view's read of the streamed layers.
    Shared,
}

/// Labels farther than this (as a fraction of the centre's scale) are left out of a tilted view.
const LABEL_MIN_DEPTH_SCALE: f64 = 0.3;

/// A tilted view, on the CPU: the ground it shows is drawn flat in bands
/// ([`Camera::tilt_bands`]), sharp near and coarser toward the horizon (so far tiles come at
/// lower zoom), then each screen pixel takes its colour from the band under it, fading into fog
/// and the sky past the view's reach. Labels are placed in the tilted view, upright.
fn render_tilted(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    sources_ready: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<Rendered> {
    *failed_source = None;
    let bands_of = view.camera.tilt_bands(view.width, view.height);
    let data_pending = !sources_ready && sync_tilted(map, view, &bands_of, full_res_rasters, env);
    // Labels are placed in the tilted view: a lock on a flat view's labels doesn't apply.
    let mut gathered = Gathered::default();
    let (w, h) = view.pixel_size();
    let mut pm = Canvas::new(w, h)?;
    let lock = map.label_lock.take();
    let mut warp = Warp::new(view, map);
    // On terrain the bands are kept, to lay over the ground's relief once all are drawn: every
    // triangle of every band is then ordered far to near together. That holds all the bands at
    // once (at most eight, `Camera::tilt_bands`, each capped at `MAX_BAND_PX` a side) where the flat warp holds
    // one at a time: the cost of hiding what slopes stand in front of.
    let ground = terrain::Ground::of(map, &view.camera);
    // The bands' Shaded Relief draws this ground's water (see `relief_water`).
    let _water = BandWater::set(ground.as_ref().and_then(|g| g.water().cloned()));
    // And the sun's glint on it, which each band adds over the water's fill.
    let _glint = TiltGlint::set(ground.as_ref().and_then(|g| terrain::Glint::of(map, view, g)));
    let mut kept: Vec<(View, (f64, f64), Pixmap)> = Vec::new();
    let last = bands_of.len().saturating_sub(1);
    let (mut attribution, mut tiles_pending, mut tile_errors) = (Vec::<String>::new(), false, Vec::<String>::new());
    let (mut partial, mut pending_in_place) = (Vec::<(u32, String)>::new(), Vec::<u32>::new());
    let mut absences = tile_errors::Bands::default();
    for (i, b) in bands_of.into_iter().enumerate() {
        // A stopped frame (see `cancel`) draws no further band, nor its drape or warp.
        if cancel::requested() {
            map.label_lock = lock;
            return None;
        }
        let v = band_view(view, &b);
        let Some(RenderOutput::Cpu(r)) =
            render_frame(map, &v, full_res_rasters, Backend::Cpu, Labels::Tilted(view, &mut gathered), false, failed_source, env)
        else {
            let scale = map.ground_res_at(&v.camera) / rustgis_geom::PIXEL_M;
            let complete = sources_ready
                || map.layers.iter().filter(|l| map.draws_at(l, scale)).any(|l| {
                    l.source.as_ref().and_then(|s| s.chunk_source()).is_some()
                        || l.mask
                            .as_deref()
                            .and_then(|name| {
                                map.layers.iter().find(|m| m.name.eq_ignore_ascii_case(name) && m.geometry_type() == GeometryType::Polygon)
                            })
                            .and_then(|m| m.source.as_ref())
                            .and_then(|s| s.chunk_source())
                            .is_some()
                });
            if failed_source.is_some() || complete {
                map.label_lock = lock;
                return None;
            }
            // Preserve the upstream best-effort band path for ordinary providers.
            absences.unknown();
            continue;
        };
        for a in r.attribution {
            if !attribution.contains(&a) {
                attribution.push(a);
            }
        }
        absences.band(&r.absent);
        for e in r.tile_errors.into_iter().filter(|e| !r.absent.contains(e)) {
            if !tile_errors.contains(&e) {
                tile_errors.push(e);
            }
        }
        for (id, why) in r.partial {
            if !partial.iter().any(|(had, _)| *had == id) {
                partial.push((id, why));
            }
        }
        for id in r.pending_in_place {
            if !pending_in_place.contains(&id) {
                pending_in_place.push(id);
            }
        }
        tiles_pending |= r.tiles_pending;
        if ground.is_some() {
            // The nearest band reaches the bottom of the view, the farthest the sky.
            let depth = (if i == 0 { 0.0 } else { b.depth.0 }, if i == last { f64::INFINITY } else { b.depth.1 });
            kept.push((v, depth, r.pixmap));
        } else {
            // Into the view at once, nearest band first, so only one band is held at a time.
            warp.band(pm.pixels(), &v, &r.pixmap, view.camera.depth_y(b.depth.1, view.height), view.camera.depth_y(b.depth.0, view.height));
        }
    }
    map.label_lock = lock;
    // A frame stopped during its last band goes no further (see `cancel`).
    if cancel::requested() {
        return None;
    }
    match &ground {
        Some(g) => {
            // Cut short by Cancel, the frame isn't handed on: half its ground would be missing.
            if !drape_terrain(pm.pixels(), view, map, &kept, g, env) {
                return None;
            }
            tiles_pending |= g.pending();
        }
        None => warp.finish(pm.pixels()),
    }
    drop(kept);
    extrusions_tilted(map, view, pm.pixels(), env)?;
    let markers = upright_markers_with(map, view, 0.0, env);
    markers_tilted(map, &markers, view, &mut pm);
    gathered.raised = upright_obstacles(map, view, &markers, gathered.obstacles.len());
    let placed = place_tilted_labels(map, view, gathered, ground.as_ref());
    for l in &placed.labels {
        if let Some(icon) = &l.icon {
            draw_icon(&mut pm, icon, view.pixels_per_point as f32);
        }
    }
    let label_layers = LabelLayers::of(&placed, full_res_rasters);
    let unplaced = if map.label_display.show_unplaced { placed.unplaced } else { Vec::new() };
    let absent = absences.finish();
    tile_errors.extend(absent.iter().cloned());
    Some(Rendered {
        pixmap: pm.into_pixmap(),
        labels: placed.labels,
        unplaced,
        attribution,
        tiles_pending,
        data_pending,
        tile_errors,
        absent,
        partial,
        pending_in_place,
        recorded: None,
        label_layers,
    })
}

/// Lays a tilted view's bands, drawn flat, over the ground's relief: each band as a grid of
/// triangles raised to the ground's height and mapped from its picture, every band keeping to
/// its own stretch of ground, all drawn far to near so nearer slopes hide what lies behind
/// them; fog with distance, and the sky behind. (Without terrain, [`Warp`] does it per pixel.)
/// Cancel is looked at before each band's grid of heights is read (up to 641 × 641 points,
/// `terrain::settled_grid`) and while the triangles are drawn, the long part; ordering them
/// doesn't. False when an export cancelled meanwhile, or a settled frame gone out of date
/// (`cancel`), stopped it, the picture left half drawn.
///
/// A block diagram (#1914, [`terrain::Ground::block`]) keeps only the ground inside its box,
/// triangles across its edge cut there (`block::clip`), and stands the walls facing the eye over
/// it.
fn drape_terrain(
    pm: &mut Pixmap,
    view: &View,
    map: &Map,
    bands: &[(View, (f64, f64), Pixmap)],
    ground: &terrain::Ground,
    env: &Env,
) -> bool {
    let (sky, fog) = tilt_sky(map);
    let cam = view.camera;
    let (w, h) = (view.width, view.height);
    let k = f64::from(pm.width()) / w.max(1e-9);
    let far = rustgis_map::camera::FAR;
    // The sky shading into the fog at the reach's row; fog below it, where no slope stands.
    let sky_y = (cam.sky_y(h).unwrap_or(0.0).max(1.0) * k) as f32;
    let c = |c: Rgba| tiny_skia::Color::from_rgba8(c.r(), c.g(), c.b(), 255);
    match tiny_skia::LinearGradient::new(
        Point::from_xy(0.0, 0.0),
        Point::from_xy(0.0, sky_y),
        vec![GradientStop::new(0.0, c(sky)), GradientStop::new(1.0, c(fog))],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        Some(shader) => {
            if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, pm.width() as f32, pm.height() as f32) {
                pm.fill_rect(r, &Paint { shader, ..Paint::default() }, Transform::identity(), None);
            }
        }
        None => pm.fill(c(fog)),
    }
    // Every band's triangles: (depth, band, cell * 2 + which half), with each band's grid of
    // vertices (screen point, picture point, depth) and its cells across. Indices, not corners: the
    // settled mesh is fine (`terrain::settled_grid`), and corners copied into each triangle took
    // 112 bytes a triangle against 16 (13 MB against 8 with the grids, for a 1600 × 1100 export
    // at 160 cells).
    type Vertex = ((f64, f64), (f64, f64), f64);
    let (pw, ph) = (f64::from(pm.width()), f64::from(pm.height()));
    let mut grids: Vec<(usize, Vec<Option<Vertex>>, Vec<Option<u16>>)> = Vec::with_capacity(bands.len());
    let mut tris: Vec<(f64, u32, u32)> = Vec::new();
    // A block diagram (#1914): each vertex's sides of the box it lies beyond, and the stretches of
    // the box's edge the ground cut to it ends at, for the walls.
    let block = ground.block(map);
    // Ground in it with no height is taken as 0 (see `approximations`).
    if let Some(said) = block.as_ref().and_then(terrain::Block::without_height_notice) {
        approximations::ground_without_height(said);
    }
    for (bi, (v, (d0, d1), pic)) in bands.iter().enumerate() {
        if rustgis_data::progress::check().is_err() || cancel::requested() {
            return false;
        }
        let kb = f64::from(pic.width()) / v.width.max(1e-9);
        let (nx, ny) = band_cells(v, (pic.width(), pic.height()), ground);
        // Each vertex, and with a block, the sides of its box the vertex lies beyond, from the
        // same map point.
        let points = (nx + 1) * (ny + 1);
        let mut grid: Vec<Option<Vertex>> = Vec::with_capacity(points);
        let mut codes: Vec<Option<u16>> = Vec::with_capacity(if block.is_some() { points } else { 0 });
        for (i, j) in (0..=ny).flat_map(|j| (0..=nx).map(move |i| (i, j))) {
            let (lx, ly) = (v.width * i as f64 / nx as f64, v.height * j as f64 / ny as f64);
            let m = v.camera.to_map(lx, ly, v.width, v.height);
            if let Some(b) = &block {
                codes.push(Some(block::outcode(b, m)));
            }
            grid.push(cam.depth_scale(m, h).and_then(|scale| {
                let (u, gv) = cam.ground_px(m);
                let (sx, sy) = cam.project_raised(u, gv, ground.up_px(m, &cam), w, h)?;
                (sx.is_finite() && sy.is_finite()).then_some(((sx * k, sy * k), (lx * kb, ly * kb), 1.0 / scale))
            }));
        }
        // Its own stretch of ground, a little over at the seams.
        let margin = ((d1.min(far) - d0) * 0.02).max(0.0);
        for (cell, (i, j)) in (0..ny).flat_map(|j| (0..nx).map(move |i| (i, j))).enumerate() {
            let Some(halves) = triangles(&grid, nx, i, j) else { continue };
            let codes = triangles(&codes, nx, i, j);
            for (half, [p, q, r]) in halves.into_iter().enumerate() {
                let depth = (p.2 + q.2 + r.2) / 3.0;
                if depth < d0 - margin || depth > d1 + margin || p.2.min(q.2).min(r.2) > far {
                    continue;
                }
                // Wholly beyond one side of the block's box (or a tangent of its circle): not drawn.
                let code = codes.and_then(|c| c.get(half).copied()).unwrap_or([0; 3]);
                if code[0] & code[1] & code[2] & !block::ROUND_OFF != 0 {
                    continue;
                }
                // Wholly off one side of the picture: nothing to draw. Across the block's edge it
                // is still cut, for the wall under it, which can reach into the picture.
                let xs = [p.0.0, q.0.0, r.0.0];
                let ys = [p.0.1, q.0.1, r.0.1];
                let off =
                    xs.iter().all(|x| *x < 0.0) || xs.iter().all(|x| *x > pw) || ys.iter().all(|y| *y < 0.0) || ys.iter().all(|y| *y > ph);
                // A triangle wholly inside the block's box with an edge on one of its sides still gives
                // that side's wall its stretch (see below), so it is kept off the picture too.
                if off && code == [0; 3] {
                    let m = [p, q, r].map(|c| v.camera.to_map(c.1.0 / kb, c.1.1 / kb, v.width, v.height));
                    if !block.as_ref().is_some_and(|b| block::on_side(m, b)) {
                        continue;
                    }
                }
                tris.push((depth, bi as u32, (cell * 2 + half) as u32));
            }
        }
        grids.push((nx, grid, codes));
    }
    tris.sort_by(|a, b| b.0.total_cmp(&a.0));
    let fog_paint = |t: f64| paint(fog, t as f32);
    let fog_at = |depth: f64| fog_share(depth, far);
    // Triangle `at` of band `bi`, `depth` away: its picture's place on screen ([`affine`]) and
    // what of it to fill, all of it or, across the block's outline, the parts inside it (a box's
    // or a circle's one convex part fanned into triangles from its first corner), the stretches
    // of the outline under it kept in `edges` for the walls.
    let prepare = |bi: u32, at: u32, depth: f64, edges: &mut Vec<block::Edge>| -> Option<(Transform, DrapeParts)> {
        let (Some((v, _, pic)), Some((nx, grid, codes))) = (bands.get(bi as usize), grids.get(bi as usize)) else { return None };
        let (nx, cell, half) = (*nx, at as usize / 2, at as usize % 2);
        let [p, q, r] = triangles(grid, nx, cell % nx, cell / nx).and_then(|t| t.get(half).copied())?;
        let (dst, src) = ([p.0, q.0, r.0], [p.1, q.1, r.1]);
        let t = affine(src, dst)?;
        let (Some(b), Some(c)) = (&block, triangles(codes, nx, cell % nx, cell / nx).and_then(|c| c.get(half).copied())) else {
            return Some((t, DrapeParts::Whole(dst)));
        };
        let kb = f64::from(pic.width()) / v.width.max(1e-9);
        let m = src.map(|(x, y)| v.camera.to_map(x / kb, y / kb, v.width, v.height));
        // Wholly inside the box it is drawn whole; but a corner on the box's edge still gives its
        // wall a stretch, as the triangles across that edge clip to nothing.
        if c == [0; 3] && !block::on_side(m, b) {
            return Some((t, DrapeParts::Whole(dst)));
        }
        let mut parts = Vec::new();
        for poly in block::pieces(m, b) {
            let screen: Vec<(f64, f64)> = poly
                .iter()
                .map(|(w, _, _)| (w[0] * dst[0].0 + w[1] * dst[1].0 + w[2] * dst[2].0, w[0] * dst[0].1 + w[1] * dst[1].1 + w[2] * dst[2].1))
                .collect();
            block::edges(b, &poly, &screen, depth, edges);
            parts.push(screen);
        }
        Some(match () {
            // A polygon block's parts can be concave: each is filled as it is.
            _ if b.outline.is_some() => (t, DrapeParts::Parts(parts)),
            _ if c == [0; 3] => (t, DrapeParts::Whole(dst)),
            _ => {
                let fan = |s: &Vec<(f64, f64)>| {
                    (2..s.len()).filter_map(|i| Some(vec![*s.first()?, *s.get(i - 1)?, *s.get(i)?])).collect::<Vec<_>>()
                };
                (t, DrapeParts::Parts(parts.iter().flat_map(fan).collect()))
            }
        })
    };
    // A part of band `bi`'s picture placed by `t`, under fog `f`: a triangle with each edge moved
    // a hair outward along its normal, so neighbours overlap and leave no seam.
    let fill = |pm: &mut Pixmap, bi: u32, t: Transform, f: f64, piece: &[(f64, f64)]| {
        let Some((_, _, pic)) = bands.get(bi as usize) else { return };
        let path = match piece {
            [a, b, c] => grown_triangle([*a, *b, *c]),
            _ => {
                let mut pb = PathBuilder::new();
                for (i, p) in piece.iter().enumerate() {
                    if i == 0 { pb.move_to(p.0 as f32, p.1 as f32) } else { pb.line_to(p.0 as f32, p.1 as f32) }
                }
                pb.close();
                pb.finish()
            }
        };
        let Some(path) = path else { return };
        let shader = tiny_skia::Pattern::new(pic.as_ref(), SpreadMode::Pad, tiny_skia::FilterQuality::Bilinear, 1.0, t);
        pm.fill_path(&path, &Paint { shader, anti_alias: true, ..Paint::default() }, FillRule::Winding, Transform::identity(), None);
        if f > 0.004 {
            pm.fill_path(&path, &fog_paint(f), FillRule::Winding, Transform::identity(), None);
        }
    };
    // Walls once the base is settled: over elevation tiles still on their way it would move with
    // each tile (the frame is drawn again when they arrive, `Ground::pending`).
    let walls = block.as_ref().filter(|b| b.walls_stand(ground));
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    // The water the walls cut through (#2317).
    let water = walls.map(|b| block::water_runs(map, b, ground, cam.res, scale, env)).unwrap_or_default();
    let mut edges = Vec::new();
    // A polygon block's walls stand among the ground (`block::draw_walls`): the stretches of its
    // outline are read first, and the triangles they came from kept cut for drawing.
    let polygon = walls.is_some_and(|b| b.outline.is_some());
    let mut cut: std::collections::HashMap<usize, (Transform, DrapeParts)> = std::collections::HashMap::new();
    if polygon {
        for (i, &(depth, bi, at)) in tris.iter().enumerate() {
            if i % 4096 == 0 && (rustgis_data::progress::check().is_err() || cancel::requested()) {
                return false;
            }
            // Only those with parts: one wholly off the outline gives none and is cheap to read again.
            if let Some(parts) = prepare(bi, at, depth, &mut edges)
                && matches!(&parts.1, DrapeParts::Parts(ps) if !ps.is_empty())
            {
                cut.insert(i, parts);
            }
        }
    }
    // Draws the triangles still to draw at least `key` away, far to near, and says whether to go
    // on. Called before each run of a polygon block's walls, it looks at Cancel each time.
    let (mut next, mut stopped) = (0, false);
    let mut draw_to = |pm: &mut Pixmap, key: f64, edges: &mut Vec<block::Edge>| -> bool {
        if !stopped && (rustgis_data::progress::check().is_err() || cancel::requested()) {
            stopped = true;
        }
        while let Some(&(depth, bi, at)) = tris.get(next).filter(|t| t.0 >= key && !stopped) {
            // An export cancelled meanwhile (see `rustgis_data::progress`) stops here: it writes
            // nothing. So does a settled frame on screen gone out of date (see `cancel`).
            if next % 4096 == 0 && (rustgis_data::progress::check().is_err() || cancel::requested()) {
                stopped = true;
                return false;
            }
            next += 1;
            let Some((t, parts)) = cut.remove(&(next - 1)).or_else(|| prepare(bi, at, depth, edges)) else { continue };
            // Fog from halfway to the reach.
            let f = fog_at(depth);
            match &parts {
                DrapeParts::Whole(d) => fill(pm, bi, t, f, d),
                DrapeParts::Parts(ps) => ps.iter().for_each(|p| fill(pm, bi, t, f, p)),
            }
        }
        !stopped
    };
    match walls {
        Some(b) if polygon => {
            let mut scratch = Vec::new();
            block::draw_walls(
                pm,
                view,
                ground,
                b,
                &edges,
                &block::runs(map, b, scale, env),
                &block::band_runs(map, b, ground, scale, env),
                &water,
                fog,
                far,
                |pm, key| {
                    let go_on = draw_to(pm, key, &mut scratch);
                    scratch.clear();
                    go_on
                },
            );
            draw_to(pm, f64::NEG_INFINITY, &mut scratch);
        }
        _ => {
            draw_to(pm, f64::NEG_INFINITY, &mut edges);
            // A cancelled frame is thrown away: its walls aren't drawn.
            if let Some(b) = walls.filter(|_| !stopped) {
                block::draw_walls(
                    pm,
                    view,
                    ground,
                    b,
                    &edges,
                    &block::runs(map, b, scale, env),
                    &block::band_runs(map, b, ground, scale, env),
                    &water,
                    fog,
                    far,
                    |_, _| true,
                );
            }
        }
    }
    !stopped
}

/// What of a draped triangle to fill ([`drape_terrain`]): all of it, or its parts inside a block's
/// outline.
enum DrapeParts {
    Whole([(f64, f64); 3]),
    Parts(Vec<Vec<(f64, f64)>>),
}

/// How much of the fog covers what lies `depth` away in a tilted view whose reach is `far`:
/// none up to halfway, all of it at the reach, eased.
fn fog_share(depth: f64, far: f64) -> f64 {
    let f = ((depth - far * 0.5) / (far * 0.5)).clamp(0.0, 1.0);
    f * f * (3.0 - 2.0 * f)
}

/// Cells across and down the mesh laying the band `v` over `ground`, its picture `picture`
/// (width, height) pixels: as fine as the picture, the same size both ways, up to the ground's
/// own cells along each side of the band (#1882, #2037; `terrain::settled_grid`).
fn band_cells(v: &View, picture: (u32, u32), ground: &terrain::Ground) -> (usize, usize) {
    let corners = [(0.0, 0.0), (v.width, 0.0), (0.0, v.height), (v.width, v.height)].map(|(x, y)| v.camera.to_map(x, y, v.width, v.height));
    let along = ground.cells_along(&corners);
    terrain::settled_grid(picture, (along.map(|a| a.0), along.map(|a| a.1)))
}

/// The two triangles of the cell (`i`, `j`) of a band's grid of `nx` cells across, [a, b, d] and
/// [a, d, c] of its corners a b / c d; none when a corner couldn't be placed.
fn triangles<V: Copy>(grid: &[Option<V>], nx: usize, i: usize, j: usize) -> Option<[[V; 3]; 2]> {
    let at = |i: usize, j: usize| grid.get(j * (nx + 1) + i).copied().flatten();
    let (a, b, c, d) = (at(i, j)?, at(i + 1, j)?, at(i, j + 1)?, at(i + 1, j + 1)?);
    Some([[a, b, d], [a, d, c]])
}

/// How far [`grown_triangle`] moves each edge of a draped triangle outward (physical pixels):
/// two neighbours then overlap, and their anti-aliased edges leave no seam for the sky to show
/// through (#1881).
const DRAPE_GROWTH: f64 = 0.6;
/// The most [`grown_triangle`] moves an edge, as a share of the triangle's height over it. A
/// slope seen edge on is a triangle a fraction of a pixel high, and its picture is stretched
/// across it: moved out the full [`DRAPE_GROWTH`], its margin showed the picture from far
/// beyond the triangle, a dotted line along the ridge.
const DRAPE_GROWTH_SHARE: f64 = 0.5;
/// The farthest away from a corner [`grown_triangle`] puts it (physical pixels); a corner whose
/// moved edges meet farther gets a bevel. A sliver's sharp corner reaching farther stood out of a
/// ridge against the sky.
const DRAPE_CORNER_REACH: f64 = 1.0;

/// The outline of the triangle `t` (either winding) with each edge moved outward along its own
/// normal, the corners where the moved edges meet. An edge moves [`DRAPE_GROWTH`], or
/// [`DRAPE_GROWTH_SHARE`] of the triangle's height over it if that's less: an edge with the
/// triangle at least 1.2 px high over it overlaps its neighbour by the full [`DRAPE_GROWTH`],
/// whether the triangle is long and thin or not (unless a bevel at its ends holds it down, see
/// below), and one under a lower triangle by less. Two moves over a shared edge that sum to under
/// 1 px can leave a faint seam, as when a neighbour is under 0.8 px high over it or both are under
/// 1 px high. Moving the corners away from the centroid instead barely moved a long thin
/// triangle's long edges, the ones perspective makes of far cells. Where the moved edges would
/// meet farther than
/// [`DRAPE_CORNER_REACH`] from the corner (sharper than about 74° between edges moved in full,
/// or nearly straight between edges moved unequally), both stop across from it by the smaller
/// of their two moves, joined by a bevel: no point of the outline lies farther out from an edge
/// than that edge's own move. So a bevel holds its edge down to the smaller move at that corner,
/// along the whole edge when both its ends bevel (a tall edge beside a low one can then grow only
/// the low one's move along its length). `None` for a triangle with no area.
fn grown_triangle(t: [(f64, f64); 3]) -> Option<tiny_skia::Path> {
    // Twice the signed area: positive when the corners turn from +x towards +y.
    let area2 = (t[1].0 - t[0].0) * (t[2].1 - t[0].1) - (t[2].0 - t[0].0) * (t[1].1 - t[0].1);
    if area2.abs() < 1e-12 || !area2.is_finite() {
        return None;
    }
    let sign = area2.signum();
    // The edge from corner i to the next: its outward normal (its direction turned a quarter
    // away from the triangle, which lies on the side `sign` says) and how far it moves. With
    // some area, no edge has zero length.
    let edge = |i: usize| {
        let (a, b) = (t[i], t[(i + 1) % 3]);
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let l = ex.hypot(ey);
        ((sign * ey / l, -sign * ex / l), DRAPE_GROWTH.min(DRAPE_GROWTH_SHARE * area2.abs() / l))
    };
    let edges = [edge(0), edge(1), edge(2)];
    // Each corner's place, or the two ends of its bevel.
    let corner = |i: usize| -> [Option<(f64, f64)>; 2] {
        let v = t[i];
        let ((n1, d1), (n2, d2)) = (edges[(i + 2) % 3], edges[i]);
        // The moved edges meet at v + x, where x · n1 = d1 and x · n2 = d2.
        let det = n1.0 * n2.1 - n1.1 * n2.0;
        let x = ((d1 * n2.1 - d2 * n1.1) / det, (n1.0 * d2 - n2.0 * d1) / det);
        if det.abs() > 1e-9 && x.0.hypot(x.1) <= DRAPE_CORNER_REACH {
            return [Some((v.0 + x.0, v.1 + x.1)), None];
        }
        let d = d1.min(d2);
        [Some((v.0 + d * n1.0, v.1 + d * n1.1)), Some((v.0 + d * n2.0, v.1 + d * n2.1))]
    };
    let mut pb = PathBuilder::new();
    for (k, (x, y)) in [corner(0), corner(1), corner(2)].into_iter().flatten().flatten().enumerate() {
        if k == 0 { pb.move_to(x as f32, y as f32) } else { pb.line_to(x as f32, y as f32) }
    }
    pb.close();
    pb.finish()
}

/// The affine map taking the triangle `src` onto `dst` (physical pixels); `None` for a
/// triangle with no area.
fn affine(src: [(f64, f64); 3], dst: [(f64, f64); 3]) -> Option<Transform> {
    let (s1, s2) = ((src[1].0 - src[0].0, src[1].1 - src[0].1), (src[2].0 - src[0].0, src[2].1 - src[0].1));
    let (d1, d2) = ((dst[1].0 - dst[0].0, dst[1].1 - dst[0].1), (dst[2].0 - dst[0].0, dst[2].1 - dst[0].1));
    let det = s1.0 * s2.1 - s2.0 * s1.1;
    if det.abs() < 1e-12 || !det.is_finite() {
        return None;
    }
    let a = (d1.0 * s2.1 - d2.0 * s1.1) / det;
    let b = (d2.0 * s1.0 - d1.0 * s2.0) / det;
    let c = (d1.1 * s2.1 - d2.1 * s1.1) / det;
    let d = (d2.1 * s1.0 - d1.1 * s2.0) / det;
    let tx = dst[0].0 - a * src[0].0 - b * src[0].1;
    let ty = dst[0].1 - c * src[0].0 - d * src[0].1;
    [a, b, c, d, tx, ty]
        .iter()
        .all(|v| v.is_finite())
        .then(|| Transform::from_row(a as f32, c as f32, b as f32, d as f32, tx as f32, ty as f32))
}

/// Lifts a tilted view's labels onto the ground's relief: each to the height of the ground
/// under it.
fn lift_labels(view: &View, ground: &terrain::Ground, candidates: &mut [Candidate]) {
    let cam = view.camera;
    let (w, h) = (view.width, view.height);
    let offset = |x: f32, y: f32| {
        let m = cam.try_to_map(f64::from(x), f64::from(y), w, h)?;
        let (u, v) = cam.ground_px(m);
        let (sx, sy) = cam.project_raised(u, v, ground.up_px(m, &cam), w, h)?;
        let (dx, dy) = (sx as f32 - x, sy as f32 - y);
        (dx.is_finite() && dy.is_finite()).then_some((dx, dy))
    };
    for c in candidates.iter_mut() {
        if let Some([ax, ay]) = c.label.collide.callout_anchor {
            let (fx, fy) = (c.label.x + ax, c.label.y + ay);
            if let (Some((fdx, fdy)), Some((dx, dy))) = (offset(fx, fy), offset(c.label.x, c.label.y)) {
                c.label.collide.callout_anchor = Some([ax + fdx - dx, ay + fdy - dy]);
            }
        }
        if let Some((dx, dy)) = offset(c.label.x, c.label.y) {
            c.label.x += dx;
            c.label.y += dy;
            if let Some(icon) = &mut c.label.icon {
                icon.x += dx;
                icon.y += dy;
            }
        }
        for place in &mut c.alternatives {
            if let Some((dx, dy)) = offset(place.x, place.y) {
                place.x += dx;
                place.y += dy;
            }
        }
        if let Some(curves) = &mut c.curves {
            curves.shift_each(&offset);
        }
    }
}

/// Obstacles raised onto the terrain, as [`lift_labels`] raises the labels.
fn lift_obstacles(view: &View, ground: &terrain::Ground, obstacles: &mut [Obstacle]) {
    let cam = view.camera;
    let (w, h) = (view.width, view.height);
    for o in obstacles {
        let Some(m) = cam.try_to_map(f64::from(o.x), f64::from(o.y), w, h) else { continue };
        let (u, v) = cam.ground_px(m);
        if let Some((x, y)) = cam.project_raised(u, v, ground.up_px(m, &cam), w, h)
            && x.is_finite()
            && y.is_finite()
        {
            (o.x, o.y) = (x as f32, y as f32);
        }
    }
}

/// A turned or tilted view as a GPU scene, drawn by the vertex shader's full perspective: a
/// turned view's north-up frame, or a tilted view's bands, each clipped to its own ground (as
/// [`render_tilted`] warps them), with point markers upright over them and labels placed in
/// the view. `None` when the view needs pictures drawn on the CPU (tiles, rasters, layers drawn
/// as pictures, icons or extrusions), or the scene isn't plain: the caller draws it on the CPU.
fn gpu_turned(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    sources_ready: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<gpu_scene::GpuScene> {
    use gpu_scene::{CmdClip, DrawCmd, GpuScene, SceneTilt};
    if !gpu_may_turn(map, view) {
        return None;
    }
    let pictures = |cmds: &[DrawCmd]| cmds.iter().any(|c| matches!(c, DrawCmd::Image { .. }));
    let (sky, fog) = tilt_sky(map);
    let tilt = Some(SceneTilt { camera: view.camera, sky: mesh::premul(sky), fog: mesh::premul(fog) });
    if view.camera.pitch == 0.0 {
        let (bw, bh) = view.camera.rotated_size(view.width, view.height);
        let north = View { width: bw.ceil() + 2.0, height: bh.ceil() + 2.0, camera: Camera { bearing: 0.0, ..view.camera }, ..*view };
        let Some(RenderOutput::Gpu(scene)) =
            render_frame(map, &north, full_res_rasters, Backend::Gpu, Labels::Turned(view), false, failed_source, env)
        else {
            return None;
        };
        if pictures(&scene.cmds) || scene.labels.iter().any(|l| l.icon.is_some()) {
            return None;
        }
        return Some(GpuScene { tilt, ..scene });
    }
    let bands = view.camera.tilt_bands(view.width, view.height);
    let data_pending = !sources_ready && sync_tilted(map, view, &bands, full_res_rasters, env);
    let lock = map.label_lock.take();
    let mut gathered = Gathered::default();
    let (mut cmds, mut clips) = (Vec::new(), Vec::new());
    let (mut attribution, mut tiles_pending, mut tile_errors, mut clear) = (Vec::<String>::new(), false, Vec::<String>::new(), [0.0; 4]);
    let (mut partial, mut pending_in_place) = (Vec::<(u32, String)>::new(), Vec::<u32>::new());
    // No band says a layer has no tile in view: a map with tile layers isn't drawn here
    // (`gpu_may_turn`).
    let absent = Vec::new();
    let mut plain = true;
    let last = bands.len().saturating_sub(1);
    // Each band's frame cuts its layers into tiles of its own ground, the bands sharing the
    // scene's budget (`GpuBand`).
    let _held = GpuBandHeld::hold();
    // The bands are one scene: what each takes of the kept meshes stays kept while the later
    // ones keep theirs (`layer_meshes`).
    let _mesh_scene = layer_meshes::Scene::begin();
    let mut meshed = 0usize;
    // Not finite (a degenerate view), no feature is left out for its ground.
    let margin = Some(BAND_EDGE_MARGIN * view.width.max(view.height) * view.camera.res).filter(|m| m.is_finite()).unwrap_or(f64::MAX);
    for (i, b) in bands.iter().enumerate() {
        // A stopped frame (see `cancel`) draws no further band, nor falls back to the CPU.
        if cancel::requested() {
            map.label_lock = lock;
            return None;
        }
        let v = band_view(view, b);
        let scale = view.camera.res / b.camera.res;
        let grow = (scale * b.depth.1).max(1.0);
        let spread = scale * b.depth_per_unit;
        let (grow, spread) = if grow.is_finite() && spread.is_finite() { (grow, spread) } else { (f64::MAX, f64::MAX) };
        GPU_BAND.with(|g| g.set(Some(GpuBand { band: *b, slot: i, grow, spread, margin, meshed })));
        let frame = render_frame(map, &v, full_res_rasters, Backend::Gpu, Labels::Tilted(view, &mut gathered), false, failed_source, env);
        meshed = GPU_BAND.with(|g| g.take()).map_or(meshed, |g| g.meshed);
        let Some(RenderOutput::Gpu(scene)) = frame else {
            if cancel::requested() {
                map.label_lock = lock;
                return None;
            }
            plain = false;
            break;
        };
        if pictures(&scene.cmds) {
            plain = false;
            break;
        }
        clear = scene.clear;
        // A long band is drawn at a lower pixel density (`band_view`): its strokes and markers,
        // sized in its pixels, are brought to the view's as they are drawn (`CmdClip::px`).
        let px = (view.pixels_per_point / v.pixels_per_point.max(1e-9)) as f32;
        let px = if px.is_finite() && px > 0.0 { px } else { 1.0 };
        for a in scene.attribution {
            if !attribution.contains(&a) {
                attribution.push(a);
            }
        }
        for e in scene.tile_errors {
            if !tile_errors.contains(&e) {
                tile_errors.push(e);
            }
        }
        for (id, why) in scene.partial {
            if !partial.iter().any(|(had, _)| *had == id) {
                partial.push((id, why));
            }
        }
        for id in scene.pending_in_place {
            if !pending_in_place.contains(&id) {
                pending_in_place.push(id);
            }
        }
        tiles_pending |= scene.tiles_pending;
        // The nearest band reaches the bottom of the view and the farthest the sky, so no ground
        // falls between them.
        let near = if i == 0 { 0.0 } else { b.depth.0 as f32 };
        let far = if i == last { f32::MAX } else { b.depth.1 as f32 };
        let clip = CmdClip { depth: [near, far], px, ..CmdClip::ALL };
        clips.extend(std::iter::repeat_n(clip, scene.cmds.len()));
        cmds.extend(scene.cmds);
    }
    map.label_lock = lock;
    #[cfg(test)]
    TILTED_MESHED.set(Some(meshed));
    // A frame stopped during its last band goes no further (see `cancel`).
    if cancel::requested() {
        return None;
    }
    if !plain {
        return None;
    }
    // An icon label is drawn on the CPU: its view isn't made twice (markers and obstacles) to find out.
    if gathered.candidates.iter().any(|c| c.label.icon.is_some()) {
        return None;
    }
    let markers = upright_markers_with(map, view, 0.0, env);
    gathered.raised = upright_obstacles(map, view, &markers, gathered.obstacles.len());
    let placed = place_tilted_labels(map, view, gathered, None);
    if placed.labels.iter().any(|l| l.icon.is_some()) {
        return None;
    }
    let origin = [view.camera.center.x, view.camera.center.y];
    // Extruded features stand up over the ground, their shadows under them; more than the GPU
    // budget takes, and the view is drawn on the CPU.
    for cmd in extrusion_cmds(&extruded_shapes_with(map, view, env), origin)? {
        cmds.push(cmd);
        clips.push(CmdClip::ALL);
    }
    let ppp = view.pixels_per_point as f32;
    let instances: Vec<gpu_scene::PointInstance> =
        markers.iter().flat_map(|m| mesh::marker_instances(m.at, origin, &m.symbol, ppp, m.selected.then_some(SELECTION))).collect();
    if !instances.is_empty() {
        cmds.push(DrawCmd::Points { origin, instances: std::sync::Arc::new(instances) });
        clips.push(CmdClip { upright: true, ..CmdClip::ALL });
    }
    let unplaced = if map.label_display.show_unplaced { placed.unplaced } else { Vec::new() };
    Some(GpuScene {
        clear,
        cmds,
        labels: placed.labels,
        unplaced,
        attribution,
        tiles_pending,
        data_pending,
        tile_errors,
        absent,
        partial,
        pending_in_place,
        tilt,
        clips,
    })
}

/// Places the labels a tilted view's bands offered, nearest band first. Non-repeated line
/// alternatives keep bounded band fallbacks until one fits; other features keep the nearer
/// band's offer. Tile labels (keyed by their place in a band's list) are told apart by their
/// text and where they land, to a few points. Extruded
/// features' labels go up onto their roofs, and on terrain every label onto the ground's relief.
fn place_tilted_labels(map: &Map, view: &View, gathered: impl Into<Gathered>, ground: Option<&terrain::Ground>) -> Placement {
    let Gathered { mut candidates, mut obstacles, raised, merges: _ } = gathered.into();
    let mut seen = std::collections::HashSet::new();
    let mut seen_tile = std::collections::HashSet::new();
    let mut seen_repeat = std::collections::HashSet::new();
    let near = |c: &Candidate| ((c.label.x / 4.0).round() as i64, (c.label.y / 4.0).round() as i64);
    candidates.retain(|c| match c.key {
        (u32::MAX, ..) => seen_tile.insert((c.label.text.clone(), near(c))),
        // A line's repeats: each band numbers those on its own stretch, so they are told apart by
        // where they land (the same repeat in two bands lands in one place).
        (l, r, k, i) if i > 0 => seen_repeat.insert((l, r, k, near(c))),
        // Non-repeated line alternatives claim the key only once a band is placed.
        _ if c.line.is_some() => true,
        key => seen.insert(key),
    });
    raise_labels(map, view, &mut candidates);
    if let Some(g) = ground {
        lift_labels(view, g, &mut candidates);
        lift_obstacles(view, g, &mut obstacles);
    }
    obstacles.extend(raised);
    // Group bands under one candidate slot, retaining their near-first order. A nearer
    // band's failed places must not suppress a later band's usable ones.
    let mut groups: Vec<Candidate> = Vec::new();
    let mut line_groups = std::collections::HashMap::new();
    for mut candidate in candidates {
        if let Some(line) = &mut candidate.line {
            line.deduplicate = true;
            if let Some(&index) = line_groups.get(&candidate.key)
                && let Some(first) = groups.get_mut(index).and_then(|c: &mut Candidate| c.line.as_mut())
            {
                if first.fallbacks.len() < rustgis_map::camera::MAX_TILT_BANDS.saturating_sub(1) {
                    first.fallbacks.push(candidate);
                }
                continue;
            }
            line_groups.insert(candidate.key, groups.len());
        }
        groups.push(candidate);
    }
    let (w, h) = (view.width as f32, view.height as f32);
    place_labels_with_previews(groups, Vec::new(), obstacles, w, h, false, map.label_display.show_unplaced)
}

/// Whether a turned or tilted `view` of `map` may be drawn on the GPU ([`gpu_turned`]): only
/// what the GPU draws itself shows (no tiles, rasters, see-through, masked, swiped or blended
/// layers, aggregations, graphics or stacked line strokes; no view effects; extrusions only
/// stand up in a tilted one; nor characters or images standing up, which the GPU has no
/// template for). A cheap check made before any drawing; labels with icons can still decline
/// the scene once it is drawn.
pub fn gpu_may_turn(map: &Map, view: &View) -> bool {
    if map.projection.is_globe()
        || !map.view.effects.is_none()
        || map.view.color_vision != rustgis_map::view::ColorVision::Normal
        || map.tiles.iter().any(|t| t.draws())
        // The GPU draws the ground flat: a view over terrain stays on the CPU.
        || terrain::Ground::has_heights(map, &view.camera)
    {
        return false;
    }
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    let held = map.held_by_group(scale);
    // Layers in a see-through group (none, mostly: then nothing is collected).
    let faded = map.group_opacities();
    map.layers.iter().filter(|l| l.visible && l.in_scale_range(scale) && !held.contains(&l.id)).all(|l| {
        l.raster.is_none()
            && l.opacity() >= 0.999
            && !faded.contains_key(&l.id)
            && l.mask.is_none()
            && l.raster_mask.is_none()
            && l.blend == rustgis_map::effects::Blend::Normal
            && map.swipe.is_none_or(|(id, _)| id != l.id)
            && l.aggregation.is_none()
            && !l.graphics
            && !l.has_strokes()
            && !l.has_fills()
            && l.marker_rotation.is_none()
            && l.symbol_by.is_empty()
            && !(l.size_by.is_some() && rustgis_map::symbol_by::SizeBy::applies_to(l))
            && l.renderer.expression().is_none()
            && (l.extrusion.is_none() || view.camera.pitch != 0.0)
            && !(view.camera.pitch != 0.0 && l.renderer.has_char_or_picture_markers() && stands_up(map, l))
    })
}

/// The colours of a tilted view's sky (at the top) and of the fog it fades into at the
/// horizon, from the basemap. A body without the Earth's atmosphere has neither: the ground
/// fades into the black of space (#223). A blank basemap's paper colour is both, as it is (#2532):
/// the block stands on the page's own colour.
pub fn tilt_sky(map: &Map) -> (Rgba, Rgba) {
    if let Some(paper) = map.blank_paper() {
        return (paper, paper);
    }
    if !map.body().is_earth() {
        let space = globe_space(true);
        return (space, space);
    }
    let (water, land, _, _) = map.palette();
    let white = Rgba::rgb(0xFF, 0xFF, 0xFF);
    let sky = water.lerp(white, 0.35);
    (sky, sky.lerp(land, 0.5).lerp(white, 0.3))
}

/// Lifts the labels of extruded features onto their roofs in a tilted view (as MapLibre
/// does), where the extrusions drawn over the ground would otherwise hide them.
fn raise_labels(map: &Map, view: &View, candidates: &mut [Candidate]) {
    let flat = map.flat();
    let cam = view.camera;
    let (w, h) = (view.width, view.height);
    // Each extruded layer's rows by feature id, the label keys naming features by id (#1046).
    let mut rows: std::collections::HashMap<u32, std::collections::HashMap<u64, usize>> = std::collections::HashMap::new();
    for c in candidates.iter_mut() {
        let (id, fid, _, _) = c.key;
        let offered = c.row;
        let l = &mut c.label;
        let Some(layer) = map.layer(id).filter(|l| l.geometry_type() == GeometryType::Polygon) else { continue };
        let Some(x) = &layer.extrusion else { continue };
        let features = &layer.dataset.features;
        // The row it was offered from while its feature is there, else looked up by id; one not
        // among them, as a streamed layer's, rises by the height no field gives.
        let row = Some(offered)
            .filter(|&r| features.get(r).is_some_and(|f| f.id == fid))
            .or_else(|| {
                let by_id = rows.entry(id).or_insert_with(|| features.iter().enumerate().map(|(r, f)| (f.id, r)).collect());
                by_id.get(&fid).copied()
            })
            .unwrap_or(usize::MAX);
        let columns = x.columns(&layer.dataset);
        // The roof stands on the walls: a height below the ground is none, as the walls draw it.
        let metres = x.base_metres_at(&layer.dataset, row, columns) + x.metres_at(&layer.dataset, row, columns).max(0.0);
        let offset = |x: f32, y: f32| {
            let m = cam.try_to_map(f64::from(x), f64::from(y), w, h)?;
            let up = (metres / (flat.ground_per_unit(m) * map.body().ratio()).max(1e-9) / cam.res.max(1e-9)).clamp(0.0, 1e7);
            let (u, v) = cam.ground_px(m);
            let (sx, sy) = cam.project_raised(u, v, up, w, h)?;
            let delta = (sx as f32 - x, sy as f32 - y);
            (delta.0.is_finite() && delta.1.is_finite()).then_some(delta)
        };
        if let Some([ax, ay]) = l.collide.callout_anchor {
            let (fx, fy) = (l.x + ax, l.y + ay);
            if let (Some((fdx, fdy)), Some((dx, dy))) = (offset(fx, fy), offset(l.x, l.y)) {
                l.collide.callout_anchor = Some([ax + fdx - dx, ay + fdy - dy]);
            }
        }
        if let Some((dx, dy)) = offset(l.x, l.y) {
            l.x += dx;
            l.y += dy;
            if let Some(icon) = &mut l.icon {
                icon.x += dx;
                icon.y += dy;
            }
        }
        for p in &mut c.alternatives {
            if let Some((dx, dy)) = offset(p.x, p.y) {
                p.x += dx;
                p.y += dy;
            }
        }
        if let Some(curves) = &mut c.curves {
            curves.shift_each(&offset);
        }
    }
}

/// An extruded feature tessellated once, for a moving tilted view to stand up in perspective
/// every frame (as MapLibre's fill extrusions are built once and only re-projected).
pub struct ExtrudedShape {
    /// The point (the camera's coordinates) the roof's triangles are relative to.
    pub origin: Coord,
    /// The middle of its outline (the camera's coordinates): where it is, for ordering and fog.
    pub center: Coord,
    /// The roof's triangles: vertices relative to `origin` (map units) and their indices.
    pub roof: Vec<[f32; 2]>,
    pub roof_indices: Vec<u32>,
    /// The outer rings the walls stand on, and the holes' (the camera's coordinates).
    pub rings: Vec<Vec<Coord>>,
    pub holes: Vec<Vec<Coord>>,
    /// Its height: in metres, and in the camera's units at its place (Web Mercator stretches the
    /// ground toward the poles).
    pub metres: f64,
    pub height: f64,
    /// Where its walls start: in metres, and in the camera's units at its place.
    pub base_metres: f64,
    pub base_height: f64,
    pub fill: Rgba,
    pub stroke: Rgba,
    /// The layer's extrusion settings: walls facing away culled, walls lit, shadows cast.
    pub face_culling: bool,
    pub lighting: bool,
    pub shadows: bool,
}

/// The extruded features of a tilted `view` of `map`, tessellated for [`ExtrudedShape`]s, from
/// geometry thinned for the view's scale, bottom layer first.
pub fn extruded_shapes(map: &mut Map, view: &View) -> Vec<ExtrudedShape> {
    extruded_shapes_with(map, view, &Env::default())
}

/// The tilted view's extrusions with their page-dependent styling and filters.
fn extruded_shapes_with(map: &mut Map, view: &View, env: &Env) -> Vec<ExtrudedShape> {
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    // Layers a hidden or out-of-scale group holds aren't drawn, as in `render_frame`.
    let held = map.held_by_group(scale);
    let group_opacity = map.group_opacities();
    // Only the features on the ground the view shows (grown by a moving drape's margin).
    let cull = view.camera.extent(view.width, view.height).padded(0.3, 0.0);
    let (flat, key) = (map.flat(), map.projection.code());
    // Extrusion heights are metres on the map's body.
    let body = map.body().ratio();
    // Preserve the tighter footprint tolerance used for extruded walls and roofs.
    let tol = view.camera.res * rustgis_map::lod::EXTRUSION_THIN_PX;
    let mut order: Vec<usize> = (0..map.layers.len()).rev().collect();
    order.sort_by_key(|i| map.layers.get(*i).map_or(0, |l| l.priority));
    let mut out = Vec::new();
    for li in order {
        let Some(layer) = map.layers.get_mut(li) else { continue };
        if map.projection.is_globe()
            || !layer.visible
            || !layer.in_scale_range(scale)
            || held.contains(&layer.id)
            || layer.raster.is_some()
            || layer.geometry_type() != GeometryType::Polygon
        {
            continue;
        }
        let Some(x) = layer.extrusion.clone() else { continue };
        // The layer's transparency and its groups' fade it as a whole, as in the flat map (#1669);
        // the symbol's own fill alpha stays ignored.
        let alpha = ((layer.opacity() * group_opacity.get(&layer.id).copied().unwrap_or(1.0)).clamp(0.0, 1.0) * 255.0).round() as u8;
        if alpha == 0 {
            continue;
        }
        let rows = layer.drawn_rows_with(scale, env);
        layer.thinned_in(&flat, &key, tol);
        let layer: &rustgis_map::Layer = layer;
        let styler = layer.styler_with(env.at_scale(Some(scale)));
        let extents = layer.projected_extents();
        let columns = x.columns(&layer.dataset);
        for (row, g) in layer.thinned_cache(tol).iter().enumerate() {
            let Some(Geometry::Polygon(polys)) = g else { continue };
            if rows.get(row) != Some(&true) {
                continue;
            }
            let Some(origin) = polys.iter().flatten().flatten().find(|c| c.is_finite()).copied() else { continue };
            let metres = x.metres_at(&layer.dataset, row, columns);
            let base_metres = x.base_metres_at(&layer.dataset, row, columns);
            let per_unit = (flat.ground_per_unit(origin) * body).max(1e-9);
            let height = metres / per_unit;
            let base_height = base_metres / per_unit;
            // Off the ground the view shows, even by its top: a tall building just off screen
            // still stands up into view.
            let reach = [height, base_height].iter().filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1e9)).sum::<f64>();
            if extents.get(row).is_some_and(|e| !e.padded(0.0, reach).intersects(&cull)) {
                continue;
            }
            let roof = mesh::fill_polygon(polys, [origin.x, origin.y], [0.0; 4], view.camera.res * 0.5, mesh::NO_LIMIT);
            let Ok(Some((verts, indices))) = roof else { continue };
            let sym = styler.symbol(row);
            let pts: Vec<Coord> = polys.iter().filter_map(|p| p.first()).flatten().copied().filter(|c| c.is_finite()).collect();
            let n = pts.len().max(1) as f64;
            let center = Coord::new(pts.iter().map(|c| c.x).sum::<f64>() / n, pts.iter().map(|c| c.y).sum::<f64>() / n);
            out.push(ExtrudedShape {
                origin,
                center,
                roof: verts.iter().map(|v| v.position).collect(),
                roof_indices: indices,
                rings: polys.iter().filter_map(|p| p.first()).filter(|r| r.len() >= 3).cloned().collect(),
                holes: polys.iter().flat_map(|p| p.iter().skip(1)).filter(|r| r.len() >= 3).cloned().collect(),
                metres,
                height,
                base_metres,
                base_height,
                fill: sym.fill.with_alpha(alpha),
                stroke: sym.stroke,
                face_culling: x.face_culling,
                lighting: x.lighting,
                shadows: x.shadows,
            });
        }
    }
    out
}

pub use effects::LIGHT as EXTRUSION_LIGHT;
pub use effects::{TiltedWall, base_within, clip_near, shadow_shift, tilted_shadow_quads, tilted_walls};

/// Extruded features as GPU commands, relative to `origin`: the shadows they cast (when any
/// do), then their roofs and walls, which the depth buffer sorts out. Walls carry their outward
/// normals, lit in the shader so they stay lit right as the map turns.
fn extrusion_cmds(shapes: &[ExtrudedShape], origin: [f64; 2]) -> Option<Vec<gpu_scene::DrawCmd>> {
    // The most vertices the roofs, walls and shadows take together (about 220 MB), well before
    // a device's buffer limit or u32 indices could be reached: past it, `None` (the view is
    // drawn on the CPU rather than with features missing).
    const MAX_VERTICES: usize = 4_000_000;
    use gpu_scene::{EXTRUDE_ROOF, EXTRUDE_SHADOW, EXTRUDE_WALL, ExtrudeVertex};
    let rel = |c: Coord, z: f64| [(c.x - origin[0]) as f32, (c.y - origin[1]) as f32, z as f32];
    let vertex =
        |position: [f32; 3], normal: [f32; 2], color: [f32; 4], info: [f32; 4]| ExtrudeVertex { position, normal, color, info, _pad: 0.0 };
    let (mut solid, mut solid_i) = (Vec::new(), Vec::<u32>::new());
    let (mut shade, mut shade_i) = (Vec::new(), Vec::<u32>::new());
    let shadow = mesh::premul(Rgba::new(0, 0, 0, 60));
    for s in shapes {
        // The walls stand from their base, the roof at the base plus the height, together within
        // 1e9; a height or base that is no number (hostile attributes) is the ground.
        let foot = base_within(s.base_height, 1e9);
        let h = if s.height.is_finite() { s.height.clamp(0.0, 1e9 - foot) } else { 0.0 };
        let top = foot + h;
        let more =
            s.roof.len().saturating_mul(2).saturating_add(s.rings.iter().chain(&s.holes).map(Vec::len).sum::<usize>().saturating_mul(8));
        if solid.len().saturating_add(shade.len()).saturating_add(more) > MAX_VERTICES {
            return None;
        }
        // Roof indices beyond its vertices (never from the tessellator) would draw garbage.
        if s.roof_indices.iter().any(|i| *i as usize >= s.roof.len()) {
            continue;
        }
        let color = mesh::premul(s.fill);
        let lit = if s.lighting { 1.0 } else { 0.0 };
        let roof_at = |p: &[f32; 2]| Coord::new(s.origin.x + f64::from(p[0]), s.origin.y + f64::from(p[1]));
        // The roof.
        let base = solid.len() as u32;
        solid.extend(s.roof.iter().map(|p| vertex(rel(roof_at(p), top), [0.0; 2], color, [1.0, EXTRUDE_ROOF, lit, 0.0])));
        solid_i.extend(s.roof_indices.iter().map(|i| base + i));
        if s.shadows {
            // The footprint moved away from the light (in the shader).
            let base = shade.len() as u32;
            shade.extend(s.roof.iter().map(|p| vertex(rel(roof_at(p), 0.0), [0.0; 2], shadow, [0.0, EXTRUDE_SHADOW, 0.0, top as f32])));
            shade_i.extend(s.roof_indices.iter().map(|i| base + i));
        }
        // The walls; a hole's face into it (a courtyard).
        for (r, hole) in s.rings.iter().map(|r| (r, false)).chain(s.holes.iter().map(|r| (r, true))) {
            let edges = || (0..r.len()).filter_map(|i| Some((*r.get(i)?, *r.get((i + 1) % r.len())?)));
            let area2: f64 = edges().map(|(a, b)| a.x * b.y - b.x * a.y).sum();
            for (a, b) in edges() {
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let len = dx.hypot(dy);
                if !(len > 0.0 && len.is_finite()) {
                    continue;
                }
                let n =
                    if (area2 > 0.0) != hole { [(dy / len) as f32, (-dx / len) as f32] } else { [(-dy / len) as f32, (dx / len) as f32] };
                let k = solid.len() as u32;
                for (c, z, t) in [(a, foot, 0.0), (b, foot, 0.0), (b, top, 1.0), (a, top, 1.0)] {
                    solid.push(vertex(rel(c, z), n, color, [t, EXTRUDE_WALL, lit, 0.0]));
                }
                solid_i.extend([k, k + 1, k + 2, k, k + 2, k + 3]);
                // Raised, a hole's walls cast too: the footprint moved by the base, which no longer
                // sits under the roof, is the top one's and every edge's sweep between them.
                if s.shadows && (!hole || foot > 0.0) {
                    let k = shade.len() as u32;
                    for (c, fall) in [(a, foot), (b, foot), (b, top), (a, top)] {
                        shade.push(vertex(rel(c, 0.0), [0.0; 2], shadow, [0.0, EXTRUDE_SHADOW, 0.0, fall as f32]));
                    }
                    shade_i.extend([k, k + 1, k + 2, k, k + 2, k + 3]);
                }
            }
        }
    }
    let mut out = Vec::new();
    if !shade_i.is_empty() {
        out.push(gpu_scene::DrawCmd::Extrusion { origin, vertices: shade, indices: shade_i, shadows: true });
    }
    if !solid_i.is_empty() {
        out.push(gpu_scene::DrawCmd::Extrusion { origin, vertices: solid, indices: solid_i, shadows: false });
    }
    Some(out)
}

/// Point layers with at most this many features stand their markers up in a tilted view; a
/// bigger one keeps them drawn on the ground.
const MAX_UPRIGHT_POINTS: usize = 50_000;

/// How much bigger or smaller than its symbol an upright marker is drawn, at the most, as it
/// nears or recedes from the camera.
const UPRIGHT_SCALE: (f64, f64) = (0.25, 2.0);

/// Whether a tilted view of `map` stands `layer`'s point markers up, facing the viewer (as
/// MapLibre's circles do), rather than drawing them flat on the ground. A masked, swiped or
/// blended layer, an aggregation, graphics or a diagram keep theirs on the ground.
fn stands_up(map: &Map, layer: &rustgis_map::Layer) -> bool {
    // Complete sources must use their total, never the pan-dependent interaction sample.
    // An unknown total conservatively uses complete ground-marker traversal.
    let rows = match layer.source.as_ref().and_then(|s| s.chunk_source()) {
        Some(source) => source.info().count,
        None => Some(layer.dataset.features.len() as u64),
    };
    layer.raster.is_none()
        && layer.geometry_type() == GeometryType::Point
        && layer.aggregation.is_none()
        && !layer.graphics
        && layer.mask.is_none()
        && layer.raster_mask.is_none()
        && layer.blend == rustgis_map::effects::Blend::Normal
        && map.swipe.is_none_or(|(id, _)| id != layer.id)
        // Marks and turned markers stay on the ground, drawn as the flat map draws them.
        && !layer.has_strokes()
        && layer.marker_rotation.is_none()
        && layer.symbol_by.angle.is_none()
        // A diagram is a flat chart on the ground: its markers lie under it there (#1596).
        && layer.diagram.is_none()
        && rows.is_some_and(|n| n <= MAX_UPRIGHT_POINTS as u64)
}

/// A point marker standing upright in a tilted view, facing the viewer.
#[derive(Clone, Debug)]
pub struct UprightMarker {
    /// The owning layer, shared by its markers for loss notices during the tilted pass.
    layer: std::sync::Arc<str>,
    /// Its layer's id and its feature's, as a label's key names them (#3526).
    owner: (u32, u64),
    /// Where it stands (the camera's coordinates).
    pub at: Coord,
    /// The ground's height under it (map units), on terrain; 0 without.
    pub height: f64,
    /// Its symbol, with the layer's transparency in its colours.
    pub symbol: Symbol,
    /// Its layer's and groups' opacity, for an image marker, which has no colour to carry it.
    pub opacity: f32,
    pub selected: bool,
}

impl UprightMarker {
    /// Where it stands in a tilted `w × h` view of `cam` (logical px), how much bigger or
    /// smaller than its symbol it is drawn there (above or below 1), and how far it has faded
    /// into the fog (0 to 1); `None` behind the camera or past the view's reach.
    pub fn place(&self, cam: &Camera, w: f64, h: f64) -> Option<(f64, f64, f64, f64)> {
        let k = cam.depth_scale(self.at, h).filter(|k| *k * rustgis_map::camera::FAR >= 1.0)?;
        let (u, v) = cam.ground_px(self.at);
        let up = (self.height / cam.res.max(1e-9)).clamp(-1e7, 1e7);
        let (x, y) = cam.project_raised(u, v, up, w, h).filter(|(x, y)| x.is_finite() && y.is_finite())?;
        // Fog from halfway to the reach, as on the ground.
        let far = rustgis_map::camera::FAR;
        let t = ((1.0 / k - far * 0.5) / (far * 0.5)).clamp(0.0, 1.0);
        Some((x, y, k.clamp(UPRIGHT_SCALE.0, UPRIGHT_SCALE.1), t * t * (3.0 - 2.0 * t)))
    }

    /// Its symbol drawn `k` times its size, faded `t` of the way into `fog`.
    pub fn look(&self, k: f64, fog: Rgba, t: f64) -> Symbol {
        let s = &self.symbol;
        let fade = |c: Rgba| c.lerp(fog.with_alpha(c.a()), t);
        Symbol {
            fill: fade(s.fill),
            stroke: fade(s.stroke),
            stroke_width: s.stroke_width * k as f32,
            size: s.size * k as f32,
            marker: s.marker,
        }
    }
}

/// The outline of a `marker` of radius `r` centred at (`x`, `y`), as [`draw_marker`] draws it
/// (a circle as a polygon): for drawing upright markers as meshes. Every outline is seen whole
/// from its centre, so a fan from the centre fills it. A character or an image, which no fan
/// fills, as a circle of its size (while a tilted view moves; the settled view draws it).
pub fn marker_outline(marker: Marker, x: f32, y: f32, r: f32) -> Vec<(f32, f32)> {
    match marker {
        Marker::Circle | Marker::Char(_) | Marker::Picture(_) => (0..24)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / 24.0;
                (x + r * a.cos(), y + r * a.sin())
            })
            .collect(),
        Marker::Square => {
            vec![(x - r * 0.9, y - r * 0.9), (x + r * 0.9, y - r * 0.9), (x + r * 0.9, y + r * 0.9), (x - r * 0.9, y + r * 0.9)]
        }
        Marker::Triangle => vec![(x, y - r * 1.1), (x + r, y + r * 0.75), (x - r, y + r * 0.75)],
        Marker::Diamond => vec![(x, y - r * 1.15), (x + r * 0.9, y), (x, y + r * 1.15), (x - r * 0.9, y)],
        Marker::Star => (0..10)
            .map(|i| {
                let a = std::f32::consts::PI * (i as f32) / 5.0 - std::f32::consts::FRAC_PI_2;
                let rr = if i % 2 == 0 { r * 1.2 } else { r * 0.5 };
                (x + rr * a.cos(), y + rr * a.sin())
            })
            .collect(),
    }
}

/// The obstacles the markers a tilted `view` of `map` stands upright make for labels (#3526): each
/// where and as large as it is drawn there, those of layers with an obstacle weight, merged as
/// obstacles are where they are gathered, within what the frame may hold beside the `held` ground
/// obstacles it has (none while labels are paused, as on a flat map).
fn upright_obstacles(map: &Map, view: &View, markers: &[UprightMarker], held: usize) -> Vec<Obstacle> {
    let mut out = Vec::new();
    if map.label_display.paused {
        return out;
    }
    let limit = if held.saturating_add(markers.len()) < obstacle_check_from() { usize::MAX } else { obstacle_limit().saturating_sub(held) };
    let mut left_out = std::collections::BTreeMap::<u32, usize>::new();
    let mut merges: std::collections::HashMap<u32, ObstacleMerge> = Default::default();
    for m in markers {
        let Some(weight) = map.layer(m.owner.0).map(|l| l.labels.obstacle_weight).filter(|w| *w > 0) else { continue };
        // An image takes its layer's opacity in drawing (a shape has it in its colours).
        if m.opacity <= 0.0 {
            continue;
        }
        let Some((x, y, k, _)) = m.place(&view.camera, view.width, view.height) else { continue };
        // (A marker standing up has no marks: `stands_up` leaves out a layer with strokes.)
        let Some(reach) = marker_obstacle_reach(&m.symbol, &[], k as f32 * view.pixels_per_point as f32) else { continue };
        let o = Obstacle { owner: m.owner, x: x as f32, y: y as f32, r: reach * k as f32, weight };
        if !merges.entry(m.owner.0).or_default().add(&mut out, o, limit) {
            *left_out.entry(m.owner.0).or_insert(0) += 1;
        }
    }
    for layer in map.layers.iter() {
        if let Some(n) = left_out.get(&layer.id) {
            approximations::obstacles_left_out(&layer.name, *n);
        }
    }
    out
}

/// The point markers a tilted `view` of `map` stands upright ([`stands_up`]), bottom layer
/// first and each layer's far to near, so nearer markers draw over farther ones. Those with
/// their point on the ground it shows, grown by `margin` of its size on every side (for a view
/// that moves), or whose reach on the screen ([`marker_reach`]) meets that ground.
pub fn upright_markers(map: &mut Map, view: &View, margin: f64) -> Vec<UprightMarker> {
    upright_markers_with(map, view, margin, &Env::default())
}

/// The tilted view's point markers with their page-dependent styling and filters.
fn upright_markers_with(map: &mut Map, view: &View, margin: f64, env: &Env) -> Vec<UprightMarker> {
    if map.projection.is_globe() {
        return Vec::new();
    }
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    let (flat, key) = (map.flat(), map.projection.code());
    let cull = view.camera.extent(view.width, view.height).padded(margin.clamp(CULL_MARGIN, 4.0), 0.0);
    // The view's centre in longitude/latitude from the map's own coordinates (Web Mercator or
    // the map's system); none, so nothing is clipped, where the projection has no place there.
    let clip = map.view.clip_distance.and_then(|d| Some((map.to_lonlat(view.camera.center)?, d)));
    let held = map.held_by_group(scale);
    let group_opacity = map.group_opacities();
    let upright: std::collections::HashSet<u32> = map.layers.iter().filter(|l| stands_up(map, l)).map(|l| l.id).collect();
    let mut order: Vec<usize> = (0..map.layers.len()).rev().collect();
    order.sort_by_key(|i| map.layers.get(*i).map_or(0, |l| l.priority));
    let (cam, h) = (view.camera, view.height);
    // The pitch's cosine as the camera clamps it: down the view a ground unit is `lean * k * k` px.
    // A pitch the camera takes as looking straight down (too small, or not a finite number, from
    // a hand-edited or old file) leans none, as `Camera::tilt` has it.
    let lean = if cam.pitch.is_finite() && cam.pitch >= rustgis_map::camera::MIN_PITCH {
        cam.pitch.clamp(0.0, rustgis_map::camera::MAX_PITCH).to_radians().cos()
    } else {
        1.0
    };
    let ground = terrain::Ground::of(map, &view.camera);
    let mut out = Vec::new();
    for li in order {
        let Some(layer) = map.layers.get_mut(li) else { continue };
        if !layer.visible || !layer.in_scale_range(scale) || held.contains(&layer.id) || !upright.contains(&layer.id) {
            continue;
        }
        let opacity = layer.opacity() * group_opacity.get(&layer.id).copied().unwrap_or(1.0);
        // Markers sized for a reference scale grow and shrink with the map.
        let size_factor = layer.size_factor(scale);
        let rows = layer.drawn_rows_with(scale, env);
        // Refreshes the projected copy for this projection.
        layer.projected_in(&flat, &key);
        let layer: &rustgis_map::Layer = layer;
        let styler = layer.styler_with(env.at_scale(Some(scale)));
        let name: std::sync::Arc<str> = layer.name.as_str().into();
        let mut here: Vec<(f64, UprightMarker)> = Vec::new();
        // Boxes in longitude/latitude for the view distance, from the dataset's own coordinates:
        // none is drawn when they can't be converted, as `within_view_distance` draws none.
        let to_lonlat = clip.and_then(|_| layer.dataset.lonlat_conversion().ok());
        for (row, g) in layer.projected_cache().iter().enumerate() {
            if rows.get(row) != Some(&true) {
                continue;
            }
            let pts: &[Coord] = match g {
                Some(Geometry::Point(c)) => std::slice::from_ref(c),
                Some(Geometry::MultiPoint(v)) => v,
                _ => continue,
            };
            let lonlat = clip.and_then(|_| {
                let own = layer.dataset.features.get(row).and_then(|f| f.geometry.as_ref())?.extent();
                Some(to_lonlat.as_ref().map_or(rustgis_geom::Extent::EMPTY, |t| t.feature_extent(&own)))
            });
            #[expect(
                clippy::disallowed_methods,
                reason = "View Clipping's draw distance, tested for each feature every frame: a cut-off, not a measurement, within 0.6% of the ellipsoid's at its edge; the renderer and the map view test it alike"
            )]
            if let (Some((centre, d)), Some(e)) = (clip, lonlat) {
                let near = Coord::new(centre.x.clamp(e.min_x, e.max_x), centre.y.clamp(e.min_y, e.max_y));
                if e.is_empty() || rustgis_geom::haversine_m(centre, near) > d {
                    continue;
                }
            }
            let mut symbol = styler.symbol(row);
            // Sized for its reference scale, as on the ground.
            symbol.size *= size_factor;
            symbol.stroke_width *= size_factor;
            let see = |c: Rgba| c.with_alpha((f32::from(c.a()) * opacity).round().clamp(0.0, 255.0) as u8);
            (symbol.fill, symbol.stroke) = (see(symbol.fill), see(symbol.stroke));
            let selected = layer.selection.contains(&row);
            // How far the marker reaches on the screen at its own size, in logical px.
            let reach = f64::from(symbol.size.max(1.0) * marker_reach(symbol.marker).max(0.6) + symbol.stroke_width.max(0.0));
            for c in pts.iter().filter(|c| c.is_finite()) {
                let Some(k) = cam.depth_scale(*c, h) else { continue };
                // Kept while any of the marker is near the view, not only the point it stands on:
                // an image is centred on it and a large shape reaches round it. (`markers_tilted`
                // then tests the screen.) Not past the view's reach, where `place` draws none and
                // the reach below would cover the whole view.
                if !cull.contains(*c) {
                    if k * rustgis_map::camera::FAR < 1.0 {
                        continue;
                    }
                    // Screen px to ground units, for the further way the box reaches: across the view
                    // a ground unit is `k` px, down it `lean * k * k` (the perspective's slope). The
                    // square holds both ways.
                    let r = (reach * k.clamp(UPRIGHT_SCALE.0, UPRIGHT_SCALE.1) + 4.0) * cam.res / k.min(lean * k * k);
                    if !Extent::new(c.x - r, c.y - r, c.x + r, c.y + r).intersects(&cull) {
                        continue;
                    }
                }
                // On terrain, standing on the ground (its height in map units there).
                let height = ground.as_ref().and_then(|g| g.height(*c).map(|m| (m / g.per_unit(*c)).clamp(-1e9, 1e9))).unwrap_or(0.0);
                let owner = (layer.id, layer.dataset.features.row(row).map_or(row as u64, |r| r.id()));
                here.push((k, UprightMarker { layer: name.clone(), owner, at: *c, height, symbol, opacity, selected }));
            }
        }
        here.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(here.into_iter().map(|(_, m)| m));
    }
    out
}

/// The most pixels the canvas of a fogged picture marker's box may have ([`foggy_picture_marker`]):
/// 512 × 512, a megabyte.
const FOG_BOX_PIXELS: u64 = 512 * 512;

/// Draws picture marker `p` as [`picture_marker`] does, `size` pixels (across, down) centred at
/// `at`, its image faded `t` of the way into `fog` (`fog_t`) as a shape's colours are
/// ([`UprightMarker::look`]): the image on a canvas of its own, over its box, which the fog
/// tints where the image has pixels, keeping its transparency, then placed. A selection's frame
/// goes straight on `pm`, not faded (a shape's isn't). False where it can't be drawn.
#[expect(clippy::too_many_arguments, reason = "what picture_marker takes, and the fog")]
fn foggy_picture_marker(
    pm: &mut Canvas,
    p: rustgis_map::Picture,
    at: (f32, f32),
    size: (f32, f32),
    opacity: f32,
    halo: Option<Rgba>,
    fog_t: (Rgba, f32),
    ppp: f32,
) -> bool {
    let ((x, y), (w, h), (fog, t)) = (at, size, fog_t);
    // A width `picture_marker` refuses is drawn as the circle, with no canvas made for it first.
    if !(w.is_finite() && h.is_finite() && w > 0.0 && w < 1e5) {
        return false;
    }
    // Its box, a pixel round it, cut to the canvas.
    let (x0, y0) = ((x - w / 2.0 - 1.0).floor().max(0.0), (y - h / 2.0 - 1.0).floor().max(0.0));
    let (x1, y1) = ((x + w / 2.0 + 1.0).ceil().min(pm.width() as f32), (y + h / 2.0 + 1.0).ceil().min(pm.height() as f32));
    let (bw, bh) = ((x1 - x0).max(0.0) as u32, (y1 - y0).max(0.0) as u32);
    // Not past `FOG_BOX_PIXELS` by its own size (not by what of it is in the frame, or it would
    // change as the view pans): a larger image far off (a symbol some thousand points wide) is
    // drawn unfaded, as before, rather than take a canvas that size for every marker of a frame.
    if (f64::from(w) + 2.0) * (f64::from(h) + 2.0) > FOG_BOX_PIXELS as f64 {
        return picture_marker(pm, p, w, Transform::from_translate(x, y), opacity, halo, true, ppp);
    }
    // The frame is stroked once everything that can fail has not, so a fallback to the circle
    // doesn't stroke it twice.
    let frame = |pm: &mut Canvas| halo.is_none() || picture_marker(pm, p, w, Transform::from_translate(x, y), opacity, halo, false, ppp);
    if bw == 0 || bh == 0 {
        return frame(pm);
    }
    let Some(mut own) = pm.sub(bw, bh) else { return false };
    if !picture_marker(&mut own, p, w, Transform::from_translate(x - x0, y - y0), opacity, None, true, ppp) || !frame(pm) {
        return false;
    }
    // The fog over what the image drew, not over its box: each colour goes `t` of the way to it.
    let mut fade = paint(fog.with_alpha(255), t);
    fade.blend_mode = tiny_skia::BlendMode::SourceAtop;
    if let Some(rect) = tiny_skia::Rect::from_xywh(0.0, 0.0, bw as f32, bh as f32) {
        own.fill_rect(rect, &fade, Transform::identity(), None);
    }
    pm.place(own, Transform::from_translate(x0, y0), 1.0, rustgis_map::effects::Blend::Normal, None);
    true
}

/// The point markers of a tilted view, stood up over its ground and extrusions.
fn markers_tilted(map: &Map, markers: &[UprightMarker], view: &View, pm: &mut Canvas) {
    let (_, fog) = tilt_sky(map);
    let ppp = (f64::from(pm.width()) / view.width.max(1e-9)) as f32;
    let (pw, ph) = (pm.width() as f32, pm.height() as f32);
    let mut active_layer = None;
    let mut active_name: Option<std::sync::Arc<str>> = None;
    for m in markers {
        let Some((x, y, k, t)) = m.place(&view.camera, view.width, view.height) else { continue };
        let s = m.look(k, fog, t);
        let (x, y) = (x as f32 * ppp, y as f32 * ppp);
        let reach = (s.size.max(1.0) * marker_reach(s.marker).max(0.6) + s.stroke_width.max(0.0) + 4.0) * ppp;
        if x < -reach || y < -reach || x > pw + reach || y > ph + reach {
            continue;
        }
        let halo = m.selected.then_some(SELECTION);
        // An image takes the layer's opacity here; a shape has it in its colours. In the fog it
        // fades into it as a shape's colours do.
        if let Marker::Picture(p) = s.marker {
            let width = s.size.max(1.0) * ppp;
            let drawn = match picture::marker_aspect(p) {
                // (A recording canvas keeps vectors, which this blend doesn't make: it draws unfaded.)
                // (A fade of less than half a colour level changes no pixel: not worth the canvas.)
                Some(aspect) if t * 255.0 >= 0.5 && !pm.is_recording() => {
                    foggy_picture_marker(pm, p, (x, y), (width, width * aspect), m.opacity, halo, (fog, t as f32), ppp)
                }
                _ => picture_marker(pm, p, width, Transform::from_translate(x, y), m.opacity, halo, true, ppp),
            };
            if drawn {
                continue;
            }
        }
        // The list is grouped by layer; one scope per run avoids allocating for every point.
        if active_name.as_deref() != Some(m.layer.as_ref()) {
            drop(active_layer.take());
            active_layer = Some(approximations::NamedLayer::new(&m.layer));
            active_name = Some(m.layer.clone());
        }
        let _ = draw_marker(pm, x, y, &s, 1.0, halo, ppp);
    }
}

/// The extruded layers of a tilted view, stood up in perspective over its ground, bottom layer
/// first (a drape of the moving view shows them flat). `None` when a see-through layer's own
/// pixmap can't be allocated, as the flat map's offscreen layers fail the render.
fn extrusions_tilted(map: &mut Map, view: &View, pm: &mut Pixmap, env: &Env) -> Option<()> {
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    // Layers a hidden or out-of-scale group holds aren't drawn, as in `render_frame`.
    let held = map.held_by_group(scale);
    let group_opacity = map.group_opacities();
    let (flat, key) = (map.flat(), map.projection.code());
    // Heights are metres on the map's body.
    let body = map.body().ratio();
    let (_, fog) = tilt_sky(map);
    let mut order: Vec<usize> = (0..map.layers.len()).rev().collect();
    order.sort_by_key(|i| map.layers.get(*i).map_or(0, |l| l.priority));
    for li in order {
        let Some(layer) = map.layers.get_mut(li) else { continue };
        if !layer.visible
            || !layer.in_scale_range(scale)
            || held.contains(&layer.id)
            || layer.raster.is_some()
            || layer.geometry_type() != GeometryType::Polygon
        {
            continue;
        }
        let Some(x) = layer.extrusion.clone() else { continue };
        // The layer's transparency and its groups' (#1669): the layer fades as a whole.
        let opacity = (layer.opacity() * group_opacity.get(&layer.id).copied().unwrap_or(1.0)).clamp(0.0, 1.0);
        if opacity <= 0.0 {
            continue;
        }
        let rows = layer.drawn_rows_with(scale, env);
        // Refreshes the projected copy for this projection.
        layer.projected_in(&flat, &key);
        let layer: &rustgis_map::Layer = layer;
        let styler = layer.styler_with(env.at_scale(Some(scale)));
        let geoms: Vec<Option<&Geometry>> = layer.projected_cache().iter().collect();
        let draw = |target: &mut Pixmap| {
            effects::extrude_tilted(
                target,
                view,
                &layer.dataset,
                &geoms,
                &rows,
                &x,
                |c| flat.ground_per_unit(c) * body,
                fog,
                |r| styler.symbol(r),
            )
        };
        // Below 1, on a pixmap of its own laid over the map once, so the layer's back walls don't
        // show through its roofs.
        if opacity < 1.0 {
            let mut own = Pixmap::new(pm.width(), pm.height())?;
            draw(&mut own);
            let over = PixmapPaint { opacity, ..PixmapPaint::default() };
            pm.draw_pixmap(0, 0, own.as_ref(), &over, Transform::identity(), None);
        } else {
            draw(pm);
        }
    }
    Some(())
}

/// The most physical pixels a side of a tilted view's band is drawn with: past it, at a lower
/// pixel density. (`Camera::tilt_bands` limits a band's logical size the same way.)
const MAX_BAND_PX: f64 = 4096.0;

/// The view a band of a tilted `view` is drawn with: at the view's pixel density, or coarser
/// for a long band.
fn band_view(view: &View, b: &rustgis_map::camera::Band) -> View {
    let ppp = view.pixels_per_point.min(MAX_BAND_PX / b.width.max(b.height).max(1.0));
    View { width: b.width, height: b.height, camera: b.camera, pixels_per_point: ppp, ..*view }
}

/// Reads what a tilted view shows of the map's streamed layers, without waiting, as drawing it
/// does: a copy of the map drawn off the UI thread then finds the data already in place, and the
/// map itself holds what the view shows. True while reads are still on their way.
pub fn sync_tilted_view(map: &mut Map, view: &View) -> bool {
    let bands = view.camera.tilt_bands(view.width, view.height);
    sync_tilted(map, view, &bands, false, &Env::default())
}

/// Reads the streamed layers once for a tilted `view`: every layer drawn in one of its `bands`
/// (each drawn at its own scale, coarser far away). Reads are kept per extent, so a layer drawn
/// in two bands asks for the same extent twice and reads once. Returns whether a read is still
/// running.
fn sync_tilted(map: &mut Map, view: &View, bands: &[rustgis_map::camera::Band], block: bool, env: &Env) -> bool {
    let lonlat = view_lonlat(map, view);
    let own = view_own(map, view);
    let mut pending = false;
    for b in bands {
        let scale = map.ground_res_at(&b.camera) / rustgis_geom::PIXEL_M;
        pending |= map.sync_sources_in(&lonlat, own.as_ref(), scale, block, env);
    }
    pending
}

/// Fills a tilted view's picture band by band: each pixel takes its colour from the nearest
/// band under it, fading into the fog toward the view's reach; then the sky above the horizon
/// shades from the fog to the sky colour at the top.
struct Warp {
    look: rustgis_map::camera::GroundLookup,
    /// Physical pixels per logical point, across and down.
    k: (f64, f64),
    sky_y: f64,
    sky: [f32; 4],
    fog: [f32; 4],
    /// The pixels a band has given a colour.
    filled: Vec<bool>,
}

impl Warp {
    fn new(view: &View, map: &Map) -> Warp {
        let (pw, ph) = view.pixel_size();
        let (sky, fog) = tilt_sky(map);
        let rgba = |c: Rgba| [f32::from(c.r()), f32::from(c.g()), f32::from(c.b()), 255.0];
        Warp {
            look: view.camera.ground_lookup(view.width, view.height),
            k: (f64::from(pw) / view.width.max(1e-9), f64::from(ph) / view.height.max(1e-9)),
            sky_y: view.camera.sky_y(view.height).unwrap_or(0.0).max(1e-9),
            sky: rgba(sky),
            fog: rgba(fog),
            filled: vec![false; pw as usize * ph as usize],
        }
    }

    /// The logical point at the centre of pixel (px, py).
    fn point(&self, px: usize, py: usize) -> (f64, f64) {
        ((px as f64 + 0.5) / self.k.0, (py as f64 + 0.5) / self.k.1)
    }

    /// Colours the pixels still empty that band picture `pic` (drawn for `v`) has under them,
    /// on the screen rows between `top` and `bottom` (logical points) where its ground lies.
    fn band(&mut self, pm: &mut Pixmap, v: &View, pic: &Pixmap, top: f64, bottom: f64) {
        let (pw, ph) = (pm.width() as usize, pm.height() as usize);
        let far = rustgis_map::camera::FAR;
        // A row's worth of slack each way for sampling at the edges.
        let row = |y: f64| ((y * self.k.1).floor().max(0.0) as usize).min(ph);
        let (r0, r1) = (row(top - 1.0 / self.k.1), (row(bottom + 2.0 / self.k.1)).min(ph));
        let out = pm.pixels_mut();
        let span = r0 * pw..r1.max(r0) * pw;
        for (i, filled) in self.filled.iter_mut().enumerate().take(span.end).skip(span.start) {
            if *filled {
                continue;
            }
            let (x, y) = ((i % pw) as f64 + 0.5, (i / pw) as f64 + 0.5);
            let Some((m, depth)) = self.look.at(x / self.k.0, y / self.k.1) else { continue };
            let Some(ground) = sample_band(v, pic, m) else { continue };
            // Fog from halfway to the reach.
            let t = ((depth - far * 0.5) / (far * 0.5)).clamp(0.0, 1.0) as f32;
            if let Some(dst) = out.get_mut(i) {
                *dst = premultiplied(mix(ground, self.fog, t * t * (3.0 - 2.0 * t)));
            }
            *filled = true;
        }
    }

    /// Fills what no band covered: the sky, and fog on ground past every band.
    fn finish(&self, pm: &mut Pixmap) {
        let pw = pm.width() as usize;
        let out = pm.pixels_mut();
        for (i, dst) in out.iter_mut().enumerate() {
            if self.filled.get(i).copied().unwrap_or(true) {
                continue;
            }
            let (x, y) = self.point(i % pw.max(1), i / pw.max(1));
            *dst = premultiplied(match self.look.at(x, y) {
                Some(_) => self.fog,
                None => mix(self.sky, self.fog, (y / self.sky_y).clamp(0.0, 1.0) as f32),
            });
        }
    }
}

fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// A premultiplied pixel from 0–255 premultiplied channels.
fn premultiplied(c: [f32; 4]) -> tiny_skia::PremultipliedColorU8 {
    let a = c[3].clamp(0.0, 255.0);
    let ch = |v: f32| v.clamp(0.0, a).round() as u8;
    tiny_skia::PremultipliedColorU8::from_rgba(ch(c[0]), ch(c[1]), ch(c[2]), a.round() as u8)
        .unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT)
}

/// The colour (premultiplied, 0–255) of band picture `pm`, drawn for `v`, at Mercator point
/// `m`, sampled bilinearly; `None` outside it.
fn sample_band(v: &View, pm: &Pixmap, m: Coord) -> Option<[f32; 4]> {
    let (bw, bh) = (pm.width() as f64, pm.height() as f64);
    let (sx, sy) = v.camera.to_screen(m, v.width, v.height);
    let (fx, fy) = (sx * bw / v.width.max(1e-9) - 0.5, sy * bh / v.height.max(1e-9) - 0.5);
    if !(fx >= -0.5 && fy >= -0.5 && fx <= bw - 0.5 && fy <= bh - 0.5) {
        return None;
    }
    let (x0, y0) = (fx.floor().max(0.0), fy.floor().max(0.0));
    let (tx, ty) = ((fx - x0).clamp(0.0, 1.0) as f32, (fy - y0).clamp(0.0, 1.0) as f32);
    let (x0, y0) = (x0 as usize, y0 as usize);
    let (x1, y1) = ((x0 + 1).min(pm.width() as usize - 1), (y0 + 1).min(pm.height() as usize - 1));
    let px = pm.pixels();
    let at = |x: usize, y: usize| px.get(y * pm.width() as usize + x).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]);
    let (a, b, c, d) = (at(x0, y0)?, at(x1, y0)?, at(x0, y1)?, at(x1, y1)?);
    Some(std::array::from_fn(|i| {
        let top = f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * tx;
        let bottom = f32::from(c[i]) + (f32::from(d[i]) - f32::from(c[i])) * tx;
        top + (bottom - top) * ty
    }))
}

/// A view turned to a bearing, on the CPU: the map is drawn facing north over the box around
/// the turned view, then turned into place. Labels are placed in the turned view and drawn
/// upright, as MapLibre keeps them.
fn render_turned(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    record: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<Rendered> {
    let (bw, bh) = view.camera.rotated_size(view.width, view.height);
    let north = View { width: bw.ceil() + 2.0, height: bh.ceil() + 2.0, camera: Camera { bearing: 0.0, ..view.camera }, ..*view };
    let Some(RenderOutput::Cpu(mut r)) =
        render_frame(map, &north, full_res_rasters, Backend::Cpu, Labels::Turned(view), record, failed_source, env)
    else {
        return None;
    };
    // A recorded north-up frame is placed turned as it is: its vectors turn with it.
    let recorded = r.recorded.take();
    let (pw, ph) = recorded.as_ref().map_or((r.pixmap.width(), r.pixmap.height()), |c| (c.width(), c.height()));
    let (w, h) = view.pixel_size();
    let mut pm = if recorded.is_some() { Canvas::recording(w, h)? } else { Canvas::new(w, h)? };
    // Physical pixels per logical point of each frame (the north-up one may have been capped
    // at MAX_SIDE).
    let k_out = w as f64 / view.width.max(1e-9);
    let k_in = pw as f64 / north.width.max(1e-9);
    let s = k_out / k_in.max(1e-9);
    let b = view.camera.bearing.to_radians();
    let (c, n) = (b.cos() * s, b.sin() * s);
    let (iw, ih) = (pw as f64 / 2.0, ph as f64 / 2.0);
    let (tx, ty) = (w as f64 / 2.0 - (c * iw + n * ih), h as f64 / 2.0 - (c * ih - n * iw));
    let t = Transform::from_row(c as f32, -n as f32, n as f32, c as f32, tx as f32, ty as f32);
    match recorded {
        Some(child) => pm.place(child, t, 1.0, rustgis_map::effects::Blend::Normal, None),
        None => {
            let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
            pm.draw_pixmap(0, 0, r.pixmap.as_ref(), &paint, t, None);
        }
    }
    for l in &r.labels {
        if let Some(icon) = &l.icon {
            draw_icon(&mut pm, icon, view.pixels_per_point as f32);
        }
    }
    if pm.is_recording() {
        return Some(Rendered { pixmap: Pixmap::new(1, 1)?, recorded: Some(pm), ..r });
    }
    Some(Rendered { pixmap: pm.into_pixmap(), ..r })
}

thread_local! {
    /// The terrain's water the bands of a tilted view, and of its drape, draw their Shaded Relief
    /// with (#1915), taken from the ground the whole view lies on ([`BandWater`]): each band at
    /// its own camera would read the shores again (over elevation tiles, at its own zoom), and
    /// could get another level than the ground's once shore tiles land between two bands.
    /// `None` when no view set it; `Some(None)` when the view has no water.
    static BAND_WATER: std::cell::RefCell<Option<Option<std::sync::Arc<terrain::Water>>>> = const { std::cell::RefCell::new(None) };
}

/// The band of a tilted view a GPU frame is drawn for ([`gpu_turned`]), so the frame cuts its
/// layers into tiles of that band's ground ([`mesh_tiles::Tiling::band`]).
#[derive(Clone, Copy)]
struct GpuBand {
    band: rustgis_map::camera::Band,
    /// Which of the view's bands it is, nearest first: its layers' meshes are kept for the next
    /// frame's band in the same place ([`layer_meshes::BandMade`]).
    slot: usize,
    /// How many times as wide as tessellated the shader draws a stroke at the band's far edge:
    /// it widens strokes by their depth (`vs_mesh`), from the tilted view's scale, while the band
    /// tessellates them at its own (that of its near edge, or coarser).
    grow: f64,
    /// And how much more past the far edge, per map unit there and per map unit a stroke reaches
    /// as tessellated ([`mesh_tiles::Tiling::spread`]).
    spread: f64,
    /// How far past its ground a tile on its edge holds features ([`mesh_tiles::Tiling::margin`]).
    margin: f64,
    /// The mesh vertices the bands before it took of the scene's budget ([`mesh::layer_room`]):
    /// the bands are one scene. The frame adds its own.
    meshed: usize,
}

thread_local! {
    /// The band a GPU frame of a tilted view is being drawn for ([`GpuBand`]); `None` for any
    /// other frame.
    static GPU_BAND: std::cell::Cell<Option<GpuBand>> = const { std::cell::Cell::new(None) };
    /// The mesh vertices the last tilted GPU scene's bands took together.
    #[cfg(test)]
    static TILTED_MESHED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Holds [`GPU_BAND`] while a tilted view's bands are drawn on the GPU, and puts back what was
/// there when dropped (also when a band panics).
struct GpuBandHeld(Option<GpuBand>);

impl GpuBandHeld {
    fn hold() -> GpuBandHeld {
        GpuBandHeld(GPU_BAND.with(|b| b.take()))
    }
}

impl Drop for GpuBandHeld {
    fn drop(&mut self) {
        let kept = self.0.take();
        GPU_BAND.with(|b| b.set(kept));
    }
}

/// Holds [`BAND_WATER`] while a tilted view's bands are drawn, and puts back what was there when
/// dropped (also when a band panics).
struct BandWater(Option<Option<std::sync::Arc<terrain::Water>>>);

impl BandWater {
    fn set(water: Option<std::sync::Arc<terrain::Water>>) -> BandWater {
        BandWater(BAND_WATER.with(|w| w.replace(Some(water))))
    }
}

impl Drop for BandWater {
    fn drop(&mut self) {
        let kept = self.0.take();
        BAND_WATER.with(|w| *w.borrow_mut() = kept);
    }
}

thread_local! {
    /// The sun glint on the terrain's water (#1915) the bands of the tilted view being drawn add to
    /// their frames ([`render_tilted`], [`render_tilt_drape`]): worked out once for the view, whose
    /// eye it shines toward, not for each band's own camera. Both draw their bands one after
    /// another on the thread that sets it: a band drawn on another thread would get no glint.
    static TILT_GLINT: std::cell::RefCell<Option<std::rc::Rc<terrain::Glint>>> = const { std::cell::RefCell::new(None) };
}

/// The glint the bands of a tilted view add to their frames while it lives (see [`TILT_GLINT`]);
/// the one before is put back when it is dropped, on every way out of drawing the view.
struct TiltGlint(Option<std::rc::Rc<terrain::Glint>>);

impl TiltGlint {
    fn set(glint: Option<terrain::Glint>) -> TiltGlint {
        TiltGlint(TILT_GLINT.with(|g| g.replace(glint.map(std::rc::Rc::new))))
    }
}

impl Drop for TiltGlint {
    fn drop(&mut self) {
        let kept = self.0.take();
        TILT_GLINT.with(|g| g.replace(kept));
    }
}

/// Leaves out of `rows` the features of `dataset` entirely beyond `d` metres of `centre` (the
/// map's view distance, lon/lat): one reaching into it (its box's nearest point within the
/// distance) is kept, one with no geometry isn't.
#[expect(
    clippy::disallowed_methods,
    reason = "View Clipping's draw distance, tested for each feature every frame: a cut-off, not a measurement, within 0.6% of the ellipsoid's at its edge; the renderer and the map view test it alike"
)]
pub(crate) fn within_view_distance(rows: &mut [bool], dataset: &rustgis_data::Dataset, centre: Coord, d: f64) {
    // Each box in longitude/latitude, from the dataset's own coordinates: none is drawn when they
    // can't be converted, as `Layer::projected_in` draws none.
    let to = dataset.lonlat_conversion().ok();
    for (r, keep) in rows.iter_mut().enumerate() {
        if *keep {
            let e = dataset
                .features
                .get(r)
                .and_then(|f| f.geometry.as_ref())
                .and_then(|g| to.as_ref().map(|t| t.feature_extent(&g.extent())))
                .filter(|e| !e.is_empty());
            *keep = e.is_some_and(|e| {
                let near = Coord::new(centre.x.clamp(e.min_x, e.max_x), centre.y.clamp(e.min_y, e.max_y));
                rustgis_geom::haversine_m(centre, near) <= d
            });
        }
    }
}

/// The terrain's water a frame's Shaded Relief layers draw flat at its level with the even light
/// of flat ground (#1915), and whether shore tiles it was read from are still on their way (see
/// [`frame_water`]). `None` without water or with no Shaded Relief layer drawn at `scale`.
fn relief_water(map: &Map, view: &View, labels_to: &Labels, scale: f64) -> Option<(std::sync::Arc<terrain::Water>, bool)> {
    map.view.terrain.as_ref()?.water.as_ref()?;
    let relief = map.layers.iter().any(|l| {
        l.visible
            && map.draws_at(l, scale)
            && l.raster.as_ref().is_some_and(|r| matches!(r.style.renderer, rustgis_map::RasterRenderer::ShadedRelief { .. }))
    });
    if !relief {
        return None;
    }
    frame_water(map, view, labels_to)
}

/// The terrain's water a frame is drawn over (#1915), and whether shore tiles it was read from
/// are still on their way: a band of a tilted view or drape takes the whole view's
/// ([`BAND_WATER`]); another frame reads it for the view it stands in for.
fn frame_water(map: &Map, view: &View, labels_to: &Labels) -> Option<(std::sync::Arc<terrain::Water>, bool)> {
    map.view.terrain.as_ref()?.water.as_ref()?;
    if matches!(labels_to, Labels::Tilted(..) | Labels::Shared)
        && let Some(water) = BAND_WATER.with(|w| w.borrow().clone())
    {
        // The view waits for its own ground's tiles.
        return water.map(|w| (w, false));
    }
    let camera = match labels_to {
        Labels::Turned(to) | Labels::Tilted(to, _) => &to.camera,
        Labels::Own | Labels::Shared => &view.camera,
    };
    let ground = terrain::Ground::of(map, camera)?;
    let pending = ground.pending();
    ground.water().cloned().map(|w| (w, pending))
}

/// The see-through layers a GPU scene draws as pictures of their own, which the GPU places at
/// the layer's opacity: those of normal blend and no mask, the first this many in the drawing
/// order, on a map with no layer or tile layer of another blend (which blends with the picture
/// being drawn under it). The others are composited into the picture being drawn, as a blended
/// or masked layer is. A layer of its own is drawn once while only its transparency changes (`frame_cache`), but
/// each is a picture of the whole view to upload and keep on the GPU, and it can split the
/// picture under and over it in two; so a few, not every one.
const GPU_ALONE: usize = 2;

/// Gives the pictures among `cmds` at the places `kept` names that hold the same pixels as the
/// picture kept for that place (a checkpoint's, drawn on by nothing since) that very picture,
/// shared, and forgets the places `cmds` has reached: a scene started from a checkpoint draws
/// its picture from the texture uploaded for it, and a scene kept draws the one its checkpoint
/// holds. The pictures are compared only once each, when the scene's next picture comes.
fn share_kept_pictures(cmds: &mut [gpu_scene::DrawCmd], kept: &mut Vec<(usize, std::sync::Arc<Pixmap>)>) {
    kept.retain(|(at, p)| {
        let Some(c) = cmds.get_mut(*at) else { return true };
        if let gpu_scene::DrawCmd::Image { pixmap, opacity } = c
            && *opacity == 1.0
            && !std::sync::Arc::ptr_eq(pixmap, p)
            && pixmap.data() == p.data()
        {
            *pixmap = std::sync::Arc::clone(p);
        }
        false
    });
}

/// Whether a GPU scene's commands hold a picture drawn on the CPU.
fn holds_picture(cmds: &[gpu_scene::DrawCmd]) -> bool {
    cmds.iter().any(|c| matches!(c, gpu_scene::DrawCmd::Image { .. }))
}

/// Whether a frame of `map` for `view` can start from a kept picture and keep its own
/// ([`frame_cache`]): flat and north-up, with no layer drawing from another (a mask, the swipe,
/// labels turned square to another layer's lines or curved along a guide layer, terrain water).
fn keeps_pictures(map: &Map, view: &View) -> bool {
    view.camera.bearing == 0.0
        && view.camera.pitch == 0.0
        && !map.projection.is_globe()
        && map.swipe.is_none()
        && map.view.terrain.as_ref().is_none_or(|t| t.water.is_none())
        && map
            .layers
            .iter()
            .all(|l| l.mask.is_none() && l.raster_mask.is_none() && l.labels.in_order().all(|c| c.square_to.is_none() && c.guide.is_none()))
}

/// Draws one north-up frame. `labels_to` says where its labels go: a turned or tilted view the
/// frame stands in for places them itself (and draws their icons). `full_res_rasters` marks an
/// export, which draws everything as it will stay: rasters at full resolution, and labels in
/// their installed font families, waiting for those to be indexed (`families::find`). A frame on
/// screen passes `false`, and never waits for the index (`families::find_ready`).
/// A fatal streamed read sets `failed_source` to the layer that stopped this frame.
fn render_frame(
    map: &mut Map,
    view: &View,
    full_res_rasters: bool,
    backend: Backend,
    mut labels_to: Labels<'_>,
    record: bool,
    failed_source: &mut Option<u64>,
    env: &Env,
) -> Option<RenderOutput> {
    *failed_source = None;
    let (w, h) = view.pixel_size();
    // Who draws a layer's cast shadows: this map and the layer, by their live identities (a
    // layer's id repeats from map to map: a locator's and its main map's, say).
    let map_instance = map.instance_id();
    // Kept as vectors (`record`) on the CPU, for a flat frame without view effects or a
    // colour-vision simulation it applies (pixel filters over the whole frame; an export,
    // `full_res_rasters`, never simulates colour vision); anything else draws its pixels.
    let record = record
        && !backend.is_gpu()
        && !map.projection.is_globe()
        && map.view.effects.is_none()
        && (full_res_rasters || map.view.color_vision == rustgis_map::view::ColorVision::Normal);
    let mut pm = if record { Canvas::recording(w, h)? } else { Canvas::new(w, h)? };
    // Streamed layers read the view: in the background for the screen, in place for an export
    // (the full-resolution render), which waits for them; only the layers drawn at the view's
    // scale read. A tilted view's bands share its read.
    let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    // The labels a tilted view's bands hand back stand in that view, beside its upright markers:
    // sized, for a reference scale, at its scale rather than the band's.
    let label_scale = match &labels_to {
        Labels::Tilted(to, _) => map.ground_res_at(&to.camera) / rustgis_geom::PIXEL_M,
        _ => scale,
    };
    let style_env = env.at_scale(Some(scale));
    let label_env = env.at_scale(Some(label_scale));
    let data_pending = match labels_to {
        Labels::Tilted(..) | Labels::Shared => false,
        _ => map.sync_sources_in(&view_lonlat(map, view), view_own(map, view).as_ref(), scale, full_res_rasters, env),
    };
    let globe = map.projection.is_globe().then(|| Globe::new(&view.camera, view.width, view.height));
    let (flat, key) = (map.flat(), map.projection.code());
    let custom = matches!(flat, rustgis_map::projection::Flat::Custom(_)) && globe.is_none();
    let _antialias = Antialias::set(!map.view.fast);
    let ctx = Ctx {
        view,
        ppp: view.pixels_per_point as f32,
        wireframe: map.view.wireframe,
        cull: cull_extent(view, CULL_MARGIN),
        globe,
        sprites: Default::default(),
        bursts: Default::default(),
    };
    // The Gpu backend draws flat, effect-free frames; anything else stays on the CPU pixmap.
    let gpu = backend.is_gpu()
        && globe.is_none()
        && map.view.effects.is_none()
        && map.view.color_vision == rustgis_map::view::ColorVision::Normal;
    // The effective backend: the Gpu arm at the end only runs when the frame is compatible.
    let backend = if gpu { backend } else { Backend::Cpu };
    // GPU draw commands; between them, tiny-skia-only content accumulates in `pm` and is
    // flushed as ordered Image commands (`flush_acc`, gated by `cpu_dirty`).
    let mut cmds: Vec<gpu_scene::DrawCmd> = Vec::new();
    // Map units per physical pixel: the decimation threshold scale (`Ctx::ring_path`'s 0.35 px
    // rule is applied in screen space) and the stroke shader's width scale.
    let map_per_px = view.camera.res / view.pixels_per_point;
    // On the globe nothing is culled by the flat extent: the horizon clips instead.
    let visible = |e: &Extent| match &globe {
        Some(g) => g.may_see(e),
        None => e.intersects(&ctx.cull),
    };
    // GPU meshes reach further (`GPU_CULL_MARGIN`), so the camera fast path can move them.
    let mesh_cull = cull_extent(view, GPU_CULL_MARGIN);
    // A flat view cuts its layers into tiles of the cull. A tilted view's bands are drawn as flat
    // views (their cameras look straight down) for the shader to tilt, so they're told apart by
    // what their labels are for. A GPU band (`gpu_turned`) is cut into tiles of its own ground,
    // its strokes' reach grown by their depth, which the shader widens them by (`GpuBand`); a
    // view drawn tilted whole, or a drape's band, keeps one mesh a layer.
    let band = if gpu && matches!(labels_to, Labels::Tilted(..)) { GPU_BAND.with(std::cell::Cell::get) } else { None };
    let tilted =
        view.camera.pitch != 0.0 || matches!(labels_to, Labels::Shared) || (matches!(labels_to, Labels::Tilted(..)) && band.is_none());
    let mesh_tiled = (!tilted).then_some(&mesh_cull);
    let mesh_visible = |e: &Extent| match &globe {
        Some(g) => g.may_see(e),
        None => e.intersects(&mesh_cull),
    };
    // A screen scene, or a tilted view's band, keeps each layer's mesh for the next of the same
    // view, and takes those still standing (see `layer_meshes`): the map's projection, which the
    // meshes are in, when it does.
    layer_meshes::let_go();
    let mesh_projection =
        (gpu && !full_res_rasters && (matches!(labels_to, Labels::Own) || band.is_some())).then(|| map.projection.clone());
    // The meshes this scene takes and keeps stay kept while it is drawn.
    let _mesh_scene = mesh_projection.is_some().then(layer_meshes::Scene::begin);
    // Bottom first; a higher depth priority draws later (on top) whatever the order.
    let mut order: Vec<usize> = (0..map.layers.len()).rev().collect();
    order.sort_by_key(|i| map.layers.get(*i).map_or(0, |l| l.priority));
    // The worldview read once: the frame's key, the outline and its level must be of the same
    // one, though another thread may switch it mid-frame.
    let worldview = sample_data::view();
    // Whether see-through layers may be drawn as pictures of their own (see `GPU_ALONE`): not on a
    // map with a layer or tile layer of another blend, which blends with the picture under it,
    // which must then hold what a see-through layer drew there.
    let normal = rustgis_map::effects::Blend::Normal;
    let alone_allowed = gpu && !map.layers.iter().any(|l| l.blend != normal) && !map.tiles.iter().any(|t| t.blend != normal);
    // A screen frame starts from the picture kept of the last one, under its first changed layer
    // (see `frame_cache`), and keeps its own: a GPU scene's, with its commands so far.
    let mut cached = (!pm.is_recording()
        && !full_res_rasters
        && matches!(labels_to, Labels::Own)
        && frame_cache::fits(w, h)
        && keeps_pictures(map, view))
    .then(|| {
        let frame = frame_cache::Frame {
            backend,
            alone: alone_allowed,
            map: rustgis_map::look::MapLook::of(map),
            view: *view,
            style_env: style_env.clone(),
            label_env: label_env.clone(),
            tiles: (!map.tiles.is_empty() || map.view.terrain.is_some()).then(rustgis_tiles::cache::generation),
            sources: map.layers.iter().any(|l| l.source.is_some()).then(rustgis_map::source::generation),
            // Only when drawn: asking for an outline not at hand says so in the log.
            worldview: map.draws_world_outline().then(|| (worldview, world_of(worldview).len())),
            // Whether they were indexed so far, without indexing them for a map with no text.
            fonts: families::installed_now().is_some(),
            font_generation: fonts::font_generation(),
            layers: map.layers.len(),
            tokens: map.layers.iter().any(|l| l.graphics).then(|| {
                let t = rustgis_map::graphics::TokenValues::of(map, scale);
                (t.now / 60, t.layers)
            }),
            tile_slots: map.tile_slots(),
        };
        // By id and place in the list, which labels take their priority from.
        let looks = order
            .iter()
            .filter_map(|i| Some(((map.layers.get(*i)?.id, *i), rustgis_map::look::LayerLook::of(map.layers.get(*i)?))))
            .collect();
        frame_cache::plan(frame, looks, u64::from(w) * u64::from(h))
    });
    let start = cached.as_ref().map_or(0, |p| p.start);
    // A frame with no kept picture to start from draws what lies under its layers.
    let cold = cached.as_ref().is_none_or(|p| p.restored.is_none());
    let mut captured: Option<(usize, frame_cache::Checkpoint)> = None;
    // The layer kept alone (`frame_cache::Alone`): its picture once composited, and the rest once
    // it is done.
    let alone_at = cached.as_ref().and_then(|p| p.alone_at);
    let mut drawn_alone: Option<(usize, std::sync::Arc<Pixmap>)> = None;
    let mut captured_alone: Option<(usize, frame_cache::Alone)> = None;
    // The label candidates each layer drawn gives the frame, kept for the next (see `frame_cache`).
    let mut layer_labels: frame_cache::LayerLabels = Vec::new();
    // What they take ([`Candidate::bytes`]).
    let mut layer_label_bytes = 0;
    // Kept only as drawn in full so far: tiles still to come, to draw, or to ask for again after
    // a failure are drawn again rather than restored as they stood.
    let complete = |t: &tiles::TileOutput| {
        !t.pending && t.errors.is_empty() && t.partial.is_empty() && t.pending_in_place.is_empty() && rustgis_tiles::lacking().is_none()
    };

    // Basemap.
    let (water, land, outline, _) = map.palette();
    match &globe {
        Some(g) => globe_backdrop(pm.pixels(), g, water, space(view, map), view.pixels_per_point as f32),
        None if !gpu => pm.fill(tiny_skia::Color::from_rgba8(water.r(), water.g(), water.b(), 255)),
        // The Gpu scene carries the water backdrop as its clear colour instead — an
        // always-full-screen Image here would poison `has_images` and kill the camera
        // fast path.
        None => {}
    }
    // Set when tiny-skia actually rasterizes into the accumulator.
    let mut cpu_dirty = false;
    // The GPU scene's mesh vertices so far, against its budget: a layer may take more than its
    // own limit only from what is left (`mesh::layer_room`).
    let scene_budget = if backend.is_gpu() { mesh::scene_vertices() } else { 0 };
    // A tilted view's band adds to what the bands before took: they are one scene.
    let mut scene_meshed = band.map_or(0, |b| b.meshed);
    // The pictures flushed so far, as the CPU fallback counts them (see `Runs`).
    let mut runs = Runs::default();
    // The see-through layers drawn as pictures of their own so far (see `GPU_ALONE`); none unless
    // `alone_allowed`.
    let mut gpu_alone = if alone_allowed { 0 } else { GPU_ALONE };
    // A GPU frame standing in for a turned or tilted view ([`gpu_turned`]) is of no use with a
    // picture in it: that view is then drawn on the CPU whole. So it stops at the first layer
    // that would leave one, rather than draw the rest (#2540).
    let pictureless = backend.is_gpu() && matches!(labels_to, Labels::Turned(_) | Labels::Tilted(..));
    // Set when such a frame stops that way.
    let mut declined = false;
    // A frame started from a kept picture has its basemap and the tile layers under its layers.
    if cold && map.draws_world_outline() {
        let fill = paint(land, 1.0);
        let stroke = (outline.a() > 0).then(|| (paint(outline, 1.0), 0.6));
        let custom_world = custom.then(|| world_in(worldview, &flat, &key));
        let outlines: &Vec<Geometry> = match (&globe, &custom_world) {
            (Some(_), _) => world_lonlat_of(worldview),
            (None, Some(w)) => w,
            (None, None) => world_of(worldview),
        };
        // A detailed outline on the flat map is drawn at the level of detail for the zoom, and
        // only its parts in view (#1750).
        // An outline not at hand yet (`world_of` said so) isn't looked up again.
        let levelled =
            (globe.is_none() && !custom && !outlines.is_empty()).then(|| outline_level(worldview, outline_level_for(map_per_px))).flatten();
        for c in levelled.unwrap_or_default() {
            if !visible(&c.extent) {
                continue;
            }
            let polys: &[Vec<Vec<Coord>>] = match (&c.simplified, outlines.get(c.index)) {
                (Some(p), _) => p,
                (None, Some(Geometry::Polygon(p))) => p,
                _ => continue,
            };
            // The GPU backend tessellates a country in view whole (its mesh moves with the camera,
            // `GPU_CULL_MARGIN`): the level's fewer vertices help it, the per-part culling doesn't.
            if gpu {
                flush_acc(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs)?;
                if mesh::collect_basemap(&mut cmds, polys, &c.extent, land, outline, ctx.ppp, map_per_px).is_ok() {
                    continue;
                }
                // Lyon refused, or it's too large for f32 this far in: tiny-skia still draws it.
                cpu_dirty = true;
            }
            // A country whose parts are all in view is one path; otherwise only those in view are drawn.
            if c.parts.iter().all(&visible) {
                ctx.polygon(&mut pm, polys, Some(fill.clone()), stroke.clone());
                continue;
            }
            for (part, e) in polys.iter().zip(&c.parts) {
                if visible(e) {
                    ctx.polygon(&mut pm, std::slice::from_ref(part), Some(fill.clone()), stroke.clone());
                }
            }
        }
        let outlines: &[Geometry] = if levelled.is_some() { &[] } else { outlines };
        for g in outlines {
            if let Geometry::Polygon(polys) = g
                && visible(&g.extent())
            {
                let mut tessellated = false;
                if gpu {
                    flush_acc(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs)?;
                    tessellated = mesh::collect_basemap(&mut cmds, polys, &g.extent(), land, outline, ctx.ppp, map_per_px).is_ok();
                }
                if gpu && !tessellated {
                    // Lyon refused, or it's too large for f32 this far in: tiny-skia still draws it.
                    ctx.polygon(&mut pm, polys, Some(fill.clone()), stroke.clone());
                    cpu_dirty = true;
                } else if !gpu {
                    ctx.polygon(&mut pm, polys, Some(fill.clone()), stroke.clone());
                }
            }
        }
    }
    // The graticule's lines: with the basemap, under the layers and web tile layers, or over them
    // all (`graticule_on_top`), still under the labels.
    let grat = map.graticule_rgba();
    macro_rules! draw_graticule {
        () => {{
            if map.graticule && grat.a() > 0 {
                let p = paint(grat, 1.0);
                // A measured, UTM or MGRS graticule's lines (#1042), else latitudes and longitudes; the
                // MGRS grid's grid zone designations and 100 km lines (`major`) are drawn heavier.
                let (major, grid) = match mapgrid::lines(map, view) {
                    Some(g) => (g.major, Some(g.minor)),
                    None => (Vec::new(), None),
                };
                let step = if view.camera.res > 8000.0 {
                    30.0
                } else if view.camera.res > 2000.0 {
                    15.0
                } else if view.camera.res > 400.0 {
                    5.0
                } else {
                    1.0
                };
                let (lat_max, lat_min) = if globe.is_some() { (90.0, -90.0) } else { (85.0, -85.0) };
                let lines = grid.unwrap_or_else(|| {
                    let mut lines = Vec::new();
                    let mut lon = -180.0;
                    while lon <= 180.0 {
                        lines.push((0..=36).map(|i| Coord::new(lon, lat_min + (lat_max - lat_min) * i as f64 / 36.0)).collect::<Vec<_>>());
                        lon += step;
                    }
                    let mut lat = -90.0 + step;
                    while lat < 90.0 {
                        lines.push((0..=72).map(|i| Coord::new(-180.0 + i as f64 * 5.0, lat)).collect::<Vec<_>>());
                        lat += step;
                    }
                    lines
                });
                let project = |lines: Vec<Vec<Coord>>| -> Vec<Vec<Coord>> {
                    if globe.is_some() {
                        lines
                    } else if custom {
                        // Parallels are cut at the map's edge like any line (#209).
                        match flat.project(&Geometry::Line(lines)) {
                            Geometry::Line(parts) => parts,
                            _ => Vec::new(),
                        }
                    } else {
                        lines.into_iter().map(|l| l.into_iter().map(lonlat_to_merc).collect()).collect()
                    }
                };
                let (lines, major) = (project(lines), project(major));
                // The minor lines, then the major ones over them. An empty set (an MGRS view
                // zoomed out has only major lines) draws nothing: no CPU image in the GPU scene.
                for (lines, width) in [(lines, 0.6f32), (major, 1.2)] {
                    if lines.is_empty() {
                        continue;
                    }
                    if gpu {
                        let mut e = Extent::EMPTY;
                        for l in &lines {
                            for c in l {
                                e.expand(*c);
                            }
                        }
                        flush_acc(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs)?;
                        let tessellated =
                            !e.is_empty() && mesh::collect_graticule(&mut cmds, &lines, &e, grat, width, ctx.ppp, map_per_px).is_ok();
                        if !tessellated {
                            ctx.line(&mut pm, &lines, &p, width);
                            cpu_dirty = true;
                        }
                    } else {
                        ctx.line(&mut pm, &lines, &p, width);
                    }
                }
            }
        }};
    }
    // Under the layers, it's in the picture a warm frame starts from (see `frame_cache`).
    if cold && !map.graticule_on_top {
        draw_graticule!();
    }

    // Web tile layers, at their places in the drawing order (#808): those under all the map's
    // layers here, over the built-in basemap and its graticule; the others over their layer.
    let tile_labels = !map.label_display.paused && map.label_lock.is_none();
    let mut tile_out = tiles::TileOutput::default();
    // Each tile layer's place, worked out once a frame.
    let tile_slots = map.tile_slots();
    macro_rules! draw_tiles {
        ($over:expr) => {{
            let over: Option<u32> = $over;
            let which: Vec<usize> = tile_slots.iter().enumerate().filter(|(_, s)| **s == over).map(|(i, _)| i).collect();
            if !which.is_empty() {
                let tile_place = match &globe {
                    Some(g) => raster::Place::Globe(g),
                    None => raster::Place::Flat(&flat, &key),
                };
                let drawn = |t: &&rustgis_map::TileLayer| t.draws();
                let shown = which.iter().filter_map(|i| map.tiles.get(*i)).filter(drawn).any(|t| t.opacity > 0.0);
                // Hidden tile layers draw nothing: marking dirty anyway would emit an empty
                // full-screen Image command (a pointless upload, and it poisons the camera fast
                // path's `has_images`). On the GPU raster tile layers are placed as tiles, which
                // move with the camera.
                let tile_gpu = (gpu && shown).then_some(tiles::Gpu {
                    cmds: &mut cmds,
                    dirty: &mut cpu_dirty,
                    runs: &mut runs,
                    // A tilted view's bands are drawn at their own densities: their tiles as pictures.
                    meshes: !matches!(labels_to, Labels::Tilted(..)),
                    // Only a frame for the view itself (not a turned or tilted view's north-up stand-in).
                    live: backend == Backend::GpuLive && matches!(labels_to, Labels::Own),
                });
                let blended = |i: &usize| map.tiles.get(*i).is_some_and(|t| t.blend != rustgis_map::effects::Blend::Normal);
                if pm.is_recording() && which.iter().any(blended) {
                    // A recording's pixels hold nothing of the vectors under them, so a blended
                    // tile layer is drawn alone (over nothing its blend leaves it as it is) and
                    // placed with its blend; the others go on the pixels, each in its turn.
                    for i in which.iter().rev() {
                        let one = std::slice::from_ref(i);
                        if blended(i) {
                            let Some(mut own) = Pixmap::new(w, h) else { continue };
                            tile_out.add(tiles::draw(&mut own, map, one, view, tile_place, tile_labels, None));
                            let blend = map.tiles.get(*i).map_or(tiny_skia::BlendMode::SourceOver, |t| blend_mode(t.blend));
                            pm.draw_pixmap(
                                0,
                                0,
                                own.as_ref(),
                                &PixmapPaint { blend_mode: blend, ..PixmapPaint::default() },
                                Transform::identity(),
                                None,
                            );
                        } else {
                            tile_out.add(tiles::draw(pm.pixels(), map, one, view, tile_place, tile_labels, None));
                        }
                    }
                } else {
                    tile_out.add(tiles::draw(pm.pixels(), map, &which, view, tile_place, tile_labels, tile_gpu));
                }
                if !gpu {
                    cpu_dirty |= which.iter().filter_map(|i| map.tiles.get(*i)).any(|t| t.draws());
                }
            }
        }};
    }
    if cold {
        draw_tiles!(None);
    }

    // Layers, bottom first.
    let mut label_candidates: Vec<Candidate> = Vec::new();
    let mut label_obstacles: Vec<Obstacle> = Vec::new();
    // How many obstacles a frame may hold, asked of the system once a frame, when a layer needs it.
    let mut obstacle_room: Option<usize> = None;
    // What the bands before this one in a tilted view left in its list: this band's room is the rest.
    let obstacles_before = match &labels_to {
        Labels::Tilted(_, out) => out.obstacles.len(),
        _ => 0,
    };
    let display = map.label_display;
    if !display.locked {
        map.label_lock = None;
        map.label_lock_line_anchors.clear();
    }
    let lock: Option<std::collections::HashMap<rustgis_map::LabelKey, rustgis_map::LockedPlace>> =
        map.label_lock.as_ref().map(|v| v.iter().copied().collect());
    // The classes of features with a label locked (any of its repeats), to pass the rest over early.
    let locked_classes: Option<std::collections::HashSet<(u32, u64, usize)>> =
        lock.as_ref().map(|k| k.keys().map(|&(l, r, c, _)| (l, r, c)).collect());
    let distance = viewing_distance(map.ground_res_at(&view.camera), view.height);
    // Graphics text: always drawn, and other labels keep clear of it.
    let mut fixed_labels: Vec<PlacedLabel> = Vec::new();
    // The pictures a GPU scene was drawing when its checkpoints were taken, by the place among
    // its commands the next picture comes: when that is the same picture, it is the one kept
    // (`share_kept_pictures`), whose texture is on the GPU already.
    let mut kept_pictures: Vec<(usize, std::sync::Arc<Pixmap>)> = Vec::new();
    if let Some(c) = cached.as_ref().and_then(|p| p.restored.as_ref()) {
        pm = match &c.pixels {
            Some(p) => Canvas::from_pixmap(Pixmap::clone(p)),
            None => Canvas::new(w, h)?,
        };
        // A GPU scene's commands so far, sharing their data (and so the GPU's textures and
        // buffers) with the scene kept, and the picture it was drawing then.
        if let Some(g) = &c.gpu {
            cmds = g.cmds();
            gpu_alone = g.alone;
            runs = g.runs;
            // The layers below took their share of the scene's budget.
            scene_meshed = g.meshed;
            cpu_dirty = c.pixels.is_some();
            kept_pictures.extend(c.pixels.iter().map(|p| (cmds.len(), std::sync::Arc::clone(p))));
        }
        // What the layers below left for those above: the sprites drawn, the shapeburst budget.
        ctx.sprites.borrow_mut().clone_from(&c.sprites);
        ctx.bursts.set(c.bursts);
        label_candidates.clone_from(&c.candidates);
        label_obstacles.clone_from(&c.obstacles);
        fixed_labels.clone_from(&c.fixed);
        tile_out = c.tiles.clone();
    }
    let tokens = rustgis_map::graphics::TokenValues::of(map, scale);
    let n_layers = map.layers.len();
    // Masks: layers shown only inside another layer's polygons or where a raster's values say,
    // or left of the swipe divider.
    let masks = layer_masks(map, &ctx, w, h, &flat, &key, scale, full_res_rasters, failed_source)?;
    // The lines point labels are turned square to (#2263), on the screen.
    // Of those held in another system, the ids, noted read once a label is squared to them.
    let mut square_held = std::collections::HashMap::new();
    let square_lines = square_lines(map, &ctx, &flat, &mut square_held);
    // And the lines labels are curved along (#2262).
    let guide_lines = guide_lines(map, &ctx, &flat, &key, scale, distance);
    // The view's centre in longitude/latitude from the map's own coordinates (Web Mercator or
    // the map's system); none, so nothing is clipped, where the projection has no place there.
    let clip = map.view.clip_distance.and_then(|d| Some((map.to_lonlat(view.camera.center)?, d)));
    // Each layer group's visibility, scale range and transparency apply to its layers, its
    // subgroups' too (#413, #836).
    let held = map.held_by_group(scale);
    let group_opacity = map.group_opacities();
    // The point layers whose markers stand up over a tilted view (`upright_markers`) rather than
    // lie in its bands.
    let upright: std::collections::HashSet<u32> = match labels_to {
        Labels::Tilted(..) | Labels::Shared => map.layers.iter().filter(|l| stands_up(map, l)).map(|l| l.id).collect(),
        _ => Default::default(),
    };
    // Extrusion heights are metres on the map's body.
    let body = map.body().ratio();
    // The terrain's water, drawn flat by Shaded Relief.
    let (lake_light, lake_pending) = relief_water(map, view, &labels_to, scale).map_or((None, false), |(w, p)| (Some(w), p));
    // Shore tiles the water's levels wait for: the relief is drawn again once they land.
    tile_out.pending |= lake_pending;
    // The water layer the shore band goes over (#1915), and the band's darkness.
    let shore_of = map
        .view
        .terrain
        .as_ref()
        .and_then(|t| t.water.as_ref())
        .filter(|w| w.shore > 0.0)
        .and_then(|w| Some((map.layer_by_name(&w.layer)?.id, w.shore)));
    // The layer drawn last, whose tile layers go over it before the next.
    let mut below: Option<u32> = None;
    // A frame returning part-way leaves its layer's approximations to no one.
    let _approximating = approximations::LayerScope;
    for (at, li) in order.into_iter().enumerate() {
        // Each layer drawn is a layer of the recording (#1815); what comes between them isn't.
        pm.layer(None);
        // And what it approximates is said under its name (see `approximations`).
        approximations::layer(None);
        // A frame no longer wanted stops between layers (see `cancel`).
        if cancel::requested() {
            break;
        }
        if let Some((a, pixels)) = drawn_alone.take().filter(|_| complete(&tile_out)) {
            let (candidates, fixed, tiles) = (label_candidates.clone(), fixed_labels.clone(), tile_out.clone());
            let (sprites, bursts) = (ctx.sprites.borrow().clone(), ctx.bursts.get());
            let obstacles = label_obstacles.clone();
            captured_alone = Some((a, frame_cache::Alone { pixels, sprites, bursts, candidates, obstacles, fixed, tiles }));
        }
        // What is drawn so far already leaves a picture, waiting or in the scene (see
        // `pictureless`).
        if pictureless && (cpu_dirty || holds_picture(&cmds)) {
            return None;
        }
        // Already in the picture the frame started from, with the tile layers over them.
        if at < start {
            continue;
        }
        if let Some(id) = below.take() {
            draw_tiles!(Some(id));
        }
        // A GPU scene's commands are kept with the picture it is drawing (none while that holds
        // nothing), when they can all be shared.
        if cached.as_ref().is_some_and(|p| p.capture_at == Some(at))
            && complete(&tile_out)
            && let Some(gpu_part) = if gpu {
                share_kept_pictures(&mut cmds, &mut kept_pictures);
                frame_cache::GpuPart::of(&cmds, gpu_alone, runs, scene_meshed).map(Some)
            } else {
                Some(None)
            }
        {
            let pixels = (!gpu || cpu_dirty).then(|| std::sync::Arc::new(pm.pixels().clone()));
            if gpu && let Some(p) = &pixels {
                kept_pictures.push((cmds.len(), std::sync::Arc::clone(p)));
            }
            captured = Some((
                at,
                frame_cache::Checkpoint {
                    pixels,
                    gpu: gpu_part,
                    sprites: ctx.sprites.borrow().clone(),
                    bursts: ctx.bursts.get(),
                    // Over a restored picture, its tiles are as old as that picture.
                    taken: cached.as_ref().and_then(|p| p.restored.as_ref()).map_or_else(web_time::Instant::now, |c| c.taken),
                    candidates: label_candidates.clone(),
                    obstacles: label_obstacles.clone(),
                    fixed: fixed_labels.clone(),
                    tiles: tile_out.clone(),
                },
            ));
        }
        below = map.layers.get(li).map(|l| l.id);
        // The water under the shore band, read only when its layer is drawn; shore tiles on
        // their way leave the frame pending, for the band to be drawn once they land.
        let shore = shore_of
            .filter(|(id, _)| map.layers.get(li).is_some_and(|l| l.id == *id && l.visible && l.in_scale_range(scale) && !held.contains(id)))
            .and_then(|(_, darkness)| {
                let (water, pending) = frame_water(map, view, &labels_to)?;
                tile_out.pending |= pending;
                Some((water, darkness))
            });
        let Some(layer) = map.layers.get_mut(li) else { continue };
        if !layer.visible || !layer.in_scale_range(scale) || held.contains(&layer.id) {
            continue;
        }
        pm.layer_with_id(&layer_name(layer), u64::from(layer.id));
        approximations::layer(Some(&layer.name));
        let opacity = layer.opacity() * group_opacity.get(&layer.id).copied().unwrap_or(1.0);
        let mask = masks.iter().find(|(id, _)| *id == layer.id).map(|(_, m)| m);
        let (blend, layer_blend) = (blend_mode(layer.blend), layer.blend);
        // Drawn on its own and composited when it is see-through, masked or blended.
        let offscreen = opacity < 0.999 || mask.is_some() || layer.blend != rustgis_map::effects::Blend::Normal;
        // On the GPU, a picture of its own placed at its opacity (see `GPU_ALONE`).
        let gpu_own = gpu && offscreen && mask.is_none() && layer.blend == rustgis_map::effects::Blend::Normal && gpu_alone < GPU_ALONE;
        let composite = |pm: &mut Canvas, target: &Pixmap| {
            // A recording keeps the masked layer as a picture cut by its mask, placed with its
            // opacity and blend over the vectors beneath.
            if pm.is_recording()
                && let Some(m) = mask
            {
                let mut cut = target.clone();
                cut.apply_mask(m);
                let paint = PixmapPaint { opacity, blend_mode: blend, ..PixmapPaint::default() };
                pm.draw_pixmap(0, 0, cut.as_ref(), &paint, Transform::identity(), None);
                return;
            }
            pm.draw_pixmap(
                0,
                0,
                target.as_ref(),
                &PixmapPaint { opacity, blend_mode: blend, ..PixmapPaint::default() },
                Transform::identity(),
                mask,
            );
        };
        // The layer the frame started under, kept alone: composited at its opacity now, which is
        // what drawing it would end with (see `frame_cache`).
        if at == start
            && offscreen
            && let Some(a) = cached.as_ref().and_then(|p| p.recombine.as_ref())
        {
            if gpu_own {
                // The same picture as last time, its texture already on the GPU.
                place_alone(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs, std::sync::Arc::clone(&a.pixels), opacity)?;
                gpu_alone += 1;
            } else {
                composite(&mut pm, &a.pixels);
                cpu_dirty = true;
            }
            ctx.sprites.borrow_mut().clone_from(&a.sprites);
            ctx.bursts.set(a.bursts);
            label_candidates.clone_from(&a.candidates);
            label_obstacles.clone_from(&a.obstacles);
            fixed_labels.clone_from(&a.fixed);
            tile_out = a.tiles.clone();
            continue;
        }
        if let Some(rl) = &layer.raster {
            if let Some(data) = &rl.data {
                let place = match &globe {
                    Some(g) => raster::Place::Globe(g),
                    None => raster::Place::Flat(&flat, &key),
                };
                let stats = rl.masked_stats();
                let stats = stats.as_ref().map(|s| s.as_slice());
                // Its cast shadows and sky, never waited for here (an export waits before it draws,
                // see `complete`): drawn without them meanwhile, and again once they land. A map's
                // frame says so as tiles to come; a page's, as shadows to come.
                let owner = (map_instance, layer.instance_id());
                let mut lit = |got: rustgis_map::raster::CastShadows| match got {
                    rustgis_map::raster::CastShadows::Ready(grid) => Some(grid),
                    rustgis_map::raster::CastShadows::Pending => {
                        if full_res_rasters {
                            SHADOWS_TO_COME.with(|c| c.set(true));
                        } else {
                            tile_out.pending = true;
                        }
                        None
                    }
                    rustgis_map::raster::CastShadows::Unavailable(why) => {
                        let e = format!("{}: {why}", layer.name);
                        // A page's frames say it on the page too (see `layout::shadow_notices`).
                        SHADOW_NOTICES.with(|n| {
                            let mut n = n.borrow_mut();
                            if !n.contains(&e) {
                                n.push(e.clone());
                            }
                        });
                        if !tile_out.errors.contains(&e) {
                            tile_out.errors.push(e);
                        }
                        None
                    }
                    rustgis_map::raster::CastShadows::None => None,
                };
                let (shadow, sky) = (lit(rl.cast_shadows(false, owner, shadows_landed)), lit(rl.sky_view(false, owner, shadows_landed)));
                let light = raster::Lights {
                    shadow: shadow.as_deref().map(Vec::as_slice),
                    sky: sky.as_deref().map(Vec::as_slice),
                    water: lake_light.as_deref(),
                };
                // Read in place: the part in view, at the level the view needs.
                let address = rl.path.as_deref().filter(|_| rl.reads_in_place()).map(|a| {
                    if layer.anonymous || rl.anonymous {
                        std::borrow::Cow::Owned(rustgis_tiles::s3::anonymous_once(a))
                    } else {
                        std::borrow::Cow::Borrowed(a)
                    }
                });
                let mut draw_it = |pm: &mut Pixmap, opacity: f32| match address.as_deref() {
                    // Drawn from less than the view needs (a coarser level, tiles that couldn't be
                    // read): shown, and said with the tile errors.
                    Some(a) => match raster::draw_in_place(pm, a, data, &rl.style, stats, view, opacity, full_res_rasters, place, light) {
                        Ok(pending) => {
                            tile_out.pending |= pending;
                            if pending && !tile_out.pending_in_place.contains(&layer.id) {
                                tile_out.pending_in_place.push(layer.id);
                            }
                        }
                        Err(e) => {
                            let e = format!("{}: {e}", layer.name);
                            if !tile_out.errors.contains(&e) {
                                tile_out.errors.push(e.clone());
                            }
                            if !tile_out.partial.iter().any(|(id, _)| *id == layer.id) {
                                tile_out.partial.push((layer.id, e));
                            }
                        }
                    },
                    None => raster::draw(pm, data, &rl.style, stats, view, opacity, full_res_rasters, place, light),
                };
                if offscreen {
                    let mut target = Pixmap::new(w, h)?;
                    draw_it(&mut target, 1.0);
                    let target = std::sync::Arc::new(target);
                    if gpu_own {
                        place_alone(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs, std::sync::Arc::clone(&target), opacity)?;
                        gpu_alone += 1;
                    } else {
                        composite(&mut pm, &target);
                        cpu_dirty = true;
                    }
                    if alone_at == Some(at) {
                        drawn_alone = Some((at, target));
                    }
                } else {
                    draw_it(pm.pixels(), opacity);
                    cpu_dirty = true;
                }
            }
            continue;
        }
        let source = layer.source.as_ref().and_then(|s| s.chunk_source());
        let complete_source = source.is_some();
        // A complete chunk traversal can draw even if the window refused row numbering.
        // A window-only export must report that refusal.
        if full_res_rasters
            && !complete_source
            && layer.source.as_ref().is_some_and(|source| source.error.is_some())
            && layer.definition_query.as_deref().is_some_and(rustgis_data::query::reads_row_number)
        {
            *failed_source = Some(layer.instance_id());
            return None;
        }
        // LOD is chosen for the entire layer, not separately for each chunk. Both the
        // activation threshold and the required saving must match an ordinary whole read.
        let thin_tol = view.lod_tolerance();
        let mut thin_complete = false;
        if globe.is_none()
            && layer.geometry_type() != GeometryType::Point
            && let (Some(owner), Some(source), Some(level)) = (&layer.source, &source, rustgis_map::lod::level(thin_tol))
        {
            let result = owner.cached_thinning(&key, level, || {
                let (mut eligible, mut all, mut kept) = (0usize, 0usize, 0usize);
                // Its features come in the source's own system: drawn as the map draws a layer
                // held there.
                let crs = source.coord_crs();
                let held = (crs != rustgis_data::raster::Crs::LonLat).then(|| flat.held(crs).ok()).flatten();
                visit_complete(source.as_ref(), &mut |features| {
                    for feature in features {
                        if let Some(g) = feature.geometry {
                            let tolerance = rustgis_map::lod::tolerance(level);
                            let (counted, thinned) = if crs != rustgis_data::raster::Crs::LonLat {
                                let Some(held) = &held else { continue };
                                let projected = held.geometry(&g).0;
                                let thinned = rustgis_map::lod::thin(&projected, tolerance);
                                (projected, thinned)
                            } else if matches!(flat, rustgis_map::projection::Flat::Mercator) {
                                let thinned = rustgis_map::lod::project_thinned(&g, &flat, tolerance);
                                (g, thinned)
                            } else {
                                let projected = flat.project(&g);
                                let thinned = rustgis_map::lod::thin(&projected, tolerance);
                                (projected, thinned)
                            };
                            eligible = eligible.saturating_add(rustgis_map::lod::thinnable(&counted));
                            all = all.saturating_add(rustgis_map::lod::vertices(&counted));
                            kept = kept.saturating_add(rustgis_map::lod::vertices(&thinned));
                        }
                    }
                    Ok(())
                })?;
                Ok(eligible > rustgis_map::lod::THIN_ABOVE && kept as f64 <= all as f64 * (1.0 - rustgis_map::lod::MIN_SAVING))
            });
            match result {
                Ok(decision) => thin_complete = decision,
                Err(e) => {
                    if let Some(s) = &mut layer.source {
                        s.error = Some(e.to_string());
                    }
                    *failed_source = Some(layer.instance_id());
                    return None;
                }
            }
        }

        // A recording keeps a see-through or blended layer as a group of its own; a masked one
        // (its mask is pixels) is drawn as pixels and composited as a picture.
        let mut target = match (offscreen, pm.is_recording() && mask.is_none()) {
            (true, true) => pm.sub(w, h)?,
            (true, false) => Canvas::new(w, h)?,
            (false, _) => Canvas::new(1, 1)?,
        };
        let direct = !offscreen;
        let mut bins = effects::AggregationBins::default();
        let mut aggregate_symbol = None;
        // Only selected geometry is retained; paint directly after the whole layer to avoid
        // a second full-size canvas and transparent-intermediate rounding differences.
        let selected_order: std::collections::HashMap<u64, usize> = if complete_source {
            layer.selection.iter().enumerate().filter_map(|(rank, row)| layer.dataset.features.get(*row).map(|f| (f.id, rank))).collect()
        } else {
            Default::default()
        };
        let mut highlights: Vec<(usize, Geometry, Symbol, Vec<LineStroke>, f32)> = Vec::new();
        // The GPU mesh vertices the layer has left: a streamed layer's batches share them, so
        // one too dense to mesh goes to the CPU however it is split. A layer cut into tiles,
        // each within its own limit, may take more, from what the scene has left; not a streamed
        // one, whose batches are tiled apart, nor one mesh (a tilted view).
        let mut mesh_room =
            if mesh_tiled.is_some() && !complete_source { mesh::layer_room(scene_budget, scene_meshed) } else { mesh::MAX_LAYER_VERTICES };
        let mut extrusions = if complete_source
            && layer.geometry_type() == GeometryType::Polygon
            && layer.extrusion.is_some()
            && globe.is_none()
            && !matches!(labels_to, Labels::Tilted(..) | Labels::Shared)
        {
            match effects::ExtrusionSpool::new() {
                Ok(spool) => Some(spool),
                Err(e) => {
                    if let Some(source) = &mut layer.source {
                        source.error = Some(e.to_string());
                    }
                    *failed_source = Some(layer.instance_id());
                    return None;
                }
            }
        } else {
            None
        };
        // A layer with a reference scale draws its symbols (and labels) grown or shrunk
        // with the map (built once for all of a streamed layer's batches): its points are wider or narrower in pixels.
        let size_factor = layer.size_factor(scale);
        let scaled_ctx;
        let ctx = if size_factor == 1.0 {
            &ctx
        } else {
            // Its own sprite cache: the sprites are drawn at the scaled size.
            scaled_ctx = Ctx { ppp: ctx.ppp * size_factor, sprites: Default::default(), bursts: std::rc::Rc::clone(&ctx.bursts), ..ctx };
            &scaled_ctx
        };
        // An extruded layer's diagrams, drawn on a sheet of their own until the spool has drawn its
        // polygons.
        let mut extruded_charts: Option<Canvas> = None;
        // Its label candidates, kept for a frame keeping pictures (a layer read from its source has
        // no look to tell they still stand): taken from a kept frame of the same view when the layer
        // looks as it did then, else worked out and kept.
        let (keeps_labels, lid) = (cached.as_ref().is_some_and(|p| p.same_view) && layer.source.is_none(), layer.id);
        let mut taken = cached.as_mut().filter(|_| keeps_labels).and_then(|p| p.take_labels(lid, li));
        // Copied only while the frame's copies stay within what a view keeps.
        let room = frame_cache::MAX_LABEL_BYTES.saturating_sub(layer_label_bytes);
        let mut gave_labels: Option<Gathered> = None;
        // Where its obstacles are, for all of a streamed layer's chunks.
        let mut obstacle_cells = ObstacleMerge::default();
        // Whether the picture being drawn held anything before this layer: a layer drawn as a
        // picture of its own (`gpu_own`) leaves it so.
        let dirty_before = cpu_dirty;
        // Whether the layer drew anything (`gpu_own`: a picture of its own only then).
        let mut layer_drew = false;
        let mut draw_chunk = |layer: &mut rustgis_map::Layer, row_offset: usize| -> rustgis_data::Result<()> {
            // A stopped frame draws no more of a layer or a streamed chunk (see `cancel`).
            if cancel::requested() {
                return Ok(());
            }
            let chunk_env = env.at_row_offset(row_offset);
            let chunk_style_env = style_env.at_row_offset(row_offset);
            let chunk_label_env = label_env.at_row_offset(row_offset);
            // The definition query and the display filters that apply at this scale (a feature draws
            // only if it matches all of them).
            let mut rows = layer.drawn_rows_with(scale, &chunk_env);
            // View clipping: features entirely beyond the distance from the view's centre are left
            // out; one reaching into it (its box's nearest point within the distance) still draws.
            if let Some((centre, d)) = clip {
                within_view_distance(&mut rows, &layer.dataset, centre, d);
            }
            // Exact positions are needed by labels, selection and effects. Plain flat layers can
            // project only their retained display vertices, leaving interaction geometry lazy.
            let display_only = globe.is_none()
                && ((!layer.labels.enabled && layer.labels.obstacle_weight == 0) || display.paused)
                && layer.selection.is_empty()
                && !layer.graphics
                && layer.aggregation.is_none()
                && layer.extrusion.is_none()
                && (!complete_source || thin_complete)
                && layer.diagram.is_none()
                && layer.prepare_display(&flat, thin_tol, complete_source);
            if globe.is_some() {
                // In longitude/latitude, which the globe draws (none for a layer held there).
                layer.lonlat_in();
            }
            if display_only {
                // A copy for the map it was drawn on before is of no use here.
                layer.release_projected_other_than(&key);
            }
            if globe.is_none() && !display_only {
                if complete_source {
                    layer.projected_in(&flat, &key);
                } else {
                    layer.thinned_in(&flat, &key, thin_tol);
                }
            }
            #[cfg(test)]
            if complete_source && globe.is_none() {
                let (display, exact) = stream_tests::LOD_PATHS.get();
                stream_tests::LOD_PATHS
                    .set((display + usize::from(display_only), exact + usize::from(!layer.projected_cache().is_empty())));
            }
            // Everything below only reads the layer: borrow rather than copy its data each frame.
            let layer: &rustgis_map::Layer = layer;
            // Its symbol by expression, compiled once for the drawing (none: the layer's own).
            let styler = layer.styler_with(chunk_style_env);
            // A label is named by its feature's id, not its row: a lock holds through edits that
            // move rows (#1046).
            let label_id = |row: usize| layer.dataset.features.get(row).map_or(row as u64, |f| f.id);
            let (labels, selection, ds_ptr) = (&layer.labels, &layer.selection, &layer.dataset);
            // The globe draws the lon/lat geometry itself (a layer held in another system, its
            // copy in longitude/latitude); the flat map its Web Mercator copy.
            let geoms: Vec<Option<&Geometry>> = if globe.is_some() && ds_ptr.coord_crs() != rustgis_data::raster::Crs::LonLat {
                layer.lonlat_cache().iter().map(Option::as_ref).collect()
            } else if globe.is_some() {
                ds_ptr.features.iter().map(|f| f.geometry.as_ref()).collect()
            } else if display_only {
                layer.display_cache().map_or(&[][..], |(g, _)| g).iter().map(Option::as_ref).collect()
            } else {
                layer.projected_cache().iter().collect()
            };
            // What the features draw from, and their extents for culling (on the flat map, cached).
            // Only the fills and strokes below draw thinned: the selection, labels, aggregation and
            // extrusion keep `geoms`, the full geometry, for their exact positions.
            let chunk_thinned: Vec<Option<Geometry>> = if thin_complete && !display_only {
                let tolerance = rustgis_map::lod::level(thin_tol).map_or(thin_tol, rustgis_map::lod::tolerance);
                // Projected and thinned at once from longitude/latitude rows; from any other
                // system, the projected geometry is thinned.
                if matches!(flat, rustgis_map::projection::Flat::Mercator) && ds_ptr.coord_crs() == rustgis_data::raster::Crs::LonLat {
                    ds_ptr
                        .features
                        .iter()
                        .map(|f| f.geometry.as_ref().map(|g| rustgis_map::lod::project_thinned(g, &flat, tolerance)))
                        .collect()
                } else {
                    geoms.iter().map(|g| g.map(|g| rustgis_map::lod::thin(g, tolerance))).collect()
                }
            } else {
                Vec::new()
            };
            let drawn: Vec<Option<&Geometry>> = if globe.is_some() || display_only {
                geoms.clone()
            } else if complete_source {
                if thin_complete { chunk_thinned.iter().map(Option::as_ref).collect() } else { geoms.clone() }
            } else {
                layer.thinned_cache(thin_tol).iter().collect()
            };
            let extents = if globe.is_some() {
                &[][..]
            } else if display_only {
                layer.display_cache().map_or(&[][..], |(_, e)| e)
            } else {
                layer.projected_extents()
            };
            // GPU-eligible: a plain vector layer drawn at full opacity with no mask, blend,
            // aggregation, extrusion or per-row graphics (an inert aggregation/extrusion on the
            // "wrong" geometry type still falls back — conservative and correct).
            // Stacked line strokes are offset in screen space, and stacked fills draw patterns:
            // the GPU meshes do neither.
            let gpu_layer = gpu
                && !offscreen
                && layer.aggregation.is_none()
                && layer.extrusion.is_none()
                && !layer.graphics
                && !layer.has_strokes()
                && !layer.has_fills()
                && layer.marker_rotation.is_none()
                && layer.diagram.is_none()
                // Symbols and classes by expression are styled per feature on the CPU.
                && layer.symbol_by.is_empty()
                && !(layer.size_by.is_some() && rustgis_map::symbol_by::SizeBy::applies_to(layer))
                && layer.renderer.expression().is_none()
                && !upright.contains(&layer.id);
            // Lyon refuses degenerate geometry tiny-skia draws fine, a layer too dense to mesh
            // (past the room `mesh::layer_room` gives it, or past its own limit with a tile past
            // `MAX_TILE_VERTICES`) is quicker splatted, and zoomed in far, markers reaching too
            // far for f32 are drawn where they are by the CPU (#902; lines and polygons are meshed
            // in tiles, each from its own corner, `mesh_tiles`): collect_layer reports all three,
            // and the layer runs the CPU branch below like any ineligible one. It meshes the
            // thinned copy the CPU draws. A turned or tilted view takes no CPU pictures
            // (`gpu_turned`), so there such a layer sends the whole view to the CPU renderer, not
            // just itself.
            let mut gpu_done = false;
            if gpu_layer {
                flush_acc(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs)
                    .ok_or_else(|| rustgis_data::DataError::Format("cannot allocate render target".into()))?;
                // Kept from the last scene of this view when the layer looks as it did (a layer read
                // from its source has no look, and draws in batches).
                let keeping = mesh_projection.as_ref().filter(|_| !complete_source).and_then(|projection| {
                    let level = rustgis_map::lod::level(thin_tol);
                    let drawn_copy = if display_only {
                        layer_meshes::Drawn::Display(level)
                    } else if layer.thinned_cache(thin_tol).same(layer.projected_cache()) {
                        layer_meshes::Drawn::Projected
                    } else {
                        layer_meshes::Drawn::Thinned(level)
                    };
                    let made = layer_meshes::Made {
                        projection: projection.clone(),
                        drawn: drawn_copy,
                        cull: mesh_cull,
                        map_per_px,
                        ppp: ctx.ppp,
                        wireframe: ctx.wireframe,
                        band: band.map(|b| layer_meshes::BandMade {
                            slot: b.slot,
                            grow: b.grow,
                            spread: b.spread,
                            margin: b.margin,
                            ground: b.band.ground,
                        }),
                    };
                    Some((rustgis_map::look::LayerLook::of(layer)?, made))
                });
                let before = cmds.len();
                // A kept mesh past the layer's room now (the layers before it took more of the
                // scene's budget) isn't taken: the layer is made again within it.
                let taken = keeping.as_ref().and_then(|(look, made)| layer_meshes::take(&mut cmds, look, made, &rows, mesh_room));
                let collected = match taken {
                    Some(used) => Ok(used),
                    None => {
                        // Panned since, the tiles still in the scene are taken as they were made.
                        let kept_tiles = match &keeping {
                            Some((look, made)) if mesh_tiled.is_some() => layer_meshes::tiles(look, made, &rows),
                            _ => std::sync::Arc::from(Vec::new()),
                        };
                        let mut made_tiles = Vec::new();
                        let tiling = mesh_tiled.map(|area| mesh_tiles::Tiling {
                            area,
                            kept: &kept_tiles,
                            made: &mut made_tiles,
                            band: band.as_ref().map(|b| &b.band),
                            grow: band.map_or(1.0, |b| b.grow),
                            spread: band.map_or(0.0, |b| b.spread),
                            margin: band.map_or(0.0, |b| b.margin),
                        });
                        let collected = mesh::collect_layer(
                            &mut cmds,
                            layer,
                            &drawn,
                            extents,
                            &rows,
                            &mesh_visible,
                            tiling,
                            ctx.wireframe,
                            ctx.ppp,
                            map_per_px,
                            mesh_room,
                        );
                        if let (Ok(used), Some((look, made))) = (collected, keeping) {
                            let kept = cmds.get(before..).unwrap_or_default();
                            layer_meshes::keep(layer.instance_id(), look, made, &rows, kept, made_tiles, used, layer.selection.len());
                        }
                        collected
                    }
                };
                // Once a batch is too dense, the layer's later ones fall back too (they get no
                // room); one lyon refused leaves the room to the batches after it.
                if let Ok(used) = collected {
                    scene_meshed = scene_meshed.saturating_add(used);
                    if let Some(b) = band {
                        GPU_BAND.with(|g| g.set(Some(GpuBand { meshed: scene_meshed, ..b })));
                    }
                }
                mesh_room = match collected {
                    Ok(used) => mesh_room.saturating_sub(used),
                    Err(mesh::TessError::TooDense) => 0,
                    Err(mesh::TessError::Refused | mesh::TessError::Imprecise) => mesh_room,
                };
                gpu_done = collected.is_ok();
                #[cfg(test)]
                MESHED.with(|m| m.borrow_mut().push((layer.name.clone(), collected == Err(mesh::TessError::TooDense))));
                // Too dense to mesh, the layer's features in view would be drawn as a picture
                // (see `pictureless`): not drawn at all.
                if pictureless && collected == Err(mesh::TessError::TooDense) {
                    declined = true;
                    // Only to stop drawing: `declined` turns it into this frame's `None` before
                    // it is reported or kept as the layer's error.
                    return Err(rustgis_data::DataError::Cancelled);
                }
            }
            // The layer's diagram, its fields, and how far a chart reaches past its feature (map
            // units). Graphics take none (`layer.diagram` refuses them).
            let diagram = layer.diagram.as_ref().filter(|_| !layer.graphics).map(|d| {
                // Grown by the largest diagram, as a point's marks are.
                (d, d.field_indices(ds_ptr), f64::from(diagrams::reach(d) * ctx.ppp) * map_per_px)
            });
            // Where row's chart goes in the view, and what it shows; `None` when it has none there.
            let chart_at = |row: usize| -> Option<(f32, f32, Vec<(f64, rustgis_map::Rgba)>, f64)> {
                let (d, fields, r) = diagram.as_ref()?;
                let g = geoms.get(row).copied().flatten()?;
                if rows.get(row) != Some(&true) {
                    return None;
                }
                let e = extents.get(row).copied().unwrap_or_else(|| g.extent());
                if !visible(&Extent::new(e.min_x - r, e.min_y - r, e.max_x + r, e.max_y + r)) {
                    return None;
                }
                let (x, y) = ctx.px(diagrams::anchor(g)?);
                let (values, total) = d.values_at(ds_ptr, row, fields)?;
                Some((x, y, values, total))
            };
            // Draws the layer's diagrams on `on`, a feature at a time.
            let draw_diagrams = |on: &mut Canvas| {
                let Some((d, ..)) = diagram.as_ref() else { return };
                for row in 0..geoms.len() {
                    if let Some((x, y, values, total)) = chart_at(row) {
                        diagrams::draw(on, x, y, d, &values, total, if direct { opacity } else { 1.0 }, ctx.ppp, display.paused);
                    }
                }
            };
            // False for a layer drawn elsewhere: nothing goes into the picture for it.
            let mut drawn_here = true;
            if !gpu_done {
                let dest = if direct { &mut pm } else { &mut target };
                let aggregate = layer.aggregation.filter(|_| layer.geometry_type() == GeometryType::Point);
                let extrude = layer.extrusion.as_ref().filter(|_| layer.geometry_type() == GeometryType::Polygon && globe.is_none());
                if let Some(a) = aggregate {
                    bins.add((w, h), ctx, &geoms, &rows, a);
                    aggregate_symbol.get_or_insert_with(|| layer.symbol(0));
                } else if extrude.is_some() && matches!(labels_to, Labels::Tilted(..)) {
                    // Stood up in perspective over the tilted view (`render_tilted`); its labels still
                    // come from here.
                    drawn_here = false;
                } else if upright.contains(&layer.id) {
                    // Stood up facing the viewer over the tilted view (`upright_markers`); its labels
                    // still come from here.
                    drawn_here = false;
                } else if let Some(x) = extrude.filter(|_| !matches!(labels_to, Labels::Shared)) {
                    let px_per_m = view.pixels_per_point / (map_ground_res(view, &flat) * body);
                    // The diagrams go over the extruded polygons (#1596): after the spool draws them
                    // all, or straight after these.
                    if let Some(spool) = &mut extrusions {
                        spool.add(ctx, ds_ptr, &geoms, &rows, x, px_per_m, |r| styler.symbol(r))?;
                        // On a sheet of their own the size of the view (recording if the layer's
                        // picture does), laid over the extrusions once the spool has drawn them;
                        // made only once a chart shows.
                        if extruded_charts.is_none() && (0..geoms.len()).any(|row| chart_at(row).is_some()) {
                            extruded_charts = Some(
                                dest.sub(dest.width(), dest.height())
                                    .ok_or_else(|| rustgis_data::DataError::Format("cannot allocate the layer's diagrams".into()))?,
                            );
                        }
                        if let Some(sheet) = &mut extruded_charts {
                            draw_diagrams(sheet);
                        }
                    } else {
                        effects::extrude(dest, ctx, ds_ptr, &geoms, &rows, x, px_per_m, |r| styler.symbol(r));
                        draw_diagrams(dest);
                    }
                } else {
                    // Drawn in bands on several threads on a large frame (#1067), from here to the
                    // layer's diagrams.
                    dest.begin_bands();
                    let mut stroke_paths = stroke_paths::Paths::default();
                    // Symbol levels: lines with stacked strokes wait, and go down a level at a time
                    // after the rest (each batch of a streamed layer on its own).
                    let has_strokes = layer.has_strokes();
                    let levels = layer.stroke_levels && has_strokes;
                    // Polygons with stacked fills (patterns) draw them in place of their single fill.
                    let has_fills = layer.has_fills();
                    let mut stacked: Vec<(&[Vec<Coord>], Symbol, &[LineStroke])> = Vec::new();
                    // Vertices drawn since the stop was last looked at (see `cancel`).
                    let mut since_look = 0usize;
                    for (row, g) in drawn.iter().enumerate() {
                        // And every few thousand features, or vertices, of a large layer.
                        if (row % cancel::EVERY == 0 && row > 0 || since_look >= cancel::EVERY_VERTICES) && cancel::requested() {
                            break;
                        }
                        if since_look >= cancel::EVERY_VERTICES {
                            since_look = 0;
                        }
                        #[cfg(test)]
                        cancel::DRAWN.set(cancel::DRAWN.get() + 1);
                        let Some(g) = g else { continue };
                        since_look += rustgis_map::lod::vertices(g);
                        let e = extents.get(row).copied().unwrap_or_else(|| g.extent());
                        // A point's marks, shifted from it, or a tall image may show while the point is
                        // off the view; a line's stacked strokes, shifted sideways, or its markers too.
                        let marked_in = || {
                            if globe.is_some() || matches!(g, Geometry::Polygon(_)) {
                                return false;
                            }
                            // (A line layer with no stacked strokes isn't styled for it.)
                            if matches!(g, Geometry::Line(_)) && !has_strokes {
                                return false;
                            }
                            let (sym, strokes) = styler.style(row);
                            let reach = match g {
                                Geometry::Line(_) if strokes.is_empty() => return false,
                                Geometry::Line(_) => line_markers::reach(strokes, sym.stroke_width),
                                _ => {
                                    let marks = styler.marks(row, strokes);
                                    match sym.marker {
                                        _ if !marks.is_empty() => point_marks::reach(&sym, &marks),
                                        Marker::Picture(_) => sym.size * marker_reach(sym.marker),
                                        _ => return false,
                                    }
                                }
                            };
                            // In the layer's pixels (`ctx` is scaled by its size factor).
                            let r = f64::from(reach * ctx.ppp) * map_per_px;
                            Extent::new(e.min_x - r, e.min_y - r, e.max_x + r, e.max_y + r).intersects(&ctx.cull)
                        };
                        if rows.get(row) != Some(&true) || !(visible(&e) || marked_in()) {
                            continue;
                        }
                        // A picture draws in its row's turn, so graphics keep their order. (On the globe
                        // the geometry and `px` are both longitude/latitude, so the corners land right.)
                        if layer.graphics && rustgis_map::graphics::kind(ds_ptr, row) == "picture" {
                            let e = g.extent();
                            let (x0, y0) = ctx.px(Coord::new(e.min_x, e.max_y));
                            let (x1, y1) = ctx.px(Coord::new(e.max_x, e.min_y));
                            let (pw, ph) = (dest.width() as f32, dest.height() as f32);
                            if x0.max(x1) >= 0.0 && x0.min(x1) <= pw && y0.max(y1) >= 0.0 && y0.min(y1) <= ph {
                                picture::draw(dest, ds_ptr, row, (x0, y0, x1, y1), if direct { opacity } else { 1.0 });
                            }
                            continue;
                        }
                        // Its symbol, and the layer's stacked strokes or the feature's class's own; a
                        // polygon's stacked fills too (none in wireframe, which draws outlines only),
                        // the feature classed once for all.
                        let (sym, strokes, fills) = if has_fills && !ctx.wireframe && matches!(g, Geometry::Polygon(_)) {
                            styler.style_and_fills(row)
                        } else {
                            let (sym, strokes) = styler.style(row);
                            (sym, strokes, &[] as &[rustgis_map::fills::FillLayer])
                        };
                        // A feature under a pixel across: blend its coverage into the pixels it touches
                        // (a dense layer seen whole is mostly these, and a path each is slow). Not
                        // stacked strokes: a splat would draw them unshifted, in one colour. Stacked
                        // fills show as the colour they make together at that size.
                        let splat_sym = if fills.is_empty() { sym } else { Symbol { fill: pattern_fill::tint(fills, sym.fill), ..sym } };
                        if globe.is_none()
                            && !layer.graphics
                            && strokes.is_empty()
                            && let Some(e) = extents.get(row)
                            && (ctx.splat(dest, e, g, &splat_sym)
                                || (!gpu && direct && fills.is_empty() && ctx.small_polygon(dest, e, g, &sym)))
                        {
                            continue;
                        }
                        // A point's marks (sized with an expression's size), or its marker turned by a
                        // field or an expression.
                        let turn = styler.marker_turn(row);
                        let marks = match g {
                            Geometry::Point(_) | Geometry::MultiPoint(_) => styler.marks(row, strokes),
                            _ => std::borrow::Cow::Borrowed(strokes),
                        };
                        match g {
                            Geometry::Point(c) if !point_marks::plain(&marks, turn) => ctx.marks(dest, *c, &sym, &marks, turn, None),
                            Geometry::MultiPoint(v) if !point_marks::plain(&marks, turn) => {
                                v.iter().for_each(|c| ctx.marks(dest, *c, &sym, &marks, turn, None))
                            }
                            Geometry::Line(parts) if !strokes.is_empty() && levels => stacked.push((parts, sym, strokes)),
                            Geometry::Line(parts) if !strokes.is_empty() => stroke_paths.draw(ctx, dest, parts, &sym, strokes),
                            Geometry::Polygon(polys) if !fills.is_empty() => ctx.filled(dest, polys, &sym, fills),
                            _ => ctx.feature(dest, g, &sym),
                        }
                    }
                    // A turn per feature and level it has strokes at, by level and then the features'
                    // order: a feature is visited only for its own levels, however many the layer has.
                    let mut turns: Vec<(u8, usize)> = stacked
                        .iter()
                        .enumerate()
                        .flat_map(|(f, (.., st))| st.iter().enumerate().map(move |(i, s)| (s.level_at(i), f)))
                        .collect();
                    turns.sort_unstable();
                    turns.dedup();
                    let mut one: Vec<LineStroke> = Vec::with_capacity(rustgis_map::symbology::MAX_STROKES);
                    for (level, f) in turns {
                        let Some((parts, sym, strokes)) = stacked.get(f) else { continue };
                        one.clear();
                        one.extend(strokes.iter().enumerate().filter(|(i, s)| s.level_at(*i) == level).map(|(_, s)| *s));
                        stroke_paths.draw(ctx, dest, parts, sym, &one);
                    }
                    // Diagrams: a small chart on each feature from several fields, over the
                    // renderer's own symbol (pie or bars, as ArcGIS Pro's Chart symbology draws).
                    // Not on an extruded layer in the tilt drape: at rest the tilted view stands
                    // its polygons up and shows no chart, so a moving view shows none either.
                    let tilted_extrusion = extrude.is_some() && matches!(labels_to, Labels::Shared);
                    if !tilted_extrusion {
                        draw_diagrams(dest);
                    }
                    dest.end_bands();
                }
                cpu_dirty |= drawn_here;
                layer_drew |= drawn_here;
            }
            if !complete_source {
                if let (Some(a), Some(base)) = (layer.aggregation, aggregate_symbol) {
                    bins.draw(if direct { &mut pm } else { &mut target }, ctx, a, &base);
                }
                // The water layer's shore band, over its fill and with its opacity, mask and blend.
                if let Some((water, darkness)) = &shore {
                    terrain::paint_shore(if direct { &mut pm } else { &mut target }, water, view, *darkness);
                    cpu_dirty = true;
                    layer_drew = true;
                }
                if !direct {
                    if target.is_recording() {
                        if let Some(empty) = Canvas::new(1, 1) {
                            pm.place(std::mem::replace(&mut target, empty), Transform::identity(), opacity, layer_blend, None);
                        }
                    } else {
                        // Not with a selection or graphics text, drawn over the composite, nor
                        // with extruded charts, placed after it.
                        let keep_alone = alone_at == Some(at) && layer.selection.is_empty() && !layer.graphics && layer.extrusion.is_none();
                        if gpu_own && !layer_drew {
                            // Nothing drawn: nothing to place.
                            cpu_dirty = dirty_before;
                        } else if gpu_own && let Some(empty) = Canvas::new(1, 1) {
                            let picture = std::sync::Arc::new(std::mem::replace(&mut target, empty).into_pixmap());
                            cpu_dirty = dirty_before;
                            place_alone(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs, std::sync::Arc::clone(&picture), opacity)
                                .ok_or_else(|| rustgis_data::DataError::Format("cannot allocate render target".into()))?;
                            gpu_alone += 1;
                            if keep_alone {
                                drawn_alone = Some((at, picture));
                            }
                        } else {
                            composite(&mut pm, target.pixmap());
                            if keep_alone {
                                drawn_alone = Some((at, std::sync::Arc::new(target.pixmap().clone())));
                            }
                        }
                    }
                }
            }
            // An upright marker shows its own selection.
            for row in selection.iter().filter(|_| !upright.contains(&layer.id)) {
                if let Some(Some(g)) = geoms.get(*row)
                    && rows.get(*row) == Some(&true)
                {
                    // A text graphic's point is invisible: its label carries the frame (`framed`),
                    // drawn with the text wherever that lands (turned, tilted or on the globe).
                    if layer.graphics && rustgis_map::graphics::label(ds_ptr, *row).is_some() {
                        continue;
                    }
                    // Follow the layer's own backend: when it fell back to the CPU pixmap, the
                    // highlight must too — tessellated here, the layer's later-flushed Image would
                    // draw over it (the CPU path draws highlights over the layer).
                    if complete_source {
                        let rank = ds_ptr.features.get(*row).and_then(|f| selected_order.get(&f.id)).copied().unwrap_or(usize::MAX);
                        let (symbol, strokes) = styler.style(*row);
                        highlights.push((rank, (**g).clone(), symbol, styler.marks(*row, strokes).to_vec(), styler.marker_turn(*row)));
                    } else if gpu_done && mesh::collect_highlight(&mut cmds, g, &styler.symbol(*row), ctx.ppp, map_per_px).is_ok() {
                        // highlight tessellated into the scene, right after its layer
                    } else {
                        let (symbol, strokes) = styler.style(*row);
                        ctx.highlight(&mut pm, g, &symbol, &styler.marks(*row, strokes), styler.marker_turn(*row));
                        cpu_dirty = true;
                    }
                }
            }
            if layer.graphics {
                for (row, g) in geoms.iter().enumerate() {
                    let Some(g) = g else { continue };
                    if rows.get(row) != Some(&true) {
                        continue;
                    }
                    if let (Some(t), Some(c)) = (rustgis_map::graphics::label(ds_ptr, row), g.label_point())
                        && opacity > 0.0
                        && let Some((x, y)) = ctx.screen(c)
                    {
                        let base = rustgis_map::graphics::text_color(ds_ptr, row);
                        let color = base.with_alpha((base.a() as f32 * opacity).round() as u8);
                        fixed_labels.push(PlacedLabel {
                            text: rustgis_map::graphics::expand(t, &tokens),
                            x: x as f32,
                            y: y as f32,
                            size: rustgis_map::graphics::font_size(ds_ptr, row),
                            color,
                            halo: Some(halo_for(color)),
                            halo_width: None,
                            bold: rustgis_map::graphics::bold(ds_ptr, row),
                            icon: None,
                            align: 0.0,
                            framed: selection.contains(&row),
                            italic: rustgis_map::graphics::italic(ds_ptr, row),
                            spacing: rustgis_map::graphics::letter_spacing(ds_ptr, row),
                            font: None,
                            line_align: rustgis_map::graphics::align(ds_ptr, row),
                            angle: None,
                            collide: Default::default(),
                            glyphs: Vec::new(),
                            background: None,
                        });
                    }
                }
            }
            // The candidates it gave a kept frame of the same view, looking as it does now: the same
            // as working them out again. (Not compacted: only a layer read from its source is, and
            // that keeps none.)
            if let Some(c) = taken.take() {
                gave_labels = (Gathered::bytes(&c.candidates, &c.obstacles) <= room).then(|| c.clone());
                label_candidates.extend(c.candidates);
                // (A layer wholly transparent shows no points to keep off, nor takes the room of those that do.)
                if opacity > 0.0 {
                    label_obstacles.extend(c.obstacles);
                }
                return Ok(());
            }
            let (first_label, first_obstacle) = (label_candidates.len(), label_obstacles.len());
            // Its points as obstacles for labels (#3526), whether or not it labels them: those
            // drawn, as far as their markers reach. (Clusters and heat maps draw no points.)
            // (A layer standing up over a tilted view has them from the markers drawn there.)
            // (A graphics layer's points are its text and images, no obstacle: its symbols draw none.)
            // A layer wholly transparent shows no points to keep off, and takes none of the room of those that do:
            // not gathered, nor kept, so that a kept frame gathers them when it shows again.
            let unseen = opacity <= 0.0;
            if labels.obstacle_weight > 0
                && !unseen
                && !display.paused
                && layer.aggregation.is_none()
                && !layer.graphics
                && !upright.contains(&lid)
            {
                // Only those near enough the frame to reach a label, so they cost what is in view.
                let near = f64::from(LabelGrid::MARGIN);
                let (right, bottom) = (ctx.view.width + near, ctx.view.height + near);
                // The same, on the map, by each feature's extent as the drawing skips them, so a
                // layer's rows far from the view cost a look at their extent, not a projection.
                let reach_cull = ctx.cull.padded(0.0, near * map_per_px);
                // The system is asked for the memory left only by a frame with that many obstacles.
                let ask_from = obstacle_check_from();
                let mut left_out = 0usize;
                for (row, g) in geoms.iter().enumerate() {
                    // A stopped frame goes no further, as the drawing loop below does (see `cancel`).
                    if row % cancel::EVERY == 0 && row > 0 && cancel::requested() {
                        break;
                    }
                    let Some(g) = g else { continue };
                    let points = match g {
                        Geometry::Point(c) => std::slice::from_ref(c),
                        Geometry::MultiPoint(v) => v.as_slice(),
                        _ => continue,
                    };
                    if rows.get(row) != Some(&true) || (globe.is_none() && extents.get(row).is_some_and(|e| !e.intersects(&reach_cull))) {
                        continue;
                    }
                    #[cfg(test)]
                    {
                        OBSTACLE_ROWS.with(|c| c.set(c.get() + 1));
                        // A test's stop, asked for when this many rows have been gathered.
                        OBSTACLE_STOP.with(|s| {
                            if let Some((at, flag)) = s.borrow().as_ref()
                                && OBSTACLE_ROWS.with(std::cell::Cell::get) == *at
                            {
                                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        });
                    }
                    let near_frame = |&(_, (x, y)): &(Coord, (f64, f64))| x >= -near && y >= -near && x <= right && y <= bottom;
                    let mut here = points.iter().filter_map(|&c| ctx.screen(c).map(|xy| (c, xy))).filter(near_frame).peekable();
                    // Styled only with a point in reach, as the drawing styles only what is in view.
                    if here.peek().is_none() {
                        continue;
                    }
                    let (sym, strokes) = styler.style(row);
                    let marks = styler.marks(row, strokes);
                    let Some(reach) = marker_obstacle_reach(&sym, &marks, ctx.ppp) else { continue };
                    // A plain marker is drawn only where its point is in the cull, as the drawing has
                    // it (images and marks reach in from further out, which the margin above holds).
                    let plain = globe.is_none()
                        && marks.is_empty()
                        && !matches!(sym.marker, Marker::Picture(p) if picture::marker_aspect(p).is_some());
                    // A layer the GPU drew is culled with its meshes' margin; one it handed to the CPU, with the CPU's.
                    let drawn_cull = if gpu_done { &mesh_cull } else { &ctx.cull };
                    let (owner, weight, r) = ((lid, label_id(row)), labels.obstacle_weight, reach * size_factor);
                    for (_, (x, y)) in here.filter(|(c, _)| !plain || drawn_cull.contains(*c)) {
                        let o = Obstacle { owner, x: x as f32, y: y as f32, r, weight };
                        let limit = if obstacles_before + label_obstacles.len() < ask_from {
                            usize::MAX
                        } else {
                            obstacle_room.get_or_insert_with(obstacle_limit).saturating_sub(obstacles_before)
                        };
                        if !obstacle_cells.add(&mut label_obstacles, o, limit) {
                            left_out += 1;
                        }
                    }
                }
                if left_out > 0 {
                    approximations::obstacles_left_out(&layer.name, left_out);
                }
            }
            // Each label class labels every feature its clause takes, as in ArcGIS Pro (#732), when
            // shown, in range and on a field the layer has (#618) or by a text expression. Its
            // expressions are compiled once for the drawing.
            let label_exprs: Vec<Option<rustgis_map::label_by::LabelExprs>> = if labels.enabled && !display.paused {
                labels.in_order().map(|c| rustgis_map::label_by::LabelExprs::with_env(&c.by, ds_ptr, chunk_label_env.clone())).collect()
            } else {
                Vec::new()
            };
            // For each class: `None` when it labels nothing here, else its field (if it has one).
            let label_fields: Vec<Option<Option<usize>>> = if labels.enabled && !display.paused {
                labels
                    .in_order()
                    .zip(&label_exprs)
                    .map(|(c, e)| {
                        let field = ds_ptr.field_index(&c.field);
                        let by_text = e.as_ref().is_some_and(|e| e.has_text());
                        (c.visible && c.in_range(scale, distance) && (field.is_some() || by_text)).then_some(field)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            // A stopped frame places no labels for the rest of the layer (see `cancel`).
            if cancel::requested() {
                return Ok(());
            }
            if label_fields.iter().any(Option::is_some) {
                let label_factor = layer.size_factor(label_scale);
                // Each class's font, where it is installed. An export (`full_res_rasters`: see
                // `render_frame`'s contract) waits for the font index; a frame on screen doesn't.
                let find = if full_res_rasters { families::find } else { families::find_ready };
                let class_fonts: Vec<Option<u16>> = labels.in_order().map(|c| c.font.as_deref().and_then(find)).collect();
                let classes = rustgis_map::LabelMatcher::with_env(labels, ds_ptr, chunk_label_env);
                // Whether a class labels lines along them: those take the stretch of a line in
                // view, wherever its label point is.
                let along_line = |placement: LabelPlacement, g: &Geometry| placement.along_line() && matches!(g, Geometry::Line(_));
                let any_along = labels.in_order().zip(&label_fields).any(|(c, f)| f.is_some() && c.placement.along_line());
                // How far a class moves its labels at most (points, as placed below): a point that
                // far out of view may still have its label in it.
                let offset_reach = labels
                    .in_order()
                    .zip(&label_fields)
                    .filter(|(_, f)| f.is_some())
                    .map(|(c, _)| c.offset[0].abs().max(c.offset[1].abs()) * 1.33 * label_factor)
                    .filter(|r| r.is_finite())
                    .fold(0.0, f32::max);
                let locked_reach = lock
                    .as_ref()
                    .into_iter()
                    .flat_map(|locks| locks.iter())
                    .filter(|((layer, ..), _)| *layer == lid)
                    .filter_map(|(_, place)| place.callout)
                    .map(|[x, y]| x.abs().max(y.abs()))
                    .filter(|r| r.is_finite())
                    .fold(0.0, f32::max);
                let offset_reach = f64::from(offset_reach.max(locked_reach));
                let (vw, vh) = (ctx.view.width, ctx.view.height);
                // The view the frame is shown in, if it isn't the frame's own, and where a place
                // in the frame's points is in it.
                let shown = match &labels_to {
                    Labels::Turned(to) | Labels::Tilted(to, _) => Some(*to),
                    Labels::Own | Labels::Shared => None,
                };
                let to_shown = |(x, y): (f32, f32)| match shown {
                    Some(to) => {
                        let m = ctx.view.camera.to_map(f64::from(x), f64::from(y), vw, vh);
                        to.camera.try_to_screen(m, to.width, to.height).map(|(x, y)| (x as f32, y as f32))
                    }
                    None => Some((x, y)),
                };
                let (shown_w, shown_h) = shown.map_or((vw, vh), |to| (to.width, to.height));
                // Whether a class's polygon labels go to a place inside (#3268): in view too
                // when their label point isn't (#3276).
                let goes_inside = |class: &rustgis_map::LabelClass, g: &Geometry| {
                    class.other_positions && class.places_inside_polygons() && matches!(g, Geometry::Polygon(_))
                };
                let any_inside =
                    labels.in_order().zip(&label_fields).any(|(c, f)| f.is_some() && c.other_positions && c.places_inside_polygons());
                // Labels moved by hand (the Move Label tool): any class's, its feature known by
                // its id. Where one was put is in view or not whatever its feature's place.
                let any_moved = labels.in_order().zip(&label_fields).any(|(c, f)| f.is_some() && !c.moved.is_empty());
                // (Kept as longitude and latitude: the flat map draws its projection's coordinates,
                // as its features' `geoms` are; the globe draws longitude and latitude.)
                let moved_to = |class: &rustgis_map::LabelClass, fid: Option<u64>| {
                    fid.and_then(|id| class.moved_to(id))
                        .map(|[x, y]| Coord::new(x, y))
                        .and_then(|c| if globe.is_some() { Some(c) } else { flat.forward_checked(c) })
                        .and_then(|c| ctx.screen(c))
                };
                // Features a lock holds at a place round their polygon (#3484), which may still be
                // in view once the polygon has left it.
                let locked_rounds: std::collections::HashSet<u64> = lock
                    .iter()
                    .filter(|_| any_inside)
                    .flat_map(|locks| locks.iter())
                    .filter(|((layer, ..), place)| *layer == lid && place.place >= 2)
                    .map(|((_, feature, ..), _)| *feature)
                    .collect();
                for (row, g) in geoms.iter().enumerate() {
                    let Some(g) = g else { continue };
                    if rows.get(row) != Some(&true) {
                        continue;
                    }
                    let Some(c) = g.label_point() else { continue };
                    // Where the label point is on the screen, `None` when it is out of view (or
                    // behind the globe): then only a line labelled along it can be, on its
                    // stretch in view, or a polygon placed inside, in its part in view.
                    let point = if globe.is_some() || ctx.cull.contains(c) {
                        ctx.screen(c)
                    } else if offset_reach > 0.0 {
                        let r = offset_reach;
                        // Measured in the view shown, where the offset is applied.
                        ctx.screen(c).filter(|&(x, y)| {
                            to_shown((x as f32, y as f32)).is_some_and(|(x, y)| {
                                let (x, y) = (f64::from(x), f64::from(y));
                                x >= -r && y >= -r && x <= shown_w + r && y <= shown_h + r
                            })
                        })
                    } else {
                        None
                    };
                    let extent_in_view = || {
                        let e = extents.get(row).copied().unwrap_or_else(|| g.extent());
                        match &globe {
                            Some(globe) => globe.may_see(&e),
                            None => ctx.cull.intersects(&e),
                        }
                    };
                    let fid = layer.dataset.features.get(row).map(|f| f.id);
                    // (Its class's clause read only for a feature with a label moved.)
                    let moved_here = || {
                        any_moved
                            && fid.is_some_and(|id| labels.in_order().any(|c| c.moved_to(id).is_some()))
                            && classes.classes_of(ds_ptr, row).any(|(_, c)| moved_to(c, fid).is_some())
                    };
                    let reaches_view = || {
                        ((any_along && matches!(g, Geometry::Line(_))) || (any_inside && matches!(g, Geometry::Polygon(_))))
                            && extent_in_view()
                    };
                    let held_round = || matches!(g, Geometry::Polygon(_)) && locked_rounds.contains(&label_id(row));
                    if point.is_none() && !reaches_view() && !moved_here() && !held_round() {
                        continue;
                    }
                    let is_point = g.kind() == GeometryType::Point;
                    // A line's longest part on the screen, for the classes placed along it: worked
                    // out once (its path each way too), for the first that asks.
                    let mut screen_line: Option<Option<std::sync::Arc<line_labels::Line>>> = None;
                    let marker = if is_point { styler.symbol(row).size } else { 0.0 };
                    // Bigger polygons get priority.
                    let area = match g {
                        Geometry::Polygon(_) => {
                            let e = g.extent();
                            // (An extent of no number counts as none.)
                            let a = (e.width() * e.height()).sqrt();
                            if a.is_finite() { a.clamp(0.0, 1e8) } else { 0.0 }
                        }
                        _ => 0.0,
                    };
                    // The clauses are read for the features in view only.
                    for (ci, class) in classes.classes_of(ds_ptr, row) {
                        // Locked, only the labels placed then: one class's, not every class's (and
                        // along a line, only its repeats placed then, below).
                        if locked_classes.as_ref().is_some_and(|k| !k.contains(&(lid, label_id(row), ci))) {
                            continue;
                        }
                        // Moved by hand: one label, upright, where it was put.
                        let moved = if any_moved { moved_to(class, fid) } else { None };
                        if point.is_none() && moved.is_none() && !along_line(class.placement, g) && !goes_inside(class, g) {
                            continue;
                        }
                        // Its feature's place, for a callout's line back to it: off the screen too
                        // when the label was moved into view.
                        let mut anchor = point.or_else(|| moved.and_then(|_| ctx.screen(c)));
                        // (Along a line, the label is put on its stretch in view below.)
                        let (x, y) = point.unwrap_or_default();
                        let Some(fi) = label_fields.get(ci).copied().flatten() else { continue };
                        let exprs = label_exprs.get(ci).and_then(Option::as_ref);
                        // Its text by expression, else from its field; none: no label.
                        let raw = match exprs.and_then(|e| e.text(ds_ptr, row)) {
                            Some(Some(t)) => t,
                            Some(None) => continue,
                            None => {
                                let Some(v) = fi.map(|fi| ds_ptr.value(row, fi)).filter(|v| !v.is_null()) else { continue };
                                v.to_string()
                            }
                        };
                        // Its size and colour by expression, else the class's.
                        let csize = exprs.and_then(|e| e.size(ds_ptr, row)).unwrap_or(class.size);
                        let ccolor = exprs.and_then(|e| e.color(ds_ptr, row)).unwrap_or(class.color);
                        // Wrapped into lines as its class says; not a label curved character by
                        // character along a line (one line of characters, as QGIS curves it).
                        // (One too long to curve goes straight, and is wrapped as a straight one.)
                        let curving = class.placement == LabelPlacement::Curved
                            && matches!(g, Geometry::Line(_))
                            && raw.graphemes(true).nth(line_labels::MAX_CURVED_CHARS).is_none();
                        // A polygon's label curved along its centre line (#2262): its text unwrapped,
                        // kept for that; where it doesn't fit, placed and wrapped as `Auto`.
                        // So is a point's or a polygon's curved along its guide line (#2262).
                        let curvable =
                            point.is_some() && moved.is_none() && raw.graphemes(true).nth(line_labels::MAX_CURVED_CHARS).is_none();
                        let guided = class.guide.as_ref().filter(|_| curvable && (is_point || matches!(g, Geometry::Polygon(_))));
                        let mut unwrapped = (curvable
                            && (guided.is_some() || (class.placement == LabelPlacement::Curved && matches!(g, Geometry::Polygon(_)))))
                        .then(|| raw.clone());
                        let mut text =
                            if curving || (class.wrap_char.is_none() && class.wrap_length == 0) { raw } else { class.wrap(&raw) };
                        // Placed as at its own size, then that much farther out: the gap between
                        // the label and its feature grows with it too.
                        let size = csize * label_factor;
                        let font = class_fonts.get(ci).copied().flatten();
                        let face = text::Face { bold: class.bold, italic: class.italic, serif: false, family: font };
                        let spacing = class.spacing * label_factor;
                        // Its `stretch` on a curved label that isn't fitted (#2262), within the
                        // spacing's range at this size.
                        let stretched = class.stretch.map(|share| {
                            let range = |s: f64| s as f32 * 1.33 * label_factor;
                            line_labels::Stretch {
                                share,
                                lo: range(rustgis_map::layout::MIN_LETTER_SPACING),
                                hi: range(rustgis_map::layout::MAX_LETTER_SPACING),
                            }
                        });
                        let (bw, bh) = (text::spaced_block_width(&text, csize, face, class.spacing), text::block_height(&text, csize));
                        let from_shown = |(x, y): (f32, f32)| match shown {
                            Some(to) => to
                                .camera
                                .try_to_map(f64::from(x), f64::from(y), to.width, to.height)
                                .map(|m| ctx.view.to_screen(m))
                                .map(|(x, y)| (x as f32, y as f32)),
                            None => Some((x, y)),
                        };
                        // A place in the view shown, where a placement puts it, moved as its class
                        // says (points, as the text's size), unless along a line.
                        let nudged = |(x, y): (f32, f32), p: LabelPlacement| {
                            let (dx, dy) = p.offset(bw, bh, marker, is_point);
                            let (dx, dy) = ((dx + class.offset[0] * 1.33) * label_factor, (dy + class.offset[1] * 1.33) * label_factor);
                            (x + dx, y + dy)
                        };
                        // The same from a place in the frame's points: moved in the view shown, so
                        // right and down are the screen's on a turned or tilted map too (#3508).
                        // Where the place, or the moved one, has no counterpart (behind a tilted
                        // view's camera or in its sky), moved in the frame.
                        let place_at = |at: (f32, f32), p: LabelPlacement| match shown {
                            Some(_) => to_shown(at).and_then(|there| from_shown(nudged(there, p))).unwrap_or_else(|| nudged(at, p)),
                            None => nudged(at, p),
                        };
                        let place = |p: LabelPlacement| place_at((x as f32, y as f32), p);
                        // Where it goes, each with its repeat's index: by its feature (0), or along
                        // a line at its middle and, repeated, every so far either side.
                        let mut places: Vec<(usize, f32, f32, Option<f32>, Vec<LabelGlyph>)> = Vec::new();
                        let mut curves = None;
                        // (A polygon's too: its label point, after its pole.)
                        let mut line_alternatives = Vec::new();
                        let mut line_places = None;
                        // Turned square to a line: no other places round its point.
                        let mut squared = false;
                        if let Some((mx, my)) = moved {
                            places.push((0, mx as f32, my as f32, None, Vec::new()));
                        } else if let (LabelPlacement::Parallel | LabelPlacement::Curved, Geometry::Line(parts)) = (class.placement, g) {
                            let key = (lid, label_id(row), ci, 0);
                            let repeat = class.repeat.map(|r| r * 1.33 * label_factor);
                            let try_others = class.other_positions && repeat.is_none();
                            let saved_anchor = lock.as_ref().and(map.label_lock_line_anchors.get(&key)).copied().filter(|_| try_others);
                            // A lock naming this label without its saved anchor (a failed back-projection) has
                            // no place to hold: sliding it to whatever stretch shows now would move it.
                            if try_others && saved_anchor.is_none() && lock.as_ref().is_some_and(|k| k.contains_key(&key)) {
                                continue;
                            }
                            let (line, locked_at) = if let Some(anchor) = saved_anchor {
                                let target = match &globe {
                                    Some(globe) => globe.forward(anchor),
                                    None => flat.forward(anchor).map(|p| view.to_screen(p)),
                                };
                                let Some((x, y)) = target else { continue };
                                let Some((line, at)) = line_near_anchor(ctx, parts, (x as f32, y as f32), size) else { continue };
                                (std::sync::Arc::new(line), Some(at))
                            } else {
                                let line = screen_line.get_or_insert_with(|| {
                                    longest_on_screen(ctx, parts).and_then(|l| line_labels::Line::new(&l)).map(std::sync::Arc::new)
                                });
                                let Some(line) = line.as_ref() else { continue };
                                (line.clone(), None)
                            };
                            let overrun = size;
                            // Off the line by its class's distance (#1187): above it as the text
                            // reads, or below; its anchors stay on the line. Trying other places,
                            // each on both sides (`line_labels::both_sides`).
                            let off = line_labels::off_line(class.line_offset * 1.33 * label_factor, text::block_height(&text, size));
                            let positions = |width| match locked_at {
                                Some(at) => {
                                    let won = lock.as_ref().and_then(|keys| keys.get(&key)).map_or(0, |won| won.place);
                                    vec![at; (usize::from(won) + 1).min(8)]
                                }
                                None => line_labels::both_sides(line_labels::positions(line.length(), width, overrun), off),
                            };
                            let anchors = |positions: &[f32]| {
                                // Back-project only while locking is requested, never on ordinary frames or replay.
                                if !display.locked || lock.is_some() || matches!(labels_to, Labels::Tilted(..)) {
                                    return Vec::new();
                                }
                                positions
                                    .iter()
                                    .map(|d| {
                                        let (x, y) = line.anchor(*d)?;
                                        match &globe {
                                            Some(globe) => globe.inverse(f64::from(x), f64::from(y)),
                                            None => flat.inverse(view.camera.to_map(f64::from(x), f64::from(y), view.width, view.height)),
                                        }
                                    })
                                    .collect()
                            };
                            if curving {
                                let measure = |t: &str| -> (Vec<String>, Vec<f32>) {
                                    let chars: Vec<String> = t.graphemes(true).map(String::from).collect();
                                    let advances = chars.iter().map(|c| text::measure_in(c, size, face)).collect();
                                    (chars, advances)
                                };
                                let (mut chars, mut advances) = measure(&text);
                                // Fitted to its line (#2265): abbreviated when the full name can't
                                // follow it anywhere it is tried, set on its straightest stretches
                                // when it takes more than a third of it, and spread (the middle
                                // first) when the line has room to spare. The places it can
                                // follow, best first; none: placed as without `fit`. A spread
                                // name follows a smoother course (#2259), so it may go where the
                                // close-set one couldn't.
                                let mut fitted: Option<Vec<f32>> = None;
                                // Its letter spacing, and the close-set one (its own) when spread.
                                let close_gap = spacing * 1.33;
                                let (mut gap, mut spread) = (close_gap, false);
                                if class.fit == rustgis_map::symbology::LabelFit::Auto {
                                    let follows = |advances: &[f32], gap: f32, tried: Vec<f32>| -> Vec<f32> {
                                        tried
                                            .into_iter()
                                            .filter(|d| {
                                                line.curved(advances, gap, size, overrun, Some(*d))
                                                    .and_then(|c| line_labels::curved_off(c, off))
                                                    .is_some()
                                            })
                                            .collect()
                                    };
                                    let close = |advances: &[f32]| -> Vec<f32> {
                                        let len = line_labels::curved_len(advances, close_gap);
                                        // Where it will be placed: a repeat's places as they are.
                                        let tried = match (locked_at, repeat) {
                                            (Some(at), _) => vec![at],
                                            (None, Some(_)) => {
                                                line_labels::repeats(line.length(), repeat).into_iter().map(|(_, d)| d).collect()
                                            }
                                            (None, None) if 3.0 * len > line.length() => line.straightest(len, 8),
                                            (None, None) => line_labels::positions(line.length(), len, overrun),
                                        };
                                        follows(advances, close_gap, tried)
                                    };
                                    let mut at = close(&advances);
                                    if at.is_empty()
                                        && let Some(short) = line_labels::abbreviated(&text, &class.abbreviations)
                                    {
                                        let (c, a) = measure(&short);
                                        at = close(&a);
                                        if !at.is_empty() {
                                            (text, chars, advances) = (short, c, a);
                                        }
                                    }
                                    // Spread over `stretch` of the line, the middle first; where it
                                    // can't follow the line, close-set. With a repeat that names the
                                    // line more than once, only on a line more than two spread names
                                    // long, so close-set repeats still go beside it; on a shorter one
                                    // the repeats stay close-set, as without spreading.
                                    let stretch = class.stretch.unwrap_or(rustgis_map::symbology::DEFAULT_LABEL_STRETCH);
                                    let repeated = line_labels::repeats(line.length(), repeat).len() > 1;
                                    if let Some(wide) = line_labels::spread_gap(&advances, close_gap, line.length(), stretch)
                                        && let len = line_labels::curved_len(&advances, wide)
                                        && !(repeated && line.length() <= 2.0 * len)
                                    {
                                        let tried =
                                            locked_at.map_or_else(|| line_labels::positions(line.length(), len, overrun), |at| vec![at]);
                                        let wide_at = follows(&advances, wide, tried);
                                        if !wide_at.is_empty() {
                                            (at, gap, spread) = (wide_at, wide, true);
                                        }
                                    }
                                    // (A locked label keeps its own place; only its text is fitted.)
                                    fitted = Some(at).filter(|at| !at.is_empty() && locked_at.is_none());
                                } else if let Some(s) = stretched
                                    // Not fitted, with a `stretch` (#2262): spaced to cover that
                                    // share of the line, a repeated one of the room between its
                                    // repeats; at each place where that can't follow the line, at
                                    // its own spacing (below, and `Curves::place`).
                                    && let room = match line_labels::repeats(line.length(), repeat).len() {
                                        1 => line.length(),
                                        _ => repeat.unwrap_or(f32::INFINITY).min(line.length()),
                                    }
                                    && let Some(wide) = s.gap(&advances, room)
                                {
                                    gap = wide;
                                }
                                let first = locked_at.or_else(|| fitted.as_ref().and_then(|f| f.first().copied()));
                                if try_others {
                                    let width = line_labels::curved_len(&advances, gap);
                                    // Places offered at the class's own spacing: a stretched name
                                    // falls back to it place by place (`Curves::place`), so the
                                    // places near the ends a close-set one reaches stay offered.
                                    let close_width = line_labels::curved_len(&advances, close_gap);
                                    let positions =
                                        fitted.clone().map_or_else(|| positions(close_width), |f| line_labels::both_sides(f, off));
                                    // A saved slot the curve cannot take has no truthful preview either (as for a
                                    // straight line): never draw one at the anchor or the middle.
                                    if lock.as_ref().and_then(|k| k.get(&key)).is_some_and(|won| usize::from(won.place) >= positions.len())
                                    {
                                        continue;
                                    }
                                    line_places = Some(LinePlaces { anchors: anchors(&positions), ..Default::default() });
                                    let locked = lock.as_ref().and_then(|k| k.get(&key)).map(|won| usize::from(won.place));
                                    let Some((cx, cy)) = line.anchor(first.unwrap_or(line.length() / 2.0)) else { continue };
                                    let angle = line.parallel(width, overrun, first).map(|(_, _, a)| a);
                                    // Off the line as its curves will be (by the line's direction
                                    // where the text can't fit, as a tilted view's preview is).
                                    let (cx, cy) =
                                        angle.or_else(|| line.direction(first.unwrap_or(line.length() / 2.0))).map_or((cx, cy), |a| {
                                            let (x, y, _) =
                                                line_labels::parallel_off((cx, cy, a), line_labels::side_off(off, locked.unwrap_or(0)));
                                            (x, y)
                                        });
                                    // The preview is also View Unplaced's middle when every curve fails.
                                    places.push((0, cx, cy, angle, Vec::new()));
                                    curves = Some(label_places::Curves::new(
                                        std::sync::Arc::new(label_places::CurveSpec {
                                            line: line.clone(),
                                            chars,
                                            advances,
                                            gap,
                                            own_gap: (gap != close_gap).then_some(close_gap),
                                            size,
                                            overrun,
                                            off,
                                        }),
                                        positions,
                                        locked,
                                    ));
                                } else {
                                    // Fitted without a repeat: on the best place it follows. Spread
                                    // with a repeat (a line more than two spread labels long): there,
                                    // and close-set at the repeats clear of it.
                                    let along: Vec<(usize, f32, f32)> = match (&fitted, repeat) {
                                        (Some(at), None) => at.first().map(|d| (0, *d, gap)).into_iter().collect(),
                                        (Some(at), Some(_)) if spread => {
                                            let first = at.first().copied().unwrap_or(line.length() / 2.0);
                                            let (wide, close) =
                                                (line_labels::curved_len(&advances, gap), line_labels::curved_len(&advances, close_gap));
                                            let clear = (wide + close) / 2.0 + size;
                                            let others = line_labels::repeats_clear_of(line.length(), repeat, first, clear)
                                                .into_iter()
                                                .map(|(i, d)| (i, d, close_gap));
                                            std::iter::once((0, first, gap)).chain(others).collect()
                                        }
                                        _ => line_labels::repeats(line.length(), repeat).into_iter().map(|(i, d)| (i, d, gap)).collect(),
                                    };
                                    for (i, at, gap) in along {
                                        let curve = |gap| {
                                            line.curved(&advances, gap, size, overrun, Some(at))
                                                .and_then(|c| line_labels::curved_off(c, off))
                                        };
                                        // Stretched (#2262) where that can't follow the line
                                        // here: at its own spacing.
                                        let Some(((cx, cy), turns)) =
                                            curve(gap).or_else(|| (gap != close_gap).then(|| curve(close_gap)).flatten())
                                        else {
                                            continue;
                                        };
                                        let glyphs = chars
                                            .iter()
                                            .zip(turns)
                                            .map(|(text, (dx, dy, angle))| LabelGlyph { text: text.clone(), dx, dy, angle })
                                            .collect();
                                        places.push((i, cx, cy, None, glyphs));
                                    }
                                }
                            } else {
                                // A text too long to curve character by character also goes straight.
                                let width = text::spaced_block_width(&text, size, face, spacing);
                                let along = if try_others {
                                    let positions = positions(width);
                                    line_places = Some(LinePlaces { anchors: anchors(&positions), ..Default::default() });
                                    positions.into_iter().enumerate().collect()
                                } else {
                                    line_labels::repeats(line.length(), repeat)
                                };
                                // Alternatives share one width/overrun and stay inside upright's
                                // range: if the middle cannot fit, none can. Keep it as place 0
                                // so a lock's alternative indices do not change.
                                for (i, at) in along {
                                    if let Some((x, y, angle)) = line.parallel(width, overrun, Some(at)).map(|p| {
                                        // Another place's side; a repeat's index is no place's.
                                        line_labels::parallel_off(p, if try_others { line_labels::side_off(off, i) } else { off })
                                    }) {
                                        if try_others && i > 0 {
                                            line_alternatives.push(LabelPlace { x, y, angle: Some(angle), glyphs: Vec::new() });
                                        } else {
                                            places.push((i, x, y, Some(angle), Vec::new()));
                                        }
                                    } else if try_others && i > 0 {
                                        // Keep position/anchor indices aligned even when this slot cannot fit.
                                        line_alternatives.push(LabelPlace { x: f32::NAN, y: f32::NAN, angle: None, glyphs: Vec::new() });
                                    }
                                }
                            }
                        } else if let Some((lx, ly, angle)) = class
                            .square_to
                            .as_ref()
                            .filter(|_| is_point && class.placement == LabelPlacement::Perpendicular && point.is_some())
                            .and_then(|to| {
                                // Square to its nearest line, the line's course taken over a text
                                // height; starting at the point, out by its offset.
                                let target = to.layer.to_ascii_lowercase();
                                // Read, even when it gave no lines (its system can't be converted).
                                if let Some(&id) = square_held.get(&target) {
                                    note_held_id(id);
                                }
                                let runs = square_lines.get(&target)?;
                                let reach = text::block_height(&text, size);
                                let n = square_labels::normal(runs, (x as f32, y as f32), to.within * 1.33, reach, to.side)?;
                                let start = (marker / 2.0 + 2.0 + class.offset[0] * 1.33) * label_factor;
                                Some(square_labels::place(
                                    (x as f32, y as f32),
                                    n,
                                    start,
                                    bw * label_factor,
                                    class.offset[1] * 1.33 * label_factor,
                                ))
                            })
                        {
                            squared = true;
                            places.push((0, lx, ly, Some(angle), Vec::new()));
                        } else if let (Some(line_text), Some(guide)) = (unwrapped.as_deref(), guided)
                            && let Some(lines) = guide_lines.get(&(guide.layer.to_ascii_lowercase(), guide.field.clone()))
                            && let Some(((cx, cy), glyphs)) = {
                                // Its feature's value in the guide's field, matching its line.
                                let value = guide.field.as_deref().and_then(|f| ds_ptr.field_index(f)).map(|fi| ds_ptr.value(row, fi));
                                let value = value.filter(|v| !v.is_null()).map(|v| v.to_string());
                                let near = match g {
                                    Geometry::Polygon(polys) => {
                                        // Its projected extent on the screen, cheaper than its
                                        // outline, to look for a guide line near (on the flat map).
                                        let within = globe.is_none().then(|| {
                                            let e = extents.get(row).copied().unwrap_or_else(|| g.extent());
                                            [(e.min_x, e.min_y), (e.max_x, e.min_y), (e.min_x, e.max_y), (e.max_x, e.max_y)]
                                                .into_iter()
                                                .map(|(cx, cy)| ctx.view.to_screen(Coord::new(cx, cy)))
                                                .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, (sx, sy)| {
                                                    let (sx, sy) = (sx as f32, sy as f32);
                                                    [b[0].min(sx), b[1].min(sy), b[2].max(sx), b[3].max(sy)]
                                                })
                                        });
                                        guide_labels::Near::Polygon(within, Box::new(|| area_labels::screen_rings(ctx, polys)))
                                    }
                                    _ => guide_labels::Near::Point((x as f32, y as f32)),
                                };
                                guide_labels::glyphs(
                                    lines,
                                    value.as_deref(),
                                    near,
                                    line_text,
                                    |c| text::measure_in(c, size, face),
                                    spacing * 1.33,
                                    stretched,
                                    size,
                                )
                            }
                        {
                            // On its line: no other places round its point.
                            squared = true;
                            places.push((0, cx, cy, None, glyphs));
                            text = unwrapped.take().unwrap_or_default();
                        } else if let (Some(line_text), Geometry::Polygon(polys)) = (unwrapped.as_deref(), g)
                            && class.placement == LabelPlacement::Curved
                            && let Some(((cx, cy), glyphs)) = area_labels::glyphs(
                                ctx,
                                polys,
                                line_text,
                                |c| text::measure_in(c, size, face),
                                spacing * 1.33,
                                stretched,
                                size,
                            )
                        {
                            places.push((0, cx, cy, None, glyphs));
                            text = unwrapped.take().unwrap_or_default();
                        } else {
                            let (lx, ly) = place(class.placement);
                            // Turned by its angle expression (degrees clockwise), about its centre,
                            // kept upright as labels turned with a turned map are.
                            let turned = exprs
                                .and_then(|e| e.angle(ds_ptr, row))
                                .filter(|a| *a != 0.0)
                                .map(|a| rustgis_tiles::symbols::upright(a.to_radians()))
                                .filter(|a| *a != 0.0);
                            // A polygon's label trying other places (#3268) goes first where its
                            // shape fits best inside (a pole of inaccessibility), then here. A curved
                            // or guided one has its own course, which this is only what's left of.
                            let tries = moved.is_none() && goes_inside(class, g);
                            let key = (lid, label_id(row), ci, 0);
                            let locked_at = lock.as_ref().and_then(|k| k.get(&key)).map(|won| won.place);
                            // Whether a place in the frame's points is in the view shown.
                            let on_shown = |(x, y): (f64, f64)| (0.0..=shown_w).contains(&x) && (0.0..=shown_h).contains(&y);
                            let in_view = |at: (f32, f32)| to_shown(at).is_some_and(|(x, y)| on_shown((f64::from(x), f64::from(y))));
                            // Whether its label point is in the view shown.
                            let own_seen = point.is_some() && in_view((x as f32, y as f32));
                            // Its part's rings as shown, whole and cut to the view: each thinned once.
                            // The box round it is the whole one's, which the search inside thins first.
                            let rings: [std::cell::OnceCell<_>; 2] = Default::default();
                            let ringed = |clip: bool| {
                                rings[usize::from(clip)].get_or_init(|| area_labels::shown_rings(ctx, g, shown, clip)).as_ref()
                            };
                            let pole = |clip: bool| area_labels::pole(ctx, ringed(clip)?.clone(), bw / bh, shown);
                            // The place a search found, in the view shown, and whether it searched
                            // the part in view: what the places further inside are counted from.
                            let mut search_origin = None;
                            // Where it goes first, when that isn't its label point: locked there,
                            // the map place it was locked at (not what a search finds now, as along
                            // a flat stretch many places are as good); not locked, the pole, when a
                            // search finds one in view, or with its label point out of view too, the
                            // pole of its part in view (#3276). Locked at a later place, neither.
                            let first = match locked_at {
                                _ if !tries => None,
                                Some(0) => {
                                    let target = map.label_lock_line_anchors.get(&key).copied().and_then(|anchor| match &globe {
                                        Some(globe) => globe.forward(anchor),
                                        None => flat.forward(anchor).map(|p| view.to_screen(p)),
                                    });
                                    let Some((x, y)) = target else { continue };
                                    Some((x as f32, y as f32)).filter(|&at| point.is_some() || in_view(at))
                                }
                                Some(_) => None,
                                None => {
                                    let whole = pole(false);
                                    let inside = whole
                                        .filter(|&(_, (px, py))| on_shown((f64::from(px), f64::from(py))))
                                        .map(|found| (found, false))
                                        .or_else(|| if own_seen { None } else { pole(true).map(|found| (found, true)) });
                                    // (With none in view, the whole one's: places near it may be.)
                                    search_origin = inside.or(whole.map(|found| (found, false))).map(|((_, there), clip)| (there, clip));
                                    inside.map(|((here, _), _)| here)
                                }
                            };
                            // Its label point, where that is a place for it: not one out of view
                            // when it has a place in view.
                            let own = point.is_some() && (first.is_none() || locked_at.is_some() || own_seen);
                            // Locked at a later place, it needs neither of the first two.
                            let locked_later = locked_at.is_some_and(|place| place >= 2);
                            if tries && !own && first.is_none() && !locked_later {
                                continue;
                            }
                            // A callout's line goes back to the place inside when the label point
                            // isn't in view.
                            if let Some((fx, fy)) = first
                                && !own_seen
                            {
                                anchor = Some((f64::from(fx), f64::from(fy)));
                            }
                            // A place in the frame's points on the map, and one on the map on the screen.
                            let on_map = |(x, y): (f32, f32)| match &globe {
                                Some(globe) => globe.inverse(f64::from(x), f64::from(y)),
                                None => flat.inverse(view.camera.to_map(f64::from(x), f64::from(y), view.width, view.height)),
                            };
                            // After the first two places, those a point's label tries, in that order.
                            // A name wider or taller than the box of its part goes round that box
                            // (#3484), each as far off the box's side or corner. One that fits stays
                            // on its own polygon, off whose box it would read as another's: it goes
                            // a text box away from the first place, then two, where the whole of it
                            // is inside the polygon and in view (#3500). All upright in the view
                            // shown, and none for a label turned by its expression, whose box this
                            // isn't. A place not tried, or with none on the map for a lock to keep
                            // (past the globe's edge), keeps its slot.
                            let mut later = Vec::new();
                            if let Some(place) = locked_at.filter(|_| tries && locked_later) {
                                // Locked there: the map place it was locked at, as the first is,
                                // and like it no label where that has no place in this view.
                                let target = map.label_lock_line_anchors.get(&key).copied().and_then(|anchor| match &globe {
                                    Some(globe) => globe.forward(anchor),
                                    None => flat.forward(anchor).map(|p| view.to_screen(p)),
                                });
                                let Some((x, y)) = target else { continue };
                                // The slots before it (the label point's is the first), then its own.
                                later.resize(usize::from(place) - 2, LabelPlace::from((f32::NAN, f32::NAN)));
                                later.push(LabelPlace::from((x as f32, y as f32)));
                            } else if tries
                                && turned.is_none()
                                && locked_at.is_none()
                                && let Some((left, top, right, bottom)) = ringed(false).and_then(|r| area_labels::around(r))
                            {
                                // A place in the view shown as one in the frame's points.
                                let slot = |there: Option<(f32, f32)>| {
                                    let here = there.and_then(from_shown);
                                    LabelPlace::from(here.filter(|&at| on_map(at).is_some()).unwrap_or((f32::NAN, f32::NAN)))
                                };
                                // Which way each goes, across and down.
                                let ways: Vec<_> = LabelPlacement::Center
                                    .alternatives()
                                    .map(|p| {
                                        let sign = |d: f32| {
                                            if d < 0.0 {
                                                -1.0
                                            } else if d > 0.0 {
                                                1.0
                                            } else {
                                                0.0
                                            }
                                        };
                                        let (dx, dy) = p.offset(0.0, 0.0, 0.0, false);
                                        (p, sign(dx), sign(dy))
                                    })
                                    .collect();
                                let (w, h) = (bw * label_factor, bh * label_factor);
                                if w > right - left || h > bottom - top {
                                    let along = |way: f32, lo: f32, hi: f32| (lo + hi) / 2.0 + way * (hi - lo) / 2.0;
                                    later.extend(ways.iter().map(|&(p, x, y)| {
                                        let there = nudged((along(x, left, right), along(y, top, bottom)), p);
                                        slot(Some(there).filter(|&(x, y)| on_shown((f64::from(x), f64::from(y)))))
                                    }));
                                } else if let Some(((x0, y0), clip)) = search_origin
                                    && let Some(rings) = ringed(clip)
                                {
                                    let holds = area_labels::holds(rings.clone(), (w, h));
                                    // Clear of a label of its size at the place before.
                                    let (across, down) = (w + 2.0 * class.clearance, h + 2.0 * class.clearance);
                                    // (Two opposite corners stand for the box: the view is a rectangle.)
                                    let seen = |(x, y): (f32, f32)| {
                                        [(x - w / 2.0, y - h / 2.0), (x + w / 2.0, y + h / 2.0)]
                                            .into_iter()
                                            .all(|(x, y)| on_shown((f64::from(x), f64::from(y))))
                                    };
                                    for boxes in [1.0, 2.0] {
                                        later.extend(ways.iter().map(|&(_, x, y)| {
                                            let there = nudged((x0 + x * boxes * across, y0 + y * boxes * down), class.placement);
                                            slot(Some(there).filter(|&at| seen(at) && holds(at)))
                                        }));
                                    }
                                }
                            }
                            // Each place on the map, while the lock is taken (never from a tilted
                            // view): it keeps the one it took.
                            if tries && display.locked && lock.is_none() && !matches!(labels_to, Labels::Tilted(..)) {
                                let label_point = (x as f32, y as f32);
                                let mut anchors = vec![on_map(first.unwrap_or(label_point))];
                                if own || !later.is_empty() {
                                    anchors.push(own.then(|| on_map(label_point)).flatten());
                                }
                                anchors.extend(later.iter().map(|p: &LabelPlace| on_map((p.x, p.y))));
                                line_places = Some(LinePlaces { anchors, ..Default::default() });
                            }
                            // The label point is the place after the first, so a lock that took it
                            // there finds it; without it, its slot stays before the later ones.
                            if tries && (own || !later.is_empty()) {
                                let (x, y) = if own { (lx, ly) } else { (f32::NAN, f32::NAN) };
                                line_alternatives.push(LabelPlace { x, y, angle: turned, glyphs: Vec::new() });
                                line_alternatives.append(&mut later);
                            }
                            let (px, py) = first.map_or((lx, ly), |first| place_at(first, class.placement));
                            places.push((0, px, py, turned, Vec::new()));
                        }
                        // Heavier classes first (#2803; labels moved by hand before all of them,
                        // so the others keep off them), then, among equals, layers above, the
                        // classes listed first (#732), then bigger polygons: a class
                        // (ci ≤ MAX_LABEL_CLASSES, 1e9 each) never outweighs a layer (1e12), nor
                        // an area (≤ 1e8) a class. A line's repeats come after its label at the
                        // middle, nearest first (lines have no area).
                        let weight = if moved.is_some() { PLACED_FIRST } else { class.weight };
                        let pri = (n_layers - li) as f64 * 1e12 - ci as f64 * 1e9 + area;
                        let last = places.len().saturating_sub(1);
                        for (n, (i, mut lx, mut ly, mut angle, mut glyphs)) in places.into_iter().enumerate() {
                            let key = (lid, label_id(row), ci, i);
                            // Locked, only the repeats placed then.
                            if lock.as_ref().is_some_and(|k| !k.contains_key(&key)) {
                                continue;
                            }
                            // A point's label may go round it when its own place is taken (#1011);
                            // locked, it goes where it went then, and nowhere else.
                            let others = || {
                                if is_point {
                                    class
                                        .placement
                                        .alternatives()
                                        .filter(|_| class.other_positions && moved.is_none() && !squared)
                                        .map(place)
                                        .map(LabelPlace::from)
                                        .collect::<Vec<_>>()
                                } else {
                                    line_alternatives.clone()
                                }
                            };
                            let alternatives = match lock.as_ref().and_then(|k| k.get(&key)) {
                                Some(&won) => {
                                    if let Some(at) = usize::from(won.place).checked_sub(1).and_then(|i| others().into_iter().nth(i)) {
                                        (lx, ly, angle, glyphs) = (at.x, at.y, at.angle, at.glyphs);
                                    } else if won.place > 0 && !is_point && curves.is_none() {
                                        // Do not slide a locked line to its middle when its saved place
                                        // cannot be represented. Without a valid saved place there is also
                                        // no truthful View Unplaced preview; never invent one at the middle.
                                        // Point alternatives have a fixed shape.
                                        continue;
                                    }
                                    Vec::new()
                                }
                                None => others(),
                            };
                            // (The text copied for each repeat but the last, which takes it.)
                            let text = if n == last { std::mem::take(&mut text) } else { text.clone() };
                            label_candidates.push(Candidate {
                                label: PlacedLabel {
                                    text,
                                    x: lx,
                                    y: ly,
                                    size,
                                    color: ccolor,
                                    halo: class.halo.then_some(class.halo_color_for(ccolor)),
                                    halo_width: class.halo_width.map(|w| w * label_factor),
                                    bold: class.bold,
                                    icon: None,
                                    align: 0.0,
                                    framed: false,
                                    italic: class.italic,
                                    spacing,
                                    font,
                                    line_align: class.line_align,
                                    angle,
                                    collide: rustgis_tiles::Collide {
                                        // Its class's room kept free of other labels (#2828).
                                        text_padding: class.clearance,
                                        // Shown all: over the other labels where they crowd.
                                        text_allow_overlap: class.show_all,
                                        // Callouts: a label set by its feature (not along a line,
                                        // rotated or not) may move off a crowded spot, a line drawn
                                        // back to it; one moved by hand, a line's too, keeps its line.
                                        callout_reach: if moved.is_some() || (!along_line(class.placement, g) && glyphs.is_empty()) {
                                            class.callout.unwrap_or(0.0)
                                        } else {
                                            0.0
                                        },
                                        callout_anchor: anchor.map(|(ax, ay)| [ax as f32 - lx, ay as f32 - ly]),
                                        callout_offset: lock.as_ref().and_then(|k| k.get(&key)).and_then(|won| won.callout),
                                        pinned: moved.is_some(),
                                        source: fid.map(|id| (lid, id, ci as u32)),
                                        ..Default::default()
                                    },
                                    // (Not behind characters curved one by one.)
                                    background: class
                                        .background
                                        .as_ref()
                                        .filter(|b| b.draws() && glyphs.is_empty() && curves.is_none())
                                        .map(|b| b.scaled(label_factor)),
                                    glyphs,
                                },
                                weight,
                                priority: pri - i as f64,
                                key,
                                alternatives,
                                curves: curves.take(),
                                line: line_places.take(),
                                row,
                                remove_duplicates: class.remove_duplicates,
                                marks_point: is_point,
                            });
                        }
                    }
                }
            }
            if keeps_labels
                && !(unseen && labels.obstacle_weight > 0)
                && let (Some(candidates), Some(obstacles)) = (label_candidates.get(first_label..), label_obstacles.get(first_obstacle..))
                && Gathered::bytes(candidates, obstacles) <= room
            {
                gave_labels = Some(Gathered { candidates: candidates.to_vec(), obstacles: obstacles.to_vec(), ..Default::default() });
            }
            if complete_source && matches!(labels_to, Labels::Own | Labels::Turned(_)) {
                compact_label_candidates(&mut label_candidates);
            }
            Ok(())
        };
        if let Some(source) = source {
            let mut chunk = layer.clone();
            chunk.source = None;
            // Its chunks come in the source's own system.
            chunk.dataset.held_in = source.coord_crs();
            chunk.clear_cache();
            chunk.dataset.features = Vec::new().into();
            // Only the features near the view are read when nothing the layer draws comes from
            // beyond them (#1065): those whose boxes meet the cull extent. Otherwise every
            // feature: labels, shadows and other effects reach in from beyond the view. The box
            // must hold every feature drawn in the cull extent, straight edges and all:
            // - on a map drawn in the source's own system (a UTM file on a UTM map, a Web Mercator
            //   file on Web Mercator), the cull extent itself, in the file's units (#2788): the
            //   map draws its geometry as it is;
            // - on Web Mercator, for a source in longitude/latitude, the cull extent's box in
            //   longitude/latitude, short of the latitudes Web Mercator clamps (a view reaching
            //   them reads everything): Web Mercator maps longitude and latitude each on its own,
            //   so a feature whose box misses that box is drawn wholly outside the cull extent.
            // In another projection, or from another system, an edge drawn straight between two
            // places can cross the view while the feature's box misses it, so those read
            // everything. So does a source whose reads by area leave some features out (a
            // Shapefile's records without a usable box), and a GPU frame, whose meshes are made a
            // batch at a time: which features share a batch decides which fall back to the CPU.
            // And a box over most of the layer reads it all, in file order: asking the index which
            // records nearly all of them are costs more than reading the few left over.
            let crs = source.coord_crs();
            let view_only = globe.is_none()
                && !gpu
                && matches!(labels_to, Labels::Own | Labels::Turned(_))
                && draws_in_view_only(&chunk, !display.paused, shore.is_some());
            // On a map drawn in the file's own system.
            let own_map = globe.is_none()
                && crs != rustgis_data::raster::Crs::LonLat
                && source.reads_own_box()
                && flat.held(crs).is_ok_and(|held| held.is_identity());
            let own_units = view_only && own_map;
            let lonlat_box_holds = view_only
                && !own_units
                && crs == rustgis_data::raster::Crs::LonLat
                && matches!(flat, rustgis_map::projection::Flat::Mercator)
                && within_mercator_lats(&ctx.cull);
            // Both read by the file's own boxes, once a whole read has found them holding their
            // shapes.
            let own = own_units && source.finds_all_by_area();
            let lonlat = lonlat_box_holds && source.finds_all_by_area();
            // Every other pairing reads by the features' boxes as drawn, once a frame that read
            // them all has indexed them (#2788); not one the file's own boxes serve, even before
            // they are found holding, which an index would only duplicate, nor a file in
            // longitude/latitude on Web Mercator, which draws from its display copy, whose boxes
            // aren't gathered (at the latitudes Web Mercator clamps it reads every feature).
            let mercator_lonlat = crs == rustgis_data::raster::Crs::LonLat && matches!(flat, rustgis_map::projection::Flat::Mercator);
            let drawn = view_only && !own_units && !lonlat_box_holds && !mercator_lonlat && source.visits_ids();
            // Only while the source is as it was opened: a file changed since reads again, and
            // one gone fails as a read of it would.
            let unchanged = match (own || lonlat || drawn).then(|| source.same_as_opened()) {
                Some(Err(e)) => {
                    if let Some(s) = &mut layer.source {
                        s.error = Some(e.to_string());
                    }
                    *failed_source = Some(layer.instance_id());
                    return None;
                }
                Some(Ok(same)) => same,
                None => false,
            };
            let owner = layer.source.as_ref();
            let grids = rustgis_data::raster::crs::grid_generation();
            let path_key = format!(
                "{key} {grids} {}",
                if own {
                    "own"
                } else if lonlat {
                    "lonlat"
                } else {
                    "drawn"
                }
            );
            // Looked up for every frame that may read only its view, so that a packing for another
            // key (a projection, datum grids or way of reading since left) no longer counts.
            let index = view_only.then(|| owner?.drawn_index(&path_key)).flatten().filter(|_| drawn && unchanged);
            // What a frame asks the source for to draw the map extent `e` (the cull extent, or a
            // wider one to keep): `None` reads every feature. The box must hold every feature
            // drawn in `e`, straight edges and all:
            // - on a map drawn in the source's own system (a UTM file on a UTM map, a Web Mercator
            //   file on Web Mercator), `e` itself, in the file's units: the map draws its geometry
            //   as it is;
            // - on Web Mercator, for a source in longitude/latitude, `e`'s box in
            //   longitude/latitude, short of the latitudes Web Mercator clamps: Web Mercator maps
            //   longitude and latitude each on its own, so a feature whose box misses that box is
            //   drawn wholly outside `e`;
            // - otherwise, the features whose boxes as drawn meet `e`, from the index (#2788): the
            //   boxes the draw loop culls by.
            // A box over most of the layer reads it all, in file order: asking for nearly every
            // feature costs more than reading the few left over.
            let read_of = |e: &Extent| -> Option<ViewRead> {
                if own {
                    let ll = lonlat_box(&flat, e);
                    (!ll.is_some_and(|ll| covers_most(&ll, &source.info().extent)))
                        .then_some(ViewRead::Request(rustgis_data::source::Request { extent: ll, limit: usize::MAX, own: Some((crs, *e)) }))
                } else if lonlat {
                    let b = lonlat_box(&flat, e).filter(|_| within_mercator_lats(e))?;
                    (!covers_most(&b, &source.info().extent)).then_some(ViewRead::Request(rustgis_data::source::Request {
                        extent: Some(b),
                        limit: usize::MAX,
                        own: None,
                    }))
                } else {
                    let index = index.as_ref()?;
                    // Under half of them, or a stopped frame, which reads no further.
                    let ids = index.query(f32_box(e), index.len().saturating_sub(1) / 2, cancel::requested)?;
                    Some(ViewRead::Ids(ids))
                }
            };
            // The source's long loops that only look at Cancel see the frame's stop too.
            let _stop = cancel::current().map(rustgis_data::progress::also_stop_when);
            let near_read = read_of(&ctx.cull);
            let near = near_read.is_some().then_some(ctx.cull);
            // A view read this way is kept with the geometry drawn from it, for the frames of the
            // views inside it: the same view again, a short pan, a zoom in, a restyle, an export.
            // It is read a margin wider than it draws, so a short pan still finds it, unless a view
            // this coarse was too large to keep. It is kept for the projection, the datum grids and
            // the way the frame read, within what the source's share of the map's view memory
            // leaves beside its interaction rows and its index; its boxes are in map units.
            let res = view.camera.res;
            let share = owner.map_or(0, |o| o.budget().saturating_sub(layer.view_cache_bytes()));
            let room = share.saturating_sub(owner.map_or(0, |o| o.drawn_index_bytes())).min(rustgis_map::source::KEPT_VIEW_BYTES);
            let kept = near.filter(|_| unchanged).and_then(|n| owner?.kept_view(&path_key, &n, room));
            let wide = cull_extent(view, KEEP_MARGIN);
            let keep = (near.is_some() && unchanged && kept.is_none() && owner.is_some_and(|o| o.view_worth_keeping(&path_key, res)))
                .then(|| read_of(&wide).map(|r| (wide, r)))
                .flatten();
            let mut keeping: Option<(Vec<rustgis_map::Layer>, usize)> = (keep.is_some() || kept.is_some()).then(|| (Vec::new(), 0));
            // A frame reading every feature gathers their boxes as drawn, to index them, unless an
            // index is kept or was too large for this key.
            // Room for as many as the source says it holds, held at once and sorted where they lie
            // to pack the index; none when that doesn't fit the source's share.
            let wanted = drawn
                && unchanged
                && index.is_none()
                && near_read.is_none()
                && owner.is_some_and(|o| o.drawn_index_wanted(&path_key, share));
            let count = source.info().count.and_then(|n| usize::try_from(n).ok());
            let gathered_too_much = wanted && count.is_some_and(|n| n.saturating_mul(rustgis_map::source::PACKING_BYTES) > share);
            let mut gathering: Option<Vec<(u32, [f32; 4])>> = count.filter(|_| wanted && !gathered_too_much).and_then(|n| {
                let mut boxes = Vec::new();
                boxes.try_reserve_exact(n).ok().map(|()| boxes)
            });
            // As many boxes as the source said it holds, not the room reserved (which may be more).
            let limit = count.unwrap_or(0);
            // Records the read left out: one it couldn't read this time may read on another.
            let mut skipped = 0usize;
            // The view's own read isn't needed when a wider one is read to keep: its ids let go.
            let near_read = near_read.filter(|_| keep.is_none());
            let mut draw_rows = |chunk: &mut rustgis_map::Layer, row_offset: usize| -> rustgis_data::Result<()> {
                chunk.selection = chunk
                    .dataset
                    .features
                    .rows()
                    .enumerate()
                    .filter_map(|(r, row)| selected_order.contains_key(&row.id()).then_some(r))
                    .collect();
                draw_chunk(chunk, row_offset)?;
                if let Some((chunks, bytes)) = &mut keeping {
                    *bytes = bytes.saturating_add(chunk.view_cache_bytes());
                    if *bytes <= room {
                        chunks.push(chunk.clone());
                    } else {
                        chunks.clear();
                    }
                }
                // Each row's box as the frame culled it; a chunk drawn without them (or an id an
                // index can't hold) leaves the index unmade.
                let gathered = gathering.as_mut().is_some_and(|boxes| {
                    let extents = chunk.projected_extents();
                    chunk.is_cached(&key)
                        && extents.len() == chunk.dataset.features.len()
                        && chunk.dataset.features.rows().zip(extents).all(|(row, e)| {
                            // A shape of another kind than the layer's (a malformed file) may be
                            // drawn past its box (a point's marker): no index.
                            row.geometry().is_none_or(|g| g.kind() == chunk.dataset.geometry_type)
                                && (e.is_empty()
                                    // Never more than it has room for: a source that gives more
                                    // than it said gets no index.
                                    || (boxes.len() < limit
                                        && u32::try_from(row.id()).is_ok_and(|id| {
                                            boxes.push((id, f32_box(e)));
                                            true
                                        })))
                        })
                });
                if !gathered {
                    gathering = None;
                }
                chunk.clear_cache();
                chunk.dataset.features = Vec::new().into();
                Ok(())
            };
            let result = match &kept {
                Some(kept) => kept.iter().try_for_each(|rows| {
                    // A frame no longer wanted draws no further (see `cancel`).
                    if cancel::requested() {
                        return Err(rustgis_data::DataError::Cancelled);
                    }
                    chunk.draw_rows_of(rows);
                    draw_rows(&mut chunk, 0)
                }),
                None => {
                    // A read of every feature on a map in the file's own system takes those
                    // longitude/latitude can't place too, as a read of the view there does.
                    let whole = own_map.then(|| {
                        ViewRead::Request(rustgis_data::source::Request {
                            extent: None,
                            limit: usize::MAX,
                            own: Some((crs, rustgis_data::source::whole_plane())),
                        })
                    });
                    let read = keep.as_ref().map(|(_, r)| r).or(near_read.as_ref()).or(whole.as_ref());
                    let mut row_offset = 0usize;
                    visit_within(source.as_ref(), read, &mut |features| {
                        // A frame no longer wanted reads no further (see `cancel`).
                        if cancel::requested() {
                            return Err(rustgis_data::DataError::Cancelled);
                        }
                        let offset = row_offset;
                        row_offset = row_offset.saturating_add(features.len());
                        chunk.clear_cache();
                        chunk.dataset.features = features.into();
                        chunk.touch_geometry();
                        draw_rows(&mut chunk, offset)
                    })
                    .map(|batch| skipped = batch.skipped)
                }
            };
            // Kept only when drawn whole, for the datum grids there still are.
            if let (Ok(()), Some(owner)) = (&result, owner)
                && rustgis_data::raster::crs::grid_generation() == grids
            {
                // Not a view a record was left out of: one it couldn't read this time may read on
                // another.
                if let Some((chunks, bytes)) = keeping.filter(|_| skipped == 0) {
                    let fits = bytes <= room;
                    match (keep, &kept) {
                        (Some((read, _)), _) => owner.keep_view(&path_key, read, res, fits.then_some((chunks, bytes))),
                        (None, Some(drawn)) if fits => owner.refresh_kept_view(&path_key, drawn, chunks, bytes),
                        _ => {}
                    }
                }
                // An index is made only from a read that gave every feature of a file as it was
                // opened, in a frame still wanted: a feature left out of it would never be read.
                if gathered_too_much {
                    owner.refuse_drawn_index(&path_key, count.unwrap_or(0).saturating_mul(rustgis_map::source::PACKING_BYTES));
                } else if let Some(boxes) = gathering.filter(|_| skipped == 0 && !cancel::requested())
                    && source.same_as_opened().is_ok_and(|same| same)
                {
                    owner.index_drawn_boxes(&path_key, boxes, share);
                } else if wanted && !cancel::requested() && source.same_as_opened().is_ok_and(|same| same) {
                    // Gathered for nothing (a record left out, a row of another kind, more rows
                    // than the source said): the next whole read would be the same, so none is
                    // gathered again for this key, until the source is opened again.
                    owner.refuse_drawn_index(&path_key, usize::MAX);
                }
            }
            // Declined (`pictureless`): no frame, whatever the source made of the stop.
            if declined {
                return None;
            }
            if let Err(e) = result {
                // Stopped, not failed: the source is fine.
                if cancel::requested() {
                    return None;
                }
                if let Some(s) = &mut layer.source {
                    s.error = Some(e.to_string());
                }
                *failed_source = Some(layer.instance_id());
                return None;
            }
            if let Some(source) = &mut layer.source {
                source.clear_whole_draw_error();
            }
        } else if let Err(e) = draw_chunk(layer, 0) {
            if !declined {
                log::warn!("cannot render layer '{}': {e}", layer.name);
            }
            return None;
        }
        if let Some(c) = gave_labels {
            layer_label_bytes += Gathered::bytes(&c.candidates, &c.obstacles);
            layer_labels.push(((lid, li), c));
        }
        if let (Some(spool), Some(x)) = (&mut extrusions, &layer.extrusion)
            && let Err(e) = spool.draw(if direct { &mut pm } else { &mut target }, ctx, x)
        {
            if let Some(source) = &mut layer.source {
                source.error = Some(e.to_string());
            }
            *failed_source = Some(layer.instance_id());
            return None;
        }
        if let Some(sheet) = extruded_charts {
            let dest = if direct { &mut pm } else { &mut target };
            dest.place(sheet, Transform::identity(), 1.0, rustgis_map::effects::Blend::Normal, None);
        }
        if complete_source {
            if let (Some(a), Some(base)) = (layer.aggregation, aggregate_symbol) {
                bins.draw(if direct { &mut pm } else { &mut target }, ctx, a, &base);
            }
            // The water layer's shore band, over its fill and with its opacity, mask and blend.
            if let Some((water, darkness)) = &shore {
                terrain::paint_shore(if direct { &mut pm } else { &mut target }, water, view, *darkness);
                cpu_dirty = true;
                layer_drew = true;
            }
            if !direct {
                if target.is_recording() {
                    pm.place(target, Transform::identity(), opacity, layer_blend, None);
                } else if gpu_own {
                    // Nothing drawn (a source that gave no rows): nothing to place.
                    cpu_dirty = dirty_before;
                    if layer_drew {
                        place_alone(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs, std::sync::Arc::new(target.into_pixmap()), opacity)?;
                        gpu_alone += 1;
                    }
                } else {
                    composite(&mut pm, target.pixmap());
                }
            }
        }
        highlights.sort_by_key(|(rank, ..)| *rank);
        for (_, geometry, symbol, strokes, turn) in highlights {
            ctx.highlight(&mut pm, &geometry, &symbol, &strokes, turn);
            cpu_dirty = true;
        }
    }
    pm.layer(None);
    approximations::layer(None);
    // A frame stopped part-way (see `cancel`) is no frame: its tiles, labels and effects aren't
    // worth working out. Nor is one the last layer left a picture in (see `pictureless`).
    if cancel::requested() || (pictureless && (cpu_dirty || holds_picture(&cmds))) {
        return None;
    }
    if let Some((a, pixels)) = drawn_alone.take().filter(|_| complete(&tile_out)) {
        let (candidates, fixed, tiles) = (label_candidates.clone(), fixed_labels.clone(), tile_out.clone());
        let (sprites, bursts) = (ctx.sprites.borrow().clone(), ctx.bursts.get());
        let obstacles = label_obstacles.clone();
        captured_alone = Some((a, frame_cache::Alone { pixels, sprites, bursts, candidates, obstacles, fixed, tiles }));
    }
    if let Some(id) = below {
        draw_tiles!(Some(id));
    }
    if map.graticule_on_top {
        draw_graticule!();
        // The grid's lines left as a picture (Lyon refused them) spoil a turned or tilted
        // stand-in as a layer's would.
        if pictureless && (cpu_dirty || holds_picture(&cmds)) {
            return None;
        }
    }
    // Kept once the frame is done: not a GPU scene that the CPU draws whole instead.
    let keep = cached.take().map(|plan| move || frame_cache::keep(plan, captured, captured_alone, layer_labels));
    // A band of a tilted view: the sun's glint on the terrain's water, over the water's own fill.
    if matches!(labels_to, Labels::Tilted(..) | Labels::Shared)
        && let Some(g) = TILT_GLINT.with(|g| g.borrow().clone())
    {
        g.paint(pm.pixels(), view);
    }
    if let Some(g) = &globe {
        globe_shading(pm.pixels(), g, water, space(view, map), view.pixels_per_point as f32);
    }
    // Tile labels, after every layer's own, the lightest included (#2803).
    if lock.is_none() {
        for (i, (l, pri)) in tile_out.labels.into_iter().enumerate() {
            label_candidates.push(tile_candidate(l, pri, i));
        }
    }
    // A layer wholly transparent shows no points to keep off. (Here, not as they are gathered:
    // kept ones take no transparency.)
    if !label_obstacles.is_empty() {
        let unseen: std::collections::HashSet<u32> =
            map.layers.iter().filter(|l| l.opacity() * group_opacity.get(&l.id).copied().unwrap_or(1.0) <= 0.0).map(|l| l.id).collect();
        label_obstacles.retain(|o| !unseen.contains(&o.owner.0));
    }
    if let Labels::Tilted(to, out) = &mut labels_to {
        // At their places in the tilted view; those behind the camera, under the sky or too far
        // to read are left out.
        let (from, to) = (*view, **to);
        let (tw, th) = (to.width, to.height);
        let sky_y = to.camera.sky_y(th).unwrap_or(0.0) as f32;
        let at = move |x: f32, y: f32| -> Option<(f32, f32)> {
            let m = from.camera.to_map(f64::from(x), f64::from(y), from.width, from.height);
            let near = to.camera.depth_scale(m, th).is_some_and(|k| k >= LABEL_MIN_DEPTH_SCALE);
            let (sx, sy) = to.camera.try_to_screen(m, tw, th).filter(|_| near)?;
            (sy as f32 > sky_y).then_some((sx as f32, sy as f32))
        };
        let fixed = fixed_labels.into_iter().map(fixed_candidate);
        for c in fixed.chain(label_candidates) {
            out.candidates.extend(tilt_candidate(c, &at));
        }
        // Markers on the ground, as large as their band is shown (those standing up are the view's),
        // merged with the other bands' by the point of the view, within what the frame may hold.
        let held = out.obstacles.len() + label_obstacles.len();
        let limit = if held < obstacle_check_from() { usize::MAX } else { *obstacle_room.get_or_insert_with(obstacle_limit) };
        let mut left_out = std::collections::BTreeMap::<u32, usize>::new();
        for o in std::mem::take(&mut label_obstacles) {
            let Some((x, y)) = at(o.x, o.y) else { continue };
            let o = Obstacle { x, y, r: shown_reach(&at, (o.x, o.y), o.r), ..o };
            let layer = o.owner.0;
            if !out.merges.entry(layer).or_default().add(&mut out.obstacles, o, limit) {
                *left_out.entry(layer).or_insert(0) += 1;
            }
        }
        // Said as a flat frame says it: this merge crosses the bands, which each only see their own.
        for layer in map.layers.iter() {
            if let Some(n) = left_out.get(&layer.id) {
                approximations::obstacles_left_out(&layer.name, *n);
            }
        }
        label_candidates = Vec::new();
        label_obstacles = Vec::new();
        fixed_labels = Vec::new();
    }
    let turned = match &labels_to {
        Labels::Own | Labels::Shared => None,
        Labels::Turned(to) | Labels::Tilted(to, _) => Some(*to),
    };
    let (lw, lh) = match turned {
        Some(to) => {
            // Into the turned view's screen, where point labels stay upright.
            let (from, target) = (*view, *to);
            let at = move |x: f32, y: f32| {
                let (sx, sy) = target.to_screen(from.camera.to_map(f64::from(x), f64::from(y), from.width, from.height));
                Some((sx as f32, sy as f32))
            };
            for c in &mut label_candidates {
                turn_candidate(c, at);
            }
            for o in &mut label_obstacles {
                if let Some((x, y)) = at(o.x, o.y) {
                    (o.x, o.y) = (x, y);
                }
            }
            for l in &mut fixed_labels {
                turn_with(l, &at);
                if let Some((x, y)) = at(l.x, l.y) {
                    (l.x, l.y) = (x, y);
                }
                if let Some(i) = &mut l.icon
                    && let Some((x, y)) = at(i.x, i.y)
                {
                    (i.x, i.y) = (x, y);
                }
            }
            (to.width, to.height)
        }
        None => (view.width, view.height),
    };
    let placed = place_labels_with_previews(
        label_candidates,
        fixed_labels,
        label_obstacles,
        lw as f32,
        lh as f32,
        lock.is_some(),
        display.show_unplaced,
    );
    let keep_label_layers = full_res_rasters || pm.is_recording();
    let mut label_layers = LabelLayers::of(&placed, keep_label_layers);
    // (The lock is never taken from a tilted view: its labels' places out of sight are dropped,
    // so the numbers of the places they take aren't those of their class's.)
    if display.locked && map.label_lock.is_none() && !matches!(labels_to, Labels::Tilted(..)) {
        map.label_lock_line_anchors = placed.line_anchors.into_iter().collect();
        map.label_lock = Some(placed.keys);
    }
    let unplaced = if display.show_unplaced { placed.unplaced } else { Vec::new() };
    // The placed labels' icons go into the map itself; their text is drawn over it later. A
    // turned view draws them once it is turned.
    for l in placed.labels.iter().filter(|_| turned.is_none()) {
        if let Some(icon) = &l.icon {
            draw_icon(&mut pm, icon, view.pixels_per_point as f32);
            cpu_dirty = true;
        }
    }
    // Effects, and (on screen only) the colour vision simulation.
    let vision = if full_res_rasters { rustgis_map::view::ColorVision::Normal } else { map.view.color_vision };
    if !map.view.effects.is_none() || vision != rustgis_map::view::ColorVision::Normal {
        let ppp = view.pixels_per_point;
        let lonlat = |x: f64, y: f64| -> Option<Coord> {
            let (sx, sy) = (x / ppp, y / ppp);
            match &globe {
                Some(g) => g.inverse(sx, sy),
                None => flat.inverse(view.camera.to_map(sx, sy, view.width, view.height)),
            }
        };
        post::apply(pm.pixels(), &map.view.effects, vision, &lonlat);
    }
    let mut labels = placed.labels;
    // The MGRS graticule's names (#1042), over the placed labels and apart from their collisions,
    // with no layer of their own in a recording, in the graticule's color made opaque. A tilted
    // view's bands draw none: their places would repeat from band to band. Paused labels pause
    // them too (and so drapes and tilt patches, drawn paused, leave them out).
    if map.graticule && grat.a() > 0 && !map.label_display.paused && matches!(labels_to, Labels::Own | Labels::Turned(_)) {
        let color = Rgba::rgb(grat.r(), grat.g(), grat.b());
        let measure = |t: &str| text::measure(t, mapgrid::LABEL_PT, false);
        for (text, x, y) in mapgrid::labels(map, view, measure) {
            // Into the turned view's screen, as the placed labels are, and only a name all of
            // which shows there: the north-up frame reaches past the turned view's edges.
            let (x, y) = match turned {
                Some(to) => {
                    let (sx, sy) = to.to_screen(view.camera.to_map(f64::from(x), f64::from(y), view.width, view.height));
                    let (hw, hh) = mapgrid::label_reach(measure(&text));
                    if !(hw <= sx && sx <= to.width - hw && hh <= sy && sy <= to.height - hh) {
                        continue;
                    }
                    (sx as f32, sy as f32)
                }
                None => (x, y),
            };
            labels.push(PlacedLabel {
                text,
                x,
                y,
                size: mapgrid::LABEL_PT,
                color,
                halo: Some(halo_for(color)),
                halo_width: None,
                bold: false,
                icon: None,
                align: 0.0,
                framed: false,
                italic: false,
                spacing: 0.0,
                font: None,
                line_align: TextAlign::Center,
                angle: None,
                collide: Default::default(),
                glyphs: Vec::new(),
                background: None,
            });
            if keep_label_layers {
                label_layers.placed.push(u32::MAX);
            }
        }
    }
    let attribution = tile_out.attribution;
    let tiles_pending = tile_out.pending;
    let absent = tile_out.absent;
    let tile_errors: Vec<String> = tile_out.errors.into_iter().chain(absent.iter().cloned()).collect();
    let partial = tile_out.partial;
    let pending_in_place = tile_out.pending_in_place;
    match backend {
        Backend::Cpu => {
            if let Some(keep) = keep {
                keep();
            }
            let (pixmap, recorded) = if pm.is_recording() { (Pixmap::new(1, 1)?, Some(pm)) } else { (pm.into_pixmap(), None) };
            Some(RenderOutput::Cpu(Rendered {
                pixmap,
                labels,
                unplaced,
                attribution,
                tiles_pending,
                data_pending,
                tile_errors,
                absent,
                partial,
                pending_in_place,
                recorded,
                label_layers,
            }))
        }
        Backend::Gpu | Backend::GpuLive => {
            flush_acc(pm.pixels(), &mut cmds, &mut cpu_dirty, &mut runs)?;
            share_kept_pictures(&mut cmds, &mut kept_pictures);
            // Pathological CPU/GPU alternation (rasters, masks, blends between every vector
            // layer) costs more full-screen uploads than a plain CPU rasterization. Counted as
            // though the see-through layers drawn alone were composited into the pictures around
            // them, as they were before they could be (`GPU_ALONE`), so the same scenes stay on
            // the GPU.
            if runs.count > 4 {
                return render_frame(map, view, full_res_rasters, Backend::Cpu, labels_to, record, failed_source, env);
            }
            if let Some(keep) = keep {
                keep();
            }
            Some(RenderOutput::Gpu(gpu_scene::GpuScene {
                clear: mesh::premul(water),
                cmds,
                labels,
                unplaced,
                attribution,
                tiles_pending,
                data_pending,
                tile_errors,
                absent,
                partial,
                pending_in_place,
                tilt: None,
                clips: Vec::new(),
            }))
        }
    }
}

/// Draws an icon, scaled to its size in logical points.
fn draw_icon(pm: &mut Canvas, icon: &PlacedIcon, ppp: f32) {
    let (iw, ih) = (icon.image.width().max(1) as f32, icon.image.height().max(1) as f32);
    let (sx, sy) = (icon.w * ppp / iw, icon.h * ppp / ih);
    let (cx, cy) = (icon.x * ppp, icon.y * ppp);
    if !(sx.is_finite() && sy.is_finite() && cx.is_finite() && cy.is_finite()) {
        return;
    }
    // Scaled about its centre, turned there, then put in place.
    let turn = icon.angle.filter(|a| a.is_finite()).map_or(0.0, f32::to_degrees);
    let t = Transform::from_translate(-iw / 2.0, -ih / 2.0).post_scale(sx, sy).post_rotate(turn).post_translate(cx, cy);
    let opacity = if icon.alpha.is_finite() { icon.alpha.clamp(0.0, 1.0) } else { 1.0 };
    let paint = PixmapPaint { opacity, quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
    pm.draw_pixmap(0, 0, Pixmap::as_ref(&icon.image), &paint, t, None);
}

/// Metres on the ground per logical point at the view's centre.
fn map_ground_res(view: &View, flat: &rustgis_map::projection::Flat) -> f64 {
    (view.camera.res * flat.ground_per_unit(view.camera.center)).max(1e-9)
}

pub(crate) fn blend_mode(b: rustgis_map::effects::Blend) -> tiny_skia::BlendMode {
    use rustgis_map::effects::Blend;
    match b {
        Blend::Normal => tiny_skia::BlendMode::SourceOver,
        Blend::Multiply => tiny_skia::BlendMode::Multiply,
        Blend::Screen => tiny_skia::BlendMode::Screen,
        Blend::Overlay => tiny_skia::BlendMode::Overlay,
        Blend::Darken => tiny_skia::BlendMode::Darken,
        Blend::Lighten => tiny_skia::BlendMode::Lighten,
        Blend::Difference => tiny_skia::BlendMode::Difference,
    }
}

/// The mask of every masked or swiped layer: inside its mask layer's polygons, where its mask
/// raster's values show it (#3147, `full_res` as rasters are drawn) and left of the swipe divider.
/// `None` when a mask can't be allocated or its read failed; a failed read returns its source
/// layer's identity through `failed_source`.
fn layer_masks(
    map: &mut Map,
    ctx: &Ctx,
    w: u32,
    h: u32,
    flat: &rustgis_map::projection::Flat,
    key: &str,
    scale: f64,
    full_res: bool,
    failed_source: &mut Option<u64>,
) -> Option<Vec<(u32, tiny_skia::Mask)>> {
    type Wanted = (u32, Option<String>, Option<rustgis_map::effects::ValueMask>, Option<f64>);
    let wanted: Vec<Wanted> = map
        .layers
        .iter()
        .filter(|l| map.draws_at(l, scale))
        .filter_map(|l| {
            let swipe = map.swipe.filter(|(id, _)| *id == l.id).map(|(_, x)| x.clamp(0.0, 1.0));
            (l.mask.is_some() || l.raster_mask.is_some() || swipe.is_some()).then(|| (l.id, l.mask.clone(), l.raster_mask.clone(), swipe))
        })
        .collect();
    let mut out = Vec::new();
    let mut paths = std::collections::HashMap::new();
    for (id, by, values, swipe) in wanted {
        // A mask that can't be allocated fails the frame: drawn unmasked, its layer would be whole.
        let mut m = tiny_skia::Mask::new(w, h)?;
        match by
            .as_deref()
            .and_then(|n| map.layers.iter().position(|l| l.name.eq_ignore_ascii_case(n) && l.geometry_type() == GeometryType::Polygon))
        {
            Some(mi) => {
                if let std::collections::hash_map::Entry::Vacant(entry) = paths.entry(mi) {
                    let mut pb = PathBuilder::new();
                    // The mask's shapes go straight into the path, without copying them.
                    let mut add = |g: &Geometry| {
                        if let Geometry::Polygon(polys) = g {
                            for r in polys.iter().flatten() {
                                ctx.ring_path(&mut pb, r, true);
                            }
                        }
                    };
                    if let Some(source) = map.layers.get(mi).and_then(|l| l.source.as_ref()).and_then(|s| s.chunk_source()) {
                        // Its features come in the source's own system: in longitude/latitude for
                        // the globe, as the map draws them on a flat map.
                        let crs = source.coord_crs();
                        let to_lonlat = crs.to(rustgis_data::raster::Crs::LonLat).ok();
                        let held = flat.held(crs).ok();
                        // On a map drawn in the file's own system, every shape it draws, those
                        // longitude/latitude can't place too, as the layer's own read takes them.
                        let whole = (ctx.globe.is_none()
                            && crs != rustgis_data::raster::Crs::LonLat
                            && source.reads_own_box()
                            && held.as_ref().is_some_and(|h| h.is_identity()))
                        .then(|| {
                            ViewRead::Request(rustgis_data::source::Request {
                                extent: None,
                                limit: usize::MAX,
                                own: Some((crs, rustgis_data::source::whole_plane())),
                            })
                        });
                        let result = visit_within(source.as_ref(), whole.as_ref(), &mut |features| {
                            for feature in features {
                                if let Some(g) = feature.geometry {
                                    let g = match (ctx.globe.is_some(), crs == rustgis_data::raster::Crs::LonLat) {
                                        (true, true) => g,
                                        (true, false) => match &to_lonlat {
                                            Some(to) => to.geometry(&g),
                                            None => continue,
                                        },
                                        (false, true) => flat.project(&g),
                                        (false, false) => match &held {
                                            Some(held) => held.geometry(&g).0,
                                            None => continue,
                                        },
                                    };
                                    add(&g);
                                }
                            }
                            Ok(())
                        });
                        if let Err(e) = result {
                            if let Some(s) = map.layers.get_mut(mi).and_then(|l| l.source.as_mut()) {
                                s.error = Some(e.to_string());
                            }
                            *failed_source = map.layers.get(mi).map(|layer| layer.instance_id());
                            return None;
                        }
                        if let Some(source) = map.layers.get_mut(mi).and_then(|l| l.source.as_mut()) {
                            source.clear_whole_draw_error();
                        }
                    } else if let Some(ml) = map.layers.get_mut(mi) {
                        if ctx.globe.is_some() {
                            // In longitude/latitude: its copy there when it is held in another system.
                            if ml.lonlat_in().is_empty() {
                                ml.dataset.features.iter().filter_map(|f| f.geometry.as_ref()).for_each(&mut add);
                            } else {
                                ml.lonlat_cache().iter().flatten().for_each(&mut add);
                            }
                        } else {
                            ml.projected_in(flat, key).iter().flatten().for_each(&mut add);
                        }
                    }
                    entry.insert(pb.finish());
                }
                if let Some(p) = paths.get(&mi).and_then(Option::as_ref) {
                    m.fill_path(p, FillRule::EvenOdd, true, Transform::identity());
                }
            }
            // No (or no usable) mask layer: everything shows.
            None => {
                if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, w as f32, h as f32) {
                    m.fill_path(&PathBuilder::from_rect(r), FillRule::Winding, false, Transform::identity());
                }
            }
        }
        if let Some(x) = swipe
            && let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, (w as f64 * x) as f32, h as f32)
        {
            m.intersect_path(&PathBuilder::from_rect(r), FillRule::Winding, false, Transform::identity());
        }
        if let Some(values) = values {
            // No raster of that name: as with no mask layer, everything shows. One with no pixels
            // has no value anywhere, so none of the layer shows (`value_mask::shares`).
            let place = match &ctx.globe {
                Some(g) => raster::Place::Globe(g),
                None => raster::Place::Flat(flat, key),
            };
            // A raster of that name, past any other layer named so, as a polygon mask finds polygons.
            let raster = map.layers.iter().find(|l| l.id != id && l.is_raster() && l.name.eq_ignore_ascii_case(&values.raster));
            if let Some(rl) = raster.and_then(|l| l.raster.as_ref()) {
                let shares = value_mask::shares(rl, &values, ctx.view, place, w, h, full_res)?;
                for (a, s) in m.data_mut().iter_mut().zip(shares) {
                    *a = ((u16::from(*a) * u16::from(s) + 127) / 255) as u8;
                }
            }
        }
        out.push((id, m));
    }
    Some(out)
}

/// The colour of the space around the globe: the dark sky, or the light space of exports.
pub fn globe_space(dark: bool) -> Rgba {
    if dark { Rgba::rgb(0x08, 0x0B, 0x10) } else { Rgba::rgb(0xEC, 0xEF, 0xF3) }
}

/// How the space around the globe looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Space {
    dark: bool,
    stars: bool,
    /// The glow of an atmosphere around the disc: the Earth's (#223).
    atmosphere: bool,
    /// A blank basemap's paper colour (#2532), which the light space takes, so a globe frame
    /// sits on the page's colour.
    paper: Option<Rgba>,
}

/// The space around the globe for `view`: the interactive view's starry sky, or for exports a
/// light space (a blank basemap's paper colour; dark on the Midnight basemap) without stars.
fn space(view: &View, map: &Map) -> Space {
    let dark = view.sky || map.basemap == rustgis_map::Basemap::Midnight;
    let paper = map.blank_paper().filter(|_| !dark);
    Space { dark, stars: view.sky && map.view.effects.stars, atmosphere: map.body().is_earth(), paper }
}

/// Side of the starfield tile in logical points: the stars repeat this far apart.
pub const STAR_TILE: f32 = 512.0;

/// The stars of the space around the globe: a square `STAR_TILE` points a side at `ppp` pixels
/// per point, transparent between the stars, to be laid edge to edge from the view's top left
/// corner. The sky is the same every time, and the stars stay put while the globe turns.
pub fn starfield(ppp: f32) -> Option<Pixmap> {
    let ppp = if ppp.is_finite() { ppp.clamp(0.25, 4.0) } else { 1.0 };
    let side = (STAR_TILE * ppp).round().max(1.0);
    let mut pm = Pixmap::new(side as u32, side as u32)?;
    let ppp = side / STAR_TILE;
    // A small fixed-seed generator (SplitMix64), so every view gets the same sky.
    let mut seed: u64 = 0x5EED_57A2_F1E1_D000;
    let mut next = || {
        seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    };
    // Bluish, white and warm stars; most of them faint.
    let tints = [(0xCF, 0xDD, 0xFF), (0xFF, 0xFF, 0xFF), (0xFF, 0xEA, 0xCC)];
    for _ in 0..180 {
        let (x, y) = (2.0 + next() * (STAR_TILE - 4.0), 2.0 + next() * (STAR_TILE - 4.0));
        let bright = next().powi(3);
        let tint = tints.get((next() * 3.0) as usize).copied().unwrap_or((0xFF, 0xFF, 0xFF));
        let (cx, cy) = (x * ppp, y * ppp);
        let r = (0.3 + 0.8 * bright) * ppp;
        if bright > 0.6
            && let Some(path) = PathBuilder::from_circle(cx, cy, r * 2.5)
        {
            // A faint halo around the brightest.
            let halo = paint(Rgba::rgb(tint.0, tint.1, tint.2), 0.12);
            pm.fill_path(&path, &halo, FillRule::Winding, Transform::identity(), None);
        }
        if let Some(path) = PathBuilder::from_circle(cx, cy, r.max(0.35)) {
            let p = paint(Rgba::rgb(tint.0, tint.1, tint.2), 0.3 + 0.7 * bright);
            pm.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
        }
    }
    Some(pm)
}

thread_local! {
    /// The starfield tile last drawn, and its pixels per point.
    static STARS: std::cell::RefCell<Option<(u32, Pixmap)>> = const { std::cell::RefCell::new(None) };
}

/// Fills `pm` with the starfield, laid edge to edge from its top left corner.
fn draw_stars(pm: &mut Pixmap, ppp: f32) {
    STARS.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.as_ref().is_none_or(|c| c.0 != ppp.to_bits()) {
            *cache = starfield(ppp).map(|t| (ppp.to_bits(), t));
        }
        let Some((_, tile)) = cache.as_ref() else { return };
        let shader =
            tiny_skia::Pattern::new(tile.as_ref(), SpreadMode::Repeat, tiny_skia::FilterQuality::Nearest, 1.0, Transform::identity());
        let p = Paint { shader, ..Paint::default() };
        if let Some(r) = tiny_skia::Rect::from_xywh(0.0, 0.0, pm.width() as f32, pm.height() as f32) {
            pm.fill_rect(r, &p, Transform::identity(), None);
        }
    });
}

/// The globe's backdrop and lighting depend only on the view size, zoom, ocean and stars, not on
/// the rotation, so they are drawn once and reused while the globe turns.
struct GlobeLayers {
    key: (u32, u32, u32, u32, u32, u32, u32, [u8; 4], Space),
    backdrop: Pixmap,
    shading: Pixmap,
}

thread_local! {
    static GLOBE_LAYERS: std::cell::RefCell<Option<GlobeLayers>> = const { std::cell::RefCell::new(None) };
}

fn with_globe_layers(pm: &mut Pixmap, g: &Globe, water: Rgba, space: Space, ppp: f32, f: impl FnOnce(&mut Pixmap, &GlobeLayers)) {
    let (cx, cy) = g.center();
    let key = (
        pm.width(),
        pm.height(),
        ppp.to_bits(),
        (cx as f32).to_bits(),
        (cy as f32).to_bits(),
        (g.disc_radius() as f32).to_bits(),
        (g.disc_height() as f32).to_bits(),
        water.0,
        space,
    );
    GLOBE_LAYERS.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.as_ref().is_none_or(|c| c.key != key) {
            let (Some(mut backdrop), Some(mut shading)) = (Pixmap::new(pm.width(), pm.height()), Pixmap::new(pm.width(), pm.height()))
            else {
                return;
            };
            draw_globe_backdrop(&mut backdrop, g, water, space, ppp);
            draw_globe_shading(&mut shading, g, ppp);
            *cache = Some(GlobeLayers { key, backdrop, shading });
        }
        if let Some(c) = cache.as_ref() {
            f(pm, c);
        }
    });
}

fn globe_backdrop(pm: &mut Pixmap, g: &Globe, water: Rgba, space: Space, ppp: f32) {
    with_globe_layers(pm, g, water, space, ppp, |pm, c| pm.data_mut().copy_from_slice(c.backdrop.data()));
}

fn globe_shading(pm: &mut Pixmap, g: &Globe, water: Rgba, space: Space, ppp: f32) {
    with_globe_layers(pm, g, water, space, ppp, |pm, c| {
        pm.draw_pixmap(0, 0, c.shading.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    });
}

/// The globe's surroundings and ocean: space (dark or light, starry when it says so), an
/// atmosphere glow, and the ocean disc.
fn draw_globe_backdrop(pm: &mut Pixmap, g: &Globe, water: Rgba, space: Space, ppp: f32) {
    let bg = space.paper.unwrap_or_else(|| globe_space(space.dark));
    pm.fill(tiny_skia::Color::from_rgba8(bg.r(), bg.g(), bg.b(), 255));
    if space.stars {
        draw_stars(pm, ppp);
    }
    let (cx, cy) = g.center();
    let disc = (cx as f32 * ppp, cy as f32 * ppp, g.disc_radius() as f32 * ppp);
    draw_globe_disc(pm, disc, disc_stretch(g), water, space.dark, space.atmosphere);
}

/// How much taller than wide a globe's disc is (1 unless it is tilted).
fn disc_stretch(g: &Globe) -> f32 {
    let k = (g.disc_height() / g.disc_radius().max(1e-9)) as f32;
    if k.is_finite() && k > 0.0 { k } else { 1.0 }
}

/// Stretches drawing up and down by `k` about the row `cy`: a disc into a tilted globe's ellipse.
fn stretch_about(cy: f32, k: f32) -> Transform {
    Transform::from_row(1.0, 0.0, 0.0, k, 0.0, cy * (1.0 - k))
}

/// The atmosphere glow (with `atmosphere`) and the ocean disc, for a disc of radius `r` pixels
/// at (`cx`, `cy`), stretched `k` times up and down (a tilted globe's ellipse).
fn draw_globe_disc(pm: &mut Pixmap, (cx, cy, r): (f32, f32, f32), k: f32, water: Rgba, dark: bool, atmosphere: bool) {
    if !(r.is_finite() && r > 0.5 && cx.is_finite() && cy.is_finite()) {
        return;
    }
    let t = stretch_about(cy, k);
    // Atmosphere: a glow fading out just beyond the limb.
    let glow_r = r * 1.07;
    // A softer, paler glow on light space.
    let glow = if dark { (0x5A, 0x9B, 0xF0, 150) } else { (0x7F, 0xB4, 0xE8, 120) };
    if atmosphere
        && let Some(shader) = RadialGradient::new(
            Point::from_xy(cx, cy),
            0.0,
            Point::from_xy(cx, cy),
            glow_r,
            vec![
                GradientStop::new(0.0, tiny_skia::Color::from_rgba8(glow.0, glow.1, glow.2, glow.3)),
                GradientStop::new(r / glow_r, tiny_skia::Color::from_rgba8(glow.0, glow.1, glow.2, glow.3)),
                GradientStop::new(1.0, tiny_skia::Color::from_rgba8(glow.0, glow.1, glow.2, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
        && let Some(path) = PathBuilder::from_circle(cx, cy, glow_r)
    {
        let p = Paint { shader, anti_alias: true, ..Paint::default() };
        pm.fill_path(&path, &p, FillRule::Winding, t, None);
    }
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pm.fill_path(&path, &paint(water, 1.0), FillRule::Winding, t, None);
    }
}

/// Light from the upper left: a soft highlight and a darker limb, so the globe reads as a sphere.
fn draw_globe_shading(pm: &mut Pixmap, g: &Globe, ppp: f32) {
    let (cx, cy) = g.center();
    draw_globe_light(pm, cx as f32 * ppp, cy as f32 * ppp, g.disc_radius() as f32 * ppp, disc_stretch(g));
}

/// The lighting of a disc of radius `r` pixels at (`cx`, `cy`), stretched `k` times up and down.
fn draw_globe_light(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, k: f32) {
    if !(r.is_finite() && r > 0.5 && cx.is_finite() && cy.is_finite()) {
        return;
    }
    let t = stretch_about(cy, k);
    let light = Point::from_xy(cx - r * 0.35, cy - r * 0.4);
    if let Some(shader) = RadialGradient::new(
        light,
        0.0,
        Point::from_xy(cx, cy),
        r * 1.02,
        vec![
            GradientStop::new(0.0, tiny_skia::Color::from_rgba8(255, 255, 255, 46)),
            GradientStop::new(0.45, tiny_skia::Color::from_rgba8(255, 255, 255, 0)),
            GradientStop::new(0.8, tiny_skia::Color::from_rgba8(0, 0, 0, 18)),
            GradientStop::new(1.0, tiny_skia::Color::from_rgba8(0, 0, 0, 70)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) && let Some(path) = PathBuilder::from_circle(cx, cy, r)
    {
        let p = Paint { shader, anti_alias: true, ..Paint::default() };
        pm.fill_path(&path, &p, FillRule::Winding, t, None);
    }
}

/// How far the atmosphere glow reaches, in disc radii.
pub const GLOBE_GLOW: f32 = 1.07;

/// The globe's surroundings as two square sprites for a disc of radius `r` pixels, centred in
/// them (side `2 × GLOBE_GLOW × r`): the atmosphere (with `atmosphere`) and the `water` disc drawn
/// under the map, and the lighting drawn over it. Neither changes as the globe turns, so a view
/// can scale them while it moves instead of drawing them again.
pub fn globe_sprites(water: Rgba, atmosphere: bool, r: f32) -> Option<(Pixmap, Pixmap)> {
    if !(r.is_finite() && r >= 1.0) {
        return None;
    }
    // A whole number of pixels a side, with the disc exactly in proportion to it.
    let side = (2.0 * GLOBE_GLOW * r.min(2048.0)).round().max(2.0);
    let (r, c) = (side / (2.0 * GLOBE_GLOW), side / 2.0);
    let (mut under, mut over) = (Pixmap::new(side as u32, side as u32)?, Pixmap::new(side as u32, side as u32)?);
    draw_globe_disc(&mut under, (c, c, r), 1.0, water, true, atmosphere);
    draw_globe_light(&mut over, c, c, r, 1.0);
    Some((under, over))
}

/// A part of the map drawn flat, in Web Mercator, to lay over the globe while it turns.
pub struct DrapePatch {
    pub pixmap: Pixmap,
    /// The Web Mercator box the picture shows.
    pub merc: Extent,
}

/// Draws the longitude/latitude `boxes` (from `Globe::drape_extents`) of a globe map flat, at
/// the view's scale, each picture at most `max_side` pixels a side (fewer pixels per point
/// beyond that). The globe view then drapes them over the sphere
/// ([`rustgis_map::Globe::drape_mesh`]) while it turns, with no drawing per frame. Labels are
/// left out (the view hides them while it moves).
pub fn render_globe_drape(map: &mut Map, view: &View, boxes: &[Extent], max_side: u32) -> Vec<DrapePatch> {
    held_reads_counted(map, |map| render_globe_drape_drawn(map, view, boxes, max_side))
}

/// [`render_globe_drape`], the held layers it reads beside drawing them not yet counted.
fn render_globe_drape_drawn(map: &mut Map, view: &View, boxes: &[Extent], max_side: u32) -> Vec<DrapePatch> {
    let revisions = archive_revisions([&*map]);
    // A coarse drape may have far fewer pixels than points: it shows the map blurrier, but at
    // the view's scale.
    let ppp = if view.pixels_per_point.is_finite() { view.pixels_per_point.clamp(1.0 / 64.0, 4.0) } else { 1.0 };
    let res = view.camera.res;
    if !(res.is_finite() && res > 0.0) {
        return Vec::new();
    }
    let max_side = f64::from(max_side.clamp(64, 8192));
    let projection = std::mem::replace(&mut map.projection, rustgis_map::Projection::WebMercator);
    // Edits' and labels' places shown as these patches draw them, through longitude/latitude.
    map.note_shown_system();
    let (display, lock) = (map.label_display, map.label_lock.take());
    let anchors = std::mem::take(&mut map.label_lock_line_anchors);
    map.label_display.paused = true;
    let mut out = Vec::new();
    for b in boxes {
        let merc = extent_to_merc(b);
        if merc.is_empty() || !(merc.width() > 0.0 && merc.height() > 0.0) {
            continue;
        }
        // Whole points at the view's scale. Fitting the size limit lowers the pixels per point,
        // never the scale: symbols and strokes are sized in points, so a coarser scale would
        // draw them larger on the ground than the settled frame does.
        let (w, h) = ((merc.width() / res).floor().max(1.0), (merc.height() / res).floor().max(1.0));
        let ppp = ppp.min(max_side / w.max(h));
        if w * ppp < 2.0 || h * ppp < 2.0 {
            continue;
        }
        let camera = Camera { center: merc.center(), res, bearing: 0.0, pitch: 0.0 };
        let v = View { width: w, height: h, pixels_per_point: ppp, camera, sky: false };
        // The picture is given the box asked for, though rounding to whole points made it show
        // up to a point less: stretched by under a point, its edges stay exactly where asked, so
        // one at the Web Mercator limit is still stretched on to the pole (drape_mesh).
        if let Some(r) = render(map, &v) {
            out.push(DrapePatch { pixmap: r.pixmap, merc });
        }
    }
    map.projection = projection;
    map.note_shown_system();
    map.label_display = display;
    map.label_lock = lock;
    map.label_lock_line_anchors = anchors;
    if revisions.current([&*map]) { out } else { Vec::new() }
}

/// A band of a tilted view drawn flat, to lay over the tilted ground while the view moves.
pub struct TiltPatch {
    pub pixmap: Pixmap,
    /// The flat, north-up camera and size (logical points) it was drawn for.
    pub band: rustgis_map::camera::Band,
}

/// Draws the bands of a tilted view ([`Camera::tilt_bands`]) flat, each grown by `margin` (a
/// fraction of its size) on every side so the view can move a little before they no longer
/// cover it, and at most `max_side` pixels a side (coarser beyond that). The map view lays them
/// over the tilted ground as meshes while it moves, with no drawing per frame. Labels are left
/// out (the view keeps the last frame's while it moves). A flat view turned to a bearing is one
/// band, square, over the circle round the view and without the margin: it is laid over the view
/// the same way while it turns.
pub fn render_tilt_drape(map: &mut Map, view: &View, margin: f64, max_side: u32) -> Vec<TiltPatch> {
    held_reads_counted(map, |map| render_tilt_drape_drawn(map, view, margin, max_side))
}

/// [`render_tilt_drape`], the held layers it reads beside drawing them not yet counted.
fn render_tilt_drape_drawn(map: &mut Map, view: &View, margin: f64, max_side: u32) -> Vec<TiltPatch> {
    let revisions = archive_revisions([&*map]);
    let ppp = if view.pixels_per_point.is_finite() { view.pixels_per_point.clamp(0.25, 4.0) } else { 1.0 };
    let max_side = f64::from(max_side.clamp(64, 8192));
    let cam = view.camera;
    let turned = turned_band(view);
    // A flat turned view moves on its band only as it turns: no room for panning, whose picture
    // a service drawing one picture of the view would be asked for again, larger.
    let margin = if margin.is_finite() && turned.is_none() { margin.clamp(0.0, 2.0) } else { 0.0 };
    let bands = match turned {
        Some(band) => vec![band],
        None => cam.tilt_bands(view.width, view.height),
    };
    sync_tilted(map, view, &bands, false, &Env::default());
    let (display, lock) = (map.label_display, map.label_lock.take());
    let anchors = std::mem::take(&mut map.label_lock_line_anchors);
    map.label_display.paused = true;
    let mut out = Vec::new();
    // The bands' Shaded Relief and shore band draw the whole view's water (see `frame_water`),
    // and the sun's glint on it, toward the view's eye.
    let ground = terrain::Ground::of(map, &view.camera);
    let _water = BandWater::set(ground.as_ref().and_then(|g| g.water().cloned()));
    let _glint = TiltGlint::set(ground.as_ref().and_then(|g| terrain::Glint::of(map, view, g)));
    for b in bands {
        let (mut w, mut h) = (b.width * (1.0 + 2.0 * margin), b.height * (1.0 + 2.0 * margin));
        let mut camera = b.camera;
        // Coarser to fit the size limit, its pixels whole: as coarse again as the rounding takes,
        // so it still reaches as far (a turned band has a point to spare).
        let k = (w.max(h) * ppp / max_side).max(1.0);
        let (fw, fh) = ((w / k).floor().max(1.0), (h / k).floor().max(1.0));
        camera.res *= (w / fw).max(h / fh);
        (w, h) = (fw, fh);
        let v = View { width: w, height: h, pixels_per_point: ppp, camera, sky: false };
        // The bands share the read above.
        if let Some(RenderOutput::Cpu(r)) = render_frame(map, &v, false, Backend::Cpu, Labels::Shared, false, &mut None, &Env::default()) {
            out.push(TiltPatch {
                pixmap: r.pixmap,
                band: rustgis_map::camera::Band {
                    camera,
                    width: w,
                    height: h,
                    depth: b.depth,
                    depth_per_unit: b.depth_per_unit,
                    ground: b.ground,
                },
            });
        }
    }
    map.label_display = display;
    map.label_lock = lock;
    map.label_lock_line_anchors = anchors;
    if revisions.current([&*map]) { out } else { Vec::new() }
}

/// A line's longest stretch in view, in points (`None` when none has two points in sight): the
/// one a label along the line follows. Each part is cut at the view's edges and where it goes
/// out of sight (behind the globe), so a long part mostly off screen counts by what is on it.
fn longest_on_screen(ctx: &Ctx<'_>, parts: &[Vec<Coord>]) -> Option<Vec<(f32, f32)>> {
    let (w, h) = (ctx.view.width as f32, ctx.view.height as f32);
    let length = |pts: &[(f32, f32)]| pts.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum::<f32>();
    // A part whose extent is out of view has no stretch in it: not projected point by point.
    let near = |part: &[Coord]| {
        ctx.globe.is_some() || {
            let mut e = Extent::EMPTY;
            part.iter().for_each(|c| e.expand(*c));
            ctx.cull.intersects(&e)
        }
    };
    parts
        .iter()
        .filter(|part| near(part))
        .flat_map(|part| line_labels::in_view(part.iter().map(|c| ctx.screen(*c).map(|(x, y)| (x as f32, y as f32))), w, h))
        .max_by(|a, b| length(a).total_cmp(&length(b)))
}

/// A line in longitude and latitude on the screen: its runs, broken where a place doesn't project
/// (on the globe, cut at the horizon as its stroke is).
fn screen_pieces(ctx: &Ctx<'_>, flat: &rustgis_map::projection::Flat, part: &[Coord]) -> Vec<Vec<(f32, f32)>> {
    match &ctx.globe {
        Some(g) => globe_runs(g, part),
        None => {
            let points: Vec<Option<(f32, f32)>> =
                part.iter().map(|c| flat.forward_checked(*c).map(|m| ctx.view.to_screen(m)).map(|(x, y)| (x as f32, y as f32))).collect();
            points.split(Option::is_none).map(|r| r.iter().flatten().copied().collect()).collect()
        }
    }
}

/// The lines of the guide layers ([`rustgis_map::LabelClass::guide`], #2262) of the label classes
/// shown at `scale` and `distance`, keyed by layer name in ASCII lower case (as
/// [`Map::layer_by_name`] matches names) and field, on the screen ([`guides_of`]). Worked out once
/// a frame, before the layers are drawn (each layer is then borrowed to draw it). On the flat map
/// a guide layer is read from its copy there as it is drawn (`key` names the projection): the
/// projected one its drawing keeps, else a display copy of it at this scale, which the layer's
/// budget for those bounds ([`rustgis_map::Layer::prepare_display`]), else (held in another
/// system, small, or in a projection those aren't made for) the projected copy its drawing would
/// keep, about its geometry's size again, as a shown layer's.
fn guide_lines(
    map: &mut Map,
    ctx: &Ctx<'_>,
    flat: &rustgis_map::projection::Flat,
    key: &str,
    scale: f64,
    distance: f64,
) -> std::collections::HashMap<(String, Option<String>), guide_labels::Guides> {
    let shown = map.layers.iter().filter(|l| l.visible && l.labels.enabled).flat_map(|l| l.labels.in_order());
    let mut wanted: Vec<(String, Option<String>)> = shown
        .filter(|c| c.visible && c.in_range(scale, distance))
        .filter_map(|c| c.guide.as_ref().map(|g| (g.layer.to_ascii_lowercase(), g.field.clone())))
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    if ctx.globe.is_none() {
        for (name, _) in &wanted {
            if let Some(l) = map.layers.iter_mut().find(|l| l.name.eq_ignore_ascii_case(name))
                && l.source.is_none()
                && !l.is_cached(key)
            {
                // As its drawing asks for it, so that the two share it (a guide layer isn't
                // read from a source: see `guides_of`). None is made from a layer held in another
                // system, nor for a small one or another projection: it gets the projected copy
                // its drawing would keep, as converting it again each frame costs far more (a
                // whole view of 2 M vertices held in Polyconic, 0.85 s).
                let tol = ctx.view.lod_tolerance();
                if !l.prepare_display(flat, tol, false) {
                    l.thinned_in(flat, key, tol);
                }
            }
        }
    }
    let map = &*map;
    wanted
        .into_iter()
        .map(|k| {
            let guides = guides_of(map, ctx, flat, key, &k);
            (k, guides)
        })
        .collect()
}

/// The lines of the guide layer `name` (shown or not) on the screen, their stretches in view
/// ([`screen_pieces`], thinned as [`guide_labels::Guides`] keeps them), each with its value in
/// `field`, read only for a line with a stretch in view. On the flat map, read from its copy there
/// as drawn ([`guide_lines`]), a line whose extent is out of view is passed over by it: a frame
/// costs a look at each line's extent and a pass over the vertices of those in view. On the globe
/// each vertex is projected, as for [`square_lines`] (the view's extent, worked out in the layer's
/// system once to pass over lines unconverted, is the whole world there). What is kept is at most about
/// 24 bytes a point of the stretches in view, which thinning bounds by their length on the screen,
/// and dropped with the frame. A layer read in place from its source gives none: only a view's
/// window of it is at hand (`labels.placement` refuses it, and a file that has one says so).
fn guides_of(
    map: &Map,
    ctx: &Ctx<'_>,
    flat: &rustgis_map::projection::Flat,
    key: &str,
    (name, field): &(String, Option<String>),
) -> guide_labels::Guides {
    let mut guides = guide_labels::Guides::default();
    let Some(layer) = map.layer_by_name(name).filter(|l| l.source.is_none()) else { return guides };
    // Read, even when it gives no lines (its system can't be converted).
    note_held_read(layer);
    let features = &layer.dataset.features;
    let field = field.as_deref().and_then(|f| layer.dataset.field_index(f));
    let (w, h) = (ctx.view.width as f32, ctx.view.height as f32);
    let mut add = |row: usize, pieces: Vec<Vec<(f32, f32)>>| {
        let mut value: Option<Option<String>> = None;
        for piece in pieces {
            for stretch in line_labels::in_view(piece.into_iter().map(Some), w, h) {
                let v =
                    value.get_or_insert_with(|| field.map(|fi| features.value(row, fi)).filter(|v| !v.is_null()).map(|v| v.to_string()));
                guides.push(&stretch, v.as_deref());
            }
        }
    };
    let drawn = || match layer.is_cached(key) {
        true => Some((layer.thinned_cache(ctx.view.lod_tolerance()), layer.projected_extents())),
        false => layer.display_cache().map(|(g, e)| (rustgis_map::Shapes::Copies(g), e)),
    };
    if let Some((geoms, extents)) = ctx.globe.is_none().then(drawn).flatten() {
        // A point the projection can't show is NaN in the copy, and breaks the line there.
        let screen = |c: &Coord| c.is_finite().then(|| ctx.view.to_screen(*c)).map(|(x, y)| (x as f32, y as f32));
        for (row, g) in geoms.iter().enumerate() {
            if !extents.get(row).is_some_and(|e| e.intersects(&ctx.cull)) {
                continue;
            }
            let Some(Geometry::Line(parts)) = g else { continue };
            let pieces = parts
                .iter()
                .flat_map(|part| {
                    let points: Vec<Option<(f32, f32)>> = part.iter().map(screen).collect();
                    points.split(Option::is_none).map(|r| r.iter().flatten().copied().collect()).collect::<Vec<_>>()
                })
                .collect();
            add(row, pieces);
        }
        return guides;
    }
    // Read in longitude/latitude, as the lines labels are square to; those whose extent misses the
    // view's, in the layer's own system, aren't (the whole world on the globe).
    let Ok(to) = layer.dataset.lonlat_conversion() else { return guides };
    let reach = layer.dataset.extent_from_lonlat(&view_lonlat(map, ctx.view)).padded(0.05, 0.0);
    for (row, r) in features.rows().enumerate() {
        let Some(g) = r.geometry().filter(|g| g.extent().intersects(&reach)) else { continue };
        let Some(g) = rustgis_data::Dataset::converted_to_lonlat(&to, g) else { continue };
        let Geometry::Line(parts) = &*g else { continue };
        add(row, parts.iter().flat_map(|part| screen_pieces(ctx, flat, part)).collect());
    }
    guides
}

thread_local! {
    /// The layers held in another system that the drawing on this thread read beside drawing
    /// them (terrain water, block walls, the lines labels square to), which may be hidden; `None`
    /// outside a drawing ([`held_reads_counted`]), when a read is noted nowhere.
    static HELD_READS: std::cell::RefCell<Option<Vec<u32>>> = const { std::cell::RefCell::new(None) };
}

/// Notes that the drawing on this thread read `layer` beside drawing it (a reader calls it where
/// it reads its layer), for [`held_reads_counted`]. Nothing for a layer in longitude/latitude,
/// nor outside a drawing (a reader asked for its ground alone, say).
pub(crate) fn note_held_read(layer: &rustgis_map::Layer) {
    if layer.dataset.coord_crs() != rustgis_data::raster::Crs::LonLat {
        note_held_id(layer.id);
    }
}

/// [`note_held_read`] of the layer with this id, known to be held in another system.
fn note_held_id(id: u32) {
    HELD_READS.with(|r| {
        // One id a layer: few layers are read, many times a frame (a label each).
        if let Some(read) = r.borrow_mut().as_mut()
            && !read.contains(&id)
        {
            read.push(id);
        }
    });
}

/// Runs a drawing of `map`, then counts the places of the held layers it read beside drawing them
/// ([`note_held_read`]) that can't be given in longitude/latitude, once for their version and
/// without keeping a copy ([`rustgis_map::Layer::count_unplaced`], which marks them used by this
/// drawing): the session and an export say them as they say those of the layers drawn, and only
/// when a reader read them. A drawing within it (another map's) keeps its own.
fn held_reads_counted<T>(map: &mut Map, draw: impl FnOnce(&mut Map) -> T) -> T {
    /// Puts back what was noted before the drawing, also when it panics (a command's panic is
    /// caught), so reads outside a drawing aren't noted from then on.
    struct Restore(Option<Option<Vec<u32>>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(outer) = self.0.take() {
                HELD_READS.with(|r| *r.borrow_mut() = outer);
            }
        }
    }
    let restore = Restore(Some(HELD_READS.with(|r| r.borrow_mut().replace(Vec::new()))));
    let out = draw(map);
    let read = HELD_READS.with(|r| r.borrow_mut().take()).unwrap_or_default();
    drop(restore);
    for id in read {
        if let Some(l) = map.layer_mut(id) {
            l.count_unplaced();
        }
    }
    out
}

/// The lines of the layers point labels are turned square to ([`LabelPlacement::Perpendicular`],
/// #2263), keyed by layer name in ASCII lower case (as [`Map::layer_by_name`] matches names):
/// each line's and polygon outline's runs on the screen, a ring closed as it is drawn, broken
/// where a place doesn't project (on the globe, cut at the horizon as its stroke is). A layer
/// read in chunks from its source has none to hand. `held` gets the ids of those held in another
/// system, by the same names, for a label squared to one to note it read ([`note_held_read`]).
fn square_lines(
    map: &Map,
    ctx: &Ctx<'_>,
    flat: &rustgis_map::projection::Flat,
    held: &mut std::collections::HashMap<String, u32>,
) -> std::collections::HashMap<String, Vec<square_labels::Run>> {
    let mut out = std::collections::HashMap::new();
    let wanted = map.layers.iter().filter(|l| l.visible && l.labels.enabled).flat_map(|l| l.labels.in_order()).filter_map(|c| {
        c.square_to.as_ref().filter(|_| c.placement == LabelPlacement::Perpendicular).map(|t| t.layer.to_ascii_lowercase())
    });
    for name in wanted.collect::<Vec<_>>() {
        if out.contains_key(&name) {
            continue;
        }
        let Some(layer) = map.layer_by_name(&name) else { continue };
        let crs = layer.dataset.coord_crs();
        let drawing = if ctx.globe.is_none() && crs != rustgis_data::raster::Crs::LonLat { flat.held(crs).ok() } else { None };
        // A label squared to it reads its places in longitude/latitude, which count what can't be
        // given there ([`note_held_read`]): not on a map in its own system, which reads none.
        if crs != rustgis_data::raster::Crs::LonLat && !drawing.as_ref().is_some_and(|d| d.is_identity()) {
            held.insert(name.clone(), layer.id);
        }
        let mut runs = Vec::new();
        // On the flat map, a layer held in another system than longitude/latitude is read in map
        // coordinates as the map draws it ([`rustgis_map::projection::Flat::held`]): as it is on
        // a map in its own system, by the direct operation on one in another, so a label squares
        // to the line where it is drawn; a place the map can't show breaks the line there.
        if ctx.globe.is_none() && crs != rustgis_data::raster::Crs::LonLat {
            // A system that can't be converted squares nothing, as the map draws none of it.
            let Some(drawing) = &drawing else { continue };
            for g in layer.dataset.features.rows().filter_map(|r| r.geometry()) {
                // On a map in its own system, as it is, with no copy. A place that can't be given
                // in longitude/latitude (`HeldDrawing::geometry`'s flag) is what the held read
                // counts ([`note_held_read`]); one the map doesn't show breaks the line here, as
                // the map's own drawing leaves it out, uncounted there too.
                let drawn =
                    if drawing.is_identity() { std::borrow::Cow::Borrowed(g) } else { std::borrow::Cow::Owned(drawing.geometry(g).0) };
                for part in outline_parts(&drawn) {
                    let points: Vec<Option<(f32, f32)>> =
                        part.iter().map(|m| m.is_finite().then(|| ctx.view.to_screen(*m)).map(|(x, y)| (x as f32, y as f32))).collect();
                    runs.extend(
                        points.split(Option::is_none).map(|r| r.iter().flatten().copied().collect()).filter_map(square_labels::Run::new),
                    );
                }
            }
            out.insert(name, runs);
            continue;
        }
        // Else read in longitude/latitude; a feature that can't be given there squares nothing
        // (nor any, in a system that can't be converted), as the map draws none of it.
        let Ok(to) = layer.dataset.shown_conversion() else { continue };
        for g in layer.dataset.features.iter().filter_map(|f| rustgis_data::Dataset::converted_to_lonlat(&to, f.geometry.as_ref()?)) {
            let (parts, rings): (Vec<&Vec<Coord>>, bool) = match &*g {
                Geometry::Line(parts) => (parts.iter().collect(), false),
                Geometry::Polygon(polys) => (polys.iter().flatten().collect(), true),
                _ => continue,
            };
            for part in parts {
                // A ring left open is closed, as its outline is drawn.
                let closed: Vec<Coord>;
                let part = match (part.first(), part.last()) {
                    (Some(a), Some(b)) if rings && a != b => {
                        closed = part.iter().chain([a]).copied().collect();
                        &closed
                    }
                    _ => part,
                };
                runs.extend(screen_pieces(ctx, flat, part).into_iter().filter_map(square_labels::Run::new));
            }
        }
        out.insert(name, runs);
    }
    out
}

/// A line's parts and a polygon's rings, each ring closed as its outline is drawn; none for points.
fn outline_parts(g: &Geometry) -> Vec<std::borrow::Cow<'_, [Coord]>> {
    match g {
        Geometry::Line(parts) => parts.iter().map(|p| std::borrow::Cow::Borrowed(p.as_slice())).collect(),
        Geometry::Polygon(polys) => polys
            .iter()
            .flatten()
            .map(|r| match (r.first(), r.last()) {
                (Some(a), Some(b)) if a != b => std::borrow::Cow::Owned(r.iter().chain([a]).copied().collect()),
                _ => std::borrow::Cow::Borrowed(r.as_slice()),
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A line's runs on the globe in screen points: bent along great circles and cut at the horizon,
/// as [`Ctx::globe_line`] strokes it.
fn globe_runs(g: &Globe, part: &[Coord]) -> Vec<Vec<(f32, f32)>> {
    let h = g.horizon();
    let at = |v: V3| {
        let (x, y) = g.project(v);
        (x as f32, y as f32)
    };
    let mut runs: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut prev: Option<V3> = None;
    for v in Ctx::globe_vectors(g, part) {
        let vis = v[2] > h;
        match prev {
            Some(p) if p[2] > h && vis => runs.last_mut().into_iter().for_each(|r| r.push(at(v))),
            Some(p) if p[2] > h => runs.last_mut().into_iter().for_each(|r| r.push(at(g.horizon_crossing(p, v)))),
            Some(p) if vis => runs.push(vec![at(g.horizon_crossing(p, v)), at(v)]),
            None if vis => runs.push(vec![at(v)]),
            _ => {}
        }
        prev = Some(v);
    }
    runs
}

/// Full projected runs nearest a saved geographic anchor, independent of viewport clipping.
fn line_near_anchor(ctx: &Ctx<'_>, parts: &[Vec<Coord>], anchor: (f32, f32), overrun: f32) -> Option<(line_labels::Line, f32)> {
    let mut best = None;
    let mut distance = f32::INFINITY;
    for part in parts {
        let points: Vec<_> = part.iter().map(|p| ctx.screen(*p).map(|(x, y)| (x as f32, y as f32))).collect();
        for run in points.split(|p| p.is_none_or(|(x, y)| !x.is_finite() || !y.is_finite())) {
            let run: Vec<_> = run.iter().flatten().copied().collect();
            if let Some(line) = line_labels::Line::new(&run)
                && let Some((d, at)) = line.nearest(anchor, overrun)
                && d < distance
            {
                distance = d;
                best = Some((line, at));
            }
        }
    }
    best
}

/// A label in a tilted view, at its place there (`at`: a place's in the view, if in sight). Its
/// own place, or else the first of its alternatives in sight, is where it goes; the rest in sight
/// are left to try. Left out with none in sight, or its icon out of sight.
fn tilt_candidate(mut c: Candidate, at: &(impl Fn(f32, f32) -> Option<(f32, f32)> + Clone + Send + Sync + 'static)) -> Option<Candidate> {
    let feature = c.label.collide.callout_anchor.and_then(|[ax, ay]| at(c.label.x + ax, c.label.y + ay));
    if let Some(curves) = &mut c.curves {
        let mut preview = curves.preview_in(&mut c.label, at)?;
        preview.swap(&mut c.label);
        curves.project(at.clone());
    } else {
        let mut first = None;
        let mut alternatives = Vec::new();
        for mut p in std::iter::once(LabelPlace::take(&mut c.label)).chain(std::mem::take(&mut c.alternatives)) {
            if p.transform(&mut c.label, at) {
                if first.is_none() {
                    first = Some(p);
                } else {
                    alternatives.push(p);
                }
            }
        }
        first?.swap(&mut c.label);
        c.alternatives = alternatives;
    }
    if let Some(i) = &mut c.label.icon {
        if let Some(a) = i.angle {
            i.angle = Some(turned_angle(i.x, i.y, a, at).unwrap_or(a));
        }
        (i.x, i.y) = at(i.x, i.y)?;
    }
    c.label.collide.callout_anchor = feature.map(|(x, y)| [x - c.label.x, y - c.label.y]);
    Some(c)
}

/// Project every possible text place, retaining deferred curved layouts until placement.
/// `at` must succeed for the main label and its icon (the turned-view caller is infallible).
/// Alternative glyph positions may fail; their slots stay invalid rather than being renumbered.
fn turn_candidate(c: &mut Candidate, at: impl Fn(f32, f32) -> Option<(f32, f32)> + Clone + Send + Sync + 'static) {
    let feature = c.label.collide.callout_anchor.and_then(|[ax, ay]| at(c.label.x + ax, c.label.y + ay));
    turn_with(&mut c.label, &at);
    if let Some((x, y)) = at(c.label.x, c.label.y) {
        (c.label.x, c.label.y) = (x, y);
    }
    if let Some(i) = &mut c.label.icon
        && let Some((x, y)) = at(i.x, i.y)
    {
        (i.x, i.y) = (x, y);
    }
    c.label.collide.callout_anchor = feature.map(|(x, y)| [x - c.label.x, y - c.label.y]);
    for p in &mut c.alternatives {
        if !p.transform(&mut c.label, &at) {
            // Preserve the slot number for locks, but never place source-view geometry.
            (p.x, p.y) = (f32::NAN, f32::NAN);
        }
    }
    if let Some(curves) = &mut c.curves {
        curves.project(at);
    }
}

/// The one band a flat view turned to a bearing is draped on: facing north, square over the
/// circle round the view, so turning it stays on the band (its tiles and pictures the same at
/// every bearing). `None` for a view north up or tilted.
pub fn turned_band(view: &View) -> Option<rustgis_map::camera::Band> {
    let cam = view.camera;
    (cam.pitch == 0.0 && cam.bearing != 0.0).then(|| {
        let side = view.width.hypot(view.height) + 2.0;
        rustgis_map::camera::Band::flat(Camera { bearing: 0.0, ..cam }, side, side)
    })
}

/// Turns `l` as `turn_with` does, for a label drawn in one view shown in another (a moving
/// map's labels laid over its drape): its place is left as it is.
pub fn turn_label(l: &mut PlacedLabel, at: &impl Fn(f32, f32) -> Option<(f32, f32)>) {
    turn_with(l, at);
}

/// Direction of a short step after projection into another view.
fn turned_angle(x: f32, y: f32, a: f32, at: &impl Fn(f32, f32) -> Option<(f32, f32)>) -> Option<f32> {
    let ((x0, y0), (x1, y1)) = (at(x, y)?, at(x + 4.0 * a.cos(), y + 4.0 * a.sin())?);
    let b = (y1 - y0).atan2(x1 - x0);
    b.is_finite().then_some(b)
}

/// Turns a label turned with the map (and its icon) as `at` moves it into another view (a
/// turned or tilted one): its angle there is that of a short step along it, the text kept
/// upright. Called before the label itself is moved.
fn turn_with(l: &mut PlacedLabel, at: &impl Fn(f32, f32) -> Option<(f32, f32)>) {
    let turned = |x, y, a| turned_angle(x, y, a, at);
    if let Some(a) = l.angle {
        let x = l.center_x();
        l.angle = Some(turned(x, l.y, a).map_or(a, rustgis_tiles::symbols::upright));
    }
    // A curved label's characters: each moved and turned, about where its centre goes.
    if !l.glyphs.is_empty()
        && let Some((cx, cy)) = at(l.x, l.y)
    {
        for g in &mut l.glyphs {
            let (gx, gy) = (l.x + g.dx, l.y + g.dy);
            if let Some((x, y)) = at(gx, gy) {
                (g.dx, g.dy) = (x - cx, y - cy);
            }
            g.angle = turned(gx, gy, g.angle).unwrap_or(g.angle);
        }
        // Turned upside down (a map turned past a quarter): read from the other end.
        let back = l.glyphs.iter().map(|g| g.angle.cos()).sum::<f32>() < 0.0;
        if back {
            read_back(l);
        }
    }
    if let Some(i) = &mut l.icon
        && let Some(a) = i.angle
    {
        i.angle = Some(turned(i.x, i.y, a).unwrap_or(a));
    }
}

/// A curved label's characters read from the line's other end, turned half round: each placed
/// as far from that end as it was from the start, by its own width rather than that of the
/// character whose place it takes, a step along the nearest one's angle from it.
fn read_back(l: &mut PlacedLabel) {
    let widths: Vec<f32> = l.glyphs.iter().map(|g| text::measure_in(&g.text, l.size, text::label_face(l))).collect();
    let total: f32 = widths.iter().sum();
    // How far along the text each character's centre was.
    let mut centres = Vec::with_capacity(widths.len());
    let mut d = 0.0;
    for w in &widths {
        centres.push(d + w / 2.0);
        d += w;
    }
    let before = l.glyphs.clone();
    for (g, c) in l.glyphs.iter_mut().zip(&centres) {
        let to = total - c;
        let nearest = centres.iter().zip(&before).min_by(|a, b| (a.0 - to).abs().total_cmp(&(b.0 - to).abs()));
        let Some((at, slot)) = nearest else { continue };
        let step = to - at;
        g.dx = slot.dx + step * slot.angle.cos();
        g.dy = slot.dy + step * slot.angle.sin();
        g.angle = slot.angle + std::f32::consts::PI;
    }
}

/// A halo that contrasts with the text colour.
fn halo_for(text: Rgba) -> Rgba {
    rustgis_map::symbology::auto_halo(text)
}

struct Placement {
    labels: Vec<PlacedLabel>,
    unplaced: Vec<PlacedLabel>,
    unplaced_layers: Vec<u32>,
    /// The key of each placed label, and the place it took.
    keys: Vec<(rustgis_map::LabelKey, rustgis_map::LockedPlace)>,
    line_anchors: Vec<(rustgis_map::LabelKey, Coord)>,
}

/// Labels a placement looks for a callout's spot for, at most (each looks at up to a few thousand
/// spots).
const MAX_CALLOUT_SEARCHES: usize = 500;

/// Spots a placement tries for its callouts at most, all its searches together.
const MAX_CALLOUT_SPOTS: usize = 200_000;

/// A label's text's extent (points, `[x0, y0, x1, y1]`): what the Move Label tool picks it by.
pub fn label_extent(l: &PlacedLabel) -> Option<[f32; 4]> {
    boxes_extent(&text_edges(l))
}

/// A label's text's boxes as its callout's line and the Move Label tool see them: with the room
/// every label kept before clearances, whatever its class keeps clear of the others (#2828), so a
/// clearance moves the others off without leaving the line short of the text or widening the pick.
fn text_edges(l: &PlacedLabel) -> Vec<[f32; 4]> {
    let text_padding = rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE;
    label_boxes(&PlacedLabel { collide: rustgis_tiles::Collide { text_padding, ..l.collide }, ..l.clone() }).0
}

/// The extent of boxes (`[x0, y0, x1, y1]` each); none for none.
fn boxes_extent(boxes: &[[f32; 4]]) -> Option<[f32; 4]> {
    let e = boxes
        .iter()
        .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |e, b| [e[0].min(b[0]), e[1].min(b[1]), e[2].max(b[2]), e[3].max(b[3])]);
    (e[0] <= e[2] && e[1] <= e[3]).then_some(e)
}

/// The callout's line a label would have where it is now, as offsets from its `x`, `y`: from its
/// feature (`collide.callout_anchor`) to its text's nearest edge, when its class has callouts.
/// For showing a label being moved by hand.
pub fn callout_to(l: &PlacedLabel) -> Option<[f32; 4]> {
    let [ax, ay] = l.collide.callout_anchor.filter(|_| l.collide.callout_reach > 0.0)?;
    let line = callout_line(&text_edges(l), [l.x + ax, l.y + ay])?;
    Some([line[0] - l.x, line[1] - l.y, line[2] - l.x, line[3] - l.y])
}

/// A callout's line, from its feature at `anchor` to the nearest edge of the text's boxes; none
/// when the text covers the feature.
fn callout_line(text: &[[f32; 4]], anchor: [f32; 2]) -> Option<[f32; 4]> {
    let e = boxes_extent(text)?;
    if !anchor.iter().all(|v| v.is_finite()) {
        return None;
    }
    let to = [anchor[0].clamp(e[0], e[2]), anchor[1].clamp(e[1], e[3])];
    ((to[0] - anchor[0]).hypot(to[1] - anchor[1]) >= 1.0).then_some([anchor[0], anchor[1], to[0], to[1]])
}

/// Where a crowded label with a callout goes: the nearest free spot for its text's boxes, inside
/// the view, whose line from its feature at `anchor` to the nearest edge of its text (`edges`,
/// [`text_edges`]) is at most `reach` long (points), and which doesn't cover the feature. The
/// offset that moves it there and that line (from, to), or none.
#[expect(clippy::too_many_arguments, reason = "the boxes that collide and the edges its line ends at, besides where and how far it may go")]
fn callout_spot(
    text: &[[f32; 4]],
    edges: &[[f32; 4]],
    anchor: [f32; 2],
    reach: f32,
    free: impl Fn(&[f32; 4]) -> bool,
    w: f32,
    h: f32,
    spots: &mut usize,
) -> Option<(f32, f32, [f32; 4])> {
    let ext = boxes_extent(edges)?;
    if !(anchor[0].is_finite() && anchor[1].is_finite() && reach.is_finite()) {
        return None;
    }
    // Out in rings half the text's height apart, as far as its line may reach past its size: at
    // most 60 of them, farther apart for a long reach, so the last still gets that far.
    let far = reach + (ext[2] - ext[0]).max(ext[3] - ext[1]);
    let step = ((ext[3] - ext[1]) * 0.5).clamp(2.0, 20.0).max(far / 60.0);
    let rings = ((far / step).ceil() as usize).clamp(1, 60);
    for ring in 1..=rings {
        let d = ring as f32 * step;
        // More directions farther out, so the spots stay about as close together.
        let n = ((d * 0.75) as usize).clamp(8, 64);
        let mut best: Option<(f32, f32, f32, [f32; 4])> = None;
        for k in 0..n {
            let a = k as f32 / n as f32 * std::f32::consts::TAU;
            let (dx, dy) = (d * a.cos(), d * a.sin());
            let moved = |b: &[f32; 4]| [b[0] + dx, b[1] + dy, b[2] + dx, b[3] + dy];
            let e = moved(&ext);
            if e[0] < 0.0 || e[1] < 0.0 || e[2] > w || e[3] > h {
                continue;
            }
            // The line ends at the text's nearest edge; text over the feature hides it.
            let to = [anchor[0].clamp(e[0], e[2]), anchor[1].clamp(e[1], e[3])];
            let len = (to[0] - anchor[0]).hypot(to[1] - anchor[1]);
            if len > reach || len < 1.0 || best.is_some_and(|b| len >= b.0) {
                continue;
            }
            if *spots == 0 {
                return best.map(|(_, dx, dy, line)| (dx, dy, line));
            }
            *spots -= 1;
            if !text.iter().all(|b| free(&moved(b))) {
                continue;
            }
            best = Some((len, dx, dy, [anchor[0], anchor[1], to[0], to[1]]));
        }
        if let Some((_, dx, dy, line)) = best {
            return Some((dx, dy, line));
        }
    }
    None
}

/// Greedy collision-free placement, highest priority first. Locked labels are all placed (they
/// were placed without collisions when the lock was taken).
///
/// As MapLibre places its symbols: a label's text and its icon each have a box (a turned label's
/// text a chain of them along it) kept `collide`'s padding clear of the others; a label is placed
/// when they fit, or the part that is optional is dropped when only the other fits, and a part
/// allowed to overlap is shown whatever is under it. A part ignoring placement is shown without
/// keeping the others off it. Labels reaching past the view's edge are placed (only those wholly
/// outside it are left out), and the boxes are kept in a grid so a crowded view stays quick.
///
/// A label with alternatives (#1011) tries its own place, then each of them in turn, and takes
/// the first where all of it shows; where none does, its own place shows what fits there.
#[cfg(test)]
fn place_labels(cands: impl IntoIterator<Item = impl Into<Candidate>>, fixed: Vec<PlacedLabel>, w: f32, h: f32, locked: bool) -> Placement {
    place_labels_with_previews(cands, fixed, Vec::new(), w, h, locked, true)
}

/// Places labels while retaining failed previews only when View Unplaced needs them.
fn place_labels_with_previews(
    cands: impl IntoIterator<Item = impl Into<Candidate>>,
    fixed: Vec<PlacedLabel>,
    obstacles: Vec<Obstacle>,
    w: f32,
    h: f32,
    locked: bool,
    show_unplaced: bool,
) -> Placement {
    let mut cands: Vec<Candidate> = cands.into_iter().map(Into::into).collect();
    cands.sort_by(placed_first);
    let mut grid = LabelGrid::new(w, h);
    // A lock replays its labels over whatever is under them.
    let obstacles = Obstacles::new(if locked { Vec::new() } else { obstacles }, w, h);
    for l in &fixed {
        let (text, icon) = label_boxes(l);
        text.iter().chain(&icon).for_each(|b| grid.insert(*b));
    }
    let mut out =
        Placement { labels: fixed, unplaced: Vec::new(), unplaced_layers: Vec::new(), keys: Vec::new(), line_anchors: Vec::new() };
    let outside = |b: &[f32; 4]| b[2] < 0.0 || b[3] < 0.0 || b[0] > w || b[1] > h;
    let (mut searches, mut spots) = (MAX_CALLOUT_SEARCHES, MAX_CALLOUT_SPOTS);
    // Same work bound as 20,000 heads with eight positions, shared across all bands.
    let mut layouts_left: usize = 20_000 * 8;
    let mut placed_groups = std::collections::HashSet::new();
    let mut placed_texts = PlacedTexts::default();
    let mut unplaced = Vec::new();
    for mut head in cands.into_iter().take(20_000) {
        let fallbacks = head.line.as_mut().map(|line| std::mem::take(&mut line.fallbacks)).unwrap_or_default();
        // Siblings are contiguous: hold just one temporary preview until the group finishes.
        let mut pending = None;
        for Candidate { label: mut l, key, weight, alternatives, curves, line, remove_duplicates, marks_point, .. } in
            std::iter::once(head).chain(fallbacks)
        {
            let c = l.collide;
            let feature = c.callout_anchor.map(|[ax, ay]| [l.x + ax, l.y + ay]);
            let grouped = line.as_ref().is_some_and(|line| line.deduplicate);
            if grouped && placed_groups.contains(&key) {
                continue;
            }
            let collide = l.collide;
            // Whether a box is taken for this label: by a label placed before it, or by a point
            // it keeps off.
            let marked = feature.filter(|_| marks_point);
            let taken = |b: &[f32; 4]| grid.hits(b) || obstacles.hits(b, weight, (key.0, key.1), marked);
            let (has_text, has_icon) = (!l.text.is_empty(), l.icon.is_some());
            // Its own place, else the first alternative where all of it shows (the text moves there;
            // an icon stays).
            let mut at = None;
            let count = curves.as_ref().map_or(1 + alternatives.len(), |curves| curves.positions.len());
            let original = LabelPlace::take(&mut l);
            // A failed curve at the middle still appears there once in View Unplaced.
            if curves.is_some() {
                let (text, icon) = label_boxes(&l);
                if !text.iter().chain(&icon).all(outside) {
                    at = Some((0, original.clone(), text, icon, false, false));
                }
            }
            let mut ready = std::iter::once(original).chain(alternatives);
            for i in 0..count {
                let place = match &curves {
                    Some(curves) => {
                        if curves.locked.is_some_and(|won| won != i) {
                            continue;
                        }
                        // The budget only limits alternatives: a label's own place is always tried,
                        // so exhausting it never silently drops later curved labels.
                        if layouts_left == 0 && i > 0 {
                            break;
                        }
                        layouts_left = layouts_left.saturating_sub(1);
                        curves.place(i, &mut l)
                    }
                    None => ready.next(),
                };
                let Some(mut place) = place else { continue };
                if !place.x.is_finite() || !place.y.is_finite() {
                    continue;
                }
                // Locking: a place whose anchor cannot be back-projected cannot be replayed, so never
                // take it (its key would be recorded without an anchor and the label would vanish later).
                if line.as_ref().is_some_and(|line| !line.anchors.is_empty() && line.anchors.get(i).copied().flatten().is_none()) {
                    continue;
                }
                place.swap(&mut l);
                if locked
                    && !l.collide.pinned
                    && let Some([dx, dy]) = l.collide.callout_offset
                {
                    l.x += dx;
                    l.y += dy;
                }
                let (text, icon) = label_boxes(&l);
                if text.iter().chain(&icon).all(outside) {
                    continue;
                }
                let (show_text, show_icon) = shows(&l, &text, &icon, taken, locked);
                let whole = show_text == has_text && show_icon == has_icon;
                if i == 0 || whole {
                    at = Some((i, LabelPlace::take(&mut l), text, icon, show_text, show_icon));
                }
                if whole {
                    break;
                }
            }
            let Some((i, mut place, mut text, icon, mut show_text, show_icon)) = at else { continue };
            place.swap(&mut l);
            l.collide.callout = None;
            let relative = |l: &PlacedLabel, line: [f32; 4]| [line[0] - l.x, line[1] - l.y, line[2] - l.x, line[3] - l.y];
            let mut moved_by = None;
            // Its class removes duplicates (#2847): near a label of another feature of its layer and
            // class with the same text, placed before it, it is left out. One moved by hand always shows,
            // as do the labels of a lock, which was taken with duplicates already left out.
            let duplicate = |l: &PlacedLabel| {
                remove_duplicates
                    .filter(|_| has_text && !collide.pinned && !locked)
                    .is_some_and(|within| placed_texts.near(key, &l.text, [l.center_x(), l.y], within))
            };
            if let (true, Some([dx, dy])) = (locked && !collide.pinned, collide.callout_offset) {
                // Locked after a callout moved it: there again, with its line.
                moved_by = Some([dx, dy]);
                if let Some(f) = feature.filter(|_| collide.callout_reach > 0.0)
                    && let Some(line) = callout_line(&text_edges(&l), f)
                {
                    l.collide.callout = Some(relative(&l, line));
                }
            } else if collide.pinned {
                // Moved by hand: where it was put, a callout's line back to its feature when its class
                // has callouts (however long: it was put there).
                if let Some(f) = feature.filter(|_| collide.callout_reach > 0.0)
                    && let Some(line) = callout_line(&text_edges(&l), f)
                {
                    l.collide.callout = Some(relative(&l, line));
                }
            } else if let Some(f) = feature
                && collide.callout_reach > 0.0
                && !locked
                && !has_icon
                && has_text
                // Crowded by labels (and by obstacles, unless it is drawn over them whatever is there).
                && text.iter().any(|b| grid.hits(b) || (!collide.text_allow_overlap && obstacles.hits(b, weight, (key.0, key.1), marked)))
                && searches > 0
                // A duplicate where it is goes rather than moving away from its twin: no search spent.
                && !duplicate(&l)
            {
                // A callout: crowded where it is and at its alternatives, the label moves to the
                // nearest free spot within its reach, a line drawn back to its feature. With no such
                // spot it stays, and is left out, or shown over the others when its class shows all.
                searches -= 1;
                if let Some((dx, dy, line)) =
                    callout_spot(&text, &text_edges(&l), f, collide.callout_reach, |b| !taken(b), w, h, &mut spots)
                {
                    moved_by = Some([dx, dy]);
                    l.x += dx;
                    l.y += dy;
                    for b in &mut text {
                        *b = [b[0] + dx, b[1] + dy, b[2] + dx, b[3] + dy];
                    }
                    show_text = true;
                    l.collide.callout = Some(relative(&l, line));
                }
            }
            // Checked where it ends up, after a callout moved it: a duplicate takes no room and isn't
            // shown as unplaced, even when it was also short of room, as being a duplicate comes first.
            if duplicate(&l) {
                // A tilted view's other bands are places of the same label: none of them shows.
                if grouped {
                    placed_groups.insert(key);
                }
                continue;
            }
            if !show_text && !show_icon {
                if show_unplaced && has_text && unplaced.len() < 2000 && pending.is_none() {
                    pending = Some((key, grouped, PlacedLabel { color: UNPLACED, halo: Some(halo_for(UNPLACED)), icon: None, ..l }));
                }
                continue;
            }
            if show_text && !collide.text_ignore_placement {
                text.iter().for_each(|b| grid.insert(*b));
            }
            if let Some(within) = remove_duplicates.filter(|_| show_text && has_text) {
                placed_texts.insert(key, &l.text, [l.center_x(), l.y], within);
            }
            if show_icon && !collide.icon_ignore_placement {
                icon.iter().for_each(|b| grid.insert(*b));
            }
            if !show_text {
                l.text.clear();
            }
            if !show_icon {
                l.icon = None;
            }
            if grouped {
                placed_groups.insert(key);
            }
            if let Some(anchor) = line.as_ref().and_then(|line| line.anchors.get(i)).copied().flatten() {
                out.line_anchors.push((key, anchor));
            }
            // Its feature stays where it is: the anchor is its offset from the label as placed
            // (an alternative place, a callout or a lock may have moved it).
            if let Some(f) = feature {
                l.collide.callout_anchor = Some([f[0] - l.x, f[1] - l.y]);
            }
            out.labels.push(l);
            out.keys.push((key, rustgis_map::LockedPlace { place: u8::try_from(i).unwrap_or(u8::MAX), callout: moved_by }));
        }
        if let Some((key, grouped, preview)) = pending
            && (!grouped || !placed_groups.contains(&key))
        {
            unplaced.push(preview);
            out.unplaced_layers.push(key.0);
        }
    }
    out.unplaced = unplaced;
    out
}

/// The labels placed so far of classes that remove duplicates (#2847): by text, then layer, class
/// and a cell as wide as the class's distance, each feature's id and centre, so a label is checked
/// against the nine cells round its own, not every label. [`LabelGrid`] holds boxes, with no text
/// or class to tell a duplicate by.
#[derive(Default)]
struct PlacedTexts(std::collections::HashMap<String, std::collections::HashMap<(u32, usize, i64, i64), Vec<(u64, [f32; 2])>>>);

impl PlacedTexts {
    fn cell([x, y]: [f32; 2], within: f32) -> (i64, i64) {
        ((x / within).floor() as i64, (y / within).floor() as i64)
    }

    /// Whether a label of `text` at `at` of another feature of `key`'s layer and class is closer
    /// than `within` points.
    fn near(&self, (layer, feature, class, _): rustgis_map::LabelKey, text: &str, at: [f32; 2], within: f32) -> bool {
        let Some(cells) = self.0.get(text) else { return false };
        let (cx, cy) = Self::cell(at, within);
        (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (cx + dx, cy + dy))).any(|(x, y)| {
            cells
                .get(&(layer, class, x, y))
                .is_some_and(|placed| placed.iter().any(|&(f, [px, py])| f != feature && (px - at[0]).hypot(py - at[1]) < within))
        })
    }

    fn insert(&mut self, (layer, feature, class, _): rustgis_map::LabelKey, text: &str, at: [f32; 2], within: f32) {
        let (x, y) = Self::cell(at, within);
        let placed = (feature, at);
        if let Some(cells) = self.0.get_mut(text) {
            cells.entry((layer, class, x, y)).or_default().push(placed);
        } else {
            // The text copied only the first time it is placed.
            self.0.insert(text.to_owned(), std::collections::HashMap::from([((layer, class, x, y), vec![placed])]));
        }
    }
}

/// Which of a label's text and icon show with their boxes `text` and `icon` where they are, as
/// MapLibre has it: each where it fits, or may overlap, and a part that isn't optional only with
/// the other.
fn shows(l: &PlacedLabel, text: &[[f32; 4]], icon: &[[f32; 4]], taken: impl Fn(&[f32; 4]) -> bool, locked: bool) -> (bool, bool) {
    let c = l.collide;
    let (has_text, has_icon) = (!text.is_empty(), !icon.is_empty());
    // A label moved by hand shows where it was put, whatever is under it.
    let fits = |boxes: &[[f32; 4]], overlap: bool| locked || overlap || c.pinned || !boxes.iter().any(&taken);
    let mut show_text = has_text && fits(text, c.text_allow_overlap);
    let mut show_icon = has_icon && fits(icon, c.icon_allow_overlap);
    // Which part may show without the other (MapLibre's rules).
    let icon_alone = c.text_optional || !has_text;
    let text_alone = c.icon_optional || !has_icon;
    if !icon_alone && !text_alone {
        let both = show_text && show_icon;
        (show_text, show_icon) = (both, both);
    } else if !text_alone {
        show_text = show_text && show_icon;
    } else if !icon_alone {
        show_icon = show_icon && show_text;
    }
    (show_text, show_icon)
}

/// A label's collision boxes, [left, top, right, bottom] in points, padded: its text's (one box,
/// or a chain of squares along a turned label) and its icon's.
fn label_boxes(l: &PlacedLabel) -> (Vec<[f32; 4]>, Vec<[f32; 4]>) {
    let mut text = Vec::new();
    if !l.text.is_empty() {
        let tw = text::label_width(l);
        let th = text::block_height(&l.text, l.size);
        // A halo drawn at a width of its own reaches past the letters (points × 1.33, as the text's
        // size and the drawing have it): another label's text must not fall under it. A width
        // kept with the halo turned off reserves nothing. A background reaches as far as its
        // padding across, and up and down.
        let halo = text::drawn_halo_reach(l);
        let [across, up_down] = text::background_reach(l).map(|r| l.collide.text_padding.clamp(0.0, 100.0) + halo.max(r));
        // A class's clearance (#2828) reaches here as the padding, held to 100 points as a tile
        // style's `text-padding` always was: at 100 a curved label's square is some 200 points
        // across, about 7 × 7 grid cells, the bound placement already had for tile labels.
        let p = across.max(up_down);
        let cx = l.center_x();
        if !l.glyphs.is_empty() {
            // A curved label: a square round each character, as tall as the text.
            let r = th / 2.0 + p;
            for g in l.glyphs.iter().take(500) {
                let (x, y) = (l.x + g.dx, l.y + g.dy);
                text.push([x - r, y - r, x + r, y + r]);
            }
            return (text, Vec::new());
        }
        match l.angle.filter(|a| a.is_finite() && a.abs() > 1e-3) {
            Some(a) => {
                // Squares as tall as the text, end to end along it.
                // (A width of no number is one square, so the label still collides.)
                let n = (tw / th.max(1.0)).ceil();
                let n = if n.is_finite() { n.clamp(1.0, 200.0) } else { 1.0 };
                let step = tw / n;
                let r = step.max(th) / 2.0 + p;
                let (dx, dy) = (a.cos(), a.sin());
                for i in 0..n as usize {
                    let t = (i as f32 + 0.5) * step - tw / 2.0;
                    let (x, y) = (cx + dx * t, l.y + dy * t);
                    text.push([x - r, y - r, x + r, y + r]);
                }
            }
            None => text.push([cx - tw / 2.0 - across, l.y - th / 2.0 - up_down, cx + tw / 2.0 + across, l.y + th / 2.0 + up_down]),
        }
    }
    let icon = l
        .icon
        .iter()
        .map(|i| {
            let p = l.collide.icon_padding.clamp(0.0, 100.0);
            // A turned icon: the box round it as turned.
            let (c, s) = i.angle.map_or((1.0, 0.0), |a| (a.cos().abs(), a.sin().abs()));
            let (hw, hh) = ((i.w * c + i.h * s) / 2.0, (i.w * s + i.h * c) / 2.0);
            [i.x - hw - p, i.y - hh - p, i.x + hw + p, i.y + hh + p]
        })
        .collect();
    (text, icon)
}

/// Placed labels' boxes in a grid of cells over the view (and a margin round it), so a box is
/// tested against those near it only.
struct LabelGrid {
    boxes: Vec<[f32; 4]>,
    cells: Vec<Vec<u32>>,
    cols: usize,
    rows: usize,
    /// The grid's top-left corner and the side of a cell, in points.
    x0: f32,
    y0: f32,
    cell: f32,
}

impl LabelGrid {
    const MARGIN: f32 = 512.0;

    fn new(w: f32, h: f32) -> LabelGrid {
        let (w, h) = (if w.is_finite() { w.clamp(1.0, 1e5) } else { 1.0 }, if h.is_finite() { h.clamp(1.0, 1e5) } else { 1.0 });
        let cell = ((w + 2.0 * Self::MARGIN).max(h + 2.0 * Self::MARGIN) / 128.0).max(32.0);
        let cols = ((w + 2.0 * Self::MARGIN) / cell).ceil() as usize + 1;
        let rows = ((h + 2.0 * Self::MARGIN) / cell).ceil() as usize + 1;
        LabelGrid { boxes: Vec::new(), cells: vec![Vec::new(); cols * rows], cols, rows, x0: -Self::MARGIN, y0: -Self::MARGIN, cell }
    }

    /// The cells a box falls in (those past the grid's edge clamped to it): columns, rows.
    fn span(&self, b: &[f32; 4]) -> Option<(std::ops::RangeInclusive<usize>, std::ops::RangeInclusive<usize>)> {
        if !b.iter().all(|v| v.is_finite()) {
            return None;
        }
        let at = |v: f32, o: f32, n: usize| (((v - o) / self.cell).floor().max(0.0) as usize).min(n.saturating_sub(1));
        Some((at(b[0], self.x0, self.cols)..=at(b[2], self.x0, self.cols), at(b[1], self.y0, self.rows)..=at(b[3], self.y0, self.rows)))
    }

    fn insert(&mut self, b: [f32; 4]) {
        let Some((xs, ys)) = self.span(&b) else { return };
        let i = self.boxes.len() as u32;
        self.boxes.push(b);
        for y in ys {
            for x in xs.clone() {
                if let Some(c) = self.cells.get_mut(y * self.cols + x) {
                    c.push(i);
                }
            }
        }
    }

    /// Whether a box overlaps one already placed.
    fn hits(&self, b: &[f32; 4]) -> bool {
        self.hits_where(b, |_| true)
    }

    /// Whether a box overlaps one placed that `counts`, by its place in the order they came.
    fn hits_where(&self, b: &[f32; 4], counts: impl Fn(usize) -> bool) -> bool {
        let Some((xs, ys)) = self.span(b) else { return true };
        ys.into_iter().any(|y| {
            xs.clone().any(|x| {
                self.cells.get(y * self.cols + x).is_some_and(|c| {
                    c.iter().any(|&i| {
                        self.boxes.get(i as usize).is_some_and(|o| b[0] < o[2] && o[0] < b[2] && b[1] < o[3] && o[1] < b[3])
                            && counts(i as usize)
                    })
                })
            })
        })
    }
}

/// How far a marker on the ground, `r` points from its centre in its band, reaches in the view the
/// band is shown in (`at`: a place of the band there, if it shows): the larger of its reach across
/// the screen and up and down it, each from its first point that shows (east or west, south or
/// north), else as large as in its band, so a point that doesn't show doesn't drop the obstacle.
fn shown_reach(at: &impl Fn(f32, f32) -> Option<(f32, f32)>, (x, y): (f32, f32), r: f32) -> f32 {
    let Some((sx, sy)) = at(x, y) else { return r };
    let along =
        |dx: f32, dy: f32| [1.0, -1.0].into_iter().find_map(|d| at(x + d * dx, y + d * dy)).map(|(ex, ey)| (ex - sx).hypot(ey - sy));
    match (along(r, 0.0), along(0.0, r)) {
        (Some(a), Some(b)) => a.max(b),
        (a, b) => a.or(b).unwrap_or(r),
    }
}

/// The feature an obstacle merged from points of more than one feature of its layer belongs to:
/// none's, so no label of the layer is exempt from it.
const NO_OWNER: u64 = u64::MAX;

/// How near a label's own point an obstacle is for it to be that point, in points.
const SAME_PLACE: f32 = 1.0;

/// The widest an image marker is drawn, in pixels (`picture_marker`): past it, the circle.
const PICTURE_MARKER_MAX_PX: f32 = 1e5;

/// How far a marker reaches from its point, in points at its own size, as it is drawn: to its
/// outline for a plain marker (an image that draws has none, and one that doesn't falls back to
/// the circle, which does), by its marks when it has some. None where it shows nothing, so is in
/// no label's way.
fn marker_obstacle_reach(sym: &Symbol, marks: &[LineStroke], px_per_point: f32) -> Option<f32> {
    if !marks.is_empty() {
        return Some(point_marks::reach(sym, marks));
    }
    // A space has no shape: the drawing makes it nothing.
    if matches!(sym.marker, Marker::Char(g) if g.ch.is_whitespace() && glyphs::shape(g).is_none()) {
        return None;
    }
    // An image wider than `picture_marker` draws (100,000 pixels) is the circle, too.
    let image = matches!(sym.marker, Marker::Picture(p) if picture::marker_aspect(p).is_some())
        && sym.size.max(1.0) * px_per_point < PICTURE_MARKER_MAX_PX;
    let outline = if !image && sym.stroke.a() > 0 { sym.stroke_width.max(0.0) } else { 0.0 };
    (image || sym.fill.a() > 0 || outline > 0.0).then(|| sym.size.max(1.0) * marker_reach(sym.marker) + outline / 2.0)
}

/// What a frame's obstacles take, in bytes each, with the copies kept beside them (a checkpoint, a
/// layer kept alone), the merge map, the placement's index and its grid: the list's 32 and about
/// 220 more, measured at the worst case of one in every point of a frame (#3526).
const OBSTACLE_BYTES: u64 = 256;

/// The fewest obstacles a frame may hold, whatever memory is free: about 60 MB, more than any view
/// of a few thousand points makes.
const OBSTACLES_FLOOR: usize = 250_000;

/// How many obstacles a frame holds before it asks the system what memory is left: the fewest it
/// may hold. (A test sets it with its limit.)
fn obstacle_check_from() -> usize {
    #[cfg(test)]
    if let Some(n) = OBSTACLE_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    OBSTACLES_FLOOR
}

/// How many obstacles a frame may hold, as the memory left allows ([`rustgis_data::memory::planned`]):
/// past it a layer's points aren't kept off by labels, and the layer says so.
fn obstacle_limit() -> usize {
    #[cfg(test)]
    OBSTACLE_ASKED.with(|c| c.set(c.get() + 1));
    #[cfg(test)]
    if let Some(n) = OBSTACLE_LIMIT.with(std::cell::Cell::get) {
        return n;
    }
    rustgis_data::memory::planned(OBSTACLES_FLOOR, usize::MAX, OBSTACLE_BYTES)
}

#[cfg(test)]
thread_local! {
    /// A limit set for a test, in place of the memory's.
    static OBSTACLE_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The rows of an obstacle layer that reached their projection, for a test.
    static OBSTACLE_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// A flag a test has the gather set once it has gathered that many rows, to stop part-way.
    static OBSTACLE_STOP: std::cell::RefCell<Option<(usize, std::sync::Arc<std::sync::atomic::AtomicBool>)>> = const { std::cell::RefCell::new(None) };
    /// How many times a frame asked the system for the obstacles memory allows, for a test.
    static OBSTACLE_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The most a marker counts as reaching from its point, in points, as an obstacle: a bigger one
/// (a size by field can be hundreds of points) spans no more of the placement grid than this.
const MAX_OBSTACLE_REACH: f32 = 32.0;

/// Obstacles of one layer, merged as they are gathered so what a frame holds follows its size, not
/// the layer's rows: points in one point of the screen are one obstacle, at that point's centre and
/// grown to cover them. Where they are of more than one feature, no feature's label is exempt from
/// it by its owner; a label over its own point is exempt where it is within [`SAME_PLACE`] of it,
/// which the centre of the point of the screen is for each of its points.
#[derive(Clone, Debug, Default)]
struct ObstacleMerge(std::collections::HashMap<(i32, i32), (usize, bool)>);

impl ObstacleMerge {
    /// Adds `o`, its reach held to [`MAX_OBSTACLE_REACH`], to `list`, or merges it into the obstacle
    /// already in its point of the screen. A point in a point of the screen with no obstacle yet is
    /// left out, and this says so, once `list` holds `limit`.
    fn add(&mut self, list: &mut Vec<Obstacle>, o: Obstacle, limit: usize) -> bool {
        let o = Obstacle { r: o.r.min(MAX_OBSTACLE_REACH), ..o };
        let key = (o.x.round() as i32, o.y.round() as i32);
        match self.0.entry(key) {
            std::collections::hash_map::Entry::Vacant(cell) => {
                if list.len() >= limit {
                    return false;
                }
                cell.insert((list.len(), false));
                list.push(o);
            }
            std::collections::hash_map::Entry::Occupied(mut cell) => {
                let (at, merged) = *cell.get();
                if let Some(held) = list.get_mut(at) {
                    // Each point is within half a diagonal of the point's centre: the first merge
                    // grows the obstacle by that, the next ones hold what it covers.
                    let half = std::f32::consts::FRAC_1_SQRT_2;
                    held.r = (if merged { held.r.max(o.r + half) } else { held.r.max(o.r) + half }).min(MAX_OBSTACLE_REACH);
                    cell.get_mut().1 = true;
                    (held.x, held.y) = (key.0 as f32, key.1 as f32);
                    if held.owner != o.owner {
                        held.owner = (o.owner.0, NO_OWNER);
                    }
                }
            }
        }
        true
    }
}

/// The points labels keep off ([`Obstacle`]), their boxes in a grid of their own.
struct Obstacles {
    /// Made with the first point kept: a frame with none makes none.
    grid: Option<LabelGrid>,
    /// Each point's owner, weight and place, in the grid's order.
    who: Vec<((u32, u64), u8, [f32; 2])>,
    /// The heaviest: a label above it has nothing to look for.
    heaviest: u8,
}

impl Obstacles {
    fn new(obstacles: Vec<Obstacle>, w: f32, h: f32) -> Obstacles {
        let mut out = Obstacles { grid: None, who: Vec::new(), heaviest: 0 };
        let reach = LabelGrid::MARGIN;
        for o in obstacles {
            let b = [o.x - o.r, o.y - o.r, o.x + o.r, o.y + o.r];
            // Those far off the view are left out, which would crowd the cells along its edge.
            if !b.iter().all(|v| v.is_finite()) || b[2] < -reach || b[3] < -reach || b[0] > w + reach || b[1] > h + reach {
                continue;
            }
            out.grid.get_or_insert_with(|| LabelGrid::new(w, h)).insert(b);
            out.who.push((o.owner, o.weight, [o.x, o.y]));
            out.heaviest = out.heaviest.max(o.weight);
        }
        out
    }

    /// How many cell entries the grid holds, for a test of how much a frame's obstacles take.
    #[cfg(test)]
    fn references(&self) -> usize {
        self.grid.as_ref().map_or(0, |g| g.cells.iter().map(Vec::len).sum())
    }

    /// Whether a label of `weight` of the feature `owner`, marking the point at `marked` if its
    /// feature is one, keeps off a point in the box: one weighing at least as much, of another
    /// feature, and not where the label's own point is (within the point of the screen obstacles
    /// are merged by).
    fn hits(&self, b: &[f32; 4], weight: u8, owner: (u32, u64), marked: Option<[f32; 2]>) -> bool {
        weight <= self.heaviest
            && self.grid.as_ref().is_some_and(|grid| {
                grid.hits_where(b, |i| {
                    self.who.get(i).is_some_and(|&(o, w, [x, y])| {
                        w >= weight && o != owner && marked.is_none_or(|[mx, my]| (x - mx).hypot(y - my) >= SAME_PLACE)
                    })
                })
            })
    }
}

thread_local! {
    /// Set on the interface's thread ([`on_the_interface_thread`]), and while the Layout view's
    /// page is drawn: frames don't wait for cast shadows (see [`without_shadow_wait`]).
    static NO_SHADOW_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Set while a publication preview's page is drawn (see [`without_tile_wait`]).
    static NO_TILE_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A frame drawn at full resolution had cast shadows still to come (see [`shadows_said`]).
    static SHADOWS_TO_COME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Why layers drawn on this thread were drawn without their cast shadows, each said once (see
    /// [`shadows_said`]).
    static SHADOW_NOTICES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What the frames drawn in [`shadows_said`] said of their cast shadows.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ShadowsSaid {
    /// Why layers were drawn without them, each once, named by the layer ("Relief: its cast
    /// shadows aren't drawn: …"); then what else the frames drew otherwise than their layers
    /// ask, each once ("Roads: dashed lines are drawn solid …", see `approximations`).
    pub notices: Vec<rustgis_data::loss::Note>,
    /// What each of [`Self::notices`] is, in the same order, for whoever says them once each:
    /// a cast-shadow notice by its text, an approximation by its kind
    /// (`approximated\0{kind}`, as the map view keys them), whose text carries a count that
    /// changes from one frame to the next.
    pub keys: Vec<String>,
    /// Some were drawn without them still being worked out (on the interface's thread, which
    /// doesn't wait): drawn again once they land, they show them.
    pub to_come: bool,
}

/// Runs `f`, which draws maps or pages on this thread, and gives what its frames said of their
/// cast shadows, and what else they approximated (a dashed line drawn solid, …): the one way to
/// read it, so whatever draws for someone says it (Never silent).
/// What frames drawn before on this thread left (the map view's, say) is not `f`'s.
pub fn shadows_said<T>(f: impl FnOnce() -> T) -> (T, ShadowsSaid) {
    take_said();
    let out = f();
    (out, take_said())
}

/// What frames drawn on this thread since the last call said of their cast shadows, and what
/// else they approximated ([`approximations::take`]).
fn take_said() -> ShadowsSaid {
    let mut keys = take_shadow_notices();
    let mut notices: Vec<_> = keys.iter().map(rustgis_data::loss::Note::from).collect();
    for (kind, e) in approximations::take_keyed(&[]) {
        let key = notice_key(&kind);
        if !keys.contains(&key) {
            keys.push(key);
            notices.push(e);
        }
    }
    ShadowsSaid { notices, keys, to_come: SHADOWS_TO_COME.with(|c| c.replace(false)) }
}

/// Starts the kind of what an export or page says of a layer drawn from less than it needs; what
/// follows is the key the map view says that layer's error under ([`tile_error_notices`]).
const UNDRAWN: &str = "\0undrawn\0";

/// The key a notice of `kind` is said once under, by the map view and the pages alike.
pub fn notice_key(kind: &str) -> String {
    kind.strip_prefix(UNDRAWN).map_or_else(|| format!("approximated\0{kind}"), str::to_string)
}

/// What frames drawn on this thread approximated since the last call, and what map view frames
/// drawn on worker threads handed over to `relays` ([`ApproximationRelay::hand_over`]), each kind
/// once, as (kind, notice): what the map view says after each frame it shows, each kind once a
/// project (see `approximations`). Exports and pages read it through [`shadows_said`] instead.
pub fn take_approximations(relays: &[&ApproximationRelay]) -> Vec<(String, rustgis_data::loss::Note)> {
    approximations::take_keyed(relays)
}

pub use approximations::Relay as ApproximationRelay;

fn take_shadow_notices() -> Vec<String> {
    SHADOW_NOTICES.with(|n| std::mem::take(&mut *n.borrow_mut()))
}

/// Marks this thread as the interface's: frames drawn on it (an image, a print, a page drawn while
/// the window waits) never wait for cast shadows still being worked out (Never hold the window).
/// They are drawn without them, which [`shadows_said`] says; exports drawn off it wait for them.
pub fn on_the_interface_thread() {
    NO_SHADOW_WAIT.with(|c| c.set(true));
}

/// Called when a layer's cast shadows land: the map, or the page, is drawn again.
fn shadows_landed() {
    rustgis_tiles::cache::notify_at(web_time::Instant::now());
}

/// Runs `f` (the Layout view's page) with its frames drawn without the cast shadows still being
/// worked out, rather than waiting for them: they say so ([`shadows_said`]), and the page is
/// drawn again as they land.
pub(crate) fn without_shadow_wait<T>(f: impl FnOnce() -> T) -> T {
    let before = NO_SHADOW_WAIT.with(|c| c.replace(true));
    let out = f();
    NO_SHADOW_WAIT.with(|c| c.set(before));
    out
}

/// Runs `f` (a publication preview's page) with its frames drawn with the tiles that have come,
/// rather than waiting for the others.
pub(crate) fn without_tile_wait<T>(f: impl FnOnce() -> T) -> T {
    /// Puts the flag back however `f` ends: a panic caught above it leaves the wait on.
    struct Before(bool);
    impl Drop for Before {
        fn drop(&mut self) {
            let _ = NO_TILE_WAIT.try_with(|c| c.set(self.0));
        }
    }
    let _before = Before(NO_TILE_WAIT.with(|c| c.replace(true)));
    f()
}

/// Runs `f`, which draws one frame, and whether that frame had cast shadows still to come; what
/// frames before it said is kept for [`shadows_said`].
pub(crate) fn frame_with_shadows_to_come<T>(f: impl FnOnce() -> T) -> (T, bool) {
    let before = SHADOWS_TO_COME.with(|c| c.replace(false));
    let out = f();
    let to_come = SHADOWS_TO_COME.with(|c| c.replace(before));
    if to_come {
        SHADOWS_TO_COME.with(|c| c.set(true));
    }
    (out, to_come)
}

/// Waits for the cast shadows and sky of the map's Shaded Relief layers drawn in `view` (visible, in
/// their and their groups' scale range at the view's centre or, tilted, at one of its bands, as
/// `render_pass` draws them), as an export does (it runs off the interface's thread); the wait
/// gives up when the run is cancelled.
fn wait_for_cast_shadows(map: &Map, view: &View) {
    let mut camera = view.camera;
    camera.bearing = rustgis_map::camera::normalize_bearing(camera.bearing);
    camera.pitch = rustgis_map::camera::normalize_pitch(camera.pitch);
    let scales = drawn_scales(map, &camera, view);
    for layer in map.layers.iter().filter(|l| scales.iter().any(|s| map.draws_at(l, *s))) {
        if let Some(rl) = &layer.raster {
            let owner = (map.instance_id(), layer.instance_id());
            rl.cast_shadows(true, owner, shadows_landed);
            rl.sky_view(true, owner, shadows_landed);
        }
    }
}

/// Render passes [`complete`] makes at most with nothing come since the last (the wait ran
/// out, or nothing was under way): passes that draw what came are bound by its minute alone.
const IDLE_PASSES: usize = 6;

/// Renders at full resolution once the map's tiles have arrived: each pass fetches what it is
/// missing (a style, then its sources, then their tiles, or a layer's tiles after its picture
/// failed) and waits for news of it, at most a minute in all. In the browser, which can't wait,
/// it draws what has arrived.
/// Pixel regressions use this convenience wrapper without retaining a fatal source identity.
#[cfg(test)]
pub(crate) fn render_complete(map: &mut Map, view: &View) -> Option<Rendered> {
    complete(map, view, false, &mut None, &Env::default())
}

/// [`complete`] kept as vectors where the frame can be (flat, north up, without view
/// effects): its `recorded` canvas; anything else as pixels.
pub(crate) fn render_complete_recorded(map: &mut Map, view: &View, failed_source: &mut Option<u64>) -> Option<Rendered> {
    complete(map, view, true, failed_source, &Env::default())
}

/// Full-resolution passes, each recorded when `record`, carrying a fatal source's identity.
fn complete(map: &mut Map, view: &View, record: bool, failed_source: &mut Option<u64>, env: &Env) -> Option<Rendered> {
    // Cast shadows still being worked out are waited for first, unless this draws on the
    // interface's thread (see `on_the_interface_thread`).
    if !NO_SHADOW_WAIT.with(std::cell::Cell::get) {
        wait_for_cast_shadows(map, view);
    }
    // What it says of cast shadows (still to come, layers drawn without them) is the last pass's
    // to say: an earlier one's may have been drawn again with them. What frames before it said
    // is kept (see `shadows_said`).
    let before = (SHADOWS_TO_COME.with(|c| c.replace(false)), take_shadow_notices());
    let r = complete_passes(map, view, record, failed_source, env);
    SHADOWS_TO_COME.with(|c| c.set(before.0 || c.get()));
    let drawn = take_shadow_notices();
    // A layer drawn from less than it needs (a tile layer whose tiles failed, a raster read in
    // place drawn from a coarser level) leaves its part empty or coarse, which in a finished
    // picture passes for the map: whoever this draws for says it (see `shadows_said`), each layer
    // and kind once. Cast shadows left out are said as such.
    for e in r.iter().flat_map(|r| &r.tile_errors).filter(|e| !drawn.contains(e)) {
        for (key, notice) in tile_error_notices(map, e) {
            approximations::note(
                format!("{UNDRAWN}{key}"),
                format!("a layer couldn't be drawn in full, so parts of it may be empty or coarse: {notice}"),
            );
        }
    }
    let mut notices = before.1;
    for e in drawn {
        if !notices.contains(&e) {
            notices.push(e);
        }
    }
    SHADOW_NOTICES.with(|n| *n.borrow_mut() = notices);
    r
}

/// [`complete`]'s passes, each saying afresh what it drew of cast shadows.
fn complete_passes(map: &mut Map, view: &View, record: bool, failed_source: &mut Option<u64>, env: &Env) -> Option<Rendered> {
    // What had come when it drew: what lands meanwhile is news to the wait.
    let mut drawn_at = rustgis_tiles::cache::generation();
    let mut r = render_cpu(map, view, true, record, failed_source, env)?;
    if NO_TILE_WAIT.with(std::cell::Cell::get) {
        return Some(r);
    }
    let start = web_time::Instant::now();
    let budget = web_time::Duration::from_secs(60);
    let mut idle = 0;
    // An export cancelled meanwhile (see `rustgis_data::progress`) stops waiting: it writes nothing.
    let cancelled = || rustgis_data::progress::check().is_err();
    while r.tiles_pending && idle < IDLE_PASSES && start.elapsed() < budget && cfg!(not(target_arch = "wasm32")) && !cancelled() {
        // Each wait within what is left of the minute, until something has come: a fetch of
        // another's (a map open beside it, a slow server) doesn't hold it up.
        let left = budget.saturating_sub(start.elapsed());
        rustgis_tiles::cache::wait_for_news_unless(drawn_at, left.min(web_time::Duration::from_secs(30)), cancelled);
        if cancelled() {
            break;
        }
        let now = rustgis_tiles::cache::generation();
        if now == drawn_at {
            idle += 1;
        }
        drawn_at = now;
        SHADOWS_TO_COME.with(|c| c.set(false));
        take_shadow_notices();
        r = render_cpu(map, view, true, record, failed_source, env)?;
    }
    Some(r)
}

/// [`render_png`]'s map kept as vectors (for a vector PDF) where it can be: flat, north up,
/// without view effects; anything else, and what is pixels by nature, as pictures.
/// Returns an actionable error if a linked archive changes during the complete drawing.
pub fn render_drawing(map: &mut Map, view: &View) -> Result<vector::Drawing, String> {
    let revisions = archive_revisions([&*map]);
    let mut failed_source = None;
    let result = render_drawing_inner(map, view, &mut failed_source);
    revisions.finish(map, failed_source, result, "could not draw the map")
}

/// Completes the recording, retaining a fatal source's identity through the pixel fallback.
fn render_drawing_inner(map: &mut Map, view: &View, failed_source: &mut Option<u64>) -> Option<vector::Drawing> {
    let r = render_complete_recorded(map, view, failed_source)?;
    let mut pm = match r.recorded {
        Some(c) => c,
        None => {
            // Not recorded: its pixels, placed on a recording.
            let mut c = Canvas::recording(r.pixmap.width(), r.pixmap.height())?;
            c.draw_pixmap(0, 0, r.pixmap.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            c
        }
    };
    draw_labels(&mut pm, (&r.unplaced, &r.labels, &r.label_layers), map, view.pixels_per_point as f32);
    text::scale_bar(&mut pm, view, map.ground_res_at(&view.camera));
    draw_export_attribution(&mut pm, &r.attribution, view.pixels_per_point as f32);
    pm.into_drawing()
}

/// A map layer's name as a recording's layer is named (#1815): a layer with none is named after
/// its id, as a layout element with none is after its kind.
fn layer_name(layer: &rustgis_map::Layer) -> String {
    if layer.name.trim().is_empty() { format!("Layer {}", layer.id) } else { layer.name.clone() }
}

/// Draws a frame's unplaced and placed labels. A recording keeps each map layer's placed labels
/// as a layer of their own, "Labels: <layer>" (#1815): drawn in the placement's order, as the
/// pixels draw them (labels can overlap: pinned ones, a class that shows all), each run of one
/// layer's labels is marked as that layer, so one layer can be several runs.
pub(crate) fn draw_labels(
    pm: &mut Canvas,
    (unplaced, labels, layers): (&[PlacedLabel], &[PlacedLabel], &LabelLayers),
    map: &Map,
    ppp: f32,
) {
    let names: std::collections::HashMap<_, _> = if layers.placed.is_empty() && layers.unplaced.is_empty() {
        Default::default()
    } else {
        map.layers.iter().map(|layer| (layer.id, layer_name(layer))).collect()
    };
    for (labels, ids, record) in [(unplaced, &layers.unplaced, false), (labels, &layers.placed, pm.is_recording())] {
        let mut layer = None;
        let mut shown = None;
        for (at, label) in labels.iter().enumerate() {
            let id = ids.get(at).copied().filter(|id| *id != u32::MAX);
            if shown != id {
                // Flush the previous layer before entering this one. The label order is the
                // placement's order, so a layer can occur in several separate runs.
                drop(layer.take());
                let name = id.and_then(|id| names.get(&id));
                layer = name.map(|name| approximations::NamedLayer::new(name));
                if record {
                    if let (Some(id), Some(name)) = (id, name) {
                        pm.layer_with_id(&format!("Labels: {name}"), u64::from(id));
                    } else {
                        pm.layer(None);
                    }
                }
                shown = id;
            }
            text::draw(pm, label, ppp);
        }
    }
    pm.layer(None);
}

/// Renders a map with its labels, a scale bar and a north arrow to PNG bytes.
/// Refuses an archive changed during rendering or encoding; a caller must not write a destination on error.
pub fn render_png(map: &mut Map, view: &View) -> Result<Vec<u8>, String> {
    render_png_within(map, view, &Limit::none())
}

/// [`render_png`] for a file held to `limit`, such as a download: the PNG is stopped as it passes
/// that, which the limit then says ([`Limit::passed`]).
pub fn render_png_within(map: &mut Map, view: &View, limit: &Limit) -> Result<Vec<u8>, String> {
    let revisions = archive_revisions([&*map]);
    let png = png::within(&exported_pixmap(map, view)?, limit)?;
    revisions.finish(map, None, Some(png), "could not encode the image")
}

/// The picture [`render_png`] encodes, for a caller that puts its pixels elsewhere. Refuses an
/// archive changed during rendering.
pub fn render_pixmap(map: &mut Map, view: &View) -> Result<Pixmap, String> {
    let revisions = archive_revisions([&*map]);
    let pixmap = exported_pixmap(map, view)?;
    revisions.finish(map, None, Some(pixmap), "could not draw the image")
}

/// The map drawn for an export, with its labels, a scale bar, a north arrow and its credits.
fn exported_pixmap(map: &mut Map, view: &View) -> Result<Pixmap, String> {
    let r = render_exported(map, view)?;
    let mut pm = Canvas::from_pixmap(r.pixmap);
    draw_labels(&mut pm, (&r.unplaced, &r.labels, &r.label_layers), map, view.pixels_per_point as f32);
    text::scale_bar(&mut pm, view, map.ground_res_at(&view.camera));
    draw_export_attribution(&mut pm, &r.attribution, view.pixels_per_point as f32);
    Ok(pm.into_pixmap())
}

/// A map drawn as data ([`render_placed`]), with what it holds besides its pixels.
pub struct Placed {
    /// The pixels, premultiplied as tiny-skia keeps them.
    pub pixmap: Pixmap,
    /// The credits the map's tile layers ask for, for the file to keep.
    pub credits: Vec<String>,
    /// Why parts of it may be empty: tiles or streamed data still on their way when the wait
    /// ran out, tile layers that couldn't be drawn. In a picture placed on the ground a gap looks
    /// like data, so an export says these. And what it drew otherwise than its layers ask (a
    /// dashed line drawn solid, see `approximations`), which it says too.
    pub gaps: Vec<rustgis_data::loss::Note>,
}

/// A map drawn as data, for an image placed on the ground (a GeoTIFF of the view): its layers
/// and labels (the unplaced ones too, when the map shows them, as [`render_png`] draws them),
/// without the scale bar and the credits, which sit on the screen, not the ground. Refuses what
/// [`render_png`] refuses.
pub fn render_placed(map: &mut Map, view: &View) -> Result<Placed, String> {
    let revisions = archive_revisions([&*map]);
    // Layers drawn without their cast shadows are said as gaps, not as tile layers that failed;
    // what frames before it said is kept for `shadows_said`.
    let (before, before_come) = (take_shadow_notices(), SHADOWS_TO_COME.with(|c| c.replace(false)));
    // So is what it approximated: its own, said with it.
    let approximated_before = approximations::keep();
    let r = render_exported(map, view).map(|mut r| {
        // Label drawing can report omissions too; keep them inside this export's notice scope.
        let mut pm = Canvas::from_pixmap(r.pixmap);
        draw_labels(&mut pm, (&r.unplaced, &r.labels, &r.label_layers), map, view.pixels_per_point as f32);
        r.pixmap = pm.into_pixmap();
        r
    });
    let (shadows, to_come) = (take_shadow_notices(), SHADOWS_TO_COME.with(|c| c.replace(before_come)));
    SHADOW_NOTICES.with(|n| *n.borrow_mut() = before);
    let approximated = approximations::take();
    approximations::restore(approximated_before);
    let r = r?;
    // Tile layers that couldn't be drawn are among what it approximated (see `complete`).
    let mut gaps: Vec<_> = shadows.into_iter().map(rustgis_data::loss::Note::from).collect();
    gaps.extend(approximated);
    if to_come {
        gaps.push(
            "made without the cast shadows or sky visibility still being worked out, as the window doesn't wait for them: once the map shows them, draw or export it again"
                .into(),
        );
    }
    if r.tiles_pending {
        gaps.push("some tiles were still on their way when the export stopped waiting, so parts of tile layers are empty: export again once the map has drawn them".into());
    }
    if r.data_pending {
        gaps.push(
            "streamed layers were still reading the view, so some features are missing: export again once the map has drawn them".into(),
        );
    }
    revisions.finish(map, None, Some(Placed { pixmap: r.pixmap, credits: r.attribution, gaps }), "could not draw the map")
}

/// The map drawn whole for an export, or why it can't be written: a raster read in place whose
/// tiles haven't come, or that is drawn from less than the view needs.
fn render_exported(map: &mut Map, view: &View) -> Result<Rendered, String> {
    let revisions = archive_revisions([&*map]);
    let mut failed_source = None;
    let result = complete(map, view, false, &mut failed_source, &Env::default());
    let r = revisions.finish(map, failed_source, result, "could not draw the map")?;
    // A raster read in place drawn from less than the view needs isn't written: its tiles still
    // on their way (the browser can't wait; natively the wait ran out), or a coarser level or
    // tiles it couldn't read (`partial`).
    // Other layers' tiles pending export what has drawn, as before.
    if let Some(l) = r.pending_in_place.first().and_then(|id| map.layers.iter().find(|l| l.id == *id)) {
        return Err(format!("{}: its tiles are still on their way: export again once the map has drawn it", l.name));
    }
    if let Some((_, why)) = r.partial.first() {
        return Err(format!("{why}, so the image isn't written"));
    }
    Ok(r)
}

/// The size of the tile layers' credits, in points.
pub(crate) const ATTRIBUTION_SIZE: f32 = 9.0;
/// How far in from the right edge they end, in points.
pub(crate) const ATTRIBUTION_MARGIN: f32 = 4.0;

/// The tile layers' credits as [`draw_attribution`] writes them, and their width in points: that of
/// the widest of their lines, as `text::draw` lays them out (a credit typed with line breaks is not
/// one long run); none when there are none.
pub(crate) fn attribution_text(attribution: &[String]) -> Option<(String, f32)> {
    if attribution.is_empty() {
        return None;
    }
    let text = attribution.join(" | ");
    let tw = text::lines(&text).map(|line| text::measure(line, ATTRIBUTION_SIZE, false)).fold(0.0, f32::max);
    Some((text, tw))
}

/// Where [`draw_attribution`] centres a credit `tw` points wide across a canvas `w` points wide,
/// `right` points further in from its right edge: one that fits the canvas but not with its margin
/// goes into the margin rather than past the left edge; one wider than the canvas is centred on
/// it, so it runs past both edges.
pub(crate) fn attribution_center(w: f32, tw: f32, right: f32) -> f32 {
    let half = tw.min(w) / 2.0;
    (w - right - half - ATTRIBUTION_MARGIN).max(half)
}

/// Whether a credit `tw` points wide runs past the edges of a canvas `w` points wide, so that its
/// ends are cut off ([`attribution_center`] keeps one that fits inside).
pub(crate) fn credit_cut_off(w: f32, tw: f32) -> bool {
    tw > w
}

/// What an export says of a credit `over` points wider than the picture: by how many whole points
/// (rounded up, so a small overrun never reads 0), and what would show it whole.
pub(crate) fn credit_overrun_notice(over: f32) -> String {
    let points = over.ceil().max(1.0) as u32;
    let unit = if points == 1 { "point" } else { "points" };
    format!(
        "the tile credits are {points} {unit} wider than the picture, so their ends are cut off; fewer tile layers, or a wider picture, would show them whole"
    )
}

/// [`draw_attribution`] on a map drawn for an export, which says when the credit is cut off, and by
/// how many points it is wider than the picture (#3581). Said here, not in [`draw_attribution`],
/// which a layout's frame draws with a notice of its own.
fn draw_export_attribution(pm: &mut Canvas, attribution: &[String], ppp: f32) {
    let w = pm.width() as f32 / ppp;
    if let Some((_, tw)) = attribution_text(attribution)
        && credit_cut_off(w, tw)
    {
        approximations::note("\0credits cut".to_string(), credit_overrun_notice(tw - w));
    }
    draw_attribution(pm, attribution, ppp, (0.0, 0.0));
}

/// The tile layers' credits, small, in the bottom-right corner: `inset` points further in (up
/// from the bottom, in from the right), to keep clear of what sits along those edges.
pub(crate) fn draw_attribution(pm: &mut Canvas, attribution: &[String], ppp: f32, (bottom, right): (f32, f32)) {
    let (w, h) = (pm.width() as f32 / ppp, pm.height() as f32 / ppp);
    let Some((text, tw)) = attribution_text(attribution) else { return };
    let size = ATTRIBUTION_SIZE;
    let label = PlacedLabel {
        text,
        x: attribution_center(w, tw, right),
        y: h - bottom - size * 0.9,
        size,
        color: Rgba::rgb(0x33, 0x33, 0x33),
        halo: Some(Rgba::rgb(0xFF, 0xFF, 0xFF)),
        halo_width: None,
        bold: false,
        icon: None,
        align: 0.0,
        framed: false,
        italic: false,
        spacing: 0.0,
        font: None,
        line_align: TextAlign::Left,
        angle: None,
        collide: Default::default(),
        glyphs: Vec::new(),
        background: None,
    };
    text::draw(pm, &label, ppp);
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {

    pub(super) fn label(text: &str, x: f32, icon: Option<PlacedIcon>, align: f32) -> PlacedLabel {
        PlacedLabel {
            text: text.into(),
            x,
            y: 20.0,
            size: 10.0,
            color: Rgba::rgb(0, 0, 0),
            halo: None,
            halo_width: None,
            bold: false,
            icon,
            align,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: Vec::new(),
            background: None,
        }
    }

    /// Labels of two map layers that overlap (a class that shows all, a pinned label) are
    /// recorded in the placement's order, as the pixels draw them, so the one on top stays on
    /// top: each run of one layer's labels is marked as that layer, and its runs are one PDF
    /// layer (#1815).
    #[test]
    fn overlapping_labels_of_two_layers_keep_their_order() {
        use crate::vector::Item;
        let labels = [label("Aa", 10.0, None, 0.0), label("Bb", 12.0, None, 0.0), label("Cc", 14.0, None, 0.0)];
        let mut map = Map::new("Map");
        let rivers = map.add_dataset(Dataset::new("Rios", GeometryType::Polyline, Vec::new()));
        let cities = map.add_dataset(Dataset::new("Cidades", GeometryType::Point, Vec::new()));
        let layers = LabelLayers { placed: vec![rivers, cities, rivers], ..Default::default() };
        let record = || {
            let mut pm = Canvas::recording(120, 40).unwrap();
            draw_labels(&mut pm, (&[], &labels, &layers), &map, 1.0);
            pm.into_drawing().unwrap()
        };
        let (_, _, items) = record().finish();
        fn text(items: &[Item]) -> String {
            items
                .iter()
                .map(|i| match i {
                    Item::Glyphs(r) => r.glyphs.iter().map(|g| g.ch).collect(),
                    Item::Group(g) => text(&g.items),
                    _ => String::new(),
                })
                .collect()
        }
        let runs: Vec<(String, String)> =
            items.iter().filter_map(|i| if let Item::Group(g) = i { Some((g.layer.clone()?, text(&g.items))) } else { None }).collect();
        let want = [("Labels: Rios", "Aa"), ("Labels: Cidades", "Bb"), ("Labels: Rios", "Cc")];
        assert_eq!(runs, want.map(|(a, b)| (a.to_string(), b.to_string())));
        // One PDF layer for Rios's two runs, marked around each in turn.
        let pdf = crate::pdf::write(&[crate::pdf::Page::drawing(record(), 40.0, 15.0)], "Labels");
        let objs = crate::pdf::tests::objects(&pdf);
        let id = |name: &str| {
            let ids: Vec<usize> =
                objs.iter().enumerate().filter(|o| o.1.0 == format!("<< /Type /OCG /Name ({name}) >>")).map(|o| o.0 + 1).collect();
            assert_eq!(ids.len(), 1, "{name}");
            ids[0]
        };
        let (rios, cidades) = (id("Labels: Rios"), id("Labels: Cidades"));
        let content = objs.iter().map(|o| String::from_utf8_lossy(&o.1).into_owned()).find(|c| c.contains(" BDC")).unwrap();
        let marks: Vec<&str> = content.lines().filter(|l| l.ends_with(" BDC")).collect();
        assert_eq!(marks, [format!("/OC /OC{rios} BDC"), format!("/OC /OC{cidades} BDC"), format!("/OC /OC{rios} BDC")]);
    }

    /// While a label is dragged, its callout's line is worked out where it is: from its feature,
    /// which stays put, to its text's nearest edge; none when its class has no callouts, or its
    /// text covers its feature. Its extent is what picks it.
    #[test]
    fn a_dragged_label_s_callout_follows_it() {
        use rustgis_tiles::Collide;
        let l = PlacedLabel {
            y: 50.0,
            collide: Collide { callout_reach: 40.0, callout_anchor: Some([-60.0, 30.0]), ..Default::default() },
            ..label("Moved", 150.0, None, 0.0)
        };
        let e = label_extent(&l).unwrap();
        assert!(e[0] < 150.0 && 150.0 < e[2] && e[1] < 50.0 && 50.0 < e[3], "{e:?}");
        let [x0, y0, x1, y1] = callout_to(&l).expect("a line");
        assert_eq!((x0, y0), (-60.0, 30.0), "from the feature");
        // To the text's bottom-left corner: the feature is below and to the left of it.
        assert!(((l.x + x1) - e[0]).abs() < 1e-3 && ((l.y + y1) - e[3]).abs() < 1e-3);
        let none = PlacedLabel { collide: Collide { callout_reach: 0.0, ..l.collide }, ..l.clone() };
        assert!(callout_to(&none).is_none(), "no callouts");
        let over = PlacedLabel { collide: Collide { callout_anchor: Some([0.0, 0.0]), ..l.collide }, ..l.clone() };
        assert!(callout_to(&over).is_none(), "the text over its feature");
    }

    /// A label moved by hand is placed where it was put, over another and first, so the others keep
    /// off it; with callouts its line reaches back to its feature, however far it went.
    #[test]
    fn labels_moved_by_hand_are_placed_where_they_were_put() {
        use rustgis_tiles::Collide;
        // Its feature 80 points left of where it was put.
        let pinned = |callout: f32| PlacedLabel {
            y: 50.0,
            collide: Collide { pinned: true, callout_reach: callout, callout_anchor: Some([-80.0, 0.0]), ..Default::default() },
            ..label("Moved", 150.0, None, 0.0)
        };
        let other = PlacedLabel { y: 50.0, ..label("Other", 150.0, None, 0.0) };
        // The other first by priority, the moved one placed first anyway: it keeps its spot.
        let p = place_labels(
            vec![(other.clone(), 9.0, (u32::MAX, 0, 0, 0)), (pinned(0.0), 1e15, (u32::MAX, 1, 0, 0))],
            Vec::new(),
            300.0,
            120.0,
            false,
        );
        assert_eq!(p.labels.first().map(|l| (l.text.as_str(), l.x, l.y)), Some(("Moved", 150.0, 50.0)));
        assert_eq!(p.labels.len(), 1, "the other keeps off it");
        assert!(p.labels[0].collide.callout.is_none(), "no callouts: no line");
        // With callouts: a line from the feature to its text, past any callout's usual reach.
        let p = place_labels(vec![(pinned(5.0), 1e15, (u32::MAX, 1, 0, 0))], Vec::new(), 300.0, 120.0, false);
        let l = &p.labels[0];
        let [x0, y0, x1, y1] = l.collide.callout.expect("a line back to its feature");
        assert!(((l.x + x0) - 70.0).abs() < 1e-3 && ((l.y + y0) - 50.0).abs() < 1e-3);
        assert!((x1 - x0).hypot(y1 - y0) > 5.0);
        // And over whatever is there when it's placed after: a fixed label under it stays too.
        let fixed = vec![other];
        let p = place_labels(vec![(pinned(0.0), 1e15, (u32::MAX, 1, 0, 0))], fixed, 300.0, 120.0, false);
        assert_eq!(p.labels.len(), 2);
    }

    /// A label crowded off its spot moves, with a callout, to the nearest free spot whose line back
    /// to its feature is no longer than its reach, and keeps that line; with every label shown it
    /// stays, over the other; with neither it's left out.
    #[test]
    fn callouts_move_crowded_labels_and_show_all_overlaps_them() {
        use rustgis_tiles::Collide;
        // Two labels on one spot, each by its feature 10 points below the text's centre.
        let at = |text: &str, collide: Collide| PlacedLabel {
            y: 50.0,
            collide: Collide { callout_anchor: Some([0.0, 10.0]), ..collide },
            ..label(text, 100.0, None, 0.0)
        };
        let place = |second: Collide| {
            let cands = vec![(at("First", Collide::default()), 2.0, (u32::MAX, 0, 0, 0)), (at("Second", second), 1.0, (u32::MAX, 1, 0, 0))];
            place_labels(cands, Vec::new(), 300.0, 120.0, false)
        };
        let overlap = |a: &[f32; 4], b: &[f32; 4]| a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
        // Neither: the second is left out.
        let p = place(Collide::default());
        assert_eq!((p.labels.len(), p.unplaced.len()), (1, 1));
        // A callout: moved clear of the first, a line from its feature to its text's edge.
        let p = place(Collide { callout_reach: 40.0, ..Default::default() });
        assert_eq!(p.labels.len(), 2);
        let (first, second) = (&p.labels[0], &p.labels[1]);
        assert!(first.collide.callout.is_none(), "in its own spot, no line");
        let [x0, y0, x1, y1] = second.collide.callout.expect("a callout's line");
        assert!(((second.x + x0) - 100.0).abs() < 1e-3 && ((second.y + y0) - 60.0).abs() < 1e-3, "it starts at the feature");
        // Its anchor names the feature from where it was moved to, as a drag's preview reads it.
        let [ax, ay] = second.collide.callout_anchor.expect("an anchor");
        assert!(((second.x + ax) - 100.0).abs() < 1e-3 && ((second.y + ay) - 60.0).abs() < 1e-3, "anchor follows the move");
        assert_eq!(callout_to(second), second.collide.callout, "the preview's line is the placed one");
        let len = (x1 - x0).hypot(y1 - y0);
        assert!((1.0..=40.0).contains(&len), "{len} points");
        let (a, b) = (label_boxes(first).0, label_boxes(second).0);
        assert!(!a.iter().any(|x| b.iter().any(|y| overlap(x, y))), "clear of the first");
        // No free spot within so short a reach: left out, as without one.
        let p = place(Collide { callout_reach: 1.0, ..Default::default() });
        assert_eq!(p.labels.len(), 1);
        // Every label shown: the second stays in its spot, over the first, with no line.
        let p = place(Collide { text_allow_overlap: true, ..Default::default() });
        assert_eq!(p.labels.len(), 2);
        assert_eq!((p.labels[1].x, p.labels[1].y), (100.0, 50.0));
        assert!(p.labels[1].collide.callout.is_none());
        // Both: a free spot nearby comes before overlapping.
        let p = place(Collide { callout_reach: 40.0, text_allow_overlap: true, ..Default::default() });
        assert!(p.labels[1].collide.callout.is_some());
    }

    /// A class's clearance keeps other labels off (#2828), not its callout's line or the Move Label
    /// tool: the line still ends at the text's edge, a crowded label's reach still counts to it, and
    /// the label is still picked by its text, whatever the clearance.
    #[test]
    fn a_clearance_keeps_others_off_but_not_the_callout_or_the_pick() {
        use rustgis_tiles::Collide;
        let pinned = |padding: f32| PlacedLabel {
            y: 50.0,
            collide: Collide {
                text_padding: padding,
                pinned: true,
                callout_reach: 40.0,
                callout_anchor: Some([-80.0, 0.0]),
                ..Default::default()
            },
            ..label("Moved", 150.0, None, 0.0)
        };
        let (plain, clear) = (pinned(2.0), pinned(12.0));
        assert_eq!(label_extent(&clear), label_extent(&plain), "picked by its text, not its clearance");
        assert_eq!(callout_to(&clear), callout_to(&plain), "a drag's line ends at the text");
        let line =
            |l: PlacedLabel| place_labels(vec![(l, 1e15, (u32::MAX, 1, 0, 0))], Vec::new(), 300.0, 120.0, false).labels[0].collide.callout;
        assert_eq!(line(clear), line(plain), "a moved label's line ends at the text");
        // Crowded off its spot: moved, its line from its feature to its text's nearest edge.
        let at = |text: &str, collide: Collide| PlacedLabel {
            y: 50.0,
            collide: Collide { callout_anchor: Some([0.0, 10.0]), ..collide },
            ..label(text, 100.0, None, 0.0)
        };
        let cands = vec![
            (at("First", Collide::default()), 2.0, (u32::MAX, 0, 0, 0)),
            (at("Second", Collide { text_padding: 12.0, callout_reach: 40.0, ..Default::default() }), 1.0, (u32::MAX, 1, 0, 0)),
        ];
        let p = place_labels(cands, Vec::new(), 300.0, 120.0, false);
        let second = p.labels.iter().find(|l| l.text == "Second").expect("moved, not left out");
        let [x0, y0, x1, y1] = second.collide.callout.expect("a callout's line");
        let e = label_extent(second).unwrap();
        let (fx, fy) = (second.x + x0, second.y + y0);
        let to = [fx.clamp(e[0], e[2]), fy.clamp(e[1], e[3])];
        assert!(((second.x + x1) - to[0]).abs() < 1e-3 && ((second.y + y1) - to[1]).abs() < 1e-3, "to the text's edge");
        assert!((x1 - x0).hypot(y1 - y0) <= 40.0, "within its reach, counted to the text");
    }

    /// A callout's line is drawn from its feature to the text, in the label's colour.
    #[test]
    fn a_callout_line_is_drawn() {
        use rustgis_tiles::Collide;
        let mut pm = Canvas::new(200, 100).unwrap();
        pm.fill(tiny_skia::Color::WHITE);
        let l = PlacedLabel {
            y: 20.0,
            color: Rgba::rgb(200, 0, 0),
            collide: Collide { callout: Some([-60.0, 60.0, -10.0, 10.0]), ..Default::default() },
            ..label("Callout", 150.0, None, 0.0)
        };
        text::draw(&mut pm, &l, 1.0);
        // Halfway along the line (x + y = 170), well clear of the text: red. (The pixel whose
        // centre is on it: the line passes through (115, 55)'s corner.)
        let mid = pm.pixels().pixel(115, 54).unwrap();
        assert!(mid.red() > 120 && mid.green() < 80 && mid.blue() < 80, "{mid:?}");
        assert!(pm.pixels().pixel(115, 20).is_some_and(|p| p.green() > 200), "nothing above the line");
    }

    /// A bold label draws more ink than a regular one: in a bold face, or, where the fonts have no
    /// heavier face (the built-in one, the browser's: `RUSTGIS_BUILTIN_FONTS`), thickened by hand.
    /// Upright and turned, italic too, and with its halo. (Bold drew exactly as regular there.)
    #[test]
    fn bold_labels_are_heavier_than_regular_ones() {
        let ink = |l: &PlacedLabel| {
            let mut pm = Canvas::new(300, 120).unwrap();
            pm.fill(tiny_skia::Color::WHITE);
            text::draw(&mut pm, l, 1.0);
            pm.pixels().pixels().iter().map(|p| 255 - u32::from(p.green())).sum::<u32>()
        };
        let plain = PlacedLabel { y: 60.0, color: Rgba::rgb(0, 0, 0), halo: None, size: 16.0, ..label("Amsterdam", 150.0, None, 0.0) };
        for (what, l) in [
            ("upright", plain.clone()),
            ("turned", PlacedLabel { angle: Some(0.3), ..plain.clone() }),
            ("italic", PlacedLabel { italic: true, ..plain.clone() }),
            ("with a halo", PlacedLabel { halo: Some(Rgba::rgb(255, 0, 255)), ..plain.clone() }),
        ] {
            let (regular, bold) = (ink(&l), ink(&PlacedLabel { bold: true, ..l.clone() }));
            assert!(f64::from(bold) > f64::from(regular) * 1.08, "{what}: bold {bold}, regular {regular}");
        }
    }

    /// A halo of its own width reaches past the letters, so its label's collision box grows by it:
    /// another label's text never falls under it. The thin halo and none leave the box as it was.
    #[test]
    fn a_wide_halo_keeps_other_labels_out_of_its_reach() {
        let plain = label("Rhein", 50.0, None, 0.0);
        let mut haloed = plain.clone();
        (haloed.halo, haloed.halo_width) = (Some(Rgba::rgb(255, 255, 255)), Some(5.0));
        // As far as the halo is drawn: 5 points, at the 1.33 the text's size is drawn at.
        let reach = 5.0 * 1.33;
        let (a, b) = (label_boxes(&plain).0[0], label_boxes(&haloed).0[0]);
        assert!((a[0] - b[0] - reach).abs() < 1e-4 && (b[2] - a[2] - reach).abs() < 1e-4, "{a:?} {b:?}");
        assert!((a[1] - b[1] - reach).abs() < 1e-4 && (b[3] - a[3] - reach).abs() < 1e-4, "{a:?} {b:?}");
        haloed.halo_width = None;
        assert_eq!(label_boxes(&haloed).0[0], a);
        // A width kept with the halo turned off, or a fully see-through halo: nothing drawn,
        // nothing reserved.
        let off = PlacedLabel { halo: None, halo_width: Some(5.0), ..plain.clone() };
        assert_eq!(label_boxes(&off).0[0], a);
        let clear = PlacedLabel { halo: Some(Rgba::new(255, 255, 255, 0)), halo_width: Some(5.0), ..plain.clone() };
        assert_eq!(label_boxes(&clear).0[0], a);
        // A halo grown at a reference scale reserves all it reaches: labels are placed once for
        // every pixel density, and only drawing holds a halo to MAX_HALO_PX pixels.
        let grown = PlacedLabel { halo_width: Some(300.0), ..haloed.clone() };
        let g = label_boxes(&grown).0[0];
        assert!((a[0] - g[0] - 300.0 * 1.33).abs() < 1e-2, "{g:?}");
        // Turned and curved labels' squares grow by it too.
        haloed.halo_width = Some(5.0);
        let turned = |l: &PlacedLabel| PlacedLabel { angle: Some(0.5), ..l.clone() };
        let (a, b) = (label_boxes(&turned(&plain)).0[0], label_boxes(&turned(&haloed)).0[0]);
        assert!(((b[2] - b[0]) - (a[2] - a[0]) - 2.0 * reach).abs() < 1e-4, "{a:?} {b:?}");
    }

    #[test]
    fn places_icons_with_their_labels() {
        let icon = |x: f32| {
            let mut p = Pixmap::new(4, 4).unwrap();
            p.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
            PlacedIcon { image: std::sync::Arc::new(p), x, y: 20.0, w: 10.0, h: 10.0, angle: None, alpha: 1.0 }
        };
        // Two icons on the same spot collide even with no text; one far away doesn't.
        let cands = vec![
            (label("", 50.0, Some(icon(50.0)), 0.0), 2.0, (u32::MAX, 0, 0, 0)),
            (label("", 52.0, Some(icon(52.0)), 0.0), 1.0, (u32::MAX, 1, 0, 0)),
            (label("", 150.0, Some(icon(150.0)), 0.0), 0.0, (u32::MAX, 2, 0, 0)),
        ];
        let placed = place_labels(cands, Vec::new(), 200.0, 40.0, false);
        assert_eq!(placed.labels.iter().map(|l| l.x).collect::<Vec<_>>(), vec![50.0, 150.0]);
        // Left-aligned text starts at x.
        let l = label("Station", 100.0, None, -0.5);
        assert!((l.center_x() - (100.0 + text::measure("Station", 10.0, false) / 2.0)).abs() < 1e-3);
        // An icon is drawn into the map at its size.
        let mut pm = Pixmap::new(200, 40).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| draw_icon(c, &icon(50.0), 1.0));
        let px = pm.pixel(50, 20).unwrap();
        assert_eq!((px.blue(), px.alpha()), (255, 255));
        assert_eq!(pm.pixel(60, 20).unwrap().alpha(), 0);
    }

    /// An icon's `alpha` fades it (a tile layer's opacity, #1358); out-of-range or non-finite values
    /// never panic or draw outside 0 to 1.
    #[test]
    fn an_icon_is_drawn_at_its_alpha() {
        let alpha = |a: f32| {
            let mut pm = Pixmap::new(20, 20).unwrap();
            let icon = PlacedIcon { alpha: a, ..icon_at(10.0, 10.0, 10.0, 10.0, None) };
            crate::canvas::with_canvas(&mut pm, |c| draw_icon(c, &icon, 1.0));
            pm.pixel(10, 10).unwrap().alpha()
        };
        assert_eq!(alpha(1.0), 255);
        assert!((i32::from(alpha(0.5)) - 128).abs() <= 2, "{}", alpha(0.5));
        assert_eq!(alpha(0.0), 0);
        assert_eq!(alpha(7.0), 255);
        assert_eq!(alpha(-1.0), 0);
        assert_eq!(alpha(f32::NAN), 255);
    }

    fn icon_at(x: f32, y: f32, w: f32, h: f32, angle: Option<f32>) -> PlacedIcon {
        let mut p = Pixmap::new(4, 4).unwrap();
        p.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        PlacedIcon { image: std::sync::Arc::new(p), x, y, w, h, angle, alpha: 1.0 }
    }

    fn texts(p: &Placement) -> Vec<&str> {
        p.labels.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn labels_keep_their_padding_above_and_below() {
        // Two labels a point apart vertically: their padding (2 on every side) keeps them apart.
        let a = PlacedLabel { y: 20.0, ..label("Upper", 100.0, None, 0.0) };
        let gap = text::block_height("Upper", 10.0) + 1.0;
        let b = PlacedLabel { y: 20.0 + gap, ..label("Lower", 100.0, None, 0.0) };
        let placed = place_labels(
            vec![(a.clone(), 2.0, (u32::MAX, 0, 0, 0)), (b.clone(), 1.0, (u32::MAX, 1, 0, 0))],
            Vec::new(),
            200.0,
            80.0,
            false,
        );
        assert_eq!(texts(&placed), ["Upper"]);
        // Without padding they fit.
        let none = rustgis_tiles::Collide { text_padding: 0.0, ..Default::default() };
        let (a, b) = (PlacedLabel { collide: none, ..a }, PlacedLabel { collide: none, ..b });
        let placed = place_labels(vec![(a, 2.0, (u32::MAX, 0, 0, 0)), (b, 1.0, (u32::MAX, 1, 0, 0))], Vec::new(), 200.0, 80.0, false);
        assert_eq!(texts(&placed), ["Upper", "Lower"]);
    }

    #[test]
    fn optional_text_and_icons_drop_alone() {
        use rustgis_tiles::Collide;
        // A word in the way of a station's name, not of its icon (to the left of it).
        let blocker = || (label("Blocker", 100.0, None, 0.0), 9.0, (u32::MAX, 0, 0, 0));
        let station =
            |collide: Collide| PlacedLabel { collide, ..label("Station", 100.0, Some(icon_at(40.0, 20.0, 10.0, 10.0, None)), 0.0) };
        let run =
            |collide: Collide| place_labels(vec![blocker(), (station(collide), 1.0, (u32::MAX, 1, 0, 0))], Vec::new(), 200.0, 40.0, false);
        // Neither optional: the station isn't shown at all.
        let p = run(Collide::default());
        assert_eq!(p.labels.len(), 1);
        // Its text optional: the icon shows on its own.
        let p = run(Collide { text_optional: true, ..Default::default() });
        assert_eq!(p.labels.len(), 2);
        assert!(p.labels[1].text.is_empty() && p.labels[1].icon.is_some());
        // Its icon optional, and the icon in the way instead: the text shows on its own.
        let icon_blocked = vec![
            (label("", 40.0, Some(icon_at(40.0, 20.0, 10.0, 10.0, None)), 0.0), 9.0, (u32::MAX, 0, 0, 0)),
            (station(Collide { icon_optional: true, ..Default::default() }), 1.0, (u32::MAX, 1, 0, 0)),
        ];
        let p = place_labels(icon_blocked, Vec::new(), 200.0, 40.0, false);
        assert_eq!(p.labels.len(), 2);
        assert!(p.labels[1].text == "Station" && p.labels[1].icon.is_none());
        // Allowed to overlap, the text shows over the blocker; ignoring placement, a later label
        // goes over it.
        let p = run(Collide { text_allow_overlap: true, ..Default::default() });
        assert_eq!(p.labels.len(), 2);
        assert!(p.labels[1].text == "Station" && p.labels[1].icon.is_some());
        let ghost =
            PlacedLabel { collide: Collide { text_ignore_placement: true, ..Default::default() }, ..label("Ghost", 100.0, None, 0.0) };
        let p = place_labels(
            vec![(ghost, 9.0, (u32::MAX, 0, 0, 0)), (label("Real", 100.0, None, 0.0), 1.0, (u32::MAX, 1, 0, 0))],
            Vec::new(),
            200.0,
            40.0,
            false,
        );
        assert_eq!(texts(&p), ["Ghost", "Real"]);
    }

    #[test]
    fn labels_reaching_past_the_edge_are_placed() {
        let half_out = label("Edge of the map", 0.0, None, 0.0);
        let gone = label("Gone", -500.0, None, 0.0);
        let p = place_labels(vec![(half_out, 1.0, (u32::MAX, 0, 0, 0)), (gone, 0.0, (u32::MAX, 1, 0, 0))], Vec::new(), 200.0, 40.0, false);
        assert_eq!(texts(&p), ["Edge of the map"]);
        assert!(p.unplaced.is_empty(), "a label wholly off the view isn't unplaced either");
    }

    #[test]
    fn turned_labels_collide_along_their_text() {
        // A long label at 45° and a short one in the corner of its bounding box, clear of the text.
        let long = "A long street name along the line";
        let w = text::measure(long, 10.0, false);
        let turned = PlacedLabel { x: 100.0, y: 100.0, angle: Some(std::f32::consts::FRAC_PI_4), ..label(long, 100.0, None, 0.0) };
        let corner = PlacedLabel { x: 100.0 + w * 0.3, y: 100.0 - w * 0.3, ..label("Hi", 0.0, None, 0.0) };
        let across = PlacedLabel { x: 100.0 + w * 0.3, y: 100.0 + w * 0.3, ..label("Hi", 0.0, None, 0.0) };
        let p = place_labels(
            vec![(turned, 3.0, (u32::MAX, 0, 0, 0)), (corner, 2.0, (u32::MAX, 1, 0, 0)), (across, 1.0, (u32::MAX, 2, 0, 0))],
            Vec::new(),
            400.0,
            400.0,
            false,
        );
        assert_eq!(p.labels.len(), 2, "the corner one fits, the one on the text doesn't");
        assert!(p.labels[1].y < 100.0);
    }

    /// A label whose own place is taken tries its alternatives in turn and takes the first free
    /// one (#1011); where none is, it is unplaced once, at its own place.
    #[test]
    fn labels_try_their_alternatives() {
        let blocker = || Candidate::from((label("Blocker", 100.0, None, 0.0), 9.0, (u32::MAX, 0, 0, 0)));
        let taken = |alternatives: Vec<(f32, f32)>| Candidate {
            label: label("Taken", 100.0, None, 0.0),
            weight: 5,
            priority: 1.0,
            key: (1, 0, 0, 0),
            alternatives: alternatives.into_iter().map(LabelPlace::from).collect(),
            curves: None,
            line: None,
            row: 0,
            remove_duplicates: None,
            marks_point: false,
        };
        let at = |p: &Placement| p.labels.iter().map(|l| (l.text.clone(), l.x, l.y)).collect::<Vec<_>>();
        // None: left out, as before.
        let p = place_labels(vec![blocker(), taken(Vec::new())], Vec::new(), 400.0, 200.0, false);
        assert_eq!(at(&p), [("Blocker".to_string(), 100.0, 20.0)]);
        assert_eq!(p.unplaced.len(), 1);
        // The first free one, past one that is taken too.
        let p = place_labels(vec![blocker(), taken(vec![(104.0, 20.0), (300.0, 20.0), (300.0, 100.0)])], Vec::new(), 400.0, 200.0, false);
        assert_eq!(at(&p)[1], ("Taken".to_string(), 300.0, 20.0));
        let place = |place| rustgis_map::LockedPlace { place, callout: None };
        assert_eq!(p.keys, [((u32::MAX, 0, 0, 0), place(0)), ((1, 0, 0, 0), place(2))], "the place it took, for a lock");
        assert!(p.unplaced.is_empty());
        // All taken: unplaced once, where it would have gone.
        let p = place_labels(vec![blocker(), taken(vec![(104.0, 20.0), (96.0, 22.0)])], Vec::new(), 400.0, 200.0, false);
        assert_eq!(p.labels.len(), 1);
        assert_eq!(p.unplaced.iter().map(|l| (l.x, l.y)).collect::<Vec<_>>(), [(100.0, 20.0)]);
        // Locked, its own place is kept whatever is under it.
        let p = place_labels(vec![blocker(), taken(vec![(300.0, 20.0)])], Vec::new(), 400.0, 200.0, true);
        assert_eq!(at(&p)[1], ("Taken".to_string(), 100.0, 20.0));
    }

    #[test]
    fn alternatives_keep_their_angle_and_curved_glyphs() {
        let base = label("ab", 100.0, None, 0.0);
        let first = LabelPlace::of(&base);
        let other = LabelPlace {
            x: 300.0,
            y: 80.0,
            angle: Some(0.4),
            glyphs: vec![
                LabelGlyph { text: "a".into(), dx: -5.0, dy: 1.0, angle: 0.2 },
                LabelGlyph { text: "b".into(), dx: 5.0, dy: -1.0, angle: 0.4 },
            ],
        };
        let candidate = Candidate {
            label: base.clone(),
            weight: 5,
            priority: 1.0,
            key: (1, 0, 0, 0),
            curves: None,
            line: None,
            row: 0,
            remove_duplicates: None,
            marks_point: false,
            alternatives: vec![other.clone()],
        };
        let blocker = label("Blocker", 100.0, None, 0.0);
        let p = place_labels(vec![candidate.clone()], vec![blocker], 400.0, 200.0, false);
        assert_eq!(LabelPlace::of(&p.labels[1]), other);
        assert_eq!(p.keys, [((1, 0, 0, 0), rustgis_map::LockedPlace { place: 1, callout: None })]);
        // If every place collides, View Unplaced retains the original geometry, once.
        let p = place_labels(
            vec![candidate],
            vec![base, PlacedLabel { x: other.x, y: other.y, ..label("Blocker", 0.0, None, 0.0) }],
            400.0,
            200.0,
            false,
        );
        assert_eq!(p.unplaced.len(), 1);
        assert_eq!(LabelPlace::of(&p.unplaced[0]), first);
    }

    #[test]
    fn tilted_alternatives_transform_their_own_glyph_geometry() {
        let base = label("ab", 100.0, None, 0.0);
        let alternative = LabelPlace {
            x: 100.0,
            y: 80.0,
            angle: Some(0.4),
            glyphs: vec![
                LabelGlyph { text: "a".into(), dx: -5.0, dy: 1.0, angle: 0.2 },
                LabelGlyph { text: "b".into(), dx: 5.0, dy: -1.0, angle: 0.4 },
            ],
        };
        let c = Candidate {
            label: base,
            weight: 5,
            priority: 1.0,
            key: (1, 0, 0, 0),
            curves: None,
            line: None,
            row: 0,
            remove_duplicates: None,
            marks_point: false,
            alternatives: vec![alternative.clone()],
        };
        let projected = tilt_candidate(c, &|x, y| (y > 50.0).then_some((2.0 * x + 10.0, 2.0 * y))).unwrap();
        assert!(projected.alternatives.is_empty());
        assert_eq!((projected.label.x, projected.label.y), (210.0, 160.0));
        assert!((projected.label.angle.unwrap() - 0.4).abs() < 1e-5);
        for (got, original) in projected.label.glyphs.iter().zip(&alternative.glyphs) {
            assert_eq!((got.dx, got.dy), (original.dx * 2.0, original.dy * 2.0));
            assert!((got.angle - original.angle).abs() < 1e-5);
        }
    }

    /// In a tilted view a label whose own place is out of sight (in the sky, say) goes to the
    /// first of its alternatives in sight, and keeps the others in sight to try.
    #[test]
    fn tilted_labels_fall_back_on_an_alternative_in_sight() {
        // In sight below y = 100 only, and moved 1000 right there.
        let at = |x: f32, y: f32| (y > 100.0).then_some((x + 1000.0, y));
        let offer = |(x, y): (f32, f32), alternatives: Vec<(f32, f32)>| Candidate {
            label: PlacedLabel { x, y, ..label("Paris", 0.0, None, 0.0) },
            weight: 5,
            priority: 1.0,
            key: (1, 0, 0, 0),
            alternatives: alternatives.into_iter().map(LabelPlace::from).collect(),
            curves: None,
            line: None,
            row: 0,
            remove_duplicates: None,
            marks_point: false,
        };
        let c = tilt_candidate(offer((10.0, 50.0), vec![(10.0, 60.0), (10.0, 150.0), (20.0, 160.0)]), &at).unwrap();
        assert_eq!((c.label.x, c.label.y), (1010.0, 150.0));
        assert_eq!(c.alternatives, [LabelPlace::from((1020.0, 160.0))]);
        // Its own place in sight stays its own.
        let c = tilt_candidate(offer((10.0, 120.0), vec![(10.0, 50.0), (10.0, 150.0)]), &at).unwrap();
        assert_eq!((c.label.x, c.label.y), (1010.0, 120.0));
        assert_eq!(c.alternatives, [LabelPlace::from((1010.0, 150.0))]);
        // None in sight: left out.
        assert!(tilt_candidate(offer((10.0, 50.0), vec![(10.0, 60.0)]), &at).is_none());
    }

    /// In a tilted view, a candidate the bands repeat (the same layer, row and class) is placed
    /// once, but two classes' labels of one feature are two labels (#732).
    #[test]
    fn tilted_views_keep_each_class_label() {
        let map = Map::new("Map");
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 5000.0, bearing: 0.0, pitch: 30.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let (a, b) = (label("Capitals", 100.0, None, 0.0), label("Default", 300.0, None, 0.0));
        let texts = |c: Vec<(PlacedLabel, f64, rustgis_map::LabelKey)>| -> Vec<String> {
            place_tilted_labels(&map, &view, c.into_iter().map(Candidate::from).collect::<Vec<_>>(), None)
                .labels
                .into_iter()
                .map(|l| l.text)
                .collect()
        };
        assert_eq!(texts(vec![(a.clone(), 2.0, (1, 0, 0, 0)), (b.clone(), 1.0, (1, 0, 1, 0))]), ["Capitals", "Default"]);
        assert_eq!(texts(vec![(a, 2.0, (1, 0, 0, 0)), (b, 1.0, (1, 0, 0, 0))]), ["Capitals"], "a band's repeat");
        // A line's repeats along it: each band numbers those on its stretch, so two bands' repeat 1
        // at different places are both kept, and the same repeat offered twice in one place once.
        let (near, far) = (label("Töss", 100.0, None, 0.0), label("Töss", 300.0, None, 0.0));
        assert_eq!(texts(vec![(near.clone(), 2.0, (1, 0, 0, 1)), (far, 1.0, (1, 0, 0, 1))]).len(), 2, "repeats of two bands");
        assert_eq!(texts(vec![(near.clone(), 2.0, (1, 0, 0, 1)), (near, 1.0, (1, 0, 0, 1))]).len(), 1, "one repeat twice");
    }

    #[test]
    fn places_many_labels_quickly() {
        // A grid of 20,000 candidates, a third of them fitting: placed without testing each
        // against every other, also when each has seven places round it to try (#1011).
        let round = [(-6.0, -6.0), (6.0, -6.0), (-6.0, 6.0), (6.0, 6.0), (-8.0, 0.0), (8.0, 0.0), (0.0, 8.0)];
        let cands = |others: bool| -> Vec<Candidate> {
            (0..20_000)
                .map(|i| {
                    let (x, y) = ((i % 200) as f32 * 10.0, (i / 200) as f32 * 10.0);
                    let l = PlacedLabel { x, y, ..label("ab", x, None, 0.0) };
                    let alternatives = if others { round.map(|(dx, dy)| LabelPlace::from((x + dx, y + dy))).to_vec() } else { Vec::new() };
                    Candidate {
                        label: l,
                        weight: 5,
                        priority: -f64::from(i),
                        key: (u32::MAX, i as u64, 0, 0),
                        alternatives,
                        curves: None,
                        line: None,
                        row: usize::MAX,
                        remove_duplicates: None,
                        marks_point: false,
                    }
                })
                .collect()
        };
        for others in [false, true] {
            let start = web_time::Instant::now();
            let p = place_labels(cands(others), Vec::new(), 2000.0, 1000.0, false);
            assert!(!p.labels.is_empty() && p.labels.len() < 20_000);
            assert!(start.elapsed() < web_time::Duration::from_secs(5), "with places round them: {others}");
        }
    }

    #[test]
    fn tile_labels_are_sized_and_wrapped_as_maplibre() {
        let l = rustgis_tiles::Label {
            text: "West 42nd Street & Avenue of the Americas\nOuest".into(),
            x: 100.0,
            y: 100.0,
            size: 12.0,
            color: [0, 0, 0, 255],
            halo: None,
            bold: false,
            italic: true,
            letter_spacing: 0.1,
            max_width: 9.0,
            justify: 0.0,
            priority: 7.5,
            anchor: [0.0, 0.0],
            offset: [0.0, 0.0],
            angle: None,
            icon: None,
            collide: Default::default(),
        };
        let (p, pri) = tiles::tile_label(l.clone()).unwrap();
        // text-size 12 is a 12-pixel font.
        assert!((p.size * 1.33 - 12.0).abs() < 1e-3);
        assert_eq!(pri, 7.5);
        assert!(p.italic && (p.spacing - 0.1 * p.size).abs() < 1e-4 && p.line_align == TextAlign::Center);
        // Wrapped to about 9 ems (108 pixels), the line break of its own kept.
        let lines: Vec<&str> = text::lines(&p.text).collect();
        assert!(lines.len() >= 3, "{lines:?}");
        assert_eq!(lines.last(), Some(&"Ouest"));
        for line in &lines {
            assert!(text::measure(line, p.size, false) < 108.0 * 1.4, "{line} is too long");
        }
        // Along a line, never wrapped; turned with it.
        let along =
            rustgis_tiles::Label { max_width: 0.0, angle: Some(0.5), text: "West 42nd Street & Avenue of the Americas".into(), ..l };
        let (p, _) = tiles::tile_label(along).unwrap();
        assert_eq!((text::line_count(&p.text), p.angle), (1, Some(0.5)));
    }

    #[test]
    fn wraps_balanced_at_spaces_and_dashes() {
        let width = |s: &str| text::measure(s, 9.0, false);
        let w = width("Times Square–42nd Street");
        let lines = text::wrap("Times Square–42nd Street", 9.0, false, 0.0, w * 0.6);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.join(" ").replace("– ", "–") == "Times Square–42nd Street", "{lines:?}");
        // Balanced: neither line much longer than the other.
        let (a, b) = (width(&lines[0]), width(&lines[1]));
        assert!(a.max(b) / a.min(b) < 2.0, "{lines:?}");
        // A space after an "&" is kept.
        let lines = text::wrap("West 42nd Street & 8th Avenue", 9.0, false, 0.0, width("West 42nd Street"));
        assert!(lines.iter().all(|l| !l.contains("&8")), "{lines:?}");
        // What fits, or has nowhere to break, is left alone; junk is safe.
        assert_eq!(text::wrap("Short", 9.0, false, 0.0, 1000.0), ["Short"]);
        assert_eq!(text::wrap("Unbreakable", 9.0, false, 0.0, 1.0), ["Unbreakable"]);
        assert!(!text::wrap("a b c", f32::NAN, false, f32::INFINITY, -1.0).is_empty());
    }

    #[test]
    fn turned_text_and_icons_are_drawn_turned() {
        // Ink from a long label at 90° runs down the pixmap, not across it.
        let ink = |pm: &Pixmap| {
            let (mut x0, mut x1, mut y0, mut y1) = (u32::MAX, 0, u32::MAX, 0);
            for y in 0..pm.height() {
                for x in 0..pm.width() {
                    if pm.pixel(x, y).is_some_and(|p| p.alpha() > 0) {
                        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
                    }
                }
            }
            (x1.saturating_sub(x0), y1.saturating_sub(y0))
        };
        let l = PlacedLabel { x: 100.0, y: 100.0, size: 12.0, ..label("Broadway Broadway", 100.0, None, 0.0) };
        let mut flat = Pixmap::new(200, 200).unwrap();
        crate::canvas::with_canvas(&mut flat, |c| text::draw(c, &l, 1.0));
        let mut turned = Pixmap::new(200, 200).unwrap();
        crate::canvas::with_canvas(&mut turned, |c| text::draw(c, &PlacedLabel { angle: Some(std::f32::consts::FRAC_PI_2), ..l }, 1.0));
        let ((fw, fh), (tw, th)) = (ink(&flat), ink(&turned));
        if fw > 0 {
            assert!(fw > fh && th > tw, "flat {fw}×{fh}, turned {tw}×{th}");
            assert!(th.abs_diff(fw) <= 3, "the same length either way");
        }
        // An arrow 20 long and 4 wide, turned to point down.
        let mut pm = Pixmap::new(40, 40).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| draw_icon(c, &icon_at(20.0, 20.0, 20.0, 4.0, Some(std::f32::consts::FRAC_PI_2)), 1.0));
        assert!(pm.pixel(20, 28).unwrap().alpha() > 0 && pm.pixel(28, 20).unwrap().alpha() == 0);
    }

    #[test]
    fn labels_turn_with_a_turned_view() {
        // A view turned by 30°: a label along a line turns with it, kept upright; one upright on
        // the screen stays so.
        let a = 30f32.to_radians();
        let at = |x: f32, y: f32| Some((x * a.cos() - y * a.sin(), x * a.sin() + y * a.cos()));
        let mut along =
            PlacedLabel { angle: Some(0.0), icon: Some(icon_at(0.0, 0.0, 4.0, 4.0, Some(3.0))), ..label("Road", 50.0, None, 0.0) };
        turn_with(&mut along, &at);
        assert!(along.angle.is_some_and(|b| (b - a).abs() < 1e-3));
        assert!(
            along
                .icon
                .as_ref()
                .and_then(|i| i.angle)
                .is_some_and(
                    |b| (b - 3.0 - a).rem_euclid(std::f32::consts::TAU).min((3.0 + a - b).rem_euclid(std::f32::consts::TAU)) < 1e-3
                )
        );
        let mut flipped = PlacedLabel { angle: Some(80f32.to_radians()), ..label("Road", 50.0, None, 0.0) };
        turn_with(&mut flipped, &at);
        assert!(flipped.angle.is_some_and(|b| (b - (110f32 - 180.0).to_radians()).abs() < 1e-3), "{:?}", flipped.angle);
        let mut upright = label("Town", 50.0, None, 0.0);
        turn_with(&mut upright, &at);
        assert_eq!(upright.angle, None);
    }

    use super::*;
    use rustgis_data::{Field, FieldType, Value};

    #[test]
    fn worldview_detection_and_codes() {
        use sample_data::Worldview;
        let (china, default) = (Worldview::CHINA, Worldview::DEFAULT);
        let detect = |tz: Option<&str>, locales: &[&str]| Worldview::detect(tz, locales.iter().copied());
        assert_eq!(detect(Some("Asia/Shanghai"), &["en-US"]), china);
        assert_eq!(detect(Some("Asia/Urumqi"), &[]), china);
        assert_eq!(detect(Some("Europe/Berlin"), &["zh-CN", "en"]), china);
        assert_eq!(detect(None, &["zh_CN.UTF-8"]), china);
        assert_eq!(detect(None, &["zh-Hans-CN"]), china);
        assert_eq!(detect(Some("Asia/Taipei"), &["zh-TW"]), default);
        assert_eq!(detect(Some("Asia/Hong_Kong"), &["zh-HK"]), default);
        assert_eq!(detect(Some("America/New_York"), &["en-US", "zh-CN"]), default);
        assert_eq!(detect(None, &[]), default);
        // Settings saved by earlier versions said `china`.
        assert_eq!(Worldview::from_code(" China "), Some(china));
        assert_eq!(Worldview::from_code("cn"), Some(china));
        assert_eq!(Worldview::from_code("chn"), Some(china));
        assert_eq!(Worldview::from_code("default"), Some(default));
        assert_eq!(Worldview::from_code("IND").map(Worldview::name), Some("India"));
        assert_eq!(Worldview::from_code("united states").map(Worldview::code), Some("usa"));
        assert_eq!(Worldview::from_code("bgd").map(Worldview::code), Some("bdg"));
        for bad in ["auto", "", "xyz", "../chn"] {
            assert_eq!(Worldview::from_code(bad), None, "{bad}");
        }
        // Natural Earth's 31 points of view, each downloaded; only the default is built in.
        let all: Vec<_> = Worldview::all().collect();
        assert_eq!(all.len(), 32);
        assert_eq!(china.code(), "chn");
        assert_eq!(
            sample_data::View::new(china, sample_data::Detail::Simplified).url().as_deref(),
            Some("https://data.source.coop/opengeos/data/rustgis/worldviews/countries_chn.geojson")
        );
        let codes: std::collections::HashSet<_> = all.iter().map(|w| w.code()).collect();
        assert_eq!(codes.len(), all.len());
        assert!(all.iter().all(|w| Worldview::from_code(w.code()) == Some(*w)));
        assert!(all.iter().skip(1).all(|w| !w.built_in() && w.code().len() == 3));
    }

    #[test]
    fn a_worldview_needs_its_countries_before_it_is_shown() {
        use sample_data::{Detail, View, Worldview, install, set_view, text};
        // Sweden's view, which no other test uses.
        let w = Worldview::from_code("swe").unwrap();
        let (original, simplified) = (View::new(w, Detail::Original), View::new(w, Detail::Simplified));
        assert_eq!(text(original), None);
        assert!(!set_view(original));
        assert_eq!(sample_data::view(), View::DEFAULT);
        // What isn't a countries file is refused.
        for bad in ["", "not json", r#"{"type":"FeatureCollection","features":[]}"#, sample_data::CITIES] {
            assert!(install(original, bad.to_string()).is_err());
        }
        let few = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"A"},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
        assert!(install(original, few.to_string()).unwrap_err().contains("fewer than 100"));
        // Nor one the reader skips features of (a country left out), however many it keeps.
        let mut broken: serde_json::Value = serde_json::from_str(sample_data::COUNTRIES).unwrap();
        broken["features"][0]["geometry"] = serde_json::json!({"type": "Polygon", "coordinates": "not coordinates"});
        assert!(install(original, broken.to_string()).unwrap_err().contains("can't be read"));
        assert_eq!(text(original), None);
        // Nor is anything over the size allowed at its detail, whatever it holds (the web app's
        // fetch has no cap).
        let huge = format!("{}{}", sample_data::COUNTRIES, " ".repeat(Detail::Simplified.max_bytes()));
        assert!(install(simplified, huge).unwrap_err().contains("more than"));
        // The built-in countries' shape is accepted; the view then shows (the same borders). Each
        // detail is its own download.
        install(original, sample_data::COUNTRIES.to_string()).unwrap();
        assert!(text(original).is_some());
        assert_eq!(text(simplified), None);
        assert!(!set_view(simplified));
        assert!(set_view(original));
        assert_eq!(sample_data::view(), original);
        assert_eq!(sample_data::worldview(), w);
        assert!(set_view(View::DEFAULT));
        // The view shown at start is the built-in one, even once the default worldview's
        // original detail is at hand.
        let default_original = View::new(Worldview::DEFAULT, Detail::Original);
        install(default_original, sample_data::COUNTRIES.to_string()).unwrap();
        assert_eq!(sample_data::view(), View::DEFAULT);
    }

    /// A detailed world outline is drawn from Douglas–Peucker levels, part by part (#1750); the
    /// built-in one, small enough to draw whole, isn't.
    #[test]
    fn a_detailed_world_outline_has_levels_of_detail() {
        use sample_data::{Detail, View, Worldview, install};
        assert!(outline_level(View::DEFAULT, 0).is_none());
        // The built-in countries with 24 vertices along each edge: the same borders, over the
        // vertex count that calls for levels. Vietnam's view, which no other test uses.
        let mut dense: serde_json::Value = serde_json::from_str(sample_data::COUNTRIES).unwrap();
        let densify = |ring: &mut serde_json::Value| {
            let pts: Vec<(f64, f64)> = ring.as_array().unwrap().iter().map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap())).collect();
            let mut out = Vec::new();
            for w in pts.windows(2) {
                for k in 0..24 {
                    let t = k as f64 / 24.0;
                    out.push(serde_json::json!([w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t]));
                }
            }
            out.push(serde_json::json!([pts.last().unwrap().0, pts.last().unwrap().1]));
            *ring = serde_json::Value::Array(out);
        };
        for f in dense["features"].as_array_mut().unwrap() {
            let g = &mut f["geometry"];
            let polys = if g["type"] == "Polygon" {
                vec![&mut g["coordinates"]]
            } else {
                g["coordinates"].as_array_mut().unwrap().iter_mut().collect()
            };
            for rings in polys {
                rings.as_array_mut().unwrap().iter_mut().for_each(densify);
            }
        }
        let v = View::new(Worldview::from_code("vnm").unwrap(), Detail::Original);
        install(v, dense.to_string()).unwrap();
        let full: usize = world_of(v).iter().map(rustgis_map::lod::vertices).sum();
        assert!(full > OUTLINE_LEVELS_ABOVE, "{full}");
        let built_in: usize = world_of(View::DEFAULT).iter().map(rustgis_map::lod::vertices).sum();
        let count = |l: &[OutlineCountry]| l.iter().flat_map(|c| c.simplified.iter().flatten().flatten()).map(Vec::len).sum::<usize>();
        // Full detail keeps the outline's own geometry, with an extent for each part.
        let level0 = outline_level(v, 0).unwrap();
        assert!(level0.iter().all(|c| c.simplified.is_none() && !c.parts.is_empty() && !c.extent.is_empty()));
        assert_eq!(
            level0.iter().map(|c| c.parts.len()).sum::<usize>(),
            world_of(v)
                .iter()
                .map(|g| match g {
                    Geometry::Polygon(p) => p.len(),
                    _ => 0,
                })
                .sum::<usize>()
        );
        // The straight runs (in degrees; a little curved in Mercator) go at the finest level, and
        // each level keeps at most the one finer.
        let mut last = full;
        for level in 1..=OUTLINE_LEVELS {
            let n = count(outline_level(v, level).unwrap());
            assert!(n <= built_in * 11 / 10 && n <= last, "level {level}: {n} vertices of {full}");
            last = n;
        }
        assert!(last * 30 < full && last < built_in, "{last} of {full}");
        // Each part's extent is still its own: a simplified ring keeps its extreme vertices.
        for level in 1..=OUTLINE_LEVELS {
            for (c, f) in outline_level(v, level).unwrap().iter().zip(level0) {
                assert_eq!(c.index, f.index);
                assert_eq!(c.parts, f.parts, "level {level}");
            }
        }
        // The level for a zoom: within a device pixel, full detail zoomed in, the coarsest out.
        assert_eq!(outline_level_for(100.0), 0);
        assert_eq!(outline_level_for(f64::NAN), 0);
        assert_eq!(outline_level_for(512.0), 1);
        assert_eq!(outline_level_for(1000.0), 1);
        assert_eq!(outline_level_for(1024.0), 2);
        assert_eq!(outline_level_for(1e9), OUTLINE_LEVELS);
    }

    #[test]
    fn views_and_their_files() {
        use sample_data::{Detail, View, Worldview};
        let ind = Worldview::from_code("ind").unwrap();
        assert_eq!(Detail::default(), Detail::Simplified);
        assert_eq!(
            View::new(ind, Detail::Original).url().as_deref(),
            Some("https://data.source.coop/opengeos/data/rustgis/worldviews/original/countries_ind.geojson.gz")
        );
        assert_eq!(View::new(ind, Detail::Original).file(), "original/countries_ind.geojson");
        assert_eq!(
            View::new(ind, Detail::Simplified).url().as_deref(),
            Some("https://data.source.coop/opengeos/data/rustgis/worldviews/countries_ind.geojson")
        );
        // The built-in countries are the default worldview simplified; its original detail is a
        // download like any other.
        assert!(View::new(Worldview::DEFAULT, Detail::Simplified).built_in());
        assert_eq!(View::DEFAULT.url(), None);
        assert_eq!(
            View::new(Worldview::DEFAULT, Detail::Original).url().as_deref(),
            Some("https://data.source.coop/opengeos/data/rustgis/worldviews/original/countries_default.geojson.gz")
        );
        let slots: std::collections::HashSet<_> =
            Worldview::all().flat_map(|w| [View::new(w, Detail::Original), View::new(w, Detail::Simplified)]).map(View::index).collect();
        assert_eq!(slots.len(), 2 * 32);
        assert!(slots.iter().all(|&i| i < sample_data::VIEW_COUNT));
        for (code, d) in [("original", Detail::Original), (" Simplified ", Detail::Simplified)] {
            assert_eq!(Detail::from_code(code), Some(d));
        }
        assert_eq!(Detail::from_code("detailed"), None);
    }

    #[test]
    fn the_globe_drape_is_the_flat_map_of_its_box() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        m.add_dataset(d);
        m.projection = rustgis_map::Projection::Globe;
        let paris = lonlat_to_merc(Coord::new(2.35, 48.85));
        let camera = Camera { center: paris, res: 2_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let boxes = Globe::new(&camera, 400.0, 300.0).drape_extents(400.0, 300.0, 0.25);
        let patches = render_globe_drape(&mut m, &view, &boxes, 4096);
        assert_eq!(patches.len(), 1);
        // The map is left as it was.
        assert!(m.projection.is_globe() && m.label_lock.is_none() && !m.label_display.paused);
        let p = &patches[0];
        assert!(p.merc.contains(paris) && p.merc.contains(lonlat_to_merc(boxes[0].center())));
        // Paris's marker is where the box puts it, as the flat map draws it.
        let px = |pm: &Pixmap, x: f64, y: f64| pm.pixel(x as u32, y as u32).map(|c| (c.red(), c.green(), c.blue()));
        let res = p.merc.width() / f64::from(p.pixmap.width());
        let at = px(&p.pixmap, (paris.x - p.merc.min_x) / res, (p.merc.max_y - paris.y) / res);
        m.projection = rustgis_map::Projection::WebMercator;
        let flat = render(&mut m, &View { camera: Camera { center: paris, res, bearing: 0.0, pitch: 0.0 }, ..view }).unwrap();
        assert_eq!(at, px(&flat.pixmap, 200.0, 150.0));
        // Too big a box is drawn coarser, within the limit; junk draws nothing.
        let big = render_globe_drape(&mut m, &view, &[Extent::new(-180.0, -80.0, 180.0, 80.0)], 512);
        assert!(big.iter().all(|p| p.pixmap.width() <= 512 && p.pixmap.height() <= 512));
        // A box at the Web Mercator limit stays exactly there however coarse the picture, so its
        // mesh still reaches the pole.
        let lim = rustgis_geom::MAX_LAT;
        // (30 km points leave a remainder: the picture is 1335 points tall, 0.8 of a point short.)
        let coarse = View { camera: Camera { center: paris, res: 30_000.0, bearing: 0.0, pitch: 0.0 }, ..view };
        let world = render_globe_drape(&mut m, &coarse, &[Extent::new(-180.0, -lim, 180.0, lim)], 4096);
        let edge = std::f64::consts::PI * rustgis_geom::MERCATOR_R * 0.9999;
        assert!(
            world.iter().all(|p| p.merc.max_y >= edge && p.merc.min_y <= -edge),
            "{:?}",
            world.iter().map(|p| p.merc).collect::<Vec<_>>()
        );
        assert!(
            render_globe_drape(
                &mut m,
                &View { camera: Camera { center: paris, res: f64::NAN, bearing: 0.0, pitch: 0.0 }, ..view },
                &boxes,
                4096
            )
            .is_empty()
        );
        assert!(render_globe_drape(&mut m, &view, &[Extent::EMPTY], 4096).is_empty());
        // The sprites: a square around the disc, or nothing for a junk radius.
        let (under, over) = globe_sprites(rustgis_map::Basemap::Paper.palette().0, true, 100.0).unwrap();
        assert_eq!((under.width(), over.height()), (214, 214));
        assert_eq!(under.pixel(107, 107).map(|c| c.alpha()), Some(255));
        // Off the Earth no atmosphere glows past the limb (#223).
        assert!(under.pixel(107 + 103, 107).is_some_and(|c| c.alpha() > 0));
        let (airless, _) = globe_sprites(rustgis_map::Basemap::Paper.palette().0, false, 100.0).unwrap();
        assert_eq!(airless.pixel(107 + 103, 107).map(|c| c.alpha()), Some(0));
        assert_eq!(airless.pixel(107, 107).map(|c| c.alpha()), Some(255));
        assert!(globe_sprites(rustgis_map::Basemap::Paper.palette().0, true, f32::NAN).is_none());
    }

    #[test]
    fn the_starfield_is_the_same_sky_every_time() {
        let a = starfield(2.0).unwrap();
        assert_eq!((a.width(), a.height()), (1024, 1024));
        assert_eq!(a.data(), starfield(2.0).unwrap().data());
        // Stars on a transparent sky.
        let lit = a.pixels().iter().filter(|p| p.alpha() > 0).count();
        assert!(lit > 100 && lit < a.pixels().len() / 20, "{lit}");
        // Junk scales still give a tile.
        assert!(starfield(f32::NAN).is_some_and(|t| t.width() == 512));
        assert!(starfield(1e9).is_some_and(|t| t.width() == 2048));
    }

    /// A label moved by hand is drawn where it was put, on the flat map: its place is kept as
    /// longitude and latitude, and drawn through the map's projection as its feature is.
    /// (Taken for the projection's own coordinates, it was drawn off by Null Island instead.)
    #[test]
    fn a_label_moved_by_hand_is_drawn_where_it_was_put() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        d.push(Some(Geometry::Point(Coord::new(4.83, 45.76))), vec![Value::Text("Lyon".into())]);
        let id = m.add_dataset(d);
        let paris = m.layer(id).unwrap().dataset.features.first().unwrap().id;
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
            l.labels.default.callout = Some(40.0);
            assert!(l.labels.default.move_label(paris, Some([5.0, 49.5])));
        }
        let camera = Camera { center: lonlat_to_merc(Coord::new(3.6, 47.3)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let on_screen = |m: &Map, lon: f64, lat: f64| view.to_screen(m.to_map(Coord::new(lon, lat)).unwrap());
        let labels = render(&mut m, &view).unwrap().labels;
        let l = labels.iter().find(|l| l.text == "Paris").expect("Paris's label is drawn");
        let (ex, ey) = on_screen(&m, 5.0, 49.5);
        assert!((f64::from(l.x) - ex).abs() < 0.5 && (f64::from(l.y) - ey).abs() < 0.5, "at ({}, {}), not ({ex}, {ey})", l.x, l.y);
        assert!(l.collide.pinned);
        assert_eq!(l.collide.source, Some((id, paris, 0)), "what the Move Label tool grabs it by");
        // Its callout's line starts at Paris.
        let [x0, y0, ..] = l.collide.callout.expect("a line back to Paris");
        let (px, py) = on_screen(&m, 2.35, 48.85);
        assert!((f64::from(l.x + x0) - px).abs() < 0.5 && (f64::from(l.y + y0) - py).abs() < 0.5);
        // Lyon's, not moved, is where its class puts it, with no line.
        let lyon = labels.iter().find(|l| l.text == "Lyon").unwrap();
        assert!(!lyon.collide.pinned && lyon.collide.callout.is_none());
    }

    /// A point placed perpendicular to a line's layer (#2263): turned square to it, starting at
    /// the point, across the line to the side the point isn't on; one farther than `within`
    /// stays above its point, upright.
    #[test]
    fn a_perpendicular_label_turns_square_to_its_nearest_line() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        // (A name with a capital outside ASCII, matched as layer names are.)
        let mut d = Dataset::new("Águas", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        m.add_dataset(d);
        let mut d = Dataset::new("Praias", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        // About 11 and 55 points north of the line, at 100 m a point.
        d.push(Some(Geometry::Point(Coord::new(-0.05, 0.01))), vec![Value::Text("Near".into())]);
        d.push(Some(Geometry::Point(Coord::new(0.05, 0.05))), vec![Value::Text("Far".into())]);
        let pts = m.add_dataset(d);
        let l = m.layer_mut(pts).unwrap();
        l.labels.enabled = true;
        l.labels.default.placement = LabelPlacement::Perpendicular;
        l.labels.default.square_to =
            Some(rustgis_map::SquareTo { layer: "ÁGUAS".into(), within: 20.0, side: rustgis_map::SquareSide::Away });
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.02)), res: 100.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let at = |c: Coord| view.to_screen(lonlat_to_merc(c));
        let labels = render(&mut m, &view).unwrap().labels;
        let near = labels.iter().find(|l| l.text == "Near").expect("near labelled");
        let a = near.angle.expect("turned");
        assert!((a.abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-3, "square to the line: {}", a.to_degrees());
        // Below its point (south, across the line), its near end just off it.
        let (px, py) = at(Coord::new(-0.05, 0.01));
        let w = text::spaced_block_width("Near", near.size, text::Face::default(), 0.0);
        assert!((near.x - px as f32).abs() < 0.5, "{} {px}", near.x);
        let start = near.y - py as f32 - w / 2.0;
        assert!((0.0..10.0).contains(&start), "starts at the point: {start}");
        let far = labels.iter().find(|l| l.text == "Far").expect("far labelled");
        let (_, fy) = at(Coord::new(0.05, 0.05));
        assert!(far.angle.is_none() && far.y < fy as f32, "as auto: {:?} {} {fy}", far.angle, far.y);
    }

    /// On a map in a line layer's own system, a label squares to the line as the map holds it,
    /// read in map coordinates with nothing converted: a slanting coast held in UTM 32N, on a map
    /// in UTM 32N, turns the label square to it there.
    #[test]
    fn a_label_squares_to_a_line_held_in_the_maps_system() {
        let utm = rustgis_data::raster::Crs::Epsg(32632);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.set_projection(rustgis_map::Projection::Custom("EPSG:32632".into()));
        // A coast slanting at 45° in UTM, a kilometre long.
        let mut d = Dataset::new("coast", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(500_000.0, 5_300_000.0), Coord::new(501_000.0, 5_301_000.0)]])), vec![]);
        d.held_in = utm;
        m.add_dataset(d);
        // A beach 50 m north-west of the coast's middle, held in UTM too.
        let mut d = Dataset::new("beaches", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(500_464.6, 5_300_535.4))), vec![Value::Text("Beach".into())]);
        d.held_in = utm;
        let pts = m.add_dataset(d);
        let l = m.layer_mut(pts).unwrap();
        l.labels.enabled = true;
        l.labels.default.placement = LabelPlacement::Perpendicular;
        l.labels.default.square_to =
            Some(rustgis_map::SquareTo { layer: "coast".into(), within: 20.0, side: rustgis_map::SquareSide::Away });
        let camera = Camera { center: Coord::new(500_500.0, 5_300_500.0), res: 5.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let labels = render(&mut m, &view).unwrap().labels;
        let beach = labels.iter().find(|l| l.text == "Beach").expect("labelled");
        let a = beach.angle.expect("turned").to_degrees();
        // The coast runs up to the right on the screen (y down: along -45°); square to it, 45°.
        assert!((a.rem_euclid(180.0) - 45.0).abs() < 0.5, "{a}");
    }

    /// A preview's drawing that panics leaves the tile wait as it was.
    #[test]
    fn a_panicking_preview_leaves_the_tile_wait_on() {
        let panicked = std::panic::catch_unwind(|| without_tile_wait(|| panic!("a drawing's bug")));
        assert!(panicked.is_err());
        assert!(!NO_TILE_WAIT.with(std::cell::Cell::get));
    }

    /// A drawing that panics (a command's panic is caught) leaves nothing noted: reads outside a
    /// drawing are noted nowhere after it, as before it.
    #[test]
    fn a_panicking_drawing_leaves_no_reads_noted() {
        let mut d = Dataset::new("lines", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        d.hold_in(rustgis_data::raster::Crs::Epsg(32631)).unwrap();
        let mut m = Map::new("Map");
        let id = m.add_dataset(d);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            held_reads_counted(&mut m, |m| {
                note_held_read(m.layer(id).unwrap());
                panic!("a drawing's bug");
            })
        }));
        assert!(panicked.is_err());
        assert!(HELD_READS.with(|r| r.borrow().is_none()));
        note_held_read(m.layer(id).unwrap());
        assert!(HELD_READS.with(|r| r.borrow().is_none()));
    }

    /// A hidden line layer held in another system that point labels square to is counted as read
    /// by the frame (its place that can't be given in longitude/latitude, for the session and an
    /// export to say) only when a label is squared to it: not when the labelled layer is out of
    /// its scale range (#2032 C2).
    #[test]
    fn a_held_layer_labels_square_to_is_counted_only_when_read() {
        let map = |labelled_in_scale: bool| {
            let mut m = Map::new("Map");
            m.basemap = rustgis_map::Basemap::Blank;
            let mut d = Dataset::new("lines", GeometryType::Polyline, vec![]);
            d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
            d.hold_in(rustgis_data::raster::Crs::Epsg(32631)).unwrap();
            d.push(Some(Geometry::Line(vec![vec![Coord::new(1e12, 1e12), Coord::new(1e12 + 1.0, 1e12)]])), vec![]);
            let lines = m.add_dataset(d);
            m.layer_mut(lines).unwrap().visible = false;
            let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
            d.push(Some(Geometry::Point(Coord::new(-0.05, 0.01))), vec![Value::Text("Near".into())]);
            let pts = m.add_dataset(d);
            let l = m.layer_mut(pts).unwrap();
            l.labels.enabled = true;
            l.labels.default.placement = LabelPlacement::Perpendicular;
            l.labels.default.square_to =
                Some(rustgis_map::SquareTo { layer: "lines".into(), within: 20.0, side: rustgis_map::SquareSide::Away });
            if !labelled_in_scale {
                l.min_scale = Some(1.0);
            }
            (m, lines)
        };
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.02)), res: 100.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let (mut m, lines) = map(true);
        let labels = render(&mut m, &view).unwrap().labels;
        assert!(labels.iter().find(|l| l.text == "Near").is_some_and(|l| l.angle.is_some()), "squared");
        assert!(matches!(m.layer(lines).unwrap().unplaced_drawn(), Some(Ok(1))), "{:?}", m.layer(lines).unwrap().unplaced_drawn());
        let (mut m, lines) = map(false);
        render(&mut m, &view).unwrap();
        assert!(m.layer(lines).unwrap().unplaced_drawn().is_none(), "{:?}", m.layer(lines).unwrap().unplaced_drawn());
    }

    /// A label moved by hand into view is drawn whatever its feature's place: a point's, or a
    /// line's labelled along it, out of view, its callout's line reaching back off the screen.
    #[test]
    fn a_label_moved_into_view_is_drawn_with_its_feature_out_of_it() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        let pts = m.add_dataset(d);
        let mut d = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(1.0, 44.0), Coord::new(3.0, 44.0)]])), vec![Value::Text("Garonne".into())]);
        let lines = m.add_dataset(d);
        for (id, to) in [(pts, [20.0, 50.0]), (lines, [20.0, 47.0])] {
            let fid = m.layer(id).unwrap().dataset.features.first().unwrap().id;
            let l = m.layer_mut(id).unwrap();
            l.labels.enabled = true;
            l.labels.default.callout = Some(40.0);
            if id == lines {
                l.labels.default.placement = LabelPlacement::Parallel;
            }
            assert!(l.labels.default.move_label(fid, Some(to)));
        }
        // Over Central Europe: France is off the left of the view.
        let camera = Camera { center: lonlat_to_merc(Coord::new(20.0, 48.5)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let on_screen = |m: &Map, lon: f64, lat: f64| view.to_screen(m.to_map(Coord::new(lon, lat)).unwrap());
        assert!(on_screen(&m, 2.35, 48.85).0 < 0.0 && on_screen(&m, 3.0, 44.0).0 < 0.0, "the features are out of view");
        let labels = render(&mut m, &view).unwrap().labels;
        for (text, at) in [("Paris", (20.0, 50.0)), ("Garonne", (20.0, 47.0))] {
            let l = labels.iter().find(|l| l.text == text).unwrap_or_else(|| panic!("{text}'s label is drawn"));
            let (ex, ey) = on_screen(&m, at.0, at.1);
            assert!((f64::from(l.x) - ex).abs() < 0.5 && (f64::from(l.y) - ey).abs() < 0.5, "{text}");
            assert!(l.collide.pinned && l.angle.is_none() && l.glyphs.is_empty(), "{text}: upright where it was put");
            let [x0, ..] = l.collide.callout.unwrap_or_else(|| panic!("{text}: a line back to its feature"));
            assert!(l.x + x0 < 0.0, "{text}: its line starts off the screen");
        }
    }

    /// A long callout is looked for as far as it may reach (the search's rings spaced out to get
    /// there), not only near the label.
    #[test]
    fn a_long_callout_reaches_a_far_free_spot() {
        // A small text by its feature at (100, 100); only spots 200 points right of it are free.
        let text = [[95.0, 98.0, 105.0, 102.0]];
        let free = |b: &[f32; 4]| b[0] > 300.0;
        let (dx, _, [x0, y0, x1, y1]) =
            callout_spot(&text, &text, [100.0, 100.0], 300.0, free, 1000.0, 200.0, &mut 100_000).expect("a spot");
        assert!(dx > 195.0);
        let len = (x1 - x0).hypot(y1 - y0);
        assert!((150.0..=300.0).contains(&len), "{len} points");
        // Beyond its reach, none.
        assert!(callout_spot(&text, &text, [100.0, 100.0], 100.0, free, 1000.0, 200.0, &mut 100_000).is_none());
        // The placement's spots used up: it stops looking, and says how many it tried.
        let mut spots = 5;
        assert!(callout_spot(&text, &text, [100.0, 100.0], 300.0, free, 1000.0, 200.0, &mut spots).is_none());
        assert_eq!(spots, 0);
    }

    /// A point label turned by its angle expression may still move off by a callout: only labels
    /// along lines are left out of callouts (it was left out, silently, for any angle).
    #[test]
    fn a_rotated_point_label_moves_off_by_a_callout() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("First place".into())]);
        d.push(Some(Geometry::Point(Coord::new(0.01, 0.0))), vec![Value::Text("Second place".into())]);
        let id = m.add_dataset(d);
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.callout = Some(60.0);
        l.labels.default.by.angle = Some("30".into());
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let labels = render(&mut m, &view).unwrap().labels;
        assert_eq!(labels.len(), 2, "both drawn");
        assert!(labels.iter().all(|l| l.angle.is_some()), "turned");
        assert!(labels.iter().any(|l| l.collide.callout.is_some()), "one moved off by a callout");
    }

    /// Two points close together: the second label moves off by a callout. Locked, it keeps that
    /// place and its line, as the map moves too (it went back onto the first, without its line).
    #[test]
    fn a_lock_keeps_a_label_where_its_callout_moved_it() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("First place".into())]);
        d.push(Some(Geometry::Point(Coord::new(0.01, 0.0))), vec![Value::Text("Second place".into())]);
        let id = m.add_dataset(d);
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.callout = Some(60.0);
        let at = |x: f64| {
            let camera = Camera { center: lonlat_to_merc(Coord::new(x, 0.0)), res: 500.0, bearing: 0.0, pitch: 0.0 };
            View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
        };
        let placed = |m: &mut Map, view: &View| {
            let mut labels = render(m, view).unwrap().labels;
            labels.sort_by(|a, b| a.text.cmp(&b.text));
            labels
        };
        let free = placed(&mut m, &at(0.0));
        assert_eq!(free.len(), 2);
        let line = free.iter().filter_map(|l| l.collide.callout).next().expect("one moved off by a callout");
        // Locked: the same places and line, frame after frame.
        m.label_display.locked = true;
        for _ in 0..2 {
            let locked = placed(&mut m, &at(0.0));
            assert_eq!(locked.len(), 2);
            for (a, b) in free.iter().zip(&locked) {
                assert!((a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01, "{}: ({}, {}) to ({}, {})", a.text, a.x, a.y, b.x, b.y);
            }
            assert_eq!(locked.iter().filter_map(|l| l.collide.callout).next(), Some(line));
        }
        // The map panned: the two labels stay as far apart, the line the same.
        let panned = placed(&mut m, &at(0.02));
        assert_eq!(panned.len(), 2);
        let apart = |l: &[PlacedLabel]| (l[1].x - l[0].x, l[1].y - l[0].y);
        let (a, b) = (apart(&free), apart(&panned));
        assert!((a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5, "{a:?} {b:?}");
        assert_eq!(panned.iter().filter_map(|l| l.collide.callout).next(), Some(line));
    }

    /// On a turned or tilted map a callout's line starts at its feature there too, not where the
    /// north-up frame had it.
    #[test]
    fn a_callout_starts_at_its_feature_on_a_turned_map() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        let id = m.add_dataset(d);
        let fid = m.layer(id).unwrap().dataset.features.first().unwrap().id;
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.callout = Some(40.0);
        assert!(l.labels.default.move_label(fid, Some([3.5, 49.5])));
        for (bearing, pitch) in [(40.0, 0.0), (0.0, 40.0), (40.0, 30.0)] {
            let camera = Camera { center: lonlat_to_merc(Coord::new(2.9, 49.1)), res: 1000.0, bearing, pitch };
            let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
            let labels = render(&mut m, &view).unwrap().labels;
            let l = labels.iter().find(|l| l.text == "Paris").expect("drawn");
            let [x0, y0, ..] = l.collide.callout.expect("a line back to Paris");
            let (px, py) = view.to_screen(m.to_map(Coord::new(2.35, 48.85)).unwrap());
            let off = (f64::from(l.x + x0) - px).hypot(f64::from(l.y + y0) - py);
            assert!(off < 1.0, "bearing {bearing}, pitch {pitch}: {off} points off");
        }
    }

    /// Each label class labels every feature its clause takes, as in ArcGIS Pro (#732): a feature
    /// two classes take gets a label from each, the class listed first placed first. A hidden
    /// class labels none, and a clause that no longer reads takes none (#618).
    #[test]
    fn label_classes_label_their_features() {
        let mut m = Map::new("Map");
        let fields = vec![Field::new("name", FieldType::Text), Field::new("capital", FieldType::Integer)];
        let mut d = Dataset::new("pts", GeometryType::Point, fields);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into()), Value::Int(1)]);
        d.push(Some(Geometry::Point(Coord::new(4.83, 45.76))), vec![Value::Text("Lyon".into()), Value::Int(0)]);
        let id = m.add_dataset(d);
        let capitals = |l: &mut rustgis_map::Layer, w: &str| {
            let base = l.labels.default.clone();
            l.labels.classes = vec![rustgis_map::LabelClass { name: "Capitals".into(), where_: Some(w.into()), size: 20.0, ..base }];
        };
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
            capitals(l, "capital = 1");
        }
        let camera = Camera { center: lonlat_to_merc(Coord::new(3.6, 47.3)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let sizes = |m: &mut Map| {
            let mut v: Vec<(String, f32)> = render(m, &view).unwrap().labels.into_iter().map(|l| (l.text, l.size)).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
            v
        };
        let default = m.layer(id).unwrap().labels.default.size;
        assert!(default < 20.0, "so Paris's labels sort Default first");
        let both = [("Lyon".to_string(), default), ("Paris".to_string(), default)];
        // Default takes Paris too, but its label sits where Capitals' does: Capitals, listed
        // first, is placed and Default's collides.
        assert_eq!(sizes(&mut m), [("Lyon".to_string(), default), ("Paris".to_string(), 20.0)], "Paris is a capital");
        // Default below, Capitals above: both of Paris's labels fit.
        m.layer_mut(id).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Below;
        m.layer_mut(id).unwrap().labels.classes[0].placement = rustgis_map::LabelPlacement::Above;
        assert_eq!(
            sizes(&mut m),
            [("Lyon".to_string(), default), ("Paris".to_string(), default), ("Paris".to_string(), 20.0)],
            "a feature two classes take gets a label from each"
        );
        // Locked with one of Paris's labels placed, it keeps that one only.
        m.layer_mut(id).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Above;
        m.label_display.locked = true;
        let placed = sizes(&mut m);
        assert_eq!(m.label_lock.as_ref().map(Vec::len), Some(2));
        m.layer_mut(id).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Below;
        assert_eq!(sizes(&mut m), placed, "Default's label of Paris wasn't placed when locked");
        m.label_display.locked = false;
        m.label_lock = None;
        // Hidden, the class labels nothing; Default still labels Paris.
        m.layer_mut(id).unwrap().labels.classes[0].visible = false;
        assert_eq!(sizes(&mut m), both);
        // A clause that doesn't read takes no feature.
        capitals(m.layer_mut(id).unwrap(), "gone = 1");
        assert_eq!(sizes(&mut m), both);
    }

    /// Where labels compete, the heavier class wins whatever its layer's place (#2803); with
    /// equal weights the layer above wins, as before. A label moved by hand still comes first,
    /// and Show All still draws every label.
    #[test]
    fn a_heavier_label_class_wins_over_the_layer_above() {
        let mut m = Map::new("Map");
        let layer = |m: &mut Map, name: &str| {
            let mut d = Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
            d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text(name.into())]);
            let id = m.add_dataset(d);
            let l = m.layer_mut(id).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.placement = rustgis_map::LabelPlacement::Center;
            id
        };
        let (a, b) = (layer(&mut m, "Aaaa"), layer(&mut m, "Bbbb"));
        let camera = Camera { center: lonlat_to_merc(Coord::new(2.35, 48.85)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let shown = |m: &mut Map| {
            let mut v: Vec<String> = render(m, &view).unwrap().labels.into_iter().map(|l| l.text).collect();
            v.sort();
            v
        };
        let first = shown(&mut m);
        assert_eq!(first.len(), 1, "the two labels compete for one place: {first:?}");
        let (above, below) = if first[0] == "Aaaa" { (a, b) } else { (b, a) };
        let name = |id: u32| if id == a { "Aaaa".to_string() } else { "Bbbb".to_string() };
        let weigh = |m: &mut Map, id: u32, w: u8| m.layer_mut(id).unwrap().labels.default.weight = w;
        for w in [0, 5, 10] {
            weigh(&mut m, above, w);
            weigh(&mut m, below, w);
            assert_eq!(shown(&mut m), first, "equal weights ({w}): the layer above, as before");
        }
        weigh(&mut m, above, 5);
        weigh(&mut m, below, 6);
        assert_eq!(shown(&mut m), [name(below)], "heavier, the layer below wins");
        weigh(&mut m, above, 10);
        weigh(&mut m, below, 0);
        assert_eq!(shown(&mut m), [name(above)]);
        // Moved by hand onto the heavy one's place, the lightest still comes first.
        let fid = m.layer(below).unwrap().dataset.features[0].id;
        m.layer_mut(below).unwrap().labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: fid, at: [2.35, 48.85] }];
        assert_eq!(shown(&mut m), [name(below)], "a label moved by hand comes first");
        m.layer_mut(below).unwrap().labels.default.moved.clear();
        // Shown all, the lighter one is drawn too.
        m.layer_mut(below).unwrap().labels.default.show_all = true;
        assert_eq!(shown(&mut m).len(), 2, "Show All draws every label whatever its weight");
    }

    /// A class's clearance is the room its labels keep free of other labels (#2828): two labels
    /// keep both their clearances apart, as the fixed padding did, a fraction honoured; 0 lets
    /// them come as close as their halos allow. A label moved by hand keeps its class's.
    #[test]
    fn a_label_class_keeps_its_clearance_free_of_other_labels() {
        let center = Coord::new(2.35, 48.85);
        let camera = Camera { center: lonlat_to_merc(center), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        // Two point layers, "Aaaa" above, "Bbbb" `apart` points to its right, with these
        // clearances.
        let map = |apart: f32, [ca, cb]: [f32; 2]| {
            let mut m = Map::new("Map");
            for (name, dx, clearance) in [("Bbbb", apart, cb), ("Aaaa", 0.0, ca)] {
                let mut d = Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
                let at = rustgis_geom::merc_to_lonlat(Coord::new(camera.center.x + f64::from(dx) * camera.res, camera.center.y));
                d.push(Some(Geometry::Point(at)), vec![Value::Text(name.into())]);
                let id = m.add_dataset(d);
                let l = m.layer_mut(id).unwrap();
                l.labels.enabled = true;
                l.labels.default.field = "name".into();
                l.labels.default.placement = rustgis_map::LabelPlacement::Center;
                l.labels.default.clearance = clearance;
            }
            m
        };
        let drawn = |m: &mut Map| render(m, &view).unwrap().labels;
        let shown = |m: &mut Map| {
            let mut v: Vec<String> = drawn(m).into_iter().map(|l| l.text).collect();
            v.sort();
            v
        };
        // Far apart, how wide the texts are and how far their halos reach.
        let far = drawn(&mut map(300.0, [2.0, 2.0]));
        assert_eq!(far.len(), 2);
        assert!(far.iter().all(|l| l.collide.text_padding == 2.0), "2 to start with, as before");
        let reach = |l: &PlacedLabel| text::label_width(l) / 2.0 + text::drawn_halo_reach(l);
        let (a, b) = (far.iter().find(|l| l.text == "Aaaa").unwrap(), far.iter().find(|l| l.text == "Bbbb").unwrap());
        // Centres so far apart that `room` points lie between the halos.
        let apart = |room: f32| reach(a) + reach(b) + room;
        // Six points between them: 2 + 2 leave both in, as before.
        assert_eq!(shown(&mut map(apart(6.0), [2.0, 2.0])), ["Aaaa", "Bbbb"]);
        // Either one's clearance grown to 5 (5 + 2 > 6): the layer above keeps its place.
        assert_eq!(shown(&mut map(apart(6.0), [5.0, 2.0])), ["Aaaa"], "the upper label's clearance");
        assert_eq!(shown(&mut map(apart(6.0), [2.0, 5.0])), ["Aaaa"], "the lower label's clearance");
        // A fraction is honoured: 3.9 + 2 < 6.
        assert_eq!(shown(&mut map(apart(6.0), [3.9, 2.0])), ["Aaaa", "Bbbb"]);
        // A point between them: 2 + 2 keep one out, 0 + 0 let both in.
        assert_eq!(shown(&mut map(apart(1.0), [2.0, 2.0])), ["Aaaa"]);
        let close = drawn(&mut map(apart(1.0), [0.0, 0.0]));
        assert_eq!(close.len(), 2, "no clearance: only the halos keep them apart");
        assert!(close.iter().all(|l| l.collide.text_padding == 0.0));
        // Moved by hand, a label keeps its class's clearance.
        let mut m = map(300.0, [9.0, 2.0]);
        let id = m.layers.iter().find(|l| l.name == "Aaaa").unwrap().id;
        let fid = m.layer(id).unwrap().dataset.features[0].id;
        m.layer_mut(id).unwrap().labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: fid, at: [center.x, center.y] }];
        let moved = drawn(&mut m).into_iter().find(|l| l.text == "Aaaa").unwrap();
        assert_eq!(moved.collide.text_padding, 9.0);
    }

    /// A class that removes duplicates within some points (#2847) draws one label of a text, the
    /// one placed first, where another feature of its layer and class has the same text closer
    /// than that: the other takes no room and isn't shown as unplaced. Another text, class, layer
    /// or the same feature (a line's repeats) is no duplicate; a label moved by hand always shows,
    /// and Show All brings no duplicate back.
    #[test]
    fn a_class_removes_its_duplicates_within_a_distance() {
        // A label of `text` centred `x` points in, for feature `fid` of layer `lid`'s class `ci`.
        let dup = |text: &str, x: f32, (lid, fid, ci): (u32, u64, usize), within: f32| -> Candidate {
            let c: Candidate = (label(text, x, None, 0.0), 0.0, (lid, fid, ci, 0)).into();
            Candidate { remove_duplicates: (within > 0.0).then_some(within), ..c }
        };
        let place = |c: Vec<Candidate>| place_labels_with_previews(c, Vec::new(), Vec::new(), 2000.0, 40.0, false, true);
        let shown = |p: &Placement| p.labels.iter().map(|l| (l.text.clone(), l.center_x().round() as i32)).collect::<Vec<_>>();
        let main = |x: f32, fid: u64, within: f32| dup("Main", x, (1, fid, 0), within);
        // Off (0): both, as before.
        assert_eq!(shown(&place(vec![main(100.0, 1, 0.0), main(250.0, 2, 0.0)])), [("Main".into(), 100), ("Main".into(), 250)]);
        // Within 200: the one placed first, the other not shown as unplaced either.
        let p = place(vec![main(100.0, 1, 200.0), main(250.0, 2, 200.0)]);
        assert_eq!(shown(&p), [("Main".into(), 100)]);
        assert!(p.unplaced.is_empty(), "a duplicate isn't a label with no room");
        // Closer than the distance only.
        assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), main(299.5, 2, 200.0)])).len(), 1);
        assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), main(300.5, 2, 200.0)])).len(), 2);
        // Another text (case too), class or layer: no duplicate.
        for (text, key) in [("Oak", (1, 2, 0)), ("main", (1, 2, 0)), ("Main", (1, 2, 1)), ("Main", (2, 2, 0))] {
            assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), dup(text, 250.0, key, 200.0)])).len(), 2, "{text} {key:?}");
        }
        // The same feature's labels (a line's repeats): no duplicates.
        let repeat = Candidate { key: (1, 1, 0, 1), ..main(250.0, 1, 200.0) };
        assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), repeat])).len(), 2, "a line's repeats stay");
        // Moved by hand: placed first and shown; an unmoved duplicate near it goes, a moved one stays.
        let pinned = |x: f32, fid: u64| {
            let mut c = main(x, fid, 200.0);
            c.label.collide.pinned = true;
            Candidate { weight: PLACED_FIRST, ..c }
        };
        assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), pinned(250.0, 2)])), [("Main".into(), 250)]);
        assert_eq!(shown(&place(vec![pinned(100.0, 1), pinned(250.0, 2)])).len(), 2, "both moved by hand");
        // Show All draws over the others, not a duplicate.
        let all = |x: f32, fid: u64| {
            let mut c = main(x, fid, 200.0);
            c.label.collide.text_allow_overlap = true;
            c
        };
        assert_eq!(shown(&place(vec![all(100.0, 1), all(250.0, 2)])).len(), 1, "Show All brings no duplicate back");
        // A removed duplicate takes no room: a label placed after it shows where it would have been.
        let elm = || Candidate { priority: -1.0, ..dup("Elm", 250.0, (3, 1, 0), 0.0) };
        assert_eq!(shown(&place(vec![main(100.0, 1, 0.0), main(250.0, 2, 0.0), elm()])).len(), 2, "kept, it hides Elm");
        let p = place(vec![main(100.0, 1, 200.0), main(250.0, 2, 200.0), elm()]);
        assert_eq!(shown(&p), [("Main".into(), 100), ("Elm".into(), 250)]);
        // In a tilted view a line's label has a place in each band: removed as a duplicate, none
        // of them shows, as a flat view has the label once.
        let banded = |x: f32| {
            let c = main(x, 2, 200.0);
            Candidate { line: Some(LinePlaces { deduplicate: true, ..Default::default() }), ..c }
        };
        let mut head = banded(250.0);
        if let Some(line) = head.line.as_mut() {
            line.fallbacks = vec![banded(600.0)];
        }
        assert_eq!(shown(&place(vec![main(100.0, 1, 200.0), head])), [("Main".into(), 100)], "no other band brings it back");
    }

    /// Locked labels all show again (#2847): two labels of one text locked 300 points apart, then
    /// 150 apart after zooming out, both stay; removing duplicates applies when the lock is taken.
    #[test]
    fn locked_labels_keep_their_duplicates() {
        let twins = || {
            [(100.0, 1), (250.0, 2)]
                .map(|(x, fid)| Candidate { remove_duplicates: Some(200.0), ..(label("Main", x, None, 0.0), 0.0, (1, fid, 0, 0)).into() })
        };
        let count = |locked| {
            let placed = place_labels_with_previews(twins(), Vec::new(), Vec::new(), 2000.0, 200.0, locked, true);
            placed.labels.iter().filter(|l| l.text == "Main").count()
        };
        assert_eq!(count(false), 1, "taking the lock: one");
        assert_eq!(count(true), 2, "replaying the lock: both");
    }

    /// A label that is a duplicate where it is spends no callout search (#2847): with more crowded
    /// duplicates than a placement has searches, a later label still moves to a free spot.
    #[test]
    fn a_duplicate_spends_no_callout_search() {
        let crowded = |text: &str, fid: u64, priority: f64| {
            let mut l = label(text, 100.0, None, 0.0);
            l.collide.callout_reach = 40.0;
            l.collide.callout_anchor = Some([0.0, 0.0]);
            Candidate { remove_duplicates: Some(200.0), ..(l, priority, (1, fid, 0, 0)).into() }
        };
        // One "Main", then more duplicates on top of it than there are searches, each moved by its
        // callout and then removed; "Oak" comes last, crowded too.
        let mut cands: Vec<Candidate> = (1..=MAX_CALLOUT_SEARCHES as u64 + 1).map(|fid| crowded("Main", fid, 0.0)).collect();
        cands.push(crowded("Oak", 10_000, -1.0));
        let placed = place_labels_with_previews(cands, Vec::new(), Vec::new(), 2000.0, 200.0, false, true);
        let oak = placed.labels.iter().find(|l| l.text == "Oak");
        assert!(oak.is_some_and(|l| l.collide.callout.is_some()), "Oak moved to a free spot with its line");
        assert_eq!(placed.labels.iter().filter(|l| l.text == "Main").count(), 1);
    }

    /// A class's setting reaches its labels (#2847): two features of one layer with the same name
    /// 150 points apart draw both labels, and one once the class removes duplicates within 200.
    #[test]
    fn a_label_class_draws_one_of_its_duplicates() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(2.35, 48.85)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let map = |within: Option<f32>| {
            let mut m = Map::new("Map");
            let mut d = Dataset::new("streets", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
            for dx in [0.0, 150.0] {
                let at = rustgis_geom::merc_to_lonlat(Coord::new(camera.center.x + dx * camera.res, camera.center.y));
                d.push(Some(Geometry::Point(at)), vec![Value::Text("Main".into())]);
            }
            let id = m.add_dataset(d);
            let l = m.layer_mut(id).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.placement = rustgis_map::LabelPlacement::Center;
            l.labels.default.remove_duplicates = within;
            m
        };
        assert_eq!(render(&mut map(None), &view).unwrap().labels.len(), 2, "off: both, as before");
        assert_eq!(render(&mut map(Some(200.0)), &view).unwrap().labels.len(), 1);
    }

    /// A tile style's label still comes after every layer's own, the lightest included (#2803).
    #[test]
    fn tile_labels_come_after_the_lightest_layer_label() {
        let at = |text: &str| label(text, 100.0, None, 0.0);
        let layer = Candidate { weight: 0, ..(at("Layer"), 1e12, (1, 0, 0, 0)).into() };
        let placed = place_labels(vec![tile_candidate(at("Tile"), 9.0, 0), layer], Vec::new(), 200.0, 40.0, false);
        assert_eq!(placed.labels.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Layer"]);
    }

    /// A fixed label (a graphic's text), placed with the others in a tilted view, still comes
    /// first, the heaviest class included (#2803).
    #[test]
    fn fixed_labels_come_before_the_heaviest_layer_label() {
        let at = |text: &str| label(text, 100.0, None, 0.0);
        let layer = Candidate { weight: 10, ..(at("Layer"), 1e12, (1, 0, 0, 0)).into() };
        let placed = place_labels(vec![layer, fixed_candidate(at("Fixed"))], Vec::new(), 200.0, 40.0, false);
        assert_eq!(placed.labels.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Fixed"]);
    }

    /// Within a layer, a heavier class wins over the class listed before it (#2803).
    #[test]
    fn a_heavier_label_class_wins_over_the_class_listed_first() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        let id = m.add_dataset(d);
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        let base = l.labels.default.clone();
        l.labels.classes = vec![rustgis_map::LabelClass { name: "Big".into(), size: 20.0, ..base }];
        let camera = Camera { center: lonlat_to_merc(Coord::new(2.35, 48.85)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let sizes = |m: &mut Map| render(m, &view).unwrap().labels.into_iter().map(|l| l.size).collect::<Vec<_>>();
        let default = m.layer(id).unwrap().labels.default.size;
        assert_eq!(sizes(&mut m), [20.0], "Big, listed first, takes the place");
        m.layer_mut(id).unwrap().labels.default.weight = 6;
        assert_eq!(sizes(&mut m), [default], "Default, heavier, takes it");
    }

    /// A class's text, size, colour and angle by expressions, per feature; null text: no label.
    #[test]
    fn label_expressions_set_each_labels_text_size_colour_and_angle() {
        let mut m = Map::new("Map");
        let fields = vec![Field::new("name", FieldType::Text), Field::new("pop", FieldType::Double)];
        let mut d = Dataset::new("pts", GeometryType::Point, fields);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into()), Value::Float(2.1e6)]);
        d.push(Some(Geometry::Point(Coord::new(4.83, 45.76))), vec![Value::Text("Lyon".into()), Value::Float(5.2e5)]);
        d.push(Some(Geometry::Point(Coord::new(5.37, 43.3))), vec![Value::Null, Value::Float(8.7e5)]);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().labels.enabled = true;
        let camera = Camera { center: lonlat_to_merc(Coord::new(3.6, 46.3)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let labels = |m: &mut Map| {
            let mut v: Vec<(String, f32, [u8; 4], Option<f32>)> =
                render(m, &view).unwrap().labels.into_iter().map(|l| (l.text, l.size, l.color.0, l.angle)).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        };
        let class = m.layer(id).unwrap().labels.default.clone();
        let plain = labels(&mut m);
        assert_eq!(plain.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Lyon", "Paris"], "from its field");
        assert!(plain.iter().all(|l| l.1 == class.size && l.2 == class.color.0 && l.3.is_none()));
        m.layer_mut(id).unwrap().labels.default.by = rustgis_map::label_by::LabelBy {
            text: Some("upper(name) || ' ' || round(pop / 1e6, 1)".into()),
            size: Some("scale_linear(pop, 0, 2e6, 8, 20)".into()),
            color: Some("CASE WHEN pop > 1e6 THEN '#ff0000' END".into()),
            angle: Some("if(pop > 1e6, 90, 0)".into()),
        };
        let by = labels(&mut m);
        // Marseille's name is null: so is its text, and it isn't labelled.
        assert_eq!(by.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["LYON 0.5", "PARIS 2.1"]);
        let (lyon, paris) = (&by[0], &by[1]);
        assert_eq!((paris.1, paris.2), (20.0, [255, 0, 0, 255]));
        assert!(paris.3.is_some_and(|a| (a - 90f32.to_radians()).abs() < 1e-4), "{:?}", paris.3);
        assert!((lyon.1 - 11.12).abs() < 1e-3, "{}", lyon.1);
        // No colour or a zero angle: the class's colour, upright.
        assert_eq!((lyon.2, lyon.3), (class.color.0, None));
        // Past 90°, a label is kept upright: 135° reads as -45°.
        m.layer_mut(id).unwrap().labels.default.by.angle = Some("135".into());
        let turned = labels(&mut m);
        assert!(turned.iter().all(|l| l.3.is_some_and(|a| (a + 45f32.to_radians()).abs() < 1e-4)), "{turned:?}");
        // A text expression labels a layer without the class's field; one that no longer reads
        // leaves the text to it.
        m.layer_mut(id).unwrap().labels.default.field = "gone".into();
        assert_eq!(labels(&mut m).len(), 2);
        m.layer_mut(id).unwrap().labels.default.by.text = Some("gone || 'x'".into());
        assert!(labels(&mut m).is_empty(), "neither the expression nor the field reads");
    }

    /// A lock keeps source ids wider than a wasm32 pointer distinct, including when a label
    /// that collided at lock time later has room to draw (#1135).
    #[test]
    fn locked_labels_keep_full_width_feature_ids() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for (name, lon) in [("Alpha", -0.1), ("Beta", 0.1)] {
            d.push(Some(Geometry::Point(Coord::new(lon, 0.0))), vec![Value::Text(name.into())]);
        }
        d.features[0].id = 1;
        d.features[1].id = (1_u64 << 32) + 1;
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().labels.enabled = true;
        m.label_display.locked = true;
        let mut view = View {
            width: 800.0,
            height: 600.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 5000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let texts = |m: &mut Map, view: &View| render(m, view).unwrap().labels.into_iter().map(|l| l.text).collect::<Vec<_>>();
        assert_eq!(texts(&mut m, &view), ["Alpha"]);
        view.camera.res /= 16.0;
        assert_eq!(texts(&mut m, &view), ["Alpha"], "Beta was not placed when the lock was taken");
        m.label_display.locked = false;
        assert_eq!(texts(&mut m, &view), ["Alpha", "Beta"]);
        m.label_display.locked = true;
        assert_eq!(texts(&mut m, &view), ["Alpha", "Beta"]);
        let mut ids: Vec<u64> = m.label_lock.as_ref().unwrap().iter().map(|((_, f, ..), _)| *f).collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, (1_u64 << 32) + 1]);
    }

    /// A point's label whose place another takes goes round the point when its class says so
    /// (#1011): off, it is left out as before; locked, it stays where it went as the map moves;
    /// turned and tilted views place it too.
    #[test]
    fn point_labels_go_round_their_point() {
        let mut m = Map::new("Map");
        let paris = Coord::new(2.35, 48.85);
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(paris)), vec![Value::Text("Paris".into())]);
        let id = m.add_dataset(d);
        // Capitals, listed first, takes the place above the point that Default wants too. A big
        // marker keeps the labels round it well apart: a tilted view draws their distance from
        // the point on the ground, shortened up and down, while the labels stay their size.
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(Symbol { size: 20.0, ..l.symbol(0) });
            l.labels.enabled = true;
            l.labels.default.placement = rustgis_map::LabelPlacement::Above;
            let base = l.labels.default.clone();
            l.labels.classes = vec![rustgis_map::LabelClass { name: "Capitals".into(), size: 20.0, ..base }];
        }
        let view = |pitch: f64, bearing: f64, center: Coord| {
            let camera = Camera { center: lonlat_to_merc(center), res: 2000.0, bearing, pitch };
            View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
        };
        // Each label's size and place, Capitals' first.
        let labels = |m: &mut Map, v: &View| {
            let mut l: Vec<(f32, f32, f32)> = render(m, v).unwrap().labels.into_iter().map(|l| (l.size, l.x, l.y)).collect();
            l.sort_by(|a, b| b.0.total_cmp(&a.0));
            l
        };
        let flat = view(0.0, 0.0, paris);
        assert_eq!(labels(&mut m, &flat).len(), 1, "off, Default's label is left out");
        m.layer_mut(id).unwrap().labels.default.other_positions = true;
        let placed = labels(&mut m, &flat);
        assert_eq!(placed.len(), 2, "on, it goes round the point: {placed:?}");
        assert!(placed[1].2 > placed[0].2, "below Capitals' label: {placed:?}");
        // Locked, it stays there as the map moves.
        m.label_display.locked = true;
        assert_eq!(labels(&mut m, &flat), placed);
        assert!(m.label_lock.as_ref().is_some_and(|k| k.iter().any(|(_, i)| i.place > 0)), "{:?}", m.label_lock);
        let moved = labels(&mut m, &view(0.0, 0.0, Coord::new(2.6, 48.85)));
        let apart = |l: &[(f32, f32, f32)]| (l[1].1 - l[0].1, l[1].2 - l[0].2);
        assert_eq!(moved.len(), 2);
        let (a, b) = (apart(&placed), apart(&moved));
        assert!((a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3, "{placed:?} {moved:?}");
        m.label_display.locked = false;
        m.label_lock = None;
        for v in [view(0.0, 30.0, paris), view(30.0, 0.0, paris)] {
            assert_eq!(labels(&mut m, &v).len(), 2, "turned {}°, tilted {}°", v.camera.bearing, v.camera.pitch);
        }
    }

    #[test]
    fn renders_world_and_layers() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
            l.selection = vec![0];
        }
        let camera = Camera { center: lonlat_to_merc(Coord::new(2.35, 48.85)), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        assert_eq!(r.labels.len(), 1);
        assert_eq!(r.labels[0].text, "Paris");
        let png = render_png(&mut m, &view).unwrap();
        assert!(png.len() > 1000);
        assert!(!world().is_empty());
    }

    /// The MGRS graticule's names (#1042) come with the frame's placed labels, after them, in the
    /// graticule's color with a halo, on a turned view too; another graticule has none, nor does
    /// a hidden one.
    #[test]
    fn the_mgrs_graticule_names_come_with_the_labels() {
        let mut m = Map::new("Map");
        m.graticule_type = rustgis_map::graticule::GraticuleType::Mgrs;
        let camera = Camera { center: lonlat_to_merc(Coord::new(14.5, 48.2)), res: 500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let grid = |m: &mut Map, view: &View| -> Vec<PlacedLabel> {
            render(m, view).unwrap().labels.into_iter().filter(|l| l.size == mapgrid::LABEL_PT && l.halo.is_some()).collect()
        };
        let named = grid(&mut m, &view);
        assert!(named.iter().any(|l| l.text == "33U VP"), "{:?}", named.iter().map(|l| &l.text).collect::<Vec<_>>());
        let (.., grat) = m.palette();
        assert!(named.iter().all(|l| (l.color.r(), l.color.g(), l.color.b(), l.color.a()) == (grat.r(), grat.g(), grat.b(), 255)));
        let turned = View { camera: Camera { bearing: 30.0, ..camera }, ..view };
        assert!(!grid(&mut m, &turned).is_empty());
        m.graticule_type = rustgis_map::graticule::GraticuleType::Utm;
        assert!(grid(&mut m, &view).is_empty());
        m.graticule_type = rustgis_map::graticule::GraticuleType::Mgrs;
        m.graticule = false;
        assert!(grid(&mut m, &view).is_empty());
    }

    /// The MGRS names pause with the labels; on a turned view, a name is kept only when all of it
    /// shows, never cut at the view's edge.
    #[test]
    fn mgrs_names_pause_and_keep_within_a_turned_view() {
        let mut m = Map::new("Map");
        m.graticule_type = rustgis_map::graticule::GraticuleType::Mgrs;
        let camera = Camera { center: lonlat_to_merc(Coord::new(14.5, 48.2)), res: 500.0, bearing: 30.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let grid = |m: &mut Map, view: &View| -> Vec<PlacedLabel> {
            render(m, view).unwrap().labels.into_iter().filter(|l| l.size == mapgrid::LABEL_PT && l.halo.is_some()).collect()
        };
        // Views over several places, so some names fall near the turned view's edges.
        for i in 0..12 {
            let at = Coord::new(12.0 + 0.37 * f64::from(i), 47.0 + 0.23 * f64::from(i));
            let v = View { camera: Camera { center: lonlat_to_merc(at), ..camera }, ..view };
            let named = grid(&mut m, &v);
            assert!(!named.is_empty());
            for l in &named {
                let hw = f64::from(text::measure(&l.text, mapgrid::LABEL_PT, false)) / 2.0;
                let hh = f64::from(mapgrid::LABEL_PT) * 1.33 * 1.2 / 2.0;
                let (x, y) = (f64::from(l.x), f64::from(l.y));
                assert!(x - hw >= 0.0 && x + hw <= v.width && y - hh >= 0.0 && y + hh <= v.height, "{} at {x}, {y}", l.text);
            }
        }
        m.label_display.paused = true;
        for v in [view, View { camera: Camera { bearing: 0.0, ..camera }, ..view }] {
            assert!(grid(&mut m, &v).is_empty());
        }
    }

    /// The graticule's lines are drawn with the basemap, so an opaque filled layer hides them,
    /// unless they are on top (over the layers, under the labels), in every type; a color set for
    /// them is used, with its opacity, and the MGRS names take it opaque. On the GPU the lines'
    /// meshes come before the layer's, or after it when on top.
    #[test]
    fn the_graticule_draws_over_the_layers_when_on_top_in_its_own_color() {
        use rustgis_map::graticule::GraticuleType;
        let mut m = Map::new("Map");
        let id = square_layer(&mut m, "cover", -40.0, -40.0, 80.0);
        let red = Rgba::rgb(255, 0, 0);
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill: red, stroke_width: 0.0, ..l.symbol(0) });
        }
        // Lines through the view's center whatever the step, at four pixels a point so that the
        // thinnest (0.6 pt) has pixels it covers whole.
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 6000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 100.0, height: 75.0, pixels_per_point: 4.0, camera, sky: false };
        let pixels = |m: &mut Map| -> Vec<[u8; 4]> {
            render(m, &view)
                .unwrap()
                .pixmap
                .pixels()
                .iter()
                .map(|p| {
                    let c = p.demultiply();
                    [c.red(), c.green(), c.blue(), c.alpha()]
                })
                .collect()
        };
        let not_red = |px: &[[u8; 4]]| px.iter().filter(|p| p[..3] != [255, 0, 0]).count();
        // Under the layer: all of it the layer's fill, the default grid as much as a set one.
        assert_eq!(not_red(&pixels(&mut m)), 0);
        m.graticule_color = Some(Rgba::rgb(0, 0, 255));
        assert_eq!(not_red(&pixels(&mut m)), 0);
        // On top: the lines over the fill, in their color.
        m.graticule_on_top = true;
        for t in GraticuleType::ALL {
            m.graticule_type = t;
            let px = pixels(&mut m);
            assert!(px.contains(&[0, 0, 255, 255]), "{t:?}");
        }
        m.graticule_type = GraticuleType::Degrees;
        // The basemap's color when none is set, now seen over the fill too.
        m.graticule_color = None;
        assert!(not_red(&pixels(&mut m)) > 0);
        // A color's opacity is kept: half see-through blue over red.
        m.graticule_color = Some(Rgba::new(0, 0, 255, 128));
        let px = pixels(&mut m);
        assert!(px.iter().any(|p| p[0] > 100 && p[0] < 160 && p[2] > 100 && p[2] < 160), "half blue over red");
        assert!(!px.contains(&[0, 0, 255, 255]));
        // Hidden: none either way.
        m.graticule = false;
        assert_eq!(not_red(&pixels(&mut m)), 0);
        m.graticule = true;
        // The MGRS names in the set color, made opaque.
        m.graticule_type = GraticuleType::Mgrs;
        let near = View { camera: Camera { center: lonlat_to_merc(Coord::new(14.5, 48.2)), res: 500.0, ..camera }, ..view };
        let named: Vec<PlacedLabel> =
            render(&mut m, &near).unwrap().labels.into_iter().filter(|l| l.size == mapgrid::LABEL_PT && l.halo.is_some()).collect();
        assert!(!named.is_empty() && named.iter().all(|l| l.color == Rgba::rgb(0, 0, 255)));
        // On the GPU: the grid's mesh (its color) after the layer's when on top, before it when not.
        m.graticule_type = GraticuleType::Degrees;
        m.graticule_color = Some(Rgba::rgb(0, 0, 255));
        let blue = [0.0f32, 0.0, 1.0, 1.0];
        for on_top in [false, true] {
            m.graticule_on_top = on_top;
            let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
            let meshes: Vec<bool> = scene
                .cmds
                .iter()
                .filter_map(|c| match c {
                    gpu_scene::DrawCmd::Mesh { vertices, .. } => Some(vertices.iter().any(|v| v.color == blue)),
                    _ => None,
                })
                .collect();
            let (grid, layer) = (meshes.iter().position(|g| *g), meshes.iter().rposition(|g| !*g));
            let (Some(grid), Some(layer)) = (grid, layer) else { panic!("{meshes:?}") };
            assert_eq!(grid > layer, on_top, "{meshes:?}");
        }
    }

    /// An MGRS view at the 100 km step has major lines only; on the GPU its empty set of minor
    /// lines adds no CPU image to the scene, under the layers or on top of them.
    #[test]
    fn an_mgrs_grid_of_major_lines_only_adds_no_image_on_the_gpu() {
        let mut m = Map::new("Map");
        m.graticule_type = rustgis_map::graticule::GraticuleType::Mgrs;
        let camera = Camera { center: lonlat_to_merc(Coord::new(14.5, 48.2)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let grid = mapgrid::lines(&m, &view).unwrap();
        assert!(grid.minor.is_empty() && !grid.major.is_empty(), "{} minor, {} major", grid.minor.len(), grid.major.len());
        let images = |m: &mut Map| {
            let Some(RenderOutput::Gpu(scene)) = render_backend(m, &view, Backend::Gpu) else { panic!("gpu scene") };
            scene.cmds.iter().filter(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })).count()
        };
        m.graticule = false;
        let without = images(&mut m);
        m.graticule = true;
        for on_top in [false, true] {
            m.graticule_on_top = on_top;
            assert_eq!(images(&mut m), without, "on top: {on_top}");
        }
    }

    #[test]
    fn a_selected_text_graphic_is_framed_with_its_label() {
        let mut m = Map::new("Map");
        let id = m.add_graphics("Graphics");
        let at = Coord::new(2.35, 48.85);
        if let Some(l) = m.layer_mut(id) {
            l.dataset.push(Some(Geometry::Point(at)), vec![Value::Text("text".into()), Value::Text("Selected text".into())]);
        }
        let camera = Camera { center: lonlat_to_merc(at), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let framed = |m: &mut Map| render(m, &view).unwrap().labels.iter().find(|l| l.text == "Selected text").map(|l| l.framed);
        assert_eq!(framed(&mut m), Some(false));
        if let Some(l) = m.layer_mut(id) {
            l.selection = vec![0];
        }
        assert_eq!(framed(&mut m), Some(true));
        // Drawn into an image (an export), the frame goes around the text in the selection colour.
        let r = render(&mut m, &view).unwrap();
        let mut pm = Pixmap::new(400, 300).unwrap();
        for l in &r.labels {
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, l, 1.0));
        }
        let edge = (200.0 - text::measure("Selected text", 14.0, false) / 2.0 - 3.0).round() as u32;
        let cyan = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|c| c.alpha() > 200 && c.red() < 60 && c.green() > 180 && c.blue() > 200);
        assert!((0..300).any(|y| (edge - 1..=edge + 1).any(|x| cyan(x, y))), "no frame at x = {edge}");
    }

    /// A text of several lines is drawn in an image (an export) on as many lines, as the map
    /// view shows it, not run together on one (#577); its box and frame hold every line.
    #[test]
    fn a_text_of_several_lines_is_drawn_on_as_many() {
        let at = |text: &str, framed: bool| PlacedLabel { y: 150.0, size: 20.0, framed, ..label(text, 200.0, None, 0.0) };
        // The rows and columns with ink.
        let ink = |l: &PlacedLabel| {
            let mut pm = Pixmap::new(400, 300).unwrap();
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, l, 1.0));
            let dark = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|c| c.alpha() > 128 && c.red() < 60);
            let rows: Vec<u32> = (0..300).filter(|y| (0..400).any(|x| dark(x, *y))).collect();
            let cols: Vec<u32> = (0..400).filter(|x| (0..300).any(|y| dark(*x, y))).collect();
            (rows, cols)
        };
        let (rows, cols) = ink(&at("Atlantic\nOcean", false));
        let (one_rows, one_cols) = ink(&at("AtlanticOcean", false));
        // Two bands of ink with a gap between, each the height of one line.
        let bands = rows.windows(2).filter(|w| w[1] > w[0] + 1).count() + 1;
        assert_eq!(bands, 2, "rows with ink: {rows:?}");
        let span = |v: &[u32]| v.last().copied().unwrap_or(0).saturating_sub(v.first().copied().unwrap_or(0));
        assert!(span(&rows) > span(&one_rows) * 3 / 2, "taller than one line");
        assert!(span(&cols) < span(&one_cols) * 3 / 4, "narrower than the lines run together");
        // Lines start at the block's left, the block centred on the point.
        let (_, alone) = ink(&at("Atlantic", false));
        assert!(cols.first().zip(alone.first()).is_some_and(|(a, b)| a.abs_diff(*b) <= 2), "the longer line keeps its place");
        // As wide as the widest line, as tall as its lines; a trailing newline is an empty line.
        assert_eq!(text::spaced_block_width("ab\ncdef", 10.0, text::Face::default(), 0.0), text::measure("cdef", 10.0, false));
        // Text drawn on one line (a table cell, a chart's name) is still measured whole, so it is
        // cut to its column as it is drawn.
        assert_eq!(text::measure("ab\ncdef", 10.0, false), text::measure("abcdef", 10.0, false));
        assert_eq!((text::line_count("a"), text::line_count("a\nb"), text::line_count("a\n")), (1, 2, 2));
        assert_eq!(text::line_count(&"\n".repeat(10_000)), 200, "lines are bounded");
        // The collision box spaces its lines as they are drawn, a line pitch apart, not one
        // line's height (1.25 × size) each: a label whose top is just past where two such
        // heights would end, but still over the drawn second line, is left out.
        assert!((text::block_height("a\nb\nc", 20.0) - text::block_height("a", 20.0) - 2.0 * text::line_pitch(20.0)).abs() < 1e-3);
        let one_line = 20.0 * 1.25;
        let (old_bottom, gap) = (150.0 + one_line, 2.0);
        let below = PlacedLabel { y: old_bottom + gap + one_line / 2.0, ..at("Below", false) };
        let p = place_labels(vec![(below, 0.0, (1, 0, 0, 0))], vec![at("Atlantic\nOcean", false)], 400.0, 300.0, false);
        assert!(p.labels.iter().all(|l| l.text != "Below"), "placed over the second line");
        // The selection frame goes round both lines.
        let mut pm = Pixmap::new(400, 300).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| text::draw(c, &at("Atlantic\nOcean", true), 1.0));
        let cyan = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|c| c.alpha() > 200 && c.red() < 60 && c.green() > 180 && c.blue() > 200);
        let framed: Vec<u32> = (0..300).filter(|y| (0..400).any(|x| cyan(x, *y))).collect();
        assert!(framed.first().zip(rows.first()).is_some_and(|(f, r)| f < r), "frame above the first line");
        assert!(framed.last().zip(rows.last()).is_some_and(|(f, r)| f > r), "frame below the last line");
    }

    /// A text graphic's lines are aligned in their block, slanted and letter-spaced as it says
    /// (#535), in an image as on screen; plain labels are drawn as before.
    #[test]
    fn a_text_graphic_is_drawn_aligned_slanted_and_spaced() {
        let at = |text: &str| PlacedLabel { y: 150.0, size: 20.0, ..label(text, 200.0, None, 0.0) };
        // Each band of ink (a line) as (top, bottom, left, right), top to bottom.
        let bands = |l: &PlacedLabel| {
            let mut pm = Pixmap::new(400, 300).unwrap();
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, l, 1.0));
            let dark = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|c| c.alpha() > 128 && c.red() < 60);
            let rows: Vec<u32> = (0..300).filter(|y| (0..400).any(|x| dark(x, *y))).collect();
            let mut out: Vec<(u32, u32, u32, u32)> = Vec::new();
            for y in rows {
                let cols: Vec<u32> = (0..400).filter(|x| dark(*x, y)).collect();
                let (lo, hi) = (cols.first().copied().unwrap_or(0), cols.last().copied().unwrap_or(0));
                match out.last_mut() {
                    Some(b) if y == b.1 + 1 => *b = (b.0, y, b.2.min(lo), b.3.max(hi)),
                    _ => out.push((y, y, lo, hi)),
                }
            }
            out
        };
        // Lines of clearly different widths, so where the short one sits shows its alignment.
        let two = "North Atlantic\nOcean";
        // Left, as labels have always been: both lines start at the block's left.
        let left = bands(&at(two));
        assert_eq!(left.len(), 2);
        assert!(left[0].2.abs_diff(left[1].2) <= 2, "left: {left:?}");
        // Centred: the short line sits in the middle of the long one; right: their right edges meet.
        let centred = bands(&PlacedLabel { line_align: TextAlign::Center, ..at(two) });
        let (a, b) = (centred[0], centred[1]);
        let gap = |x: u32, y: u32| i64::from(x) - i64::from(y);
        assert!((gap(b.2, a.2) - gap(a.3, b.3)).abs() <= 3, "centred: {centred:?}");
        assert!(b.2 > a.2 + 20, "the short line moved in: {centred:?}");
        let right = bands(&PlacedLabel { line_align: TextAlign::Right, ..at(two) });
        assert!(right[0].3.abs_diff(right[1].3) <= 2, "right: {right:?}");
        // The block stays centred on its point whichever way its lines are aligned.
        for b in [&left, &centred, &right] {
            let (l, r) = (b.iter().map(|x| x.2).min().unwrap_or(0), b.iter().map(|x| x.3).max().unwrap_or(0));
            assert!(((l + r) as f32 / 2.0 - 200.0).abs() <= 3.0, "block centred at {}", (l + r) / 2);
        }
        // Letter-spaced: wider by the spacing between each letter, still centred; measured so.
        let plain = bands(&at("Spaced"))[0];
        let spaced = PlacedLabel { spacing: 6.0, ..at("Spaced") };
        let wide = bands(&spaced)[0];
        let grew = (gap(wide.3, wide.2) - gap(plain.3, plain.2)) as f32;
        assert!((grew - 5.0 * 6.0 * 1.33).abs() <= 3.0, "grew {grew}");
        // Placed as the map view lays it out: its advance and the spacing between its letters (5
        // gaps in "Spaced"), not its ink; a slant doesn't widen it either.
        let added = text::label_width(&spaced) - text::label_width(&at("Spaced"));
        assert!((added - 5.0 * 6.0 * 1.33).abs() < 0.01, "added {added}");
        assert_eq!(text::label_width(&PlacedLabel { italic: true, ..at("Slant") }), text::label_width(&at("Slant")));
        // Spaced tighter than its letters are wide, it is still no less than nothing.
        assert!(text::label_width(&PlacedLabel { spacing: -5.0, size: 4.0, ..at("iiiiii") }) >= 0.0);
        // Slanted: an upright stem leans right at the top.
        let stem = |italic: bool| {
            let mut pm = Pixmap::new(400, 300).unwrap();
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, &PlacedLabel { italic, size: 60.0, ..at("l") }, 1.0));
            let dark = |x: u32, y: u32| pm.pixel(x, y).is_some_and(|c| c.alpha() > 128);
            let rows: Vec<u32> = (0..300).filter(|y| (0..400).any(|x| dark(x, *y))).collect();
            let mid = |y: u32| {
                let c: Vec<u32> = (0..400).filter(|x| dark(*x, y)).collect();
                (c.first().copied().unwrap_or(0) + c.last().copied().unwrap_or(0)) as i64 / 2
            };
            mid(rows.first().copied().unwrap_or(0) + 2) - mid(rows.last().copied().unwrap_or(0).saturating_sub(2))
        };
        assert!(stem(false).abs() <= 1 && stem(true) >= 6, "lean: upright {}, italic {}", stem(false), stem(true));
        // A text graphic's fields reach the label; a plain one's are neutral.
        let mut m = Map::new("Map");
        let id = m.add_graphics("Graphics");
        let p = Coord::new(2.35, 48.85);
        if let Some(l) = m.layer_mut(id) {
            let field = |name: &str| l.dataset.field_index(name).unwrap();
            let (fi, fa, fs) = (field("italic"), field("align"), field("letter_spacing"));
            let mut attrs = vec![Value::Null; l.dataset.fields.len()];
            attrs[0] = Value::Text("text".into());
            attrs[1] = Value::Text("Styled".into());
            (attrs[fi], attrs[fa], attrs[fs]) = (Value::Bool(true), Value::Text("right".into()), Value::Float(4.0));
            l.dataset.push(Some(Geometry::Point(p)), attrs);
            l.dataset.push(Some(Geometry::Point(Coord::new(2.45, 48.80))), vec![Value::Text("text".into()), Value::Text("Plain".into())]);
        }
        let camera = Camera { center: lonlat_to_merc(p), res: 5000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let get = |t: &str| r.labels.iter().find(|l| l.text == t).map(|l| (l.italic, l.line_align, l.spacing));
        assert_eq!(get("Styled"), Some((true, TextAlign::Right, 4.0)));
        assert_eq!(get("Plain"), Some((false, TextAlign::Left, 0.0)));
    }

    #[test]
    fn degenerate_views_do_not_panic() {
        let mut m = Map::new("Map");
        for (w, h) in [(0.0, 0.0), (1e9, 1e9), (f64::NAN, 3.0)] {
            let view = View { width: w, height: h, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
            let _ = render(&mut m, &view);
        }
    }

    /// The world sample the golden pixmap test renders.
    fn sample_world() -> Map {
        let mut m = Map::new("Map");
        for (name, text) in [
            ("Countries", sample_data::COUNTRIES),
            ("Rivers", sample_data::RIVERS),
            ("Lakes", sample_data::LAKES),
            ("Cities", sample_data::CITIES),
        ] {
            if let Some(d) = world_dataset(name, text) {
                m.add_dataset(d);
            }
        }
        m
    }

    fn fnv1a(data: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in data {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Golden hash of the sample world render: a byte-lock proving the GPU-backend refactor
    /// (Backend/RenderOutput plumbing) never changed the CPU path's output. tiny-skia is
    /// deterministic IEEE f32 with no platform fast-math, so the hash should hold everywhere;
    /// if a platform or a tiny-skia bump ever disagrees (CI runs Linux/macOS/Windows), convert
    /// this to a handful of sampled pixels rather than deleting the lock.
    #[test]
    fn world_atlas_pixmap_is_byte_stable() {
        let mut m = sample_world();
        let view = View { width: 800.0, height: 500.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let r = render(&mut m, &view).expect("render");
        assert_eq!(r.pixmap.data().len(), 800 * 500 * 4);
        let h = fnv1a(r.pixmap.data());
        // Point markers are stamped from sprites at quarter-pixel offsets (the cities' anti-aliased
        // edges moved by up to an eighth of a pixel); nothing else changed this frame.
        assert_eq!(h, 0x89e2_f6ec_5589_a46e, "golden pixmap hash changed: {h:#x}");
    }

    /// #1067: a frame large enough to draw its layers in bands comes out the same, byte for byte,
    /// whatever the user's thread setting: countries, rivers and lakes crossing bands, city
    /// markers stamped from sprites, and a dense layer of tiny squares drawn as pixels.
    #[test]
    fn a_large_frame_is_the_same_on_one_thread_or_many() {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = rustgis_data::threads::set_max(None);
            }
        }
        let _restore = Restore;
        let mut m = sample_world();
        let mut d = Dataset::new("dense", GeometryType::Polygon, vec![]);
        for i in 0..20_000 {
            let (x, y, s) = (-10.0 + f64::from(i % 200) * 0.2, 35.0 + f64::from(i / 200) * 0.2, 0.05 + f64::from(i % 7) * 0.03);
            d.push(
                Some(Geometry::Polygon(vec![vec![vec![
                    Coord::new(x, y),
                    Coord::new(x + s, y),
                    Coord::new(x + s, y + s),
                    Coord::new(x, y + s),
                    Coord::new(x, y),
                ]]])),
                vec![],
            );
        }
        m.add_dataset(d);
        let europe = lonlat_to_merc(Coord::new(10.0, 48.0));
        let view = View {
            width: 1200.0,
            height: 1000.0,
            pixels_per_point: 1.0,
            camera: Camera { center: europe, res: 2500.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        assert!(bands::applies(1200, 1000));
        let mut draw = |threads: usize| {
            rustgis_data::threads::set_max(Some(threads)).unwrap();
            render(&mut m, &view).expect("render").pixmap
        };
        // (On a machine with one core both are one thread; `bands::tests` draws on several anyway.)
        let one = draw(1);
        assert!(one.data() == draw(6).data(), "six threads drew other pixels than one");
    }

    fn square_layer(m: &mut Map, name: &str, x: f64, y: f64, s: f64) -> u32 {
        let mut d = Dataset::new(name, GeometryType::Polygon, vec![]);
        d.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(x, y),
                Coord::new(x + s, y),
                Coord::new(x + s, y + s),
                Coord::new(x, y + s),
            ]]])),
            vec![],
        );
        m.add_dataset(d)
    }

    fn cmd_kinds(scene: &gpu_scene::GpuScene) -> Vec<&'static str> {
        scene
            .cmds
            .iter()
            .map(|c| match c {
                gpu_scene::DrawCmd::Mesh { .. } => "mesh",
                gpu_scene::DrawCmd::Points { .. } => "points",
                gpu_scene::DrawCmd::Extrusion { .. } => "extrusion",
                gpu_scene::DrawCmd::Image { .. } => "image",
                gpu_scene::DrawCmd::Tiles { .. } => "tiles",
                gpu_scene::DrawCmd::LiveTiles { .. } => "live tiles",
                gpu_scene::DrawCmd::TileMeshes { .. } => "tile meshes",
            })
            .collect()
    }

    #[test]
    fn gpu_backend_builds_scene_for_flat_world() {
        let mut m = sample_world();
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "Cities") {
            l.labels.enabled = true;
        }
        let view = View { width: 800.0, height: 500.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.iter().filter(|k| **k == "mesh").count() >= 2, "countries/lakes/rivers as meshes: {kinds:?}");
        assert!(kinds.contains(&"points"), "cities as marker instances: {kinds:?}");
        // The label channel is identical to the CPU render's.
        let mut m2 = sample_world();
        if let Some(l) = m2.layers.iter_mut().find(|l| l.name == "Cities") {
            l.labels.enabled = true;
        }
        let cpu = render(&mut m2, &view).expect("cpu");
        assert_eq!(scene.labels.len(), cpu.labels.len());
        assert_eq!(scene.labels.first().map(|l| l.text.as_str()), cpu.labels.first().map(|l| l.text.as_str()));
    }

    #[test]
    fn gpu_backend_draws_a_layer_too_dense_to_mesh_on_the_cpu() {
        // 72,900 triangles about a pixel across: tessellated with outlines they'd pass
        // MAX_LAYER_VERTICES, so that layer alone is drawn on the CPU (splatted), never meshed.
        let mut m = Map::new("Map");
        square_layer(&mut m, "sparse", 0.0, -2.0, 1.0);
        let mut d = Dataset::new("dense", GeometryType::Polygon, vec![]);
        for i in 0..270 {
            for j in 0..270 {
                let (x, y) = (i as f64 * 0.01, j as f64 * 0.01);
                let ring = vec![Coord::new(x, y), Coord::new(x + 0.008, y), Coord::new(x, y + 0.008)];
                d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
        }
        m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(1.35, 0.5)), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"image"), "the dense layer as a CPU picture: {kinds:?}");
        assert!(kinds.contains(&"mesh"), "the sparse layer stays a mesh: {kinds:?}");
        for c in &scene.cmds {
            if let gpu_scene::DrawCmd::Mesh { vertices, .. } = c {
                assert!(vertices.len() <= mesh::MAX_LAYER_VERTICES, "{} vertices", vertices.len());
            }
        }
    }

    /// A layer past `MAX_LAYER_VERTICES` whose tiles each keep to `MAX_TILE_VERTICES` meshes,
    /// from what the scene's budget has left, instead of being drawn on the CPU.
    #[test]
    fn gpu_backend_meshes_a_layer_past_its_own_limit_in_tiles_within_theirs() {
        // 72,900 stroked triangles a few pixels across, over about 1,500 × 1,200 pixels.
        let mut m = Map::new("Map");
        let mut d = Dataset::new("spread", GeometryType::Polygon, vec![]);
        for i in 0..270 {
            for j in 0..270 {
                let (x, y) = (f64::from(i) * 0.05, f64::from(j) * 0.04);
                let ring = vec![Coord::new(x, y), Coord::new(x + 0.03, y), Coord::new(x, y + 0.03)];
                d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
        }
        m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(6.75, 5.4)), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 1600.0, height: 1300.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(!kinds.contains(&"image"), "no CPU picture: {kinds:?}");
        let meshes: Vec<usize> = scene
            .cmds
            .iter()
            .filter_map(|c| match c {
                gpu_scene::DrawCmd::Mesh { vertices, .. } => Some(vertices.len()),
                _ => None,
            })
            .collect();
        assert!(meshes.len() > 4, "in tiles: {}", meshes.len());
        assert!(meshes.iter().sum::<usize>() > mesh::MAX_LAYER_VERTICES, "past a layer's own limit: {}", meshes.iter().sum::<usize>());
        assert!(meshes.iter().all(|v| *v <= mesh::MAX_TILE_VERTICES), "each tile within its own: {meshes:?}");
    }

    /// A tilted view of a layer too dense for one mesh a band is a GPU scene still: each band cuts
    /// it into tiles of its own ground, each tile touching that ground, the bands sharing the
    /// scene's budget.
    #[test]
    fn a_tilted_view_cuts_each_bands_layers_into_tiles_of_its_ground() {
        // 160,000 stroked triangles a few pixels across.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("spread", GeometryType::Polygon, vec![]);
        for i in 0..400 {
            for j in 0..400 {
                let (x, y) = (f64::from(i) * 0.03, f64::from(j) * 0.03);
                let ring = vec![Coord::new(x, y), Coord::new(x + 0.02, y), Coord::new(x, y + 0.02)];
                d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
        }
        m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(6.0, 11.0)), res: 700.0, bearing: 10.0, pitch: 60.0 };
        let view = View { width: 1600.0, height: 1000.0, pixels_per_point: 1.0, camera, sky: false };
        let bands = view.camera.tilt_bands(view.width, view.height);
        TILTED_MESHED.set(None);
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("a GPU scene") };
        assert!(!cmd_kinds(&scene).contains(&"image"), "no CPU picture: {:?}", cmd_kinds(&scene));
        // Each band's meshes, told apart by the depth they are clipped to at their far edge.
        let mut per_band = vec![0usize; bands.len()];
        let mut tiles = 0;
        for (c, clip) in scene.cmds.iter().zip(&scene.clips) {
            let gpu_scene::DrawCmd::Mesh { origin, vertices, square, .. } = c else { continue };
            let i = if clip.depth[1] == f32::MAX {
                bands.len() - 1
            } else {
                bands.iter().position(|b| b.depth.1 as f32 == clip.depth[1]).expect("a band's clip")
            };
            per_band[i] += vertices.len();
            let Some([x0, y0, x1, y1]) = square else { continue };
            tiles += 1;
            let e =
                Extent::new(origin[0] + f64::from(*x0), origin[1] + f64::from(*y0), origin[0] + f64::from(*x1), origin[1] + f64::from(*y1));
            // On its ground, or within the room a pan of the kept scene takes past it.
            let room = band_pan_room(view.width, view.height, view.camera.res);
            let near = Extent::new(e.min_x - room, e.min_y - room, e.max_x + room, e.max_y + room);
            assert!(bands[i].ground_touches(&near), "band {i}'s tile {e:?} on its ground");
        }
        assert!(per_band.iter().any(|v| *v > mesh::MAX_LAYER_VERTICES), "a band past one mesh's limit: {per_band:?}");
        assert!(tiles > bands.len(), "in tiles: {tiles}");
        // The bands' meshes are counted together, against the scene's budget.
        assert_eq!(TILTED_MESHED.get(), Some(per_band.iter().sum::<usize>()));
    }

    /// At a steep pitch a far band's tiles are many times the layer's size, so a tile on its
    /// ground holds features far off it: a band meshes only the lines and polygons that reach its
    /// ground, and a band whose ground holds none of the layer meshes nothing.
    #[test]
    fn a_steep_views_far_bands_mesh_only_what_reaches_their_ground() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.graticule = false;
        // Stroked lines over a few kilometres around the view's centre.
        let mut d = Dataset::new("near", GeometryType::Polyline, vec![]);
        for i in 0..40 {
            let k = f64::from(i) * 0.001;
            d.push(
                Some(Geometry::Line(vec![vec![Coord::new(8.0 + k, 47.0), Coord::new(8.02 - k, 47.02), Coord::new(8.0, 47.01 + k * 0.2)]])),
                vec![],
            );
        }
        m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(8.01, 47.01)), res: 5.0, bearing: 0.0, pitch: 80.0 };
        let view = View { width: 1600.0, height: 1000.0, pixels_per_point: 1.0, camera, sky: false };
        let bands = view.camera.tilt_bands(view.width, view.height);
        assert!(bands.len() >= 4, "a steep view's bands: {}", bands.len());
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("a GPU scene") };
        let mut per_band = vec![0usize; bands.len()];
        for (c, clip) in scene.cmds.iter().zip(&scene.clips) {
            let gpu_scene::DrawCmd::Mesh { vertices, .. } = c else { continue };
            let i = if clip.depth[1] == f32::MAX {
                bands.len() - 1
            } else {
                bands.iter().position(|b| b.depth.1 as f32 == clip.depth[1]).expect("a band's clip")
            };
            per_band[i] += vertices.len();
        }
        // The lines' box, grown by the bands' margin and a kilometre (far past any stroke's reach
        // at these scales).
        let margin = BAND_EDGE_MARGIN * view.width.max(view.height) * view.camera.res;
        let lines = m.layers[0].extent_on(&m.flat(), rustgis_map::ExtentOf::All).padded(0.0, margin + 1_000.0);
        let on = |b: &rustgis_map::camera::Band| {
            b.ground_across(lines.min_y, lines.max_y).is_some_and(|(lo, hi)| lo <= lines.max_x && hi >= lines.min_x)
        };
        for (i, b) in bands.iter().enumerate() {
            let side = mesh_tiles::tile_side(b.camera.res).unwrap();
            assert!(on(b) || per_band[i] == 0, "band {i} ({side:.0} m tiles) meshes {} vertices off its ground", per_band[i]);
        }
        assert!(
            bands.iter().any(|b| !on(b) && mesh_tiles::tile_side(b.camera.res).unwrap() > lines.width()),
            "a far band whose tile holds the lines"
        );
        assert!(per_band.iter().sum::<usize>() > 0, "the near bands mesh the lines: {per_band:?}");
    }

    /// Each band of a steep view thins a dense layer at the level of its own scale: the layer
    /// keeps every band's level, so the next frame of the view thins nothing again.
    #[test]
    fn a_steep_views_bands_keep_each_level_they_thin() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.graticule = false;
        // Past `THIN_ABOVE` vertices: lines of fine zigzags, thinned at any of these levels, held
        // in a projected system (rows in longitude/latitude take display copies instead).
        let mut d = Dataset::new("dense", GeometryType::Polyline, vec![]);
        for i in 0..300 {
            let y = 46.0 + f64::from(i) * 0.01;
            let line = (0..1000).map(|j| Coord::new(6.0 + f64::from(j) * 0.004, y + if j % 2 == 0 { 0.0 } else { 1e-5 })).collect();
            d.push(Some(Geometry::Line(vec![line])), vec![]);
        }
        d.hold_in(rustgis_data::raster::Crs::Epsg(2056)).unwrap();
        m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(8.0, 47.0)), res: 20.0, bearing: 0.0, pitch: 80.0 };
        let view = View { width: 1600.0, height: 1000.0, pixels_per_point: 1.0, camera, sky: false };
        let bands = view.camera.tilt_bands(view.width, view.height);
        let levels: std::collections::BTreeSet<i32> =
            bands.iter().filter_map(|b| rustgis_map::lod::level(band_view(&view, b).lod_tolerance())).collect();
        assert!(levels.len() > 3, "more levels than a layer kept before: {levels:?}");
        let Some(RenderOutput::Gpu(_)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("a GPU scene") };
        let layer = &m.layers[0];
        for b in &bands {
            let tol = band_view(&view, b).lod_tolerance();
            assert!(!layer.thinned_cache(tol).same(layer.projected_cache()), "the level of a band at {:.0} m kept", b.camera.res);
        }
    }

    /// A stroke reaching less than a tile past its line is cut into tiles, but in a tilted view's
    /// band, where the shader widens it by its depth past a tile's side, its layer is one mesh:
    /// the band grows the stroke's reach by the depth of its far edge.
    #[test]
    fn a_tilted_bands_wide_stroke_reaches_as_far_as_the_shader_widens_it() {
        let line = Geometry::Line(vec![vec![Coord::new(-5.0, 0.0), Coord::new(5.0, 1.0)]]);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.graticule = false;
        let mut d = Dataset::new("wide", GeometryType::Polyline, vec![]);
        d.push(Some(line.clone()), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.5)), res: 2000.0, bearing: 0.0, pitch: 50.0 };
        let view = View { width: 1200.0, height: 900.0, pixels_per_point: 1.0, camera, sky: false };
        let bands = view.camera.tilt_bands(view.width, view.height);
        let near = band_view(&view, &bands[0]);
        let mpp = near.camera.res / near.pixels_per_point;
        let side = mesh_tiles::tile_side(mpp).expect("tiles");
        let grow = view.camera.res * bands[0].depth.1 / bands[0].camera.res;
        assert!(grow > 1.5, "{grow}");
        // A width reaching less than a side as tessellated, and past it widened.
        let symbol = |w: f32| Symbol { stroke_width: w, ..m.layers[0].symbol(0) };
        let reach = |w: f32| mesh::stroke_reach(&line, &symbol(w), false, near.pixels_per_point as f32, mpp);
        let w = (1..4000).map(|w| w as f32 * 0.5).find(|w| reach(*w) < side && reach(*w) * grow >= side * 1.05).expect("a width");
        let wide = symbol(w);
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(wide);
        }
        let tiled = |m: &mut Map, view: &View| {
            let Some(RenderOutput::Gpu(scene)) = render_backend(m, view, Backend::Gpu) else { panic!("a GPU scene") };
            let first = scene.cmds.iter().find_map(|c| match c {
                gpu_scene::DrawCmd::Mesh { square, .. } => Some(square.is_some()),
                _ => None,
            });
            first.expect("meshed")
        };
        // Flat at the near band's scale: in tiles.
        assert!(tiled(&mut m, &View { camera: Camera { pitch: 0.0, bearing: 0.0, ..near.camera }, ..near }), "flat: in tiles");
        // In the near band, widened: one mesh.
        assert!(!tiled(&mut m, &view), "tilted: one mesh");
    }

    /// A wide stroke past a tilted view's band's tiles, whose widening by depth brings it back over
    /// the band's ground, is meshed for that band (one mesh), not left out with its line.
    #[test]
    fn a_tilted_bands_stroke_from_past_its_tiles_is_meshed_where_it_widens_over_its_ground() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.graticule = false;
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.5)), res: 2000.0, bearing: 0.0, pitch: 50.0 };
        let view = View { width: 1200.0, height: 900.0, pixels_per_point: 1.0, camera, sky: false };
        let bands = view.camera.tilt_bands(view.width, view.height);
        let near = band_view(&view, &bands[0]);
        let mpp = near.camera.res / near.pixels_per_point;
        let side = mesh_tiles::tile_side(mpp).expect("tiles");
        let area = cull_extent(&near, GPU_CULL_MARGIN);
        let tiles = mesh_tiles::feature_area(&area, mpp).expect("tiles");
        let grow = view.camera.res * bands[0].depth.1 / bands[0].camera.res;
        // A level line half a tile past the band's tiles, up the view (north).
        let y = tiles.max_y + side / 2.0;
        let line = Geometry::Line(vec![vec![
            rustgis_geom::merc_to_lonlat(Coord::new(area.min_x, y)),
            rustgis_geom::merc_to_lonlat(Coord::new(area.max_x, y)),
        ]]);
        let mut d = Dataset::new("wide", GeometryType::Polyline, vec![]);
        d.push(Some(line.clone()), vec![]);
        let id = m.add_dataset(d);
        // Widened at least `grow` times, it reaches well past the band's cull.
        let symbol = |w: f32| Symbol { stroke_width: w, ..m.layers[0].symbol(0) };
        let reach = |w: f32| mesh::stroke_reach(&line, &symbol(w), false, near.pixels_per_point as f32, mpp);
        let w = (1..40_000).map(|w| w as f32 * 0.5).find(|w| reach(*w) * grow >= (y - area.max_y) * 1.2).expect("a width");
        let wide = symbol(w);
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(wide);
        }
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("a GPU scene") };
        // The view is one band, so every mesh is that band's.
        assert_eq!(bands.len(), 1, "{:?}", bands.iter().map(|b| b.depth).collect::<Vec<_>>());
        let first = scene.cmds.iter().find_map(|c| match c {
            gpu_scene::DrawCmd::Mesh { square, .. } => Some(square.is_none()),
            _ => None,
        });
        assert_eq!(first, Some(true), "the band meshes the stroke, as one mesh");
    }

    /// A turned or tilted view with a layer too dense to mesh is drawn on the CPU, as the CPU
    /// backend draws it, and the GPU frame tried first stops at that layer: the one above it is
    /// never meshed (#2540). Without it, the view stays a GPU scene.
    #[test]
    fn a_turned_or_tilted_view_stops_trying_the_gpu_at_a_layer_too_dense_to_mesh() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("dense", GeometryType::Polygon, vec![]);
        for i in 0..270 {
            for j in 0..270 {
                let (x, y) = (i as f64 * 0.01, j as f64 * 0.01);
                let ring = vec![Coord::new(x, y), Coord::new(x + 0.008, y), Coord::new(x, y + 0.008)];
                d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
        }
        let dense = m.add_dataset(d);
        // Added last, so on top: drawn after the dense layer.
        square_layer(&mut m, "sparse", 1.0, 0.2, 0.4);
        let at = lonlat_to_merc(Coord::new(1.35, 0.5));
        for (bearing, pitch) in [(30.0, 0.0), (0.0, 50.0), (20.0, 60.0)] {
            let camera = Camera { center: at, res: 1000.0, bearing, pitch };
            let view = View { width: 400.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
            MESHED.with(|m| m.borrow_mut().clear());
            let Some(RenderOutput::Cpu(gpu)) = render_backend(&mut m, &view, Backend::Gpu) else {
                panic!("turned {bearing}°, tilted {pitch}°: drawn on the CPU")
            };
            let meshed = MESHED.with(|m| m.borrow().clone());
            assert!(meshed.contains(&("dense".into(), true)), "turned {bearing}°, tilted {pitch}°: too dense: {meshed:?}");
            assert!(!meshed.iter().any(|(n, _)| n == "sparse"), "turned {bearing}°, tilted {pitch}°: went on: {meshed:?}");
            let cpu = render(&mut m, &view).expect("cpu");
            assert!(gpu.pixmap.data() == cpu.pixmap.data(), "turned {bearing}°, tilted {pitch}°: as the CPU draws it");
            // Without the dense layer, the view is a GPU scene with the sparse layer meshed.
            m.layer_mut(dense).expect("dense").visible = false;
            MESHED.with(|m| m.borrow_mut().clear());
            assert!(
                matches!(render_backend(&mut m, &view, Backend::Gpu), Some(RenderOutput::Gpu(_))),
                "turned {bearing}°, tilted {pitch}°: a GPU scene"
            );
            assert!(MESHED.with(|m| m.borrow().iter().any(|(n, _)| n == "sparse")));
            m.layer_mut(dense).expect("dense").visible = true;
        }
    }

    /// So does a turned one with a layer drawn on the CPU for another reason: markers too far
    /// apart for f32 from their origin, zoomed in all the way (a tilted view stands markers up,
    /// drawn otherwise). The layer above it is never meshed.
    #[test]
    fn a_turned_view_stops_trying_the_gpu_after_a_layer_drawn_on_the_cpu() {
        let mut m = Map::new("Map");
        // The world's outline is too far for f32 this far in as well: none.
        m.basemap = rustgis_map::Basemap::Blank;
        // One feature's markers about 5 km apart, one of them in a view of a few centimetres.
        let mut far = Dataset::new("far", GeometryType::Point, vec![]);
        far.push(Some(Geometry::MultiPoint(vec![Coord::new(1.0, 0.5), Coord::new(1.05, 0.5)])), vec![]);
        m.add_dataset(far);
        square_layer(&mut m, "near", 1.0, 0.5, 1e-7);
        let at = lonlat_to_merc(Coord::new(1.0, 0.5));
        let (bearing, pitch) = (30.0, 0.0);
        let camera = Camera { center: at, res: rustgis_map::camera::MIN_RES, bearing, pitch };
        let view = View { width: 400.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        MESHED.with(|m| m.borrow_mut().clear());
        let Some(RenderOutput::Cpu(gpu)) = render_backend(&mut m, &view, Backend::Gpu) else {
            panic!("turned {bearing}°, tilted {pitch}°: drawn on the CPU")
        };
        let meshed = MESHED.with(|m| m.borrow().clone());
        assert!(meshed.contains(&("far".into(), false)), "turned {bearing}°, tilted {pitch}°: tried: {meshed:?}");
        assert!(!meshed.iter().any(|(n, _)| n == "near"), "turned {bearing}°, tilted {pitch}°: went on: {meshed:?}");
        let cpu = render(&mut m, &view).expect("cpu");
        assert!(gpu.pixmap.data() == cpu.pixmap.data(), "turned {bearing}°, tilted {pitch}°: as the CPU draws it");
    }

    #[test]
    fn gpu_backend_interleaves_cpu_image_for_blended_layer() {
        let mut m = Map::new("Map");
        // Layers draw bottom-up: the last one in the list first.
        square_layer(&mut m, "a", 0.0, 0.0, 10.0);
        let b = square_layer(&mut m, "b", 20.0, 0.0, 10.0);
        square_layer(&mut m, "c", 40.0, 0.0, 10.0);
        if let Some(l) = m.layer_mut(b) {
            l.blend = rustgis_map::effects::Blend::Multiply;
        }
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        let last_image = kinds.iter().rposition(|k| *k == "image").expect("the blended layer's cpu image");
        assert!(kinds[..last_image].contains(&"mesh"), "a mesh below the blended layer: {kinds:?}");
        assert!(kinds[last_image + 1..].contains(&"mesh"), "a mesh above the blended layer: {kinds:?}");
    }

    /// On the GPU too a tile layer draws at its place among the map's layers (#808).
    #[test]
    fn gpu_backend_draws_tile_layers_at_their_place() {
        let mut m = Map::new("Map");
        m.graticule = false;
        let below = square_layer(&mut m, "below", 0.0, 0.0, 10.0);
        square_layer(&mut m, "above", 20.0, 0.0, 10.0);
        let mut t = rustgis_map::TileLayer::new("tiles", rustgis_map::TileKind::Raster, "https://example.invalid/{z}/{x}/{y}.png");
        t.over = Some(below);
        m.tiles.push(t);
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::GpuLive) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        let tiles = kinds.iter().position(|k| *k == "live tiles").expect("the tile layer");
        assert!(kinds[..tiles].contains(&"mesh") && kinds[tiles + 1..].contains(&"mesh"), "between the two layers: {kinds:?}");
    }

    #[test]
    fn gpu_backend_skips_the_spurious_image_for_hidden_tile_layers() {
        let mut m = sample_world();
        m.tiles.push(rustgis_map::TileLayer::new("hidden", rustgis_map::TileKind::Raster, "https://example.invalid/{z}/{x}/{y}.png"));
        for t in &mut m.tiles {
            t.visible = false;
        }
        let view = View { width: 800.0, height: 500.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(!scene.cmds.iter().any(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })), "hidden tiles must not emit an empty image");
    }

    /// The pictures a scene would hold with its see-through layers composited into the picture
    /// being drawn instead of drawn alone, as `Runs` counts them.
    #[test]
    fn runs_count_the_pictures_of_a_scene_without_layers_alone() {
        let alone = || std::sync::Arc::new(Pixmap::new(1, 1).expect("pixmap"));
        let (mut pm, mut cmds) = (Pixmap::new(1, 1).expect("pixmap"), Vec::new());
        // A picture, then two layers alone over it and a picture over them: one, as composited.
        let (mut dirty, mut runs) = (true, Runs::default());
        place_alone(&mut pm, &mut cmds, &mut dirty, &mut runs, alone(), 0.5);
        place_alone(&mut pm, &mut cmds, &mut dirty, &mut runs, alone(), 0.5);
        dirty = true;
        flush_acc(&mut pm, &mut cmds, &mut dirty, &mut runs);
        assert_eq!((cmds.len(), runs.count), (4, 1));
        // Ended by a layer that adds nothing (a mesh with nothing in view): a layer alone, then a
        // picture, are two.
        place_alone(&mut pm, &mut cmds, &mut dirty, &mut runs, alone(), 0.5);
        flush_acc(&mut pm, &mut cmds, &mut dirty, &mut runs);
        dirty = true;
        flush_acc(&mut pm, &mut cmds, &mut dirty, &mut runs);
        assert_eq!(runs.count, 3);
        // A flush with nothing drawn since counts nothing.
        flush_acc(&mut pm, &mut cmds, &mut dirty, &mut runs);
        assert_eq!(runs.count, 3);
    }

    #[test]
    fn gpu_backend_caps_image_commands_to_a_cpu_frame() {
        // More than four alternating CPU-only layers costs more full-screen uploads than a
        // plain CPU rasterization: the whole frame goes to the CPU backend.
        let build = |blends: usize| {
            let mut m = Map::new("Map");
            for i in 0..(blends * 2 + 1) {
                let id = square_layer(&mut m, &format!("l{i}"), i as f64 * 20.0, 0.0, 10.0);
                if i % 2 == 1
                    && let Some(l) = m.layer_mut(id)
                {
                    l.transparency = 50.0; // offscreen-composited → an image command each
                }
            }
            m
        };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let mut three = build(3);
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut three, &view, Backend::Gpu) else { panic!("3 blends stays gpu") };
        assert_eq!(scene.cmds.iter().filter(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })).count(), 3);
        let mut five = build(5);
        assert!(
            matches!(render_backend(&mut five, &view, Backend::Gpu), Some(RenderOutput::Cpu(_))),
            "5 blends falls back to the cpu frame"
        );
    }

    #[test]
    fn gpu_backend_appends_selection_highlight() {
        let mut m = Map::new("Map");
        let id = square_layer(&mut m, "s", 0.0, 0.0, 10.0);
        if let Some(l) = m.layer_mut(id) {
            l.selection = vec![0];
        }
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert_eq!(kinds.last(), Some(&"mesh"), "the highlight mesh follows the layer: {kinds:?}");
        assert!(kinds.iter().filter(|k| **k == "mesh").count() >= 2, "layer mesh + highlight mesh: {kinds:?}");
    }

    #[test]
    fn zoomed_in_past_f32_large_features_are_meshed_in_tiles_near_their_origins() {
        // A 10° square's west edge at the deepest zoom (#902): its vertices lie hundreds of km
        // from the view, which f32 can't hold to a pixel at a tenth of a millimetre per pixel
        // from one origin. Cut into tiles (#2541), each mesh holds only its tile's part, from the
        // tile's corner: the edge lies where it belongs, through the middle of the view.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        square_layer(&mut m, "s", 0.0, 40.0, 10.0);
        let mut camera = Camera::world();
        camera.center = rustgis_geom::lonlat_to_merc(Coord::new(0.0, 45.0));
        camera.res = rustgis_map::camera::MIN_RES;
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"mesh") && !kinds.contains(&"image"), "meshed: {kinds:?}");
        let map_per_px = rustgis_map::camera::MIN_RES;
        assert!(gpu_scene::f32_holds(gpu_scene::reach(&scene.cmds), map_per_px), "every tile within f32's reach");
        let mut west = f64::INFINITY;
        for c in &scene.cmds {
            if let gpu_scene::DrawCmd::Mesh { origin, vertices, square, .. } = c {
                assert!(square.is_some(), "a tile");
                west = vertices.iter().map(|v| origin[0] + f64::from(v.position[0])).fold(west, f64::min);
            }
        }
        assert!(west.abs() < map_per_px, "the edge where it belongs: {west}");

        // Zoomed out, the same square is cut into tiles too, and the scene says how far in it
        // holds: as far as a tile's side (and its outline's reach past it) from its corner.
        let mut camera = view.camera;
        camera.res = 1_000.0;
        let view = View { camera, ..view };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(cmd_kinds(&scene).contains(&"mesh"));
        let side = crate::mesh_tiles::tile_side(1_000.0).expect("tiles");
        let reach = gpu_scene::reach(&scene.cmds);
        assert!(reach >= side && reach < side * 1.01, "reach {reach} vs a tile's side {side}");

        // Tilted, its bands (each drawn as a flat view for the shader to tilt) cut it into tiles
        // too, each band of its own ground.
        let view = View { camera: Camera { pitch: 45.0, ..camera }, ..view };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(scene.tilt.is_some() && cmd_kinds(&scene).contains(&"mesh"), "a tilted scene: {:?}", cmd_kinds(&scene));
        assert!(scene.cmds.iter().any(|c| matches!(c, gpu_scene::DrawCmd::Mesh { square: Some(_), .. })), "tiles in a tilted view");
    }

    #[test]
    fn gpu_scene_carries_backdrop_as_clear_color_and_no_image_for_pure_vectors() {
        let mut m = sample_world();
        let view = View { width: 800.0, height: 500.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(
            !scene.cmds.iter().any(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })),
            "a pure-vector scene must carry no CPU image (it would poison the camera fast path): {} cmds",
            scene.cmds.len()
        );
        let (water, ..) = m.basemap.palette();
        assert_eq!(scene.clear, mesh::premul(water), "the clear colour is the basemap's water");
    }

    /// A blank basemap's paper colour (#2532) is the flat view's canvas on the CPU and the GPU's
    /// clear colour, a tilted view's sky and fog as it is, and the light space around a globe;
    /// another basemap leaves it unused.
    #[test]
    fn a_blank_paper_colour_is_the_canvas_the_clear_colour_and_the_sky() {
        let cream = Rgba::rgb(0xF1, 0xEA, 0xDF);
        let mut m = Map::new("Map");
        (m.basemap, m.graticule, m.paper) = (rustgis_map::Basemap::Blank, false, Some(cream));
        let view = View { width: 200.0, height: 120.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let pm = render(&mut m, &view).unwrap().pixmap;
        let p = pm.pixel(5, 5).unwrap();
        assert_eq!((p.red(), p.green(), p.blue(), p.alpha()), (0xF1, 0xEA, 0xDF, 255));
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert_eq!(scene.clear, mesh::premul(cream));
        assert_eq!(tilt_sky(&m), (cream, cream), "no white mixed in");
        // A globe's light space (exports, a publication's locator) is the paper too; the
        // interactive view keeps its dark sky.
        m.projection = rustgis_map::Projection::Globe;
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 200_000.0, bearing: 0.0, pitch: 0.0 };
        let corner = |m: &mut Map, sky: bool| {
            let pm = render(m, &View { camera, sky, ..view }).unwrap().pixmap;
            let p = pm.pixel(2, 2).unwrap();
            Rgba::rgb(p.red(), p.green(), p.blue())
        };
        assert_eq!(corner(&mut m, false), cream, "a globe on the paper");
        assert_eq!(corner(&mut m, true), globe_space(true), "the view's sky");
        m.projection = rustgis_map::Projection::default();
        m.paper = Some(Rgba::new(0xF1, 0xEA, 0xDF, 0));
        assert_eq!((m.palette().0, tilt_sky(&m).0), (cream, cream), "a file's translucent paper is drawn opaque");
        m.paper = None;
        let white = Rgba::rgb(0xFF, 0xFF, 0xFF);
        assert_eq!(m.palette().0, white, "without a colour, blank stays white");
        m.paper = Some(cream);
        m.basemap = rustgis_map::Basemap::Paper;
        assert_eq!(m.palette(), m.basemap.palette(), "another basemap keeps its own colours");
        assert_ne!(tilt_sky(&m).0, cream);
    }

    #[test]
    fn a_coarse_globe_drape_keeps_point_symbols_their_size() {
        // A drape over its size limit gets fewer pixels, not a coarser scale: a marker sized in
        // points covers as much ground as in a full-density drape, so it doesn't grow on the
        // globe while it moves.
        let mut m = Map::new("Map");
        m.projection = rustgis_map::Projection::Globe;
        let mut d = Dataset::new("pts", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
                fill: Rgba::rgb(0, 255, 0),
                stroke: Rgba::rgb(0, 255, 0),
                stroke_width: 0.0,
                size: 20.0,
                marker: rustgis_map::Marker::Circle,
            });
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: true };
        let boxes = [Extent::new(-60.0, -60.0, 60.0, 60.0)];
        // The marker's width in metres along the equator.
        let mut width = |max_side: u32| {
            let p = render_globe_drape(&mut m, &view, &boxes, max_side);
            let p = p.first().expect("a picture");
            let row = p.pixmap.height() / 2;
            let green = (0..p.pixmap.width()).filter(|&x| p.pixmap.pixel(x, row).is_some_and(|c| c.green() > 200 && c.red() < 100)).count();
            (green as f64 * p.merc.width() / f64::from(p.pixmap.width()), p.merc.width() / f64::from(p.pixmap.width()))
        };
        let (sharp, _) = width(4096);
        let (coarse, px) = width(128);
        assert!(px > 4.0 * 20_000.0, "the size limit should coarsen the picture ({px} m per pixel)");
        assert!(sharp > 0.0 && (coarse - sharp).abs() <= 2.0 * px, "a coarse drape drew the marker {coarse} m wide, not {sharp} m");
        assert_eq!(m.projection, rustgis_map::Projection::Globe);
    }

    #[test]
    fn gpu_backend_skips_non_finite_stroke_widths() {
        // A hostile symbol state (NaN stroke width) must not put NaN vertices on the GPU:
        // the line's stroke is skipped, the rest of the scene is unaffected.
        let mut m = Map::new("Map");
        let mut d = Dataset::new("l", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-50.0, 0.0), Coord::new(50.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
                fill: rustgis_map::Rgba::rgb(0, 0, 200),
                stroke: rustgis_map::Rgba::rgb(0, 0, 200),
                stroke_width: f32::NAN,
                size: 0.0,
                marker: rustgis_map::Marker::Circle,
            });
        }
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        for c in &scene.cmds {
            if let gpu_scene::DrawCmd::Mesh { vertices, .. } = c {
                assert!(vertices.iter().all(|v| v.position[0].is_finite() && v.position[1].is_finite() && v.stroke_px.is_finite()));
            }
        }
    }

    #[test]
    fn gpu_backend_handles_non_finite_geometry_without_panicking() {
        // A polygon with a NaN vertex (hostile file): the GPU drops the point (lyon's path
        // builder panics on NaN — never feed it), the healthy layer still tessellates, and
        // the frame completes like the CPU's.
        let build = || {
            let mut m = Map::new("Map");
            let mut d = Dataset::new("bad", GeometryType::Polygon, vec![]);
            d.push(
                Some(Geometry::Polygon(vec![vec![vec![
                    Coord::new(0.0, 0.0),
                    Coord::new(10.0, f64::NAN),
                    Coord::new(10.0, 10.0),
                    Coord::new(0.0, 10.0),
                ]]])),
                vec![],
            );
            m.add_dataset(d);
            square_layer(&mut m, "good", 30.0, 0.0, 10.0);
            m
        };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        let mut gm = build();
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut gm, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(cmd_kinds(&scene).contains(&"mesh"), "the healthy layer tessellated");
        let mut cm = build();
        assert!(render(&mut cm, &view).is_some(), "cpu frame completes too");
    }

    #[test]
    fn gpu_backend_falls_back_for_globe_and_effects() {
        let mut m = sample_world();
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
        m.projection = rustgis_map::Projection::Globe;
        assert!(matches!(render_backend(&mut m, &view, Backend::Gpu), Some(RenderOutput::Cpu(_))), "globe stays on the CPU renderer");
        m.projection = rustgis_map::Projection::WebMercator;
        m.view.effects.vignette = true;
        assert!(matches!(render_backend(&mut m, &view, Backend::Gpu), Some(RenderOutput::Cpu(_))), "view effects stay on the CPU renderer");
    }

    #[test]
    fn deep_zoom_on_the_coast_does_not_panic() {
        // Zoomed in to millimetres on a coastline, the land polygon's far vertices were billions
        // of pixels away, and the rasteriser indexed past its buffer.
        let mut m = Map::new("Map");
        for res in [0.05, 0.008, 0.001, 1e-5] {
            let camera = Camera { center: lonlat_to_merc(Coord::new(-122.2585, 37.8719)), res, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 1600.0, height: 1000.0, pixels_per_point: 1.0, camera, sky: false };
            assert!(render(&mut m, &view).is_some(), "{res}");
        }
    }

    #[test]
    fn clips_rings_and_lines_to_a_box() {
        let b = Extent { min_x: 0.0, min_y: 0.0, max_x: 10.0, max_y: 10.0 };
        // A square far bigger than the box clips to the box.
        let big = [(-1e9, -1e9), (1e9, -1e9), (1e9, 1e9), (-1e9, 1e9)];
        let c = clip_ring(&big, &b);
        assert_eq!(c.len(), 4);
        assert!(c.iter().all(|p| (p.0 == 0.0 || p.0 == 10.0) && (p.1 == 0.0 || p.1 == 10.0)), "{c:?}");
        // One wholly outside clips away; one inside is kept as it is.
        assert!(clip_ring(&[(20.0, 20.0), (30.0, 20.0), (30.0, 30.0)], &b).is_empty());
        let inside = [(1.0, 1.0), (5.0, 1.0), (5.0, 5.0)];
        assert_eq!(clip_ring(&inside, &b), inside.to_vec());
        // A line in and out of the box comes back as its two parts inside.
        let parts = clip_line(&[(-5.0, 2.0), (5.0, 2.0), (5.0, 20.0), (8.0, 20.0), (8.0, 5.0), (15.0, 5.0)], &b);
        assert_eq!(parts, vec![(5.0, vec![(0.0, 2.0), (5.0, 2.0), (5.0, 10.0)]), (41.0, vec![(8.0, 10.0), (8.0, 5.0), (10.0, 5.0)])]);
        assert!(clip_line(&[(-5.0, -5.0), (-1.0, 20.0)], &b).is_empty());
    }

    /// Tilted markers keep their point layer even when the caller is drawing another layer.
    #[test]
    fn tilted_character_markers_report_their_own_layer() {
        approximations::layer(None);
        let _ = approximations::take();
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        for name in ["First points", "Second points"] {
            let mut data = Dataset::new(name, GeometryType::Point, vec![]);
            data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
            let id = map.add_dataset(data);
            let symbol = Symbol {
                fill: Rgba::rgb(200, 60, 30),
                stroke: Rgba::rgb(20, 20, 20),
                stroke_width: 1.0,
                size: 12.0,
                marker: Marker::Char(rustgis_map::Glyph::new('\u{10ffff}', "")),
            };
            map.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol);
        }
        let view = View {
            width: 120.0,
            height: 80.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 50.0 },
            sky: false,
        };
        assert_eq!(upright_markers(&mut map, &view, 0.0).len(), 2);
        approximations::layer(Some("Outer"));
        let mut image = Pixmap::new(120, 80).unwrap();
        crate::canvas::with_canvas(&mut image, |canvas| {
            let markers = upright_markers_with(&mut map, &view, 0.0, &Env::default());
            markers_tilted(&map, &markers, &view, canvas)
        });
        approximations::missing_glyphs(['\u{10fffe}']);
        approximations::layer(None);
        let notices = approximations::take();
        for name in ["First points", "Second points"] {
            assert!(notices.iter().any(|n| n.starts_with(name) && n.contains("U+10FFFF")), "{notices:?}");
        }
        assert!(notices.iter().any(|n| n.starts_with("Outer") && n.contains("U+10FFFE")), "{notices:?}");
        assert_eq!(notices.len(), 3);
    }

    /// The settled tilted view's upright markers on a map of one point layer: the marker drawn by
    /// `markers_tilted` alone, on transparent pixels. `at` is the point in Web Mercator metres.
    fn upright_frame(view: &View, at: Coord, marker: Marker, size: f32, transparency: f32, selected: bool) -> (Pixmap, Map) {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("pts", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(rustgis_geom::merc_to_lonlat(at))), vec![]);
        let id = m.add_dataset(d);
        let symbol = Symbol { fill: Rgba::rgb(255, 0, 0), stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, size, marker };
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol);
        m.layer_mut(id).unwrap().transparency = transparency;
        m.layer_mut(id).unwrap().selection = if selected { vec![0] } else { vec![] };
        let mut image = Pixmap::new(view.width as u32, view.height as u32).unwrap();
        crate::canvas::with_canvas(&mut image, |canvas| {
            let markers = upright_markers_with(&mut m, view, 0.0, &Env::default());
            markers_tilted(&m, &markers, view, canvas)
        });
        (image, m)
    }

    /// A solid image of one colour (RGBA).
    fn solid_png(w: u32, h: u32, [r, g, b, a]: [u8; 4]) -> rustgis_map::Picture {
        use base64::Engine;
        let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
        rustgis_map::Picture::new(&base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap()))
    }

    /// A point marker standing up in a tilted view is drawn while any of it is in the view, not
    /// only while the point it stands on is: a tall image is centred on it and reaches far from
    /// it, a large shape reaches round it.
    #[test]
    fn an_upright_marker_is_drawn_while_any_of_it_is_in_the_tilted_view() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        // `v` px down the view from its centre, at the centre's scale: 175 is 18 px past the 5 %
        // margin round the ground the view shows, and about 66 px under its bottom edge.
        let rows = |marker, size, v: f64| {
            let (image, _) = upright_frame(&view, Coord::new(0.0, -v * 1000.0), marker, size, 0.0, false);
            let red = |p: tiny_skia::PremultipliedColorU8| p.red() > 200 && p.green() < 60 && p.blue() < 60 && p.alpha() > 200;
            (0..200).filter(|y| (0..200).any(|x| image.pixel(x, *y).is_some_and(red))).count()
        };
        // An image ten times as tall as wide, 10 pt wide: some 190 px tall there, centred on its point.
        let tall = Marker::Picture(solid_png(4, 40, [255, 0, 0, 255]));
        assert!(rows(tall, 10.0, 100.0) > 20, "its point in the margin: the image shows");
        assert!(rows(tall, 10.0, 175.0) > 20, "its point past the margin and its body in the view: it shows");
        let square = Marker::Picture(solid_png(4, 4, [255, 0, 0, 255]));
        assert_eq!(rows(square, 10.0, 175.0), 0, "all of it under the edge: nothing");
        assert!(rows(Marker::Circle, 100.0, 175.0) > 20, "a large shape whose centre is past the margin and whose edge is in the view");
        assert_eq!(rows(Marker::Circle, 10.0, 175.0), 0, "a small one all under the edge: nothing");
    }

    /// A pitch that isn't a finite number (a hand-edited or old file) looks straight down, as the
    /// camera has it: a marker beyond the view's edge isn't kept for a reach grown as at 85°.
    #[test]
    fn an_upright_marker_under_a_pitch_that_isnt_a_number_is_kept_as_looking_straight_down() {
        // 60 px under the view's bottom edge, a 10-point circle reaching some 11 px round it.
        let kept = |pitch: f64| {
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch };
            let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
            let (_, mut m) = upright_frame(&view, Coord::new(0.0, -160.0 * 1000.0), Marker::Circle, 10.0, 0.0, false);
            upright_markers(&mut m, &view, 0.0).len()
        };
        assert_eq!(kept(0.0), 0);
        for pitch in [f64::INFINITY, f64::NAN, f64::NEG_INFINITY] {
            assert_eq!(kept(pitch), 0, "{pitch}");
        }
    }

    /// A marker past the view's reach (the sky band, where `place` draws none) isn't kept for its
    /// size, however large: the GPU path draws every marker the list holds.
    #[test]
    fn an_upright_marker_past_the_views_reach_is_not_kept_for_its_size() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 82.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        for marker in [Marker::Picture(solid_png(4, 40, [255, 0, 0, 255])), Marker::Circle] {
            // 15,000 px up the view from its centre: past its reach, 16 times the camera's distance.
            let (_, mut m) = upright_frame(&view, Coord::new(0.0, 15_000.0 * 1000.0), marker, 2000.0, 0.0, false);
            assert!(upright_markers(&mut m, &view, 0.0).is_empty(), "{marker:?}");
        }
    }

    /// At 60, 75 and 82 degrees an upright marker is drawn wherever its box meets the view, down
    /// the whole view (the ground a screen pixel covers grows up the view with the pitch).
    #[test]
    fn an_upright_marker_is_kept_wherever_its_box_meets_the_view_at_steep_pitches() {
        // A tall image (10 pt wide, ten times as tall) and a circle (60 pt across), each with the
        // half its box reaches from its point, in px at those sizes.
        let markers = [(Marker::Picture(solid_png(4, 40, [255, 0, 0, 255])), 10.0, 50.0), (Marker::Circle, 60.0, 30.0)];
        for (marker, size, half) in markers {
            for pitch in [60.0, 75.0, 82.0] {
                let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch };
                let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
                // From far up the view (past the centre, where a ground unit down the view is
                // `cos(pitch) * k * k` pixels) to near its bottom.
                let mut v = -2500.0;
                while v < camera.near_v(0.0, view.height) - 10.0 {
                    let at = Coord::new(0.0, -v * 1000.0);
                    v += 20.0;
                    let Some(k) = camera.depth_scale(at, view.height).filter(|k| k * rustgis_map::camera::FAR >= 1.0) else { continue };
                    let k = k.clamp(UPRIGHT_SCALE.0, UPRIGHT_SCALE.1);
                    let (_, y) = camera.project_raised(0.0, v - 20.0, 0.0, view.width, view.height).unwrap();
                    let meets = y - half * k < view.height - 2.0 && y + half * k > 2.0;
                    let (image, _) = upright_frame(&view, at, marker, size, 0.0, false);
                    let drawn = image.pixels().iter().any(|p| p.alpha() > 100);
                    assert!(!meets || drawn, "pitch {pitch}, {} px down the view, its point at y {y}: its box meets the view", v - 20.0);
                }
            }
        }
    }

    /// A picture marker far away fades into the fog as a shape of the same colour does, and keeps
    /// its transparency and its layer's.
    #[test]
    fn a_far_upright_picture_fades_into_the_fog_as_a_shape_does() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 80.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let red = Rgba::rgb(255, 0, 0);
        // 3,350 px up the view from its centre, at the centre's scale: halfway into the fog.
        let far = |u: f64| Coord::new(u * 1000.0, 3350.0 * 1000.0);
        let near = Coord::new(0.0, 0.0);
        // The pixel at the marker's centre, and the marker's place and fog.
        let centre = |marker, at: Coord, transparency| {
            let (image, mut m) = upright_frame(&view, at, marker, 40.0, transparency, false);
            let up = upright_markers(&mut m, &view, 0.0);
            let (x, y, _, t) = up[0].place(&view.camera, view.width, view.height).unwrap();
            (image.pixel(x as u32, y as u32).unwrap(), t, tilt_sky(&m).1)
        };
        let close = |a: u8, b: u8| a.abs_diff(b) <= 3;
        for transparency in [0.0, 50.0] {
            let (shape, t, fog) = centre(Marker::Circle, far(360.0), transparency);
            assert!((0.3..0.9).contains(&t), "well into the fog: {t}");
            let (image, _, _) = centre(Marker::Picture(solid_png(20, 20, [255, 0, 0, 255])), far(-360.0), transparency);
            let faded = red.lerp(fog, t);
            assert!(
                close(shape.red(), image.red()) && close(shape.green(), image.green()) && close(shape.blue(), image.blue()),
                "{shape:?} {image:?} {faded:?}"
            );
            assert!(image.alpha().abs_diff(shape.alpha()) <= 2 && image.alpha() > 0, "{shape:?} {image:?}");
        }
        // Not in the fog: as it is.
        let (image, t, _) = centre(Marker::Picture(solid_png(20, 20, [255, 0, 0, 255])), near, 0.0);
        assert!(t == 0.0 && (image.red(), image.green(), image.blue(), image.alpha()) == (255, 0, 0, 255), "{image:?}");
        // A transparent half stays so: the fog tints the image, not its box.
        let half = {
            let mut pm = tiny_skia::Pixmap::new(20, 20).unwrap();
            pm.fill_rect(tiny_skia::Rect::from_xywh(10.0, 0.0, 10.0, 20.0).unwrap(), &paint(red, 1.0), Transform::identity(), None);
            use base64::Engine;
            rustgis_map::Picture::new(&base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap()))
        };
        let (image, mut m) = upright_frame(&view, far(0.0), Marker::Picture(half), 40.0, 0.0, false);
        let (x, y, ..) = upright_markers(&mut m, &view, 0.0)[0].place(&view.camera, view.width, view.height).unwrap();
        let (left, right) = (image.pixel(x as u32 - 3, y as u32).unwrap(), image.pixel(x as u32 + 3, y as u32).unwrap());
        assert_eq!(left.alpha(), 0, "its transparent half: {left:?}");
        assert!(right.alpha() > 200, "its red half: {right:?}");
        // A box past `FOG_BOX_PIXELS` is drawn as it is, unfaded, in a frame that large (the
        // image, 600 px across, takes the whole of it).
        let wide = View { width: 700.0, height: 700.0, ..view };
        // (The taller view is farther from its ground: halfway into the fog is 11,700 px up.)
        let halfway = Coord::new(0.0, 11_700.0 * 1000.0);
        let (image, mut m) = upright_frame(&wide, halfway, Marker::Picture(solid_png(20, 20, [255, 0, 0, 255])), 2800.0, 0.0, false);
        let (x, y, _, t) = upright_markers(&mut m, &wide, 0.0)[0].place(&wide.camera, wide.width, wide.height).unwrap();
        assert!(t > 0.3, "in the fog: {t}");
        let p = image.pixel(x as u32, y as u32).unwrap();
        assert_eq!((p.red(), p.green(), p.blue()), (255, 0, 0), "too large to fade: as it is: {p:?}");
        // Selected, its frame keeps the selection's colour: the fog tints the image alone.
        let (image, mut m) = upright_frame(&view, far(0.0), Marker::Picture(solid_png(20, 20, [255, 0, 0, 255])), 40.0, 0.0, true);
        let (x, y, ..) = upright_markers(&mut m, &view, 0.0)[0].place(&view.camera, view.width, view.height).unwrap();
        let frame =
            (0..200).filter_map(|px| image.pixel(px, y as u32)).filter(|p| p.blue() > 150 && p.green() > 150 && p.red() < 100).count();
        assert!(frame >= 1, "the frame beside the image, at {x}: {frame}");
    }

    /// Ground-image exports own label omissions and leave the caller's notice state intact.
    #[test]
    fn placed_exports_include_label_omissions_in_their_gaps() {
        approximations::layer(None);
        let _ = approximations::take();
        approximations::missing_glyphs(['\u{10fffe}']);
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        let mut data = Dataset::new("Labels", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("A\u{10fffd}".into())]);
        let id = map.add_dataset(data);
        let layer = map.layer_mut(id).unwrap();
        layer.labels.enabled = true;
        layer.labels.default.field = "name".into();
        let view = View {
            width: 200.0,
            height: 160.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        assert!(render(&mut map, &view).unwrap().labels.iter().any(|label| label.text.contains('\u{10fffd}')));
        let result = render_placed(&mut map, &view).unwrap();
        assert!(result.gaps.iter().any(|n| n.contains("U+10FFFD")), "{:?}", result.gaps);
        let outer = approximations::take();
        assert!(outer.iter().any(|n| n.contains("U+10FFFE")), "{outer:?}");
        assert!(!outer.iter().any(|n| n.contains("U+10FFFD")), "{outer:?}");
    }

    /// Reusing a missing-character sprite must keep the notice attached to every using layer.
    #[test]
    fn cached_character_markers_report_missing_glyphs_for_each_layer() {
        approximations::layer(None);
        let _ = approximations::take();
        let view = View {
            width: 120.0,
            height: 80.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let symbol = Symbol {
            fill: Rgba::rgb(200, 60, 30),
            stroke: Rgba::rgb(20, 20, 20),
            stroke_width: 1.2,
            size: 9.0,
            marker: Marker::Char(rustgis_map::Glyph::new('\u{10ffff}', "")),
        };
        let mut image = Pixmap::new(120, 80).unwrap();
        for name in ["First points", "Second points"] {
            approximations::layer(Some(name));
            crate::canvas::with_canvas(&mut image, |canvas| ctx.stamp(canvas, Coord::new(0.0, 0.0), &symbol));
            approximations::layer(None);
        }
        assert_eq!(ctx.sprites.borrow().len(), 1, "both layers must reuse the sprite");
        let notices = approximations::take();
        for name in ["First points", "Second points"] {
            assert!(notices.iter().any(|n| n.starts_with(name) && n.contains("U+10FFFF")), "{name}: {notices:?}");
        }
        assert_eq!(notices.len(), 2);
        approximations::layer(Some("Clean"));
        for ch in ['A', ' '] {
            let clean = Symbol { marker: Marker::Char(rustgis_map::Glyph::new(ch, "")), ..symbol };
            crate::canvas::with_canvas(&mut image, |canvas| ctx.stamp(canvas, Coord::new(0.0, 0.0), &clean));
        }
        approximations::layer(None);
        assert!(approximations::take().is_empty(), "present glyphs and spaces aren't omissions");
        approximations::layer(Some("Format markers"));
        for ch in ['\u{200b}', '\u{fe0f}'] {
            let format = Symbol { marker: Marker::Char(rustgis_map::Glyph::new(ch, "")), ..symbol };
            let mut point = Pixmap::new(120, 80).unwrap();
            crate::canvas::with_canvas(&mut point, |canvas| ctx.stamp(canvas, Coord::new(0.0, 0.0), &format));
            assert!(point.pixels().iter().any(|pixel| pixel.alpha() > 0), "U+{:04X}: the point must stay visible", u32::from(ch));
        }
        approximations::layer(None);
        let notices = approximations::take();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].starts_with("Format markers") && notices[0].contains("U+200B") && notices[0].contains("U+FE0F"), "{notices:?}");
    }

    #[test]
    fn stamped_markers_match_drawn_ones() {
        let view = View {
            width: 120.0,
            height: 80.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        for marker in Marker::ALL {
            let s = Symbol { fill: Rgba::new(200, 60, 30, 200), stroke: Rgba::rgb(20, 20, 20), stroke_width: 1.2, size: 9.0, marker };
            let (mut stamped, mut drawn) = (Pixmap::new(120, 80).unwrap(), Pixmap::new(120, 80).unwrap());
            // Points on and off the quarter-pixel grid, and over the image's edge.
            for c in
                [Coord::new(-30.0, 10.0), Coord::new(5.37, -12.81), Coord::new(25.25, 3.5), Coord::new(-61.0, 0.0), Coord::new(40.0, 41.0)]
            {
                crate::canvas::with_canvas(&mut stamped, |cv| ctx.stamp(cv, c, &s));
                crate::canvas::with_canvas(&mut stamped, |cv| ctx.stamp(cv, c, &s)); // the second comes from the cache
                crate::canvas::with_canvas(&mut drawn, |cv| ctx.marker(cv, c, &s, 1.0, None));
                crate::canvas::with_canvas(&mut drawn, |cv| ctx.marker(cv, c, &s, 1.0, None));
            }
            let worst = stamped.data().iter().zip(drawn.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            assert!(worst < 120, "{marker:?}: {worst}");
            let total: u64 = stamped.data().iter().zip(drawn.data()).map(|(a, b)| a.abs_diff(*b) as u64).sum();
            let ink: u64 = drawn.data().iter().map(|v| *v as u64).sum();
            assert!(total * 20 < ink, "{marker:?}: {total} of {ink}");
        }
        assert!(ctx.sprites.borrow().len() <= 5 * 16);
    }

    #[test]
    fn a_turned_view_turns_the_map_and_keeps_labels_upright() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        // 80 px east of the centre.
        d.push(Some(Geometry::Point(Coord::new(80.0 * 1000.0 / 111_319.49, 0.0))), vec![Value::Text("East".into())]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
        }
        // Where the point is drawn: the middle of the pixels unlike the background.
        let ink = |pm: &Pixmap| {
            let bg = pm.pixel(0, 0).unwrap();
            let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
            for (k, p) in pm.pixels().iter().enumerate() {
                if *p != bg {
                    n += 1.0;
                    sx += (k as u32 % pm.width()) as f64;
                    sy += (k as u32 / pm.width()) as f64;
                }
            }
            assert!(n > 0.0, "nothing drawn");
            (sx / n, sy / n)
        };
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 2.0, camera, sky: false };
        let north = render(&mut m, &view).unwrap();
        let (x, y) = ink(&north.pixmap);
        assert!((x - 560.0).abs() < 4.0 && (y - 300.0).abs() < 4.0, "north up: {x},{y}");
        // Facing east, east is up.
        let turned = View { camera: Camera { bearing: 90.0, ..camera }, ..view };
        let r = render(&mut m, &turned).unwrap();
        assert_eq!((r.pixmap.width(), r.pixmap.height()), (800, 600));
        let (x, y) = ink(&r.pixmap);
        assert!((x - 400.0).abs() < 4.0 && (y - 140.0).abs() < 4.0, "facing east: {x},{y}");
        // The label sits by the point in the turned view (its text is drawn upright over it).
        let l = r.labels.iter().find(|l| l.text == "East").expect("the label is placed");
        assert!((l.center_x() - 200.0).abs() < 40.0 && (l.y - 70.0).abs() < 20.0, "label at {},{}", l.x, l.y);
        // Any bearing covers the whole view: no corner is left empty.
        let r = render(&mut m, &View { camera: Camera { bearing: -33.0, ..camera }, ..view }).unwrap();
        assert!(r.pixmap.pixels().iter().all(|p| p.alpha() == 255));
        // A bearing set straight on the camera is normalised: no number faces north, 450 is 90.
        let nan = render(&mut m, &View { camera: Camera { bearing: f64::NAN, ..camera }, ..view }).unwrap();
        assert_eq!(nan.pixmap.data(), north.pixmap.data());
        let (x, y) = ink(&render(&mut m, &View { camera: Camera { bearing: 450.0, ..camera }, ..view }).unwrap().pixmap);
        assert!((x - 400.0).abs() < 4.0 && (y - 140.0).abs() < 4.0, "450°: {x},{y}");
    }

    /// A hill of a DEM 3000 m high in the middle of a 2° square around (0, 0).
    pub(super) fn hill_map() -> Map {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let n = 64usize;
        let heights: Vec<f32> = (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f32 / n as f32 - 0.5, (i / n) as f32 / n as f32 - 0.5);
                3000.0 * (-(x * x + y * y) * 30.0).exp()
            })
            .collect();
        let gt = GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
        let dem = Raster::new("dem", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        if let Some(l) = m.layer_mut(id) {
            l.visible = false;
        }
        let mut d = Dataset::new("peak", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        m.add_dataset(d);
        m
    }

    /// An export waits for a layer's cast shadows, worked out off the frame, and draws them.
    #[test]
    fn an_export_waits_for_cast_shadows() {
        let mut m = hill_map();
        let id = m.layers.iter().find(|l| l.raster.is_some()).map(|l| l.id).unwrap();
        let lit = |m: &mut Map, shadow: f64| {
            let l = m.layer_mut(id).unwrap();
            l.visible = true;
            l.raster.as_mut().unwrap().style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
                band: 0,
                ramp: None,
                azimuth: 315.0,
                altitude: 5.0,
                z_factor: 1.0,
                shadow,
                sky: 0.0,
                fill: 0.0,
                rock: None,
                ambient: None,
                balanced: false,
                shadow_softness: None,
                aerial: 0.0,
                terrain_type: 0.0,
                flats: None,
                generalize: 0.0,
            };
        };
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1200.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        lit(&mut m, 0.0);
        let plain = render_complete(&mut m, &view).unwrap();
        lit(&mut m, 1.0);
        let shaded = render_complete(&mut m, &view).unwrap();
        assert!(!shaded.tiles_pending);
        assert_ne!(plain.pixmap.data(), shaded.pixmap.data(), "drawn with its shadows");
    }

    /// A tilted export waits for the cast shadows of a layer drawn only in one of its far bands,
    /// outside its scale range at the view's centre.
    #[test]
    fn a_tilted_export_waits_for_the_cast_shadows_its_bands_draw() {
        let mut m = hill_map();
        let id = m.layers.iter().find(|l| l.raster.is_some()).map(|l| l.id).unwrap();
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1200.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let scales = drawn_scales(&m, &camera, &view);
        let (centre, farthest) = (scales[0], scales.iter().copied().fold(0.0, f64::max));
        assert!(farthest > centre * 1.01, "a far band is drawn at a smaller scale: {scales:?}");
        let l = m.layer_mut(id).unwrap();
        l.visible = true;
        l.raster.as_mut().unwrap().style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 210.0,
            altitude: 5.0,
            z_factor: 1.0,
            shadow: 1.0,
            sky: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
        };
        // Drawn only zoomed out past a scale between the centre's and the far band's.
        l.max_scale = Some((centre + farthest) / 2.0);
        // Its work held before it traces: an export that waits for it can't end until it is let
        // go, and says it waits (a copy of the layer shares its grids); one that doesn't ends.
        let probe = m.layer(id).and_then(|l| l.raster.clone()).unwrap();
        let hold = rustgis_map::raster::hold_cast_shadows();
        let export = std::thread::spawn(move || {
            render_complete(&mut m, &view).unwrap();
            m
        });
        let start = std::time::Instant::now();
        while probe.cast_shadow_waiters() == 0 && !export.is_finished() {
            assert!(start.elapsed() < std::time::Duration::from_secs(30), "the export neither waited for the grid nor ended");
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for the export to wait on shadow grids
        }
        let waited = probe.cast_shadow_waiters() > 0;
        drop(hold);
        let m = export.join().unwrap();
        assert!(waited, "the export waited for the far band's cast shadows");
        let rl = m.layer(id).and_then(|l| l.raster.as_ref()).unwrap();
        assert!(rl.cast_shadow_jobs() > 0, "completed light work remains observable");
        assert!(matches!(rl.cast_shadows(false, (0, 0), || {}), rustgis_map::raster::CastShadows::Ready(_)), "and drew them");
    }

    /// An export doesn't wait for, nor start, the cast shadows of a layer it doesn't draw: one
    /// outside its scale range, or held by a group.
    #[test]
    fn an_export_waits_only_for_the_cast_shadows_it_draws() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1200.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        for grouped in [false, true] {
            let mut m = hill_map();
            let id = m.layers.iter().find(|l| l.raster.is_some()).map(|l| l.id).unwrap();
            let l = m.layer_mut(id).unwrap();
            l.visible = true;
            l.raster.as_mut().unwrap().style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
                band: 0,
                ramp: None,
                azimuth: 200.0,
                altitude: 5.0,
                z_factor: 1.0,
                shadow: 1.0,
                sky: 0.0,
                fill: 0.0,
                rock: None,
                ambient: None,
                balanced: false,
                shadow_softness: None,
                aerial: 0.0,
                terrain_type: 0.0,
                flats: None,
                generalize: 0.0,
            };
            // Drawn only zoomed in past 1:1: or in a group drawn only there.
            if grouped {
                let mut g = rustgis_map::LayerGroup::new("Relief");
                g.children = vec![id];
                g.min_scale = Some(1.0);
                m.add_group(g);
            } else {
                l.min_scale = Some(1.0);
            }
            render_complete(&mut m, &view).unwrap();
            let rl = m.layer(id).and_then(|l| l.raster.as_ref()).unwrap();
            assert_eq!(rl.cast_shadow_jobs(), 0, "grouped {grouped}: no light work was started");
        }
    }

    #[test]
    fn a_raster_at_the_closest_zoom_is_drawn_where_it_is() {
        // At the deepest zoom (#902) the raster's far corners lie billions of pixels from the
        // view: its west edge still runs through the middle, with the raster east of it.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let n = 16usize;
        let values: Vec<f32> = (0..n * n).map(|i| (i % n) as f32).collect();
        let gt = GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
        let r = Raster::new("r", n as u32, n as u32, vec![values], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        m.add_raster("r", rustgis_map::RasterLayer::from_path(r, "r.tif"));
        let camera = Camera { center: lonlat_to_merc(Coord::new(-1.0, 0.0)), res: rustgis_map::camera::MIN_RES, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let Some(out) = render(&mut m, &view) else { panic!("cpu frame") };
        let px = |x: u32| out.pixmap.pixel(x, 150).map(|p| (p.red(), p.green(), p.blue(), p.alpha()));
        let (west, east) = (px(195), px(205));
        assert!(west.is_some() && east.is_some());
        assert_ne!(west, east, "the raster starts at the middle of the view");
        assert_eq!(px(5), west, "west of the edge is all background");
        assert_eq!(px(395), east, "east of it, one raster cell");
    }

    #[test]
    fn a_tilted_view_of_characters_standing_up_stays_on_the_cpu() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.6)), res: 600.0, bearing: 0.0, pitch: 65.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let mut map = hill_map();
        assert!(gpu_may_turn(&map, &view));
        for l in &mut map.layers {
            l.renderer.map_symbols(|s| s.marker = Marker::Char(rustgis_map::Glyph::new('L', "")));
        }
        // The GPU has no template for a character: standing up, it would be a circle.
        assert!(!gpu_may_turn(&map, &view));
        // Turned, not tilted, the map is drawn flat, where the layer is a CPU picture.
        let turned = View { camera: Camera { bearing: 30.0, pitch: 0.0, ..camera }, ..view };
        assert!(gpu_may_turn(&map, &turned));
    }

    #[test]
    fn a_tilted_view_drapes_the_map_over_its_terrain() {
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.6)), res: 600.0, bearing: 0.0, pitch: 65.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let mut flat = hill_map();
        let mut hilly = hill_map();
        hilly.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 2.0,
            block: None,
            water: None,
        });
        // The ground's height is read from the DEM (exaggerated), and nothing off it.
        let g = terrain::Ground::of(&hilly, &camera).expect("terrain");
        let top = g.height(lonlat_to_merc(Coord::new(0.0, 0.0))).unwrap();
        assert!((top - 6000.0).abs() < 400.0, "{top}");
        assert!(g.height(lonlat_to_merc(Coord::new(5.0, 5.0))).is_none());
        assert!(terrain::Ground::of(&flat, &camera).is_none());
        // The marker on the peak stands on it: higher up the view than on flat ground.
        let place = |m: &mut Map| {
            let up = upright_markers(m, &view, 0.0);
            let k = up.first().expect("the peak's marker");
            k.place(&camera, view.width, view.height).expect("in view").1
        };
        let (y_flat, y_hill) = (place(&mut flat), place(&mut hilly));
        // The GPU draws the ground flat: a view over terrain stays on the CPU.
        assert!(gpu_may_turn(&flat, &view) && !gpu_may_turn(&hilly, &view));
        assert!(y_hill < y_flat - 5.0, "{y_hill} vs {y_flat}");
        // The frame shows the relief: it differs from the flat one, and the sky still shows.
        let a = render(&mut flat, &view).unwrap();
        let b = render(&mut hilly, &view).unwrap();
        assert_ne!(a.pixmap.data(), b.pixmap.data());
        assert!(b.pixmap.pixels().iter().all(|p| p.alpha() == 255));
        // A DEM layer gone (renamed or removed) leaves the ground flat.
        hilly.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("none".into()),
            exaggeration: 1.0,
            block: None,
            water: None,
        });
        assert!(terrain::Ground::of(&hilly, &camera).is_none());
        assert!(render(&mut hilly, &view).is_some());
    }

    /// The outline's points and, for each edge a → b of `t`, the farthest any of them lies
    /// outside it.
    fn grown_reach(t: [(f64, f64); 3]) -> (Vec<(f64, f64)>, [f64; 3]) {
        let path = grown_triangle(t).expect("a triangle with area");
        let pts: Vec<(f64, f64)> = path.points().iter().map(|p| (f64::from(p.x), f64::from(p.y))).collect();
        let centre = ((t[0].0 + t[1].0 + t[2].0) / 3.0, (t[0].1 + t[1].1 + t[2].1) / 3.0);
        let out = |i: usize| {
            let (a, b) = (t[i], t[(i + 1) % 3]);
            let l = (b.0 - a.0).hypot(b.1 - a.1);
            let side = |p: (f64, f64)| ((b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)) / l;
            let s = -side(centre).signum();
            pts.iter().map(|p| s * side(*p)).fold(f64::MIN, f64::max)
        };
        let reach = [out(0), out(1), out(2)];
        (pts, reach)
    }

    #[test]
    fn a_thin_draped_triangle_moves_its_long_edges_out_in_full() {
        // #1881: half of a far cell, 100 px wide and 4 high. Moving its corners 0.6 px away from
        // the centroid moved the long edge (0, 0)–(100, 4) out by 0.02 px.
        for t in [[(0.0, 0.0), (100.0, 0.0), (100.0, 4.0)], [(0.0, 0.0), (100.0, 4.0), (100.0, 0.0)]] {
            let (_, reach) = grown_reach(t);
            for r in reach {
                assert!((r - DRAPE_GROWTH).abs() < 1e-3, "{reach:?} for {t:?}");
            }
        }
        // A right triangle the same way: the right angle where the moved edges meet, 0.85 px
        // out; the 45° corners, whose meeting points lie 1.6 px out, bevelled.
        let (pts, reach) = grown_reach([(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)]);
        assert_eq!(pts.len(), 5, "{pts:?}");
        assert!(reach.iter().all(|r| (r - DRAPE_GROWTH).abs() < 1e-3), "{reach:?}");
        assert!((pts[0].0 + DRAPE_GROWTH).abs() < 1e-4 && (pts[0].1 + DRAPE_GROWTH).abs() < 1e-4, "{pts:?}");
        // No area, nothing to draw.
        assert!(grown_triangle([(0.0, 0.0), (5.0, 5.0), (10.0, 10.0)]).is_none());
    }

    #[test]
    fn a_draped_slivers_sharp_corner_is_bevelled() {
        // The corner at (0, 0) is 1.1° sharp: its moved edges would meet 60 px out. They stop
        // across from it instead, joined by a bevel.
        let t = [(0.0, 0.0), (100.0, 0.0), (100.0, 2.0)];
        let (pts, reach) = grown_reach(t);
        assert_eq!(pts.len(), 4, "{pts:?}");
        assert!(reach.iter().all(|r| (r - DRAPE_GROWTH).abs() < 1e-3), "{reach:?}");
        assert!(pts.iter().all(|p| p.0 > -DRAPE_GROWTH), "{pts:?}");
        assert_eq!(pts.iter().filter(|p| p.0.hypot(p.1) < DRAPE_GROWTH + 1e-3).count(), 2, "{pts:?}");
        // The right angle at (100, 0) moves 0.6 px each way; the 88.9° one at (100, 2) where its
        // moved edges meet, 0.6 px out from both.
        let near = |x: f64, y: f64| pts.iter().any(|p| (p.0 - x).abs() < 1e-3 && (p.1 - y).abs() < 1e-3);
        assert!(near(100.6, -0.6), "{pts:?}");
        assert!(near(100.6, 2.0 + 0.6 * (2.0_f64.hypot(100.0) + 2.0) / 100.0), "{pts:?}");
    }

    /// Fills `path` with `paint` as `drape_terrain` does.
    fn fill_drape(pm: &mut Pixmap, path: &tiny_skia::Path, paint: &Paint) {
        pm.fill_path(path, paint, FillRule::Winding, Transform::identity(), None);
    }

    /// A far cell, long and thin as perspective makes it, its two halves drawn over black as
    /// `drape_terrain` draws them: white, then `fog` black over each if given. The pixmap, and
    /// the pixels lying a pixel or more inside the cell.
    fn drawn_cell(fog: Option<f32>) -> (Pixmap, Vec<(u32, u32)>) {
        let mut pm = Pixmap::new(64, 16).expect("pixmap");
        pm.fill(tiny_skia::Color::BLACK);
        let (a, b, c, d) = ((2.3, 4.2), (61.7, 5.1), (4.1, 10.6), (59.2, 11.3));
        let picture = Paint { anti_alias: true, ..paint(Rgba::rgb(255, 255, 255), 1.0) };
        for half in [[a, b, d], [a, d, c]] {
            let path = grown_triangle(half).expect("area");
            fill_drape(&mut pm, &path, &picture);
            if let Some(f) = fog {
                fill_drape(&mut pm, &path, &Paint { anti_alias: true, ..paint(Rgba::rgb(0, 0, 0), f) });
            }
        }
        let quad = [a, b, d, c];
        let inside = |p: (f64, f64)| {
            (0..4).all(|i| {
                let (s, e) = (quad[i], quad[(i + 1) % 4]);
                let l = (e.0 - s.0).hypot(e.1 - s.1);
                ((e.0 - s.0) * (p.1 - s.1) - (e.1 - s.1) * (p.0 - s.0)) / l >= 1.0
            })
        };
        let pixels = (0..16u32)
            .flat_map(|y| (0..64u32).map(move |x| (x, y)))
            .filter(|&(x, y)| inside((f64::from(x) + 0.5, f64::from(y) + 0.5)))
            .collect();
        (pm, pixels)
    }

    #[test]
    fn fog_over_two_draped_halves_is_laid_once_where_they_overlap() {
        // Each triangle is filled with its picture, then its fog, on the grown outline: where the
        // halves overlap, the nearer one's picture covers the farther one's fogged picture before
        // its own fog, so the fog isn't laid twice. Only the nearer half's anti-aliased edge
        // mixes the two, by at most a quarter of f² of the picture's difference from the fog
        // (f = 0.5: 16 levels here; laid twice: 64).
        let (pm, pixels) = drawn_cell(Some(0.5));
        let off = |&(x, y): &(u32, u32)| (i32::from(pm.pixel(x, y).expect("in the pixmap").red()) - 128).abs();
        let worst = pixels.iter().map(off).max().unwrap_or(0);
        assert!(worst <= 17, "fog laid twice: {worst} levels off");
        assert!(pixels.iter().filter(|p| off(p) <= 1).count() > 150);
    }

    #[test]
    fn a_draped_slope_seen_edge_on_grows_by_half_its_height_at_most() {
        // A triangle 0.05 px high, its picture stretched across it: moved out 0.6 px, its margin
        // would show the picture from twelve times its height away. No point of the outline lies
        // farther out from an edge than that edge's own move, also at a corner bevelled between
        // a short edge moved in full and a long one moved 0.025 px.
        for t in [[(0.0, 0.0), (40.0, 0.05), (80.0, 0.0)], [(0.0, 0.0), (1.0, 0.05), (80.0, 0.0)]] {
            let (_, reach) = grown_reach(t);
            for (i, r) in reach.iter().enumerate() {
                let (a, b) = (t[i], t[(i + 1) % 3]);
                let limit = DRAPE_GROWTH.min(DRAPE_GROWTH_SHARE * 0.05 * 80.0 / (b.0 - a.0).hypot(b.1 - a.1));
                assert!(*r > 0.0 && *r <= limit + 1e-6, "edge {i} of {t:?}: {r} out, {limit} at most");
            }
        }
    }

    #[test]
    fn the_two_halves_of_a_draped_cell_leave_no_seam() {
        // #1881: moving the halves' corners away from their centroids left the diagonal's pixels
        // grey. Every pixel lying a pixel or more inside the cell is white.
        let (pm, pixels) = drawn_cell(None);
        assert!(pixels.len() > 100, "{}", pixels.len());
        for (x, y) in pixels {
            let px = pm.pixel(x, y).expect("in the pixmap");
            assert!(px.red() == 255 && px.green() == 255 && px.blue() == 255, "a seam at ({x}, {y}): {px:?}");
        }
    }

    #[test]
    fn two_low_draped_triangles_leave_at_most_a_faint_seam() {
        // Two triangles under 1.2 px high over the edge they share move it less than 0.6 px each,
        // together under the pixel their anti-aliased edges need to cover each other. Compared
        // with the pair drawn as one shape, the shared edge's pixels come out at most a little
        // darker: 16 levels of 255 at 0.6 px, none at 0.1–0.4, 0.8 and 1 px here.
        let (p, q): ((f64, f64), (f64, f64)) = ((2.0, 7.3), (62.0, 9.1));
        let l = (q.0 - p.0).hypot(q.1 - p.1);
        let n = (-(q.1 - p.1) / l, (q.0 - p.0) / l);
        let m = ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
        let white = Paint { anti_alias: true, ..paint(Rgba::rgb(255, 255, 255), 1.0) };
        for h in [0.1, 0.2, 0.3, 0.4, 0.6, 0.8, 1.0] {
            let (up, down) = ((m.0 + h * n.0, m.1 + h * n.1), (m.0 - h * n.0, m.1 - h * n.1));
            let mut apart = Pixmap::new(64, 16).expect("pixmap");
            apart.fill(tiny_skia::Color::BLACK);
            for t in [[p, q, up], [p, down, q]] {
                fill_drape(&mut apart, &grown_triangle(t).expect("area"), &white);
            }
            let mut one = Pixmap::new(64, 16).expect("pixmap");
            one.fill(tiny_skia::Color::BLACK);
            let mut pb = PathBuilder::new();
            pb.move_to(p.0 as f32, p.1 as f32);
            for c in [down, q, up] {
                pb.line_to(c.0 as f32, c.1 as f32);
            }
            pb.close();
            fill_drape(&mut one, &pb.finish().expect("path"), &white);
            let mut worst = 0;
            for y in 0..16u32 {
                for x in 8..56u32 {
                    let (cx, cy) = (f64::from(x) + 0.5 - p.0, f64::from(y) + 0.5 - p.1);
                    if (cx * n.0 + cy * n.1).abs() <= 0.7 {
                        let red = |pm: &Pixmap| i32::from(pm.pixel(x, y).expect("in the pixmap").red());
                        worst = worst.max(red(&one) - red(&apart));
                    }
                }
            }
            assert!(worst <= 20, "{h} px high: the shared edge {worst} levels darker");
        }
    }

    #[test]
    fn a_narrow_ridge_stands_in_a_settled_tilted_frame() {
        // #1523: an east-west ridge narrower than a row of the moving drape's mesh, lying between
        // two of its rows, stands up in the settled frame. On that mesh the frame is the same as
        // over flat ground: none of its corners is on the ridge.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 600.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        // The band holding the view's centre, and the moving mesh's rows there (a band north up
        // has rows of one northing).
        let bands = camera.tilt_bands(view.width, view.height);
        let b = bands.iter().find(|b| b.depth.0 < 1.0 && b.depth.1 > 1.0).expect("the centre's band");
        let row = |j: f64| b.camera.to_map(b.width / 2.0, b.height * j / terrain::CELLS as f64, b.width, b.height).y;
        let j = (0..terrain::CELLS).min_by(|&p, &q| row(p as f64 + 0.5).abs().total_cmp(&row(q as f64 + 0.5).abs())).unwrap_or(0) as f64;
        let (mid, spacing) = (row(j + 0.5), (row(j) - row(j + 1.0)).abs());
        assert!(terrain::SETTLED_CELLS >= 4 * terrain::CELLS && spacing > 1000.0, "{spacing}");
        let half = 0.3125 * spacing;
        // DEMs in Web Mercator round it, their cells a sixteenth of the rows apart: one with the
        // ridge (shown), one flat.
        let cell = spacing / 16.0;
        let (cols, rows) = (400usize, 400usize);
        let (x0, y0) = (-(cols as f64) * cell / 2.0, mid + rows as f64 * cell / 2.0);
        let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
        let dem = |name: &str, ridge: f32| {
            let heights: Vec<f32> =
                (0..cols * rows).map(|k| if ((y0 - ((k / cols) as f64 + 0.5) * cell) - mid).abs() <= half { ridge } else { 0.0 }).collect();
            Raster::new(name, cols as u32, rows as u32, vec![heights], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap()
        };
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem("dem", 9000.0), "dem.tif"));
        let flat = m.add_raster("flat", rustgis_map::RasterLayer::from_path(dem("flat", 0.0), "flat.tif"));
        if let Some(l) = m.layer_mut(flat) {
            l.visible = false;
        }
        let terrain = |name: &str| {
            Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer(name.into()),
                exaggeration: 2.0,
                block: None,
                water: None,
            })
        };
        // Where its far edge lies flat, and raised to its height.
        m.view.terrain = terrain("dem");
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        let top = Coord::new(0.0, mid + half * 0.9);
        let (u, v) = camera.ground_px(top);
        let flat_y = camera.project_raised(u, v, 0.0, view.width, view.height).expect("in view").1;
        let raised_y = camera.project_raised(u, v, g.up_px(top, &camera), view.width, view.height).expect("in view").1;
        assert!(flat_y - raised_y > 20.0, "{flat_y} vs {raised_y}");
        let ridge = render(&mut m, &view).expect("a frame");
        m.view.terrain = terrain("flat");
        let ground = render(&mut m, &view).expect("a frame");
        // In the middle column, the ridge stands up to near its height: the frames differ there.
        let differs = (0..300).filter(|&y| ridge.pixmap.pixel(200, y) != ground.pixmap.pixel(200, y)).min().expect("the ridge stands up");
        let drawn = f64::from(differs);
        assert!(drawn < flat_y - 0.5 * (flat_y - raised_y), "drawn from {drawn}: flat {flat_y}, raised {raised_y}");
    }

    #[test]
    fn a_block_diagram_cuts_the_ground_to_its_box_and_stands_its_near_wall() {
        // #1914: a flat DEM 500 m high and 10 km a side, seen from the south, cut to a box 2 km
        // a side. With the block, the ground beside the box is the fog behind, and below its near
        // edge stands the wall, down to the base 1000 m lower.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let block = |extent| rustgis_map::view::TerrainBlock {
            extent,
            depth: Some(1000.0),
            walls: rustgis_map::view::BLOCK_WALLS,
            walls_layer: None,
            walls_top: None,
            water: None,
            shape: rustgis_map::view::BlockShape::Box,
        };
        let terrain = |block: Option<rustgis_map::view::TerrainBlock>| {
            Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 1.0,
                block,
                water: None,
            })
        };
        // With no box, the DEM's extent.
        m.view.terrain = terrain(Some(block(None)));
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        let b = g.block(&m).expect("a block");
        assert!([b.x0 + 5000.0, b.y0 + 5000.0, b.x1 - 5000.0, b.y1 - 5000.0].iter().all(|d| d.abs() < 1e-6), "{b:?}");
        m.view.terrain = terrain(Some(block(Some([-1000.0, -1000.0, 1000.0, 1000.0]))));
        let b = g.block(&m).expect("a block");
        assert!((b.base + 500.0).abs() < 1e-6, "{}", b.base);
        approximations::take();
        let cut = render(&mut m, &view).expect("a frame");
        // Ground with a height everywhere in it: nothing said of it (#2639). Half off the DEM:
        // said, with how much.
        assert!(!approximations::take().iter().any(|e| e.starts_with("Block diagram")));
        m.view.terrain = terrain(Some(block(Some([4000.0, -1000.0, 6000.0, 1000.0]))));
        render(&mut m, &view).expect("a frame");
        let said = approximations::take();
        assert!(said.iter().any(|e| e.starts_with("Block diagram: about 49%") && e.contains("no height")), "{said:?}");
        m.view.terrain = terrain(None);
        let whole = render(&mut m, &view).expect("a frame");
        // The near edge's middle, on the ground and at the base.
        let edge = Coord::new(0.0, -1000.0);
        let (u, v) = camera.ground_px(edge);
        let at =
            |metres: f64| camera.project_raised(u, v, metres / g.per_unit(edge) / camera.res, view.width, view.height).expect("in view").1;
        let (top, foot) = (at(500.0), at(-500.0));
        assert!(foot - top > 20.0 && foot < 290.0, "{top} {foot}");
        // Halfway down the wall: the walls' sandy brown, shaded, where the whole ground showed
        // the plain map below the edge.
        let px = |r: &Rendered, x: u32, y: f64| r.pixmap.pixel(x, y as u32).expect("in the frame").demultiply();
        let wall = px(&cut, 200, (top + foot) / 2.0);
        assert!(wall.red() > wall.green() && wall.green() > wall.blue() + 8 && wall != px(&whole, 200, (top + foot) / 2.0), "{wall:?}");
        // Beside the box, level with its near edge: the fog, where the whole ground showed the map.
        let (_, fog) = tilt_sky(&m);
        let beside = px(&cut, 4, top - 4.0);
        assert!(
            [(beside.red(), fog.r()), (beside.green(), fog.g()), (beside.blue(), fog.b())].iter().all(|(a, b)| a.abs_diff(*b) <= 2),
            "{beside:?} vs {fog:?}"
        );
        assert_ne!(beside, px(&whole, 4, top - 4.0));
    }

    #[test]
    fn a_polygon_blocks_inner_wall_hides_behind_the_nearer_ground() {
        // #2318: flat ground 500 m high cut to an L (a 2 km square without its north-east quarter)
        // seen from the south-east. The inner corner's wall facing east stands behind the
        // south-east arm: where the arm's ground is in front of it, the ground shows, as it does
        // over a whole box; near its top, with nothing in front of it, the wall.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 315.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let l = [(-1000.0, -1000.0), (1000.0, -1000.0), (1000.0, 0.0), (0.0, 0.0), (0.0, 1000.0), (-1000.0, 1000.0), (-1000.0, -1000.0)];
        let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Polygon(vec![vec![l.iter().map(|&(x, y)| deg(x, y)).collect()]])), vec![Value::Text("L".into())]);
        m.add_dataset(d);
        let frame = |m: &mut Map, shape| {
            m.view.terrain = Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 1.0,
                block: Some(rustgis_map::view::TerrainBlock {
                    extent: None,
                    depth: Some(1000.0),
                    walls: rustgis_map::view::BLOCK_WALLS,
                    walls_layer: None,
                    walls_top: None,
                    water: None,
                    shape,
                }),
                water: None,
            });
            let g = terrain::Ground::of(m, &camera).expect("terrain");
            (render(m, &view).expect("a frame"), g.block(m).expect("a block"), g.per_unit(Coord::new(0.0, 0.0)))
        };
        let shape = rustgis_map::view::BlockShape::Polygon { layer: "area".into(), filter: Some("name = 'L'".into()) };
        let (cut, b, per_unit) = frame(&mut m, shape);
        assert!([b.x0 + 1000.0, b.y0 + 1000.0, b.x1 - 1000.0, b.y1 - 1000.0].iter().all(|d| d.abs() < 1e-3), "{b:?}");
        assert!((b.base + 500.0).abs() < 1e-6, "{}", b.base);
        // Picking nothing: no block (the command refuses such a query before it is set).
        let none = rustgis_map::view::BlockShape::Polygon { layer: "area".into(), filter: Some("name = 'U'".into()) };
        m.view.terrain.as_mut().and_then(|t| t.block.as_mut()).expect("a block").shape = none;
        assert!(terrain::Ground::of(&m, &camera).and_then(|g| g.block(&m)).is_none());
        let (boxed, _, _) = frame(&mut m, rustgis_map::view::BlockShape::Box);
        let screen = |x: f64, y: f64, metres: f64| {
            let (u, v) = camera.ground_px(Coord::new(x, y));
            camera.project_raised(u, v, metres / per_unit / camera.res, view.width, view.height).expect("in view")
        };
        let px = |r: &Rendered, p: (f64, f64)| r.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply();
        let sandy = |c: tiny_skia::ColorU8| c.red() > c.green() && c.green() > c.blue() + 8;
        // Halfway down the inner wall's middle: the ray to it meets the arm's ground first.
        let hidden = screen(0.0, 500.0, 0.0);
        let arm = (0..=100).flat_map(|i| (0..=100).map(move |j| (i as f64 * 10.0, -(j as f64) * 10.0)));
        let nearest = arm.map(|(x, y)| (screen(x, y, 500.0), (x, y))).min_by(|a, c| {
            let d = |p: (f64, f64)| (p.0 - hidden.0).hypot(p.1 - hidden.1);
            d(a.0).total_cmp(&d(c.0))
        });
        let ((sx, sy), _) = nearest.expect("a point of the arm");
        assert!((sx - hidden.0).hypot(sy - hidden.1) < 2.0, "the arm stands in front of {hidden:?}");
        let (shown, over_box) = (px(&cut, hidden), px(&boxed, hidden));
        assert!(!sandy(shown), "{shown:?}");
        assert!(
            [(shown.red(), over_box.red()), (shown.green(), over_box.green())].iter().all(|(a, c)| a.abs_diff(*c) <= 6),
            "{shown:?} {over_box:?}"
        );
        // Just under the wall's top at its far end, nothing in front: the wall.
        let seen = px(&cut, screen(0.0, 900.0, 440.0));
        assert!(sandy(seen), "{seen:?}");
    }

    #[test]
    fn a_polygon_blocks_hole_is_a_well_with_its_far_wall_and_its_floor() {
        // #2318: flat ground 500 m high cut to a 2 km square with a 600 m hole in its middle,
        // seen from the south. Down the hole the far (north) wall shows, and seen from nearly
        // above, its floor at the base: both in the walls' sandy brown, where without the hole
        // the grey ground showed.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let ring = |r: f64| [(-r, -r), (r, -r), (r, r), (-r, r), (-r, -r)].iter().map(|&(x, y)| deg(x, y)).collect::<Vec<_>>();
        let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Polygon(vec![vec![ring(1000.0), ring(300.0)]])), vec![Value::Text("holed".into())]);
        d.push(Some(Geometry::Polygon(vec![vec![ring(1000.0)]])), vec![Value::Text("plain".into())]);
        m.add_dataset(d);
        let frame = |m: &mut Map, name: &str, pitch: f64| {
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 10.0, bearing: 0.0, pitch };
            let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
            let shape = rustgis_map::view::BlockShape::Polygon { layer: "area".into(), filter: Some(format!("name = '{name}'")) };
            m.view.terrain = Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 1.0,
                block: Some(rustgis_map::view::TerrainBlock {
                    extent: None,
                    depth: Some(1000.0),
                    walls: rustgis_map::view::BLOCK_WALLS,
                    walls_layer: None,
                    walls_top: None,
                    water: None,
                    shape,
                }),
                water: None,
            });
            let g = terrain::Ground::of(m, &camera).expect("terrain");
            let per_unit = g.per_unit(Coord::new(0.0, 0.0));
            let r = render(m, &view).expect("a frame");
            let at = move |x: f64, y: f64, metres: f64| {
                let (u, v) = camera.ground_px(Coord::new(x, y));
                camera.project_raised(u, v, metres / per_unit / camera.res, view.width, view.height).expect("in view")
            };
            (r, at)
        };
        let px = |r: &Rendered, p: (f64, f64)| r.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply();
        let sandy = |c: tiny_skia::ColorU8| c.red() > c.green() && c.green() > c.blue() + 8;
        // The far wall, just under its top: the ray meets nothing in front of it.
        let (holed, at) = frame(&mut m, "holed", 60.0);
        let (plain, _) = frame(&mut m, "plain", 60.0);
        let wall = at(0.0, 300.0, 440.0);
        assert!(sandy(px(&holed, wall)), "{:?}", px(&holed, wall));
        assert!(!sandy(px(&plain, wall)), "{:?}", px(&plain, wall));
        // Nearly from above, the hole's middle at the base: the floor, darker than the wall's top.
        let (holed, at) = frame(&mut m, "holed", 10.0);
        let (plain, _) = frame(&mut m, "plain", 10.0);
        let floor = px(&holed, at(0.0, 0.0, -500.0));
        assert!(sandy(floor) && floor.red() < 140, "{floor:?}");
        assert!(!sandy(px(&plain, at(0.0, 0.0, -500.0))));
        // The ground round the hole is drawn as over a whole square.
        assert_eq!(px(&holed, at(600.0, 600.0, 500.0)), px(&plain, at(600.0, 600.0, 500.0)));
    }

    #[test]
    fn a_polygon_blocks_hole_shows_its_floor_reaching_behind_the_eye_or_round_the_whole_view() {
        // #2318: flat ground 500 m high cut to a polygon whose hole, 2 km wide, runs from 1 km
        // north of the view's centre to 8 km south, past the eye of a view tilted 60°. The hole's
        // southern corners project nowhere; down the well, the centre's floor still shows at the
        // base in the walls' sandy brown.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: -10_000.0, origin_y: 10_000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 1000, 1000, vec![vec![500.0; 1000 * 1000]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let rect = |x: f64, s: f64, n: f64| [(-x, s), (x, s), (x, n), (-x, n), (-x, s)].iter().map(|&(x, y)| deg(x, y)).collect::<Vec<_>>();
        let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        d.push(
            Some(Geometry::Polygon(vec![vec![rect(3000.0, -9000.0, 3000.0), rect(1000.0, -8000.0, 1000.0)]])),
            vec![Value::Text("holed".into())],
        );
        d.push(
            Some(Geometry::Polygon(vec![vec![rect(9500.0, -9500.0, 9500.0), rect(8000.0, -8000.0, 8000.0)]])),
            vec![Value::Text("wide".into())],
        );
        m.add_dataset(d);
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 10.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let shape = rustgis_map::view::BlockShape::Polygon { layer: "area".into(), filter: Some("name = 'holed'".into()) };
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 1.0,
            block: Some(rustgis_map::view::TerrainBlock {
                extent: None,
                depth: Some(1000.0),
                walls: rustgis_map::view::BLOCK_WALLS,
                walls_layer: None,
                walls_top: None,
                water: None,
                shape,
            }),
            water: None,
        });
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        let per_unit = g.per_unit(Coord::new(0.0, 0.0));
        let base = |x: f64, y: f64| {
            let (u, v) = camera.ground_px(Coord::new(x, y));
            camera.project_raised(u, v, -500.0 / per_unit / camera.res, view.width, view.height)
        };
        // The hole's southern corners are behind the eye, its northern ones in front of it.
        assert!(base(-1000.0, -8000.0).is_none() && base(1000.0, -8000.0).is_none());
        assert!(base(-1000.0, 1000.0).is_some() && base(1000.0, 1000.0).is_some());
        let floor_at = |m: &mut Map, view: &View| {
            let r = render(m, view).expect("a frame");
            let (u, v) = view.camera.ground_px(Coord::new(0.0, 0.0));
            let p = view.camera.project_raised(u, v, -500.0 / per_unit / view.camera.res, view.width, view.height).expect("in view");
            r.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply()
        };
        let sandy = |c: tiny_skia::ColorU8| c.red() > c.green() && c.green() > c.blue() + 8 && c.red() < 140;
        let floor = floor_at(&mut m, &view);
        assert!(sandy(floor), "{floor:?}");
        // Seen nearly from above, wholly inside a hole 16 km across with none of its sides in
        // view: the floor still shows.
        if let Some(rustgis_map::view::BlockShape::Polygon { filter, .. }) =
            m.view.terrain.as_mut().and_then(|t| t.block.as_mut()).map(|b| &mut b.shape)
        {
            *filter = Some("name = 'wide'".into());
        }
        let camera = Camera { pitch: 10.0, ..camera };
        let floor = floor_at(&mut m, &View { camera, ..view });
        assert!(sandy(floor), "{floor:?}");
    }

    #[test]
    fn a_round_block_cuts_the_ground_to_its_circle_and_stands_its_wall_round_it() {
        // #2318: the circle in a 2 km box over flat ground 500 m high, seen from the south. Below
        // its south-west point stands a wall where the box had ground; past it, by the box's far
        // corner, the fog shows where the box had ground.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let mut frame = |shape| {
            m.view.terrain = Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 1.0,
                block: Some(rustgis_map::view::TerrainBlock {
                    extent: Some([-1000.0, -1000.0, 1000.0, 1000.0]),
                    depth: Some(1000.0),
                    walls: rustgis_map::view::BLOCK_WALLS,
                    walls_layer: None,
                    walls_top: None,
                    shape,
                    water: None,
                }),
                water: None,
            });
            let g = terrain::Ground::of(&m, &camera).expect("terrain");
            (render(&mut m, &view).expect("a frame"), g.block(&m).expect("a block"), g.per_unit(Coord::new(0.0, 0.0)))
        };
        let (boxed, _, _) = frame(rustgis_map::view::BlockShape::Box);
        let (round, b, per_unit) = frame(rustgis_map::view::BlockShape::Circle { radius: None });
        assert_eq!(b.circle, Some((Coord::new(0.0, 0.0), 1000.0)));
        let screen = |x: f64, y: f64, metres: f64| {
            let (u, v) = camera.ground_px(Coord::new(x, y));
            camera.project_raised(u, v, metres / per_unit / camera.res, view.width, view.height).expect("in view")
        };
        let px = |r: &Rendered, p: (f64, f64)| r.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply();
        // 150 m down the wall under the circle's south-west point, where the box's ground lies.
        let d = 1000.0 * std::f64::consts::FRAC_1_SQRT_2;
        let mid = screen(-d, -d, 350.0);
        let wall = px(&round, mid);
        assert!(wall.red() > wall.green() && wall.green() > wall.blue() + 8, "{wall:?}");
        assert_ne!(wall, px(&boxed, mid));
        // A smaller radius makes a smaller circle; one larger than the box's takes the box's.
        assert_eq!(frame(rustgis_map::view::BlockShape::Circle { radius: Some(400.0) }).1.circle.map(|c| c.1), Some(400.0));
        assert_eq!(frame(rustgis_map::view::BlockShape::Circle { radius: Some(4000.0) }).1.circle.map(|c| c.1), Some(1000.0));
        // The ground by the far corner: the box's, gone from the circle's.
        let (_, fog) = tilt_sky(&m);
        let corner = px(&round, screen(950.0, 950.0, 500.0));
        assert!(
            [(corner.red(), fog.r()), (corner.green(), fog.g()), (corner.blue(), fog.b())].iter().all(|(a, b)| a.abs_diff(*b) <= 2),
            "{corner:?} vs {fog:?}"
        );
        assert_ne!(corner, px(&boxed, screen(950.0, 950.0, 500.0)));
    }

    #[test]
    fn a_block_diagrams_wall_shows_the_unit_under_its_edge() {
        // #1914: the near wall of a 2 km box, seen from the south, with a red unit over the box's
        // west half: red below the edge's west half, the walls' sandy brown below its east half.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_data::{Dataset, Geometry, GeometryType};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let west = vec![deg(-3000.0, -3000.0), deg(0.0, -3000.0), deg(0.0, 3000.0), deg(-3000.0, 3000.0), deg(-3000.0, -3000.0)];
        let mut d = Dataset::new("geo", GeometryType::Polygon, Vec::new());
        d.push(Some(Geometry::Polygon(vec![vec![west]])), Vec::new());
        m.add_dataset(d);
        let red = Rgba::rgb(220, 30, 30);
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "geo") {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
                fill: red,
                ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0)
            });
            l.visible = false;
        }
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 1.0,
            block: Some(rustgis_map::view::TerrainBlock {
                extent: Some([-1000.0, -1000.0, 1000.0, 1000.0]),
                depth: Some(1000.0),
                walls: rustgis_map::view::BLOCK_WALLS,
                walls_layer: Some("geo".into()),
                walls_top: None,
                water: None,
                shape: rustgis_map::view::BlockShape::Box,
            }),
            water: None,
        });
        let frame = render(&mut m, &view).expect("a frame");
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        // Halfway down the near wall, 500 m each side of its middle.
        let at = |x: f64| {
            let edge = Coord::new(x, -1000.0);
            let (u, v) = camera.ground_px(edge);
            let y = |metres: f64| {
                camera.project_raised(u, v, metres / g.per_unit(edge) / camera.res, view.width, view.height).expect("in view")
            };
            let ((px, top), (_, foot)) = (y(500.0), y(-500.0));
            frame.pixmap.pixel(px as u32, ((top + foot) / 2.0) as u32).expect("in the frame").demultiply()
        };
        let (w, e) = (at(-500.0), at(500.0));
        assert!(w.red() > 2 * w.green() && w.red() > 2 * w.blue(), "west: {w:?}");
        assert!(e.green() > e.blue() + 8 && e.red() < 2 * e.green(), "east: {e:?}");
        // With blue hatch lines over its fill, the unit's stretch of wall is striped red and blue
        // up its height; off the unit, the walls stay plain.
        let blue = Rgba::rgb(20, 40, 230);
        let hatch = rustgis_map::fills::FillPattern::Hatch { angle: 0.0, spacing: 6.0, width: 2.0, offset: 0.0 };
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "geo") {
            l.fill_layers = vec![
                rustgis_map::fills::FillLayer { color: None, pattern: rustgis_map::fills::FillPattern::Solid },
                rustgis_map::fills::FillLayer { color: Some(blue), pattern: hatch },
            ];
        }
        let frame = render(&mut m, &view).expect("a frame");
        let column = |x: f64| {
            let edge = Coord::new(x, -1000.0);
            let (u, v) = camera.ground_px(edge);
            let y = |metres: f64| {
                camera.project_raised(u, v, metres / g.per_unit(edge) / camera.res, view.width, view.height).expect("in view")
            };
            let ((px, top), (_, foot)) = (y(400.0), y(-400.0));
            (top as u32..foot as u32).filter_map(|py| frame.pixmap.pixel(px as u32, py)).map(|c| c.demultiply()).collect::<Vec<_>>()
        };
        let striped = |c: &[tiny_skia::ColorU8]| {
            let r = |c: &tiny_skia::ColorU8| u16::from(c.red());
            let b = |c: &tiny_skia::ColorU8| u16::from(c.blue());
            let blues = c.iter().filter(|c| b(c) > 2 * r(c)).count();
            let reds = c.iter().filter(|c| r(c) > 2 * b(c)).count();
            (blues, reds)
        };
        let (blues, reds) = striped(&column(-500.0));
        assert!(blues >= 3 && reds >= 3, "west: {blues} blue, {reds} red");
        assert_eq!(striped(&column(500.0)).0, 0, "east");
    }

    #[test]
    fn a_walls_top_band_takes_its_fill_at_the_drawing_scale_as_the_ground_does() {
        // #2607: the soils both drape the ground and give the near wall's top band, 100 m deep,
        // filled by an expression reading `@map_scale`: green at a drawing scale, red without
        // one. The band shows the ground's green, not red.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_data::{Dataset, Geometry, GeometryType};
        use rustgis_map::symbol_by::SymbolBy;
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let all = vec![deg(-3000.0, -3000.0), deg(3000.0, -3000.0), deg(3000.0, 3000.0), deg(-3000.0, 3000.0), deg(-3000.0, -3000.0)];
        let mut d = Dataset::new("solos", GeometryType::Polygon, Vec::new());
        d.push(Some(Geometry::Polygon(vec![vec![all]])), Vec::new());
        m.add_dataset(d);
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "solos") {
            l.symbol_by =
                SymbolBy { fill: Some("CASE WHEN @map_scale IS NULL THEN '#ff0000' ELSE '#00ff00' END".into()), ..Default::default() };
        }
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 1.0,
            block: Some(rustgis_map::view::TerrainBlock {
                extent: Some([-1000.0, -1000.0, 1000.0, 1000.0]),
                depth: Some(1000.0),
                walls: rustgis_map::view::BLOCK_WALLS,
                walls_layer: None,
                walls_top: Some(rustgis_map::view::WallsTop {
                    layer: "solos".into(),
                    thickness: rustgis_map::view::BandThickness::Metres(100.0),
                }),
                water: None,
                shape: rustgis_map::view::BlockShape::Box,
            }),
            water: None,
        });
        let frame = render(&mut m, &view).expect("a frame");
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        let px = |x: f64, y: f64, metres: f64| {
            let at = Coord::new(x, y);
            let (u, v) = camera.ground_px(at);
            let p = camera.project_raised(u, v, metres / g.per_unit(at) / camera.res, view.width, view.height).expect("in view");
            let c = frame.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply();
            (c.red(), c.green(), c.blue())
        };
        let green = |c: (u8, u8, u8)| u16::from(c.1) > 2 * u16::from(c.0) && u16::from(c.1) > 2 * u16::from(c.2);
        let (ground, band) = (px(0.0, -700.0, 500.0), px(0.0, -1000.0, 450.0));
        assert!(green(ground), "the ground: {ground:?}");
        assert!(green(band), "the band, halfway down: {band:?}");
    }

    #[test]
    fn a_walls_layer_takes_its_fill_at_the_drawing_scale_as_the_ground_does() {
        // #2173, #2607: the soils both drape the ground and colour the near wall (`walls.layer`),
        // filled by an expression reading `@map_scale`: green at a drawing scale, red without
        // one. The wall shows the ground's green, as the top band does, not red.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_data::{Dataset, Geometry, GeometryType};
        use rustgis_map::symbol_by::SymbolBy;
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let all = vec![deg(-3000.0, -3000.0), deg(3000.0, -3000.0), deg(3000.0, 3000.0), deg(-3000.0, 3000.0), deg(-3000.0, -3000.0)];
        let mut d = Dataset::new("solos", GeometryType::Polygon, Vec::new());
        d.push(Some(Geometry::Polygon(vec![vec![all]])), Vec::new());
        m.add_dataset(d);
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "solos") {
            l.symbol_by =
                SymbolBy { fill: Some("CASE WHEN @map_scale IS NULL THEN '#ff0000' ELSE '#00ff00' END".into()), ..Default::default() };
        }
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 1.0,
            block: Some(rustgis_map::view::TerrainBlock {
                extent: Some([-1000.0, -1000.0, 1000.0, 1000.0]),
                depth: Some(1000.0),
                walls: rustgis_map::view::BLOCK_WALLS,
                walls_layer: Some("solos".into()),
                walls_top: None,
                water: None,
                shape: rustgis_map::view::BlockShape::Box,
            }),
            water: None,
        });
        let frame = render(&mut m, &view).expect("a frame");
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        let px = |x: f64, y: f64, metres: f64| {
            let at = Coord::new(x, y);
            let (u, v) = camera.ground_px(at);
            let p = camera.project_raised(u, v, metres / g.per_unit(at) / camera.res, view.width, view.height).expect("in view");
            let c = frame.pixmap.pixel(p.0 as u32, p.1 as u32).expect("in the frame").demultiply();
            (c.red(), c.green(), c.blue())
        };
        let green = |c: (u8, u8, u8)| u16::from(c.1) > 2 * u16::from(c.0) && u16::from(c.1) > 2 * u16::from(c.2);
        let (ground, wall) = (px(0.0, -700.0, 500.0), px(0.0, -1000.0, 0.0));
        assert!(green(ground), "the ground: {ground:?}");
        assert!(green(wall), "the wall, halfway down: {wall:?}");
    }

    #[test]
    fn a_block_diagrams_wall_shows_the_water_its_edge_cuts() {
        // #2317: the near wall of a 2 km box, seen from the south, crosses a blue lake over its
        // east half, 300 m deep: blue from the lake's level down to its floor there, the walls'
        // sandy brown below the floor and beside the lake.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_data::{Dataset, Geometry, GeometryType};
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 20.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let gt = GeoTransform { origin_x: -5000.0, origin_y: 5000.0, pixel_width: 20.0, pixel_height: -20.0 };
        let dem =
            Raster::new("dem", 500, 500, vec![vec![500.0; 500 * 500]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        let deg = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(x, y));
        let lake = vec![deg(0.0, -3000.0), deg(3000.0, -3000.0), deg(3000.0, 0.0), deg(0.0, 0.0), deg(0.0, -3000.0)];
        let mut d = Dataset::new("lagos", GeometryType::Polygon, Vec::new());
        d.push(Some(Geometry::Polygon(vec![vec![lake]])), Vec::new());
        m.add_dataset(d);
        let blue = Rgba::rgb(40, 90, 220);
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "lagos") {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
                fill: blue,
                ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0)
            });
        }
        let block = |water| rustgis_map::view::TerrainBlock {
            extent: Some([-1000.0, -1000.0, 1000.0, 1000.0]),
            depth: Some(1000.0),
            walls: rustgis_map::view::BLOCK_WALLS,
            walls_layer: None,
            walls_top: None,
            shape: rustgis_map::view::BlockShape::Box,
            water,
        };
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 1.0,
            block: Some(block(Some(rustgis_map::view::BlockWater { depth: Some(300.0), field: None, bed: None }))),
            water: Some(rustgis_map::view::TerrainWater { layer: "lagos".into(), level: None, glint: 0.0, shore: 0.35 }),
        });
        let frame = render(&mut m, &view).expect("a frame");
        let g = terrain::Ground::of(&m, &camera).expect("terrain");
        // On the near wall at `x`, `metres` high.
        let at = |frame: &Rendered, x: f64, metres: f64| {
            let edge = Coord::new(x, -1000.0);
            let (u, v) = camera.ground_px(edge);
            let (px, py) = camera.project_raised(u, v, metres / g.per_unit(edge) / camera.res, view.width, view.height).expect("in view");
            frame.pixmap.pixel(px as u32, py as u32).expect("in the frame").demultiply()
        };
        let bluish = |c: tiny_skia::ColorU8| c.blue() > c.red() + 60 && c.blue() > c.green() + 30;
        let water = at(&frame, 500.0, 350.0);
        assert!(bluish(water), "in the lake's section: {water:?}");
        for (x, metres) in [(500.0, 0.0), (-500.0, 350.0)] {
            let c = at(&frame, x, metres);
            assert!(!bluish(c) && c.red() > c.blue(), "({x}, {metres}): {c:?}");
        }
        // Without water in the block the wall is ground there too.
        m.view.terrain.as_mut().unwrap().block = Some(block(None));
        let dry = at(&render(&mut m, &view).expect("a frame"), 500.0, 350.0);
        assert!(!bluish(dry) && dry.red() > dry.blue(), "{dry:?}");
    }

    #[test]
    fn the_settled_mesh_follows_the_picture_up_to_the_dem() {
        // #1882: each band's mesh grows with its picture, within 160 and 640 cells along its
        // longer side, and never past the DEM's own cells along its ground; a small DEM keeps
        // 160. #2037: the shorter side with cells of the same size, no fewer than 40.
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        type Band = ((u32, u32), (usize, usize), Option<(f64, f64)>);
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 10.0, bearing: 30.0, pitch: 65.0 };
        let cells = |side: u32, cell: f64, ppp: f64| -> Vec<Band> {
            let half = f64::from(side) * cell / 2.0;
            let gt = GeoTransform { origin_x: -half, origin_y: half, pixel_width: cell, pixel_height: -cell };
            let heights = vec![0.0; (side * side) as usize];
            let dem = Raster::new("dem", side, side, vec![heights], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
            let mut m = Map::new("Map");
            m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
            m.view.terrain = Some(rustgis_map::view::Terrain {
                source: rustgis_map::view::TerrainSource::Layer("dem".into()),
                exaggeration: 1.0,
                block: None,
                water: None,
            });
            let g = terrain::Ground::of(&m, &camera).expect("terrain");
            let view = View { width: 1600.0, height: 1100.0, pixels_per_point: ppp, camera, sky: false };
            camera
                .tilt_bands(view.width, view.height)
                .iter()
                .map(|b| {
                    let v = band_view(&view, b);
                    let (w, h) = v.pixel_size();
                    let c = [(0.0, 0.0), (v.width, 0.0), (0.0, v.height), (v.width, v.height)];
                    let along = g.cells_along(&c.map(|(x, y)| v.camera.to_map(x, y, v.width, v.height)));
                    ((w, h), band_cells(&v, (w, h), &g), along)
                })
                .collect()
        };
        let long = |b: &Band| b.1.0.max(b.1.1);
        // A DEM of 8 m cells, 16 km a side: finer than the bands' pictures.
        let (screen, print) = (cells(2000, 8.0, 1.0), cells(2000, 8.0, 3.0));
        assert!(print.iter().all(|b| (terrain::SETTLED_CELLS..=terrain::MAX_SETTLED_CELLS).contains(&long(b))), "{print:?}");
        assert!(screen.iter().zip(&print).all(|(a, b)| a.1.0 <= b.1.0 && a.1.1 <= b.1.1), "{screen:?} vs {print:?}");
        assert!(print.iter().any(|b| long(b) == terrain::MAX_SETTLED_CELLS), "{print:?}");
        assert!(screen.iter().any(|b| long(b) > terrain::SETTLED_CELLS && long(b) < terrain::MAX_SETTLED_CELLS), "{screen:?}");
        // The bands are wider than tall: fewer rows than columns, each as many pixels high as a
        // column is wide (to the pixel), or the moving drape's 40.
        for b in screen.iter().chain(&print) {
            let ((w, h), (nx, ny), _) = *b;
            assert!(w > h && ny < nx, "{b:?}");
            let (cw, ch) = (f64::from(w) / nx as f64, f64::from(h) / ny as f64);
            assert!(ny == terrain::CELLS || (ch <= cw && cw - ch < ch / (ny - 1) as f64), "{b:?}");
        }
        // A coarser DEM caps each side at its cells along it, no lower than 160 along the longer
        // side and 40 along the shorter.
        let coarse = cells(400, 40.0, 3.0);
        let cap = |d: Option<f64>, floor: usize| d.unwrap_or(0.0).ceil().max(floor as f64) as usize;
        for b in &coarse {
            let (_, (nx, ny), along) = *b;
            assert!(nx <= cap(along.map(|a| a.0), terrain::SETTLED_CELLS), "{b:?}");
            assert!(ny <= cap(along.map(|a| a.1), terrain::CELLS), "{b:?}");
        }
        assert!(coarse.iter().zip(&print).any(|(c, p)| c.1.0 < p.1.0), "{coarse:?} vs {print:?}");
        // A 120-cell DEM: 160 across everywhere, as before.
        assert!(cells(120, 100.0, 3.0).iter().all(|b| b.1.0 == terrain::SETTLED_CELLS), "{:?}", cells(120, 100.0, 3.0));
    }

    #[test]
    fn a_cancelled_export_stops_laying_the_map_over_its_terrain() {
        // Cancelled once the terrain's drawing has looked once: before its second band's grid.
        struct CancelledMidway(std::sync::atomic::AtomicUsize);
        impl rustgis_data::progress::Probe for CancelledMidway {
            fn cancelled(&self) -> bool {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 1
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.6)), res: 600.0, bearing: 0.0, pitch: 65.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let mut m = hill_map();
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 2.0,
            block: None,
            water: None,
        });
        if let Some(l) = m.layers.iter_mut().find(|l| l.name == "dem") {
            l.visible = true;
        }
        assert!(render(&mut m, &view).is_some());
        assert!(render_png(&mut m, &view).is_ok());
        // Cancelled, the frame stops with its ground half laid, and isn't handed on: an export
        // says it was cancelled.
        let probe = std::sync::Arc::new(CancelledMidway(std::sync::atomic::AtomicUsize::new(0)));
        {
            let _probe = rustgis_data::progress::install(Some(probe.clone()));
            assert!(render(&mut m, &view).is_none());
        }
        assert!(probe.0.load(std::sync::atomic::Ordering::Relaxed) >= 2, "the drawing went on after the first look");
        probe.0.store(0, std::sync::atomic::Ordering::Relaxed);
        let _probe = rustgis_data::progress::install(Some(probe));
        assert_eq!(render_png(&mut m, &view).err().as_deref(), Some(rustgis_data::DataError::Cancelled.to_string().as_str()));
    }

    #[test]
    fn a_settled_frame_gone_out_of_date_stops_laying_its_terrain() {
        // A settled frame's worker stops it (`cancel`): the drape, now up to 640 cells a band
        // (#1882), stops too, before reading another band's grid.
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.6)), res: 600.0, bearing: 0.0, pitch: 65.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let mut m = hill_map();
        m.view.terrain = Some(rustgis_map::view::Terrain {
            source: rustgis_map::view::TerrainSource::Layer("dem".into()),
            exaggeration: 2.0,
            block: None,
            water: None,
        });
        let ground = terrain::Ground::of(&m, &camera).expect("terrain");
        let bands: Vec<(View, (f64, f64), Pixmap)> = camera
            .tilt_bands(view.width, view.height)
            .iter()
            .filter_map(|b| {
                let v = band_view(&view, b);
                let (w, h) = v.pixel_size();
                Some((v, b.depth, Pixmap::new(w, h)?))
            })
            .collect();
        let mut pm = Pixmap::new(400, 300).expect("a pixmap");
        assert!(drape_terrain(&mut pm, &view, &m, &bands, &ground, &Env::default()));
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let _stop = cancel::install(flag);
        assert!(!drape_terrain(&mut pm, &view, &m, &bands, &ground, &Env::default()));
    }

    #[test]
    fn a_tilted_view_draws_the_ground_in_perspective_under_a_sky() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        // 100 px north of the centre at its scale.
        d.push(Some(Geometry::Point(Coord::new(0.0, 100.0 * 1000.0 / 111_319.49))), vec![Value::Text("Ahead".into())]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 2.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        assert_eq!((r.pixmap.width(), r.pixmap.height()), (800, 600));
        // The point is drawn where the camera puts it: ahead, foreshortened toward the centre.
        let (_, want_y) = camera.to_screen(lonlat_to_merc(Coord::new(0.0, 100.0 * 1000.0 / 111_319.49)), 400.0, 300.0);
        assert!(want_y < 150.0 - 20.0 && want_y > 150.0 - 100.0, "{want_y}");
        let bg = r.pixmap.pixel(400, 590).unwrap();
        let (mut n, mut sy) = (0.0, 0.0);
        for (k, p) in r.pixmap.pixels().iter().enumerate() {
            let (x, y) = (k as u32 % 800, k as u32 / 800);
            if (390..410).contains(&x) && y > 150 && *p != bg {
                n += 1.0;
                sy += f64::from(y);
            }
        }
        assert!(n > 0.0 && (sy / n / 2.0 - want_y).abs() < 4.0, "drawn at {}, want {want_y}", sy / n / 2.0);
        // Its label is placed there, upright.
        let l = r.labels.iter().find(|l| l.text == "Ahead").expect("placed");
        assert!((f64::from(l.y) - want_y).abs() < 20.0, "{}", l.y);
        // Steeper, the sky shows at the top in the sky colour, and the ground at the bottom.
        let steep = View { camera: Camera { pitch: 80.0, ..camera }, ..view };
        let r = render(&mut m, &steep).unwrap();
        let (sky, _) = tilt_sky(&m);
        let top = r.pixmap.pixel(400, 0).unwrap();
        assert!((i32::from(top.red()) - i32::from(sky.r())).abs() <= 2 && (i32::from(top.blue()) - i32::from(sky.b())).abs() <= 2);
        assert!(r.pixmap.pixels().iter().all(|p| p.alpha() == 255));
        // A pitch past the limit or no number is kept to the limit or looks straight down.
        assert!(render(&mut m, &View { camera: Camera { pitch: 400.0, ..camera }, ..view }).is_some());
        let flat = render(&mut m, &View { camera: Camera { pitch: 0.0, ..camera }, ..view }).unwrap();
        let nan = render(&mut m, &View { camera: Camera { pitch: f64::NAN, ..camera }, ..view }).unwrap();
        assert_eq!(nan.pixmap.data(), flat.pixmap.data());
    }

    #[test]
    fn point_markers_stand_upright_in_a_tilted_view() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("pts", GeometryType::Point, vec![]);
        // At the centre, and 150 px ahead of it at its scale.
        let ahead = 150.0 * 1000.0 / 111_319.49;
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, ahead))), vec![]);
        let id = m.add_dataset(d);
        let red = Rgba::rgb(255, 0, 0);
        if let Some(l) = m.layer_mut(id) {
            l.renderer =
                rustgis_map::Renderer::Single(Symbol { fill: red, stroke: red, stroke_width: 0.0, size: 20.0, marker: Marker::Circle });
            l.selection = vec![1];
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 30.0, pitch: 70.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        // The red pixels' box in the rows `ys` (logical px).
        let bbox = |ys: std::ops::Range<u32>| {
            let (mut x0, mut x1, mut y0, mut y1) = (u32::MAX, 0, u32::MAX, 0);
            for (k, p) in r.pixmap.pixels().iter().enumerate() {
                let (x, y) = (k as u32 % 400, k as u32 / 400);
                if ys.contains(&y) && p.red() > 200 && p.green() < 60 && p.blue() < 60 {
                    (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
                }
            }
            (x1.saturating_sub(x0) + 1, y1.saturating_sub(y0) + 1)
        };
        // The marker at the centre faces the viewer: as tall as it is wide, its symbol's size,
        // where on the ground it would be squashed to a third as tall.
        let (w, h) = bbox(135..166);
        assert!((18..=22).contains(&w) && w.abs_diff(h) <= 1, "{w} × {h}");
        // The one ahead is farther: smaller, still round, and selected (the selection colour
        // rings it).
        let (_, y) = camera.to_screen(lonlat_to_merc(Coord::new(0.0, ahead)), 400.0, 300.0);
        let y = y.round() as u32;
        let (fw, fh) = bbox(y.saturating_sub(12)..y + 12);
        assert!(fw < w && fw > 4 && fw.abs_diff(fh) <= 1, "{fw} × {fh}");
        let ring = r.pixmap.pixels().iter().any(|p| p.red() < 40 && p.green() > 200 && p.blue() > 230);
        assert!(ring, "the selected marker is ringed");
        // Both stand in the drape's list, far first.
        let up = upright_markers(&mut m, &view, 0.3);
        assert_eq!(up.len(), 2);
        assert!(up.first().is_some_and(|u| u.selected) && up.get(1).is_some_and(|u| !u.selected));
        // With a reference scale twice the view's, they stand twice the size.
        let size = up.first().map(|u| u.symbol.size).unwrap_or_default();
        let scale = m.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
        m.layer_mut(id).unwrap().reference_scale = Some(scale * 2.0);
        let up = upright_markers(&mut m, &view, 0.3);
        assert!(up.iter().all(|u| (u.symbol.size - size * 2.0).abs() < 1e-3), "{size}");
        m.layer_mut(id).unwrap().reference_scale = None;
        // A point layer seen flat draws as before, and an aggregation stays on the ground.
        if let Some(l) = m.layer_mut(id) {
            l.aggregation = Some(rustgis_map::effects::Aggregation { hexagons: true, size: 20.0 });
        }
        assert!(upright_markers(&mut m, &view, 0.3).is_empty());
    }

    /// A diagram shows on an extruded polygon in a flat view, over the extrusion, and on a point
    /// layer in a tilted view, where its markers lie on the ground with it rather than stand up
    /// (#1596: both drew no chart at all).
    #[test]
    fn diagrams_show_on_extruded_polygons_and_tilted_points() {
        let magenta = rustgis_map::Rgba::rgb(255, 0, 255);
        let diagram = rustgis_map::DiagramSettings {
            kind: rustgis_map::DiagramKind::Pie,
            categories: vec![rustgis_map::DiagramCategory { field: "n".into(), colour: magenta }],
            size: rustgis_map::DiagramSize::Fixed(12.0),
            start_angle: 0.0,
            background: None,
            stroke: rustgis_map::DiagramSettings::default_stroke(),
            stroke_width: 0.75,
            labels: rustgis_map::DiagramLabel::None,
        };
        let magentas = |r: &Rendered| {
            r.pixmap.pixels().iter().filter(|p| p.red() > 200 && p.green() < 60 && p.blue() > 200 && p.alpha() > 200).count()
        };
        // An extruded square in a flat view, its chart at the centre.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("blocks", GeometryType::Polygon, vec![Field::new("n", FieldType::Double)]);
        let s = 0.9;
        let ring = vec![Coord::new(-s, -s), Coord::new(s, -s), Coord::new(s, s), Coord::new(-s, s), Coord::new(-s, -s)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Float(5.0)]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.diagram = Some(diagram.clone());
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: None,
                height: 20_000.0,
                factor: 1.0,
                face_culling: true,
                lighting: true,
                shadows: false,
                ..Default::default()
            });
        }
        let flat =
            View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 2000.0), sky: false };
        let r = render(&mut m, &flat).unwrap();
        assert!(magentas(&r) > 100, "the extruded square's chart: {} px", magentas(&r));
        // Tilted, the square stands up and shows no chart (the notice says so).
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 45.0 };
        let tilted = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &tilted).unwrap();
        assert_eq!(magentas(&r), 0, "no chart on a tilted extrusion");
        // A point in a tilted view.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(5.0)]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.diagram = Some(diagram);
        }
        assert!(!stands_up(&m, &m.layers[0]), "a point layer with a diagram lies on the ground");
        let r = render(&mut m, &tilted).unwrap();
        assert!(magentas(&r) > 30, "the tilted point's chart: {} px", magentas(&r));
        // Aggregated, the points draw their bins and no chart (the notice says so).
        if let Some(l) = m.layer_mut(id) {
            l.aggregation = Some(rustgis_map::effects::Aggregation { hexagons: true, size: 24.0 });
        }
        let r = render(&mut m, &flat).unwrap();
        assert_eq!(magentas(&r), 0, "no chart on aggregated points");
    }

    #[test]
    fn extrusions_stand_up_in_a_tilted_view() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("blocks", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        // A square about 200 km a side at the centre.
        let s = 0.9;
        let ring = vec![Coord::new(-s, -s), Coord::new(s, -s), Coord::new(s, s), Coord::new(-s, s), Coord::new(-s, -s)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Block".into())]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: None,
                height: 100_000.0,
                factor: 1.0,
                face_culling: true,
                lighting: true,
                shadows: true,
                ..Default::default()
            });
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        // The square on the ground spans these rows; its roof stands well above them.
        let (_, ground_top) = camera.to_screen(lonlat_to_merc(Coord::new(0.0, s)), 400.0, 300.0);
        let r = render(&mut m, &view).unwrap();
        let bg = r.pixmap.pixel(5, 295).unwrap();
        let top_ink = (0..300u32).find(|&y| (150..250).any(|x| r.pixmap.pixel(x, y).is_some_and(|p| p != bg))).unwrap();
        assert!(f64::from(top_ink) < ground_top - 15.0, "roof from row {top_ink}, ground from {ground_top}");
        // Its label is lifted onto the roof, above the ground under it.
        let l = r.labels.iter().find(|l| l.text == "Block").expect("placed");
        assert!(f64::from(l.y) < 150.0 - 15.0, "label at {}", l.y);
        // The moving view's tessellation holds the square, roof and walls, at its height.
        let shapes = extruded_shapes(&mut m, &view);
        assert_eq!(shapes.len(), 1);
        assert!(shapes[0].roof_indices.len() >= 6 && shapes[0].rings.len() == 1 && shapes[0].metres == 100_000.0);
        // Heights follow each feature's own scale, not the view centre's: at the equator a metre
        // is a Web Mercator unit, at 60°N two (#433 review; a view centred near a pole stood
        // features elsewhere up several times too tall).
        assert!((shapes[0].height / 100_000.0 - 1.0).abs() < 0.01, "{}", shapes[0].height);
        // A long block reaching from behind the eye into view stands up where it is in front (it
        // was dropped whole when its middle or a corner was out of reach).
        let long =
            vec![Coord::new(-0.5, -40.0), Coord::new(0.5, -40.0), Coord::new(0.5, 0.5), Coord::new(-0.5, 0.5), Coord::new(-0.5, -40.0)];
        assert!(camera.try_to_screen(lonlat_to_merc(Coord::new(0.0, -40.0)), 400.0, 300.0).is_none(), "behind the eye");
        let mut flat_map = m.clone();
        if let Some(l) = m.layers.first_mut() {
            l.dataset.features.clear();
            l.dataset.push(Some(Geometry::Polygon(vec![vec![long.clone()]])), vec![Value::Text("Long".into())]);
            l.touch_geometry();
        }
        if let Some(l) = flat_map.layers.first_mut() {
            l.dataset.features.clear();
            l.dataset.push(Some(Geometry::Polygon(vec![vec![long]])), vec![Value::Text("Long".into())]);
            l.touch_geometry();
            l.extrusion = None;
        }
        let up = render(&mut m, &view).unwrap();
        let down = render(&mut flat_map, &view).unwrap();
        let changed = up.pixmap.pixels().iter().zip(down.pixmap.pixels()).filter(|(a, b)| a != b).count();
        assert!(changed > 2000, "the long block stands up: {changed} px");
        if let Some(l) = m.layers.first_mut() {
            let north =
                vec![Coord::new(-1.0, 59.0), Coord::new(1.0, 59.0), Coord::new(1.0, 61.0), Coord::new(-1.0, 61.0), Coord::new(-1.0, 59.0)];
            l.dataset.features.clear();
            l.dataset.push(Some(Geometry::Polygon(vec![vec![north]])), vec![Value::Text("North".into())]);
            l.touch_geometry();
        }
        // Seen from a camera at another latitude, the block's height is still its own latitude's.
        // (A camera so far that the block is off its ground leaves it out: see
        // an_extruded_ring_with_a_hole_is_open_over_it.)
        let south = View { camera: Camera { center: lonlat_to_merc(Coord::new(0.0, 57.0)), ..camera }, ..view };
        let shapes = extruded_shapes(&mut m, &south);
        assert_eq!(shapes.len(), 1);
        assert!((shapes[0].height / 200_000.0 - 1.0).abs() < 0.05, "{}", shapes[0].height);
    }

    /// A label's key names its feature by id (#1046): an extruded feature's label rises by its own
    /// height, also once its row no longer follows its id.
    #[test]
    fn labels_rise_by_their_own_features_height() {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("blocks", GeometryType::Polygon, vec![Field::new("h", FieldType::Double)]);
        let s = 0.1;
        let ring = vec![Coord::new(-s, -s), Coord::new(s, -s), Coord::new(s, s), Coord::new(-s, s), Coord::new(-s, -s)];
        for h in [0.0, 100_000.0, 0.0] {
            d.push(Some(Geometry::Polygon(vec![vec![ring.clone()]])), vec![Value::Float(h)]);
        }
        // The first one deleted: the tall one (id 2) is row 0 and the low one (id 3) row 1.
        d.features.remove(0);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().extrusion = Some(rustgis_map::effects::Extrusion {
            field: Some("h".into()),
            height: 0.0,
            factor: 1.0,
            face_culling: true,
            lighting: true,
            shadows: true,
            ..Default::default()
        });
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let at_centre = |text: &str| PlacedLabel { y: 150.0, ..label(text, 200.0, None, 0.0) };
        // The tall one with no row, looked up by id; the low one offered from row 0 before the
        // tall one took it there: the row is a hint the id overrules.
        let low = Candidate { row: 0, ..(at_centre("Low"), 1.0, (id, 3, 0, 0)).into() };
        let mut c: Vec<Candidate> = vec![(at_centre("Tall"), 1.0, (id, 2, 0, 0)).into(), low];
        raise_labels(&m, &view, &mut c);
        assert!(c[0].label.y < 150.0 - 15.0, "the tall one rises onto its roof: {}", c[0].label.y);
        assert!((c[1].label.y - 150.0).abs() < 1.0, "the low one stays on the ground: {}", c[1].label.y);
    }

    /// A square about 200 km a side at the centre, extruded `height` m from `base` m.
    fn raised_square(height: f64, base: f64, shadows: bool) -> Map {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("blocks", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let s = 0.9;
        let ring = vec![Coord::new(-s, -s), Coord::new(s, -s), Coord::new(s, s), Coord::new(-s, s), Coord::new(-s, -s)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Block".into())]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.labels.enabled = true;
            l.extrusion = Some(rustgis_map::effects::Extrusion { height, base, shadows, ..Default::default() });
        }
        m
    }

    /// The first and last rows (over the middle columns) that differ from the background.
    fn ink_rows(r: &Rendered) -> (u32, u32) {
        let bg = r.pixmap.pixel(5, 295).unwrap();
        let ink = |y: &u32| (150..250).any(|x| r.pixmap.pixel(x, *y).is_some_and(|p| p != bg));
        ((0..300u32).find(ink).unwrap(), (0..300u32).rev().find(ink).unwrap())
    }

    #[test]
    fn a_raised_part_starts_at_its_base_in_a_flat_view() {
        let view =
            View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 2000.0), sky: false };
        let (top, bottom) = ink_rows(&render(&mut raised_square(50_000.0, 0.0, false), &view).unwrap());
        let (top_up, bottom_up) = ink_rows(&render(&mut raised_square(50_000.0, 50_000.0, false), &view).unwrap());
        // 50 km is 25 px at this scale: the roof and the whole part rise by about that.
        assert!(top_up + 15 < top, "roof from row {top_up}, from {top} without a base");
        assert!(bottom_up + 15 < bottom, "foot at row {bottom_up}, at {bottom} without a base");
        // A base that is no use (negative) draws what no base does.
        let plain = render(&mut raised_square(50_000.0, 0.0, false), &view).unwrap();
        let junk = render(&mut raised_square(50_000.0, -9.0, false), &view).unwrap();
        assert_eq!(plain.pixmap.data(), junk.pixmap.data());
    }

    #[test]
    fn a_raised_part_stands_higher_in_a_tilted_view() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let (top, _) = ink_rows(&render(&mut raised_square(50_000.0, 0.0, true), &view).unwrap());
        let (top_up, _) = ink_rows(&render(&mut raised_square(50_000.0, 50_000.0, true), &view).unwrap());
        assert!(top_up + 10 < top, "roof from row {top_up}, from {top} without a base");
        let plain = render(&mut raised_square(50_000.0, 0.0, true), &view).unwrap();
        let junk = render(&mut raised_square(50_000.0, f64::NAN, true), &view).unwrap();
        assert_eq!(plain.pixmap.data(), junk.pixmap.data(), "a base that is no number is the ground");
    }

    /// A label sits on the roof, at the base plus the height (it rose by the height alone).
    #[test]
    fn a_raised_label_sits_at_base_plus_height() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 0.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let lifted = |height: f64, base: f64| {
            let m = raised_square(height, base, false);
            let id = m.layers[0].id;
            let mut c: Vec<Candidate> = vec![(PlacedLabel { y: 150.0, ..label("Block", 200.0, None, 0.0) }, 1.0, (id, 1, 0, 0)).into()];
            raise_labels(&m, &view, &mut c);
            c[0].label.y
        };
        let (on_stilts, whole, short) = (lifted(50_000.0, 50_000.0), lifted(100_000.0, 0.0), lifted(50_000.0, 0.0));
        assert!((on_stilts - whole).abs() < 0.5, "base + height is the roof: {on_stilts} vs {whole}");
        assert!(on_stilts < short - 10.0, "higher than the height alone: {on_stilts} vs {short}");
        // A height below the ground (a hand-edited file) is none, as the walls draw it: the label
        // sits on the roof at the base.
        assert!((lifted(-50_000.0, 50_000.0) - short).abs() < 0.5, "at the base, where the roof is");
    }

    /// The GPU's commands stand the walls on the base, the roof at the base plus the height, and
    /// the shadow falls from the base's to the top's.
    #[test]
    fn gpu_extrusions_stand_on_their_base() {
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 60.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let z_range = |height: f64, base: f64| {
            let shapes = extruded_shapes(&mut raised_square(height, base, true), &view);
            assert_eq!(shapes.len(), 1);
            assert!((shapes[0].base_metres - base).abs() < 1e-9);
            let (b, h) = (shapes[0].base_height, shapes[0].height);
            let (mut zs, mut falls) = (Vec::new(), Vec::new());
            for cmd in extrusion_cmds(&shapes, [0.0, 0.0]).expect("within the budget") {
                let gpu_scene::DrawCmd::Extrusion { vertices, shadows, .. } = cmd else { panic!("an extrusion") };
                if shadows {
                    falls.extend(vertices.iter().map(|v| f64::from(v.info[3])));
                } else {
                    zs.extend(vertices.iter().map(|v| f64::from(v.position[2])));
                }
            }
            let range = |v: &[f64]| (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(f64::MIN, f64::max));
            (b, h, range(&zs), range(&falls))
        };
        let (b, h, (zlo, zhi), (flo, fhi)) = z_range(50_000.0, 50_000.0);
        assert!(b > 0.0 && h > 0.0);
        let near = |a: f64, e: f64| (a - e).abs() <= e.abs() * 1e-5 + 1e-3;
        assert!(near(zlo, b) && near(zhi, b + h), "walls from {zlo} to {zhi}, not {b} to {}", b + h);
        assert!(near(flo, b) && near(fhi, b + h), "shadow falls from {flo} to {fhi}, not {b} to {}", b + h);
        // No base: from the ground, as before.
        let (_, h, (zlo, zhi), (flo, fhi)) = z_range(50_000.0, 0.0);
        assert!(zlo == 0.0 && near(zhi, h) && flo == 0.0 && near(fhi, h), "{zlo} {zhi} {flo} {fhi}");
    }

    /// Extruded features with junk heights or roof indices (hostile data) give finite geometry
    /// or are left out, never garbage.
    #[test]
    fn gpu_extrusions_survive_junk_heights() {
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0)];
        let shape = |height: f64, roof_indices: Vec<u32>| ExtrudedShape {
            origin: Coord::new(0.0, 0.0),
            center: Coord::new(5.0, 5.0),
            roof: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            roof_indices,
            rings: vec![ring.clone()],
            holes: vec![],
            metres: height,
            height,
            base_metres: 0.0,
            base_height: 0.0,
            fill: Rgba::rgb(200, 100, 50),
            stroke: Rgba::rgb(0, 0, 0),
            face_culling: true,
            lighting: true,
            shadows: true,
        };
        let shapes = [shape(f64::NAN, vec![0, 1, 2, 0, 2, 3]), shape(f64::INFINITY, vec![0, 1, 2]), shape(5.0, vec![0, 1, 99])];
        for cmd in extrusion_cmds(&shapes, [0.0, 0.0]).expect("within the budget") {
            let gpu_scene::DrawCmd::Extrusion { vertices, indices, .. } = cmd else { panic!("an extrusion") };
            assert!(vertices.iter().all(|v| v.position.iter().chain(&v.info).all(|x| x.is_finite())));
            assert!(indices.iter().all(|i| (*i as usize) < vertices.len()));
        }
        // A base and a height at the cap stand within it together.
        let tall = ExtrudedShape { base_metres: 1e12, base_height: 1e12, ..shape(1e12, vec![0, 1, 2, 0, 2, 3]) };
        for cmd in extrusion_cmds(&[tall], [0.0, 0.0]).expect("within the budget") {
            let gpu_scene::DrawCmd::Extrusion { vertices, .. } = cmd else { panic!("an extrusion") };
            assert!(vertices.iter().all(|v| v.position[2] <= 1e9 && v.info[3] <= 1e9));
        }
    }

    /// A raised footprint's shadow also covers where the base's shifted footprint falls inside a
    /// hole of the top one: the hole's walls cast their sweep too. A solid block needs nothing more.
    #[test]
    fn a_raised_part_with_a_hole_casts_its_holes_walls_too() {
        let c = Coord::new;
        let ring = |a: f64| vec![c(-a, -a), c(a, -a), c(a, a), c(-a, a)];
        let shape = |base: f64, holes: Vec<Vec<Coord>>| ExtrudedShape {
            origin: c(0.0, 0.0),
            center: c(0.0, 0.0),
            roof: vec![[-10.0, -10.0], [10.0, -10.0], [10.0, 10.0], [-10.0, 10.0]],
            roof_indices: vec![0, 1, 2, 0, 2, 3],
            rings: vec![ring(10.0)],
            holes,
            metres: 5.0,
            height: 5.0,
            base_metres: base,
            base_height: base,
            fill: Rgba::rgb(200, 100, 50),
            stroke: Rgba::rgb(0, 0, 0),
            face_culling: true,
            lighting: true,
            shadows: true,
        };
        let falls = |base: f64, holes: Vec<Vec<Coord>>| -> Vec<f32> {
            let cmds = extrusion_cmds(&[shape(base, holes)], [0.0, 0.0]).expect("within the budget");
            cmds.into_iter()
                .filter_map(|cmd| match cmd {
                    gpu_scene::DrawCmd::Extrusion { vertices, shadows: true, .. } => Some(vertices),
                    _ => None,
                })
                .flatten()
                .map(|v| v.info[3])
                .collect()
        };
        let (ground, raised) = (falls(0.0, vec![ring(4.0)]), falls(10.0, vec![ring(4.0)]));
        // The roof's 4 vertices come first, then the sides: the outer ring's, and (raised) the hole's.
        assert_eq!(raised.len(), ground.len() + 16, "the hole's 4 walls cast their sweep");
        assert_eq!(raised.get(..4), Some(&[15.0f32; 4][..]), "the roof from the top");
        assert_eq!(raised.iter().filter(|f| **f == 10.0).count(), 16, "8 sides, each from the base");
        assert_eq!(ground.get(..4), Some(&[5.0f32; 4][..]));
        assert_eq!(ground.iter().filter(|f| **f == 0.0).count(), 8, "no base: the outer sides' feet alone fall from the ground");
        // A solid block casts as many vertices raised as on the ground.
        assert_eq!(falls(10.0, vec![]).len(), falls(0.0, vec![]).len());
    }

    fn ring_px(cam: &Camera) -> Vec<(f64, f64)> {
        let (u, v) = cam.ground_px(cam.center);
        vec![(u - 60.0, v - 60.0), (u + 60.0, v - 60.0), (u + 60.0, v + 60.0), (u - 60.0, v + 60.0)]
    }

    /// The walls' feet stand at the base (projected raised by it), not on the ground.
    #[test]
    fn tilted_walls_stand_on_their_base() {
        let cam = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 60.0 };
        let (w, h) = (400.0, 300.0);
        let ring = ring_px(&cam);
        let feet = |base: f64| -> Vec<(f64, f64)> {
            tilted_walls(&cam, w, h, std::slice::from_ref(&ring), &[], base, 40.0, false, false)
                .iter()
                .flat_map(|wall| [wall.quad[0], wall.quad[1]])
                .collect()
        };
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
        let at = |base: f64| -> Vec<(f64, f64)> { ring.iter().filter_map(|p| cam.project_raised(p.0, p.1, base, w, h)).collect() };
        let (grounded, raised) = (feet(0.0), feet(30.0));
        assert_eq!(raised.len(), 8, "four walls, two feet each");
        let (on_ground, on_base) = (at(0.0), at(30.0));
        assert!(grounded.iter().all(|f| on_ground.iter().any(|p| near(*f, *p))));
        assert!(raised.iter().all(|f| on_base.iter().any(|p| near(*f, *p))), "{raised:?} vs {on_base:?}");
        assert!(!raised.iter().any(|f| on_ground.iter().any(|p| near(*f, *p))), "no foot left on the ground");
    }

    /// The shadow's sides start from the outline moved by the base's shift, not from the outline.
    #[test]
    fn tilted_shadow_quads_start_from_the_base_shadow() {
        let cam = Camera { center: Coord::new(0.0, 0.0), res: 2000.0, bearing: 30.0, pitch: 60.0 };
        let (w, h) = (400.0, 300.0);
        let ring = ring_px(&cam);
        let quads = tilted_shadow_quads(&cam, w, h, std::slice::from_ref(&ring), 30.0, 40.0);
        assert_eq!(quads.len(), 4);
        let (bu, bv) = shadow_shift(30.0);
        assert!(bu != 0.0 || bv != 0.0);
        let near = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9;
        for (i, q) in quads.iter().enumerate() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let ground = |p: (f64, f64)| cam.project_raised(p.0, p.1, 0.0, w, h).unwrap();
            assert!(near(q[0], ground((a.0 + bu, a.1 + bv))) && near(q[1], ground((b.0 + bu, b.1 + bv))), "side {i}: {q:?}");
            assert!(!near(q[0], ground(a)), "not the outline itself");
        }
    }

    /// The flat shadow falls from the base's to the top's: raising a part moves the ink it casts.
    #[test]
    fn a_raised_part_casts_its_flat_shadow_further_away() {
        let view =
            View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 2000.0), sky: false };
        // The corner of the pixels a shadow changes (the far south-east of them).
        let reach = |base: f64| {
            let lit = render(&mut raised_square(50_000.0, base, false), &view).unwrap();
            let dark = render(&mut raised_square(50_000.0, base, true), &view).unwrap();
            let width = lit.pixmap.width() as usize;
            let (mut x, mut y) = (0usize, 0usize);
            for (i, (a, b)) in lit.pixmap.data().chunks(4).zip(dark.pixmap.data().chunks(4)).enumerate() {
                if a != b {
                    (x, y) = (x.max(i % width), y.max(i / width));
                }
            }
            (x, y)
        };
        let (grounded, raised) = (reach(0.0), reach(50_000.0));
        assert!(grounded.0 > 0 && grounded.1 > 0, "the shadow shows: {grounded:?}");
        assert!(raised.0 > grounded.0 + 4 && raised.1 > grounded.1 + 2, "{raised:?} vs {grounded:?}");
    }

    #[test]
    fn a_globe_turns_and_tilts() {
        let mut m = Map::new("Map");
        m.projection = rustgis_map::Projection::Globe;
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 40.0)), res: 20_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let plain = render(&mut m, &view).unwrap();
        let turned = render(&mut m, &View { camera: Camera { bearing: 40.0, ..camera }, ..view }).unwrap();
        let tilted = render(&mut m, &View { camera: Camera { pitch: 60.0, ..camera }, ..view }).unwrap();
        assert_ne!(plain.pixmap.data(), turned.pixmap.data());
        assert_ne!(plain.pixmap.data(), tilted.pixmap.data());
    }

    #[test]
    fn an_extruded_ring_with_a_hole_is_open_over_it() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("yard", GeometryType::Polygon, vec![]);
        let outer =
            vec![Coord::new(-2.0, -2.0), Coord::new(2.0, -2.0), Coord::new(2.0, 2.0), Coord::new(-2.0, 2.0), Coord::new(-2.0, -2.0)];
        let hole = vec![Coord::new(-1.2, -1.2), Coord::new(-1.2, 1.2), Coord::new(1.2, 1.2), Coord::new(1.2, -1.2), Coord::new(-1.2, -1.2)];
        d.push(Some(Geometry::Polygon(vec![vec![outer, hole]])), vec![]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: None,
                height: 20_000.0,
                factor: 1.0,
                face_culling: true,
                lighting: true,
                shadows: false,
                ..Default::default()
            });
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2_000.0, bearing: 0.0, pitch: 30.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        // The middle of the courtyard shows the ground, not a roof over it.
        assert_eq!(r.pixmap.pixel(200, 150), r.pixmap.pixel(5, 295));
        // Its walls stand inside the roof's outline.
        let shapes = extruded_shapes(&mut m, &view);
        assert_eq!((shapes[0].rings.len(), shapes[0].holes.len()), (1, 1));
        // Off the ground the view shows, a feature isn't tessellated at all.
        let far = View { camera: Camera { center: Coord::new(5e6, 5e6), ..camera }, ..view };
        assert!(extruded_shapes(&mut m, &far).is_empty());
        // In a hidden group, the layer stands up nowhere.
        let mut g = rustgis_map::LayerGroup::new("hidden");
        g.visible = false;
        g.children = vec![id];
        m.groups.push(g);
        assert!(extruded_shapes(&mut m, &view).is_empty());
        let hidden = render(&mut m, &view).unwrap();
        assert_eq!(hidden.pixmap.pixel(200, 150), hidden.pixmap.pixel(5, 295));
    }

    /// A map with one extruded square seen tilted, and the layer's id (#1669).
    fn tilted_extrusion() -> (Map, u32, View) {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("block", GeometryType::Polygon, vec![]);
        let ring = vec![Coord::new(-2.0, -2.0), Coord::new(2.0, -2.0), Coord::new(2.0, 2.0), Coord::new(-2.0, 2.0), Coord::new(-2.0, -2.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let id = m.add_dataset(d);
        if let Some(l) = m.layer_mut(id) {
            l.extrusion = Some(rustgis_map::effects::Extrusion {
                field: None,
                height: 200_000.0,
                factor: 1.0,
                face_culling: true,
                lighting: true,
                shadows: true,
                ..Default::default()
            });
        }
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 2_000.0, bearing: 0.0, pitch: 60.0 };
        (m, id, View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false })
    }

    #[test]
    fn a_tilted_extrusion_fades_with_its_layer_and_groups_transparency() {
        let bytes = |m: &mut Map, v: &View| render(m, v).unwrap().pixmap.data().to_vec();
        let (mut m, id, view) = tilted_extrusion();
        let opaque = bytes(&mut m, &view);
        // The layer not drawn at all: what 100% must show.
        let set = |m: &mut Map, t: f32| m.layer_mut(id).map(|l| l.transparency = t);
        if let Some(l) = m.layer_mut(id) {
            l.visible = false;
        }
        let none = bytes(&mut m, &view);
        assert_ne!(opaque, none);
        if let Some(l) = m.layer_mut(id) {
            l.visible = true;
        }
        // 0% is as if no transparency were set; 100% shows nothing of the layer; 50% is between.
        set(&mut m, 0.0);
        assert_eq!(bytes(&mut m, &view), opaque);
        set(&mut m, 100.0);
        assert_eq!(bytes(&mut m, &view), none);
        set(&mut m, 50.0);
        let half = bytes(&mut m, &view);
        assert_ne!(half, opaque);
        assert_ne!(half, none);
        // A group's transparency multiplies in: 50% in a layer and in its group is 75% in all.
        let mut g = rustgis_map::LayerGroup::new("g");
        g.children = vec![id];
        g.transparency = 50.0;
        m.groups.push(g);
        let both = bytes(&mut m, &view);
        set(&mut m, 75.0);
        m.groups.clear();
        assert_eq!(both, bytes(&mut m, &view));
        // A group at 100% hides it whatever the layer's own.
        let mut g = rustgis_map::LayerGroup::new("g");
        g.children = vec![id];
        g.transparency = 100.0;
        m.groups.push(g);
        set(&mut m, 0.0);
        assert_eq!(bytes(&mut m, &view), none);
    }

    #[test]
    fn extruded_shapes_carry_the_effective_opacity() {
        let (mut m, id, view) = tilted_extrusion();
        let alpha = |m: &mut Map| extruded_shapes(m, &view).iter().map(|s| s.fill.a()).collect::<Vec<_>>();
        assert_eq!(alpha(&mut m), vec![255]);
        if let Some(l) = m.layer_mut(id) {
            l.transparency = 50.0;
        }
        let mut g = rustgis_map::LayerGroup::new("g");
        g.children = vec![id];
        g.transparency = 50.0;
        m.groups.push(g);
        // 0.5 * 0.5 of 255, the symbol's own alpha ignored.
        assert_eq!(alpha(&mut m), vec![64]);
        if let Some(g) = m.groups.first_mut() {
            g.transparency = 100.0;
        }
        assert!(extruded_shapes(&mut m, &view).is_empty());
    }

    #[test]
    fn only_features_still_under_a_pixel_with_their_outline_are_splatted() {
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 2.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 2.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(0.25, 0.0), Coord::new(0.25, 0.25), Coord::new(0.0, 0.25), Coord::new(0.0, 0.0)];
        let g = Geometry::Polygon(vec![vec![ring]]);
        let mut pm = Pixmap::new(200, 200).unwrap();
        let thin = Symbol { fill: Rgba::rgb(200, 0, 0), stroke: Rgba::rgb(0, 0, 0), stroke_width: 0.5, size: 0.0, marker: Marker::Circle };
        assert!(crate::canvas::with_canvas(&mut pm, |c| ctx.splat(c, &g.extent(), &g, &thin)), "0.5 px across with a 1 px outline");
        // A 3 pt outline at 2× is 6 px wide: drawn as a ring, not a dot.
        let thick = Symbol { stroke_width: 3.0, ..thin };
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.splat(c, &g.extent(), &g, &thick)));
    }

    #[test]
    fn small_polygons_preserve_rectangular_coverage_and_refuse_complex_shapes() {
        let view = View {
            width: 40.0,
            height: 40.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let polygon = |x: f64, y: f64, width: f64, height: f64| {
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x, y),
                Coord::new(x + width, y),
                Coord::new(x + width, y + height),
                Coord::new(x, y + height),
                Coord::new(x, y),
            ]]])
        };
        for (width_px, height_px) in [(1.1, 1.1), (1.5, 1.5), (2.0, 2.0), (0.4, 1.9), (1.9, 0.4)] {
            for offset in [0.0, 0.13, 0.49, 0.87] {
                for (fill, stroke, width) in
                    [(Rgba::rgb(200, 120, 0), Rgba::rgb(30, 30, 30), 1.4), (Rgba::rgb(200, 120, 0), Rgba::rgb(30, 30, 30), 2.0)]
                {
                    let g = polygon(offset, offset, width_px, height_px);
                    let sym = Symbol { fill, stroke, stroke_width: width, size: 0.0, marker: Marker::Circle };
                    for white in [false, true] {
                        let mut actual = Pixmap::new(40, 40).unwrap();
                        if white {
                            actual.fill(tiny_skia::Color::WHITE);
                        }
                        let mut expected = actual.clone();
                        crate::canvas::with_canvas(&mut expected, |c| ctx.feature(c, &g, &sym));
                        assert!(crate::canvas::with_canvas(&mut actual, |c| ctx.small_polygon(c, &g.extent(), &g, &sym)));
                        let max = actual.data().iter().zip(expected.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                        assert!(
                            max <= 8,
                            "size {width_px}x{height_px}, offset {offset}, width {width}, white {white}: largest difference {max}"
                        );
                    }
                }
            }
        }
        let sym =
            Symbol { fill: Rgba::rgb(200, 120, 0), stroke: Rgba::rgb(30, 30, 30), stroke_width: 1.4, size: 0.0, marker: Marker::Circle };
        let mut pm = Pixmap::new(40, 40).unwrap();
        let square = polygon(0.0, 0.0, 1.5, 1.5);
        let hole = Geometry::Polygon(vec![vec![
            vec![Coord::new(0.0, 0.0), Coord::new(1.5, 0.0), Coord::new(1.5, 1.5), Coord::new(0.0, 1.5), Coord::new(0.0, 0.0)],
            vec![Coord::new(0.4, 0.4), Coord::new(1.1, 0.4), Coord::new(1.1, 1.1), Coord::new(0.4, 1.1), Coord::new(0.4, 0.4)],
        ]]);
        let triangle =
            Geometry::Polygon(vec![vec![vec![Coord::new(0.0, 0.0), Coord::new(1.5, 0.0), Coord::new(0.0, 1.5), Coord::new(0.0, 0.0)]]]);
        let multi = Geometry::Polygon(vec![
            vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.5, 0.0),
                Coord::new(1.5, 1.5),
                Coord::new(0.0, 1.5),
                Coord::new(0.0, 0.0),
            ]];
            2
        ]);
        let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.5, 1.5)]]);
        let inset = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(0.8, 0.0),
            Coord::new(0.8, 0.05),
            Coord::new(1.2, 0.05),
            Coord::new(1.2, 0.0),
            Coord::new(1.75, 0.0),
            Coord::new(1.75, 1.75),
            Coord::new(0.0, 1.75),
            Coord::new(0.0, 0.0),
        ]]]);
        let deep_inset = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(0.4, 0.0),
            Coord::new(0.4, 0.45),
            Coord::new(1.1, 0.45),
            Coord::new(1.1, 0.0),
            Coord::new(1.5, 0.0),
            Coord::new(1.5, 1.5),
            Coord::new(0.0, 1.5),
            Coord::new(0.0, 0.0),
        ]]]);
        let chamfer = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(0.8, 0.0),
            Coord::new(1.5, 0.7),
            Coord::new(1.5, 1.5),
            Coord::new(0.0, 1.5),
            Coord::new(0.0, 0.0),
        ]]]);
        for g in [hole, triangle, multi, line, inset, deep_inset, chamfer, polygon(0.0, 0.0, 2.01, 2.01), polygon(0.0, 0.0, 0.2, 1.5)] {
            assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &g.extent(), &g, &sym)));
        }
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(
            c,
            &square.extent(),
            &square,
            &Symbol { stroke_width: 2.1, ..sym }
        )));
        assert!(
            !crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &square.extent(), &square, &Symbol { stroke_width: 0.0, ..sym })),
            "unoutlined fills keep their paths"
        );
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(
            c,
            &square.extent(),
            &square,
            &Symbol { stroke: Rgba::new(0, 0, 0, 0), ..sym }
        )));
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(
            c,
            &square.extent(),
            &square,
            &Symbol { fill: Rgba::new(200, 120, 0, 120), ..sym }
        )));
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(
            c,
            &square.extent(),
            &square,
            &Symbol { stroke: Rgba::new(30, 30, 30, 170), ..sym }
        )));
        assert!(
            !crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &square.extent(), &square, &Symbol { stroke_width: 0.7, ..sym })),
            "hairlines keep their rasterizer"
        );
        assert!(
            !crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &square.extent(), &square, &Symbol { stroke_width: 1.0, ..sym })),
            "one pixel is still a hairline"
        );
        let smaller = polygon(0.0, 0.0, 1.1, 1.1);
        let original_extent = Extent::new(-0.02, -0.02, 1.1, 1.1);
        assert!(
            !crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &original_extent, &smaller, &sym)),
            "a thinned ring must not fill its old extent"
        );
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(
            c,
            &square.extent(),
            &square,
            &Symbol { fill: Rgba::new(0, 0, 0, 0), ..sym }
        )));
        let turned = View { camera: Camera { bearing: 15.0, ..view.camera }, ..view };
        let turned_ctx = Ctx {
            view: &turned,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        assert!(!crate::canvas::with_canvas(&mut pm, |c| turned_ctx.small_polygon(c, &square.extent(), &square, &sym)));
        let wire = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: true,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        assert!(!crate::canvas::with_canvas(&mut pm, |c| wire.small_polygon(c, &square.extent(), &square, &sym)));
        let invalid = View { camera: Camera { res: -1.0, ..view.camera }, ..view };
        let invalid_ctx = Ctx {
            view: &invalid,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        assert!(!crate::canvas::with_canvas(&mut pm, |c| invalid_ctx.small_polygon(c, &square.extent(), &square, &sym)));
        let far = View { camera: Camera { center: Coord::new(10_000_000.0, 10_000_000.0), ..view.camera }, ..view };
        let far_ctx = Ctx {
            view: &far,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let far_square = polygon(10_000_000.13, 10_000_000.13, 1.5, 1.5);
        let mut actual = Pixmap::new(40, 40).unwrap();
        actual.fill(tiny_skia::Color::WHITE);
        let mut expected = actual.clone();
        crate::canvas::with_canvas(&mut expected, |c| far_ctx.feature(c, &far_square, &sym));
        assert!(crate::canvas::with_canvas(&mut actual, |c| far_ctx.small_polygon(c, &far_square.extent(), &far_square, &sym)));
        assert!(actual.data().iter().zip(expected.data()).all(|(a, b)| a.abs_diff(*b) <= 8));
        let hidpi = View { pixels_per_point: 2.0, ..view };
        let hidpi_ctx = Ctx {
            view: &hidpi,
            ppp: 2.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let small = polygon(0.13, 0.13, 0.75, 0.75);
        let hidpi_sym = Symbol { stroke_width: 0.7, ..sym };
        let mut actual = Pixmap::new(80, 80).unwrap();
        let mut expected = actual.clone();
        crate::canvas::with_canvas(&mut expected, |c| hidpi_ctx.feature(c, &small, &hidpi_sym));
        assert!(crate::canvas::with_canvas(&mut actual, |c| hidpi_ctx.small_polygon(c, &small.extent(), &small, &hidpi_sym)));
        assert!(actual.data().iter().zip(expected.data()).all(|(a, b)| a.abs_diff(*b) <= 8));
        let edge = polygon(19.6, 0.13, 1.4, 1.4);
        let mut actual = Pixmap::new(40, 40).unwrap();
        let mut expected = actual.clone();
        crate::canvas::with_canvas(&mut expected, |c| ctx.feature(c, &edge, &sym));
        assert!(crate::canvas::with_canvas(&mut actual, |c| ctx.small_polygon(c, &edge.extent(), &edge, &sym)));
        assert!(actual.data().iter().zip(expected.data()).all(|(a, b)| a.abs_diff(*b) <= 8));
        let _antialias = Antialias::set(false);
        assert!(!crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, &square.extent(), &square, &sym)));
    }

    #[test]
    fn small_polygon_shortcut_matches_land_cover_tone() {
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let colors = [Rgba::rgb(49, 130, 72), Rgba::rgb(219, 177, 80), Rgba::rgb(65, 120, 180), Rgba::rgb(200, 90, 55)];
        for (size, gap, stroke_width, thinned, alpha) in [
            (1.1, 0.18, 0.0, false, 255),
            (1.1, 0.18, 1.4, false, 255),
            (1.5, 0.2, 0.0, false, 255),
            (1.5, 0.2, 1.4, false, 255),
            (1.1, 0.18, 1.4, true, 255),
            (1.5, 0.2, 1.4, true, 255),
            (1.1, 0.18, 1.4, true, 128),
            (1.5, 0.2, 1.4, true, 128),
        ] {
            let features: Vec<_> = (0..40)
                .flat_map(|i| (0..40).map(move |j| (i, j)))
                .map(|(i, j)| {
                    let (x, y, step) = (-44.0 + i as f64 * (size + gap), -44.0 + j as f64 * (size + gap), size / 7.0);
                    let inset = |t: usize| if (i * 31 + j * 17 + t).is_multiple_of(3) { step * 0.3 } else { 0.0 };
                    let mut ring = Vec::new();
                    for t in 0..7 {
                        ring.push(Coord::new(x + t as f64 * step, y + inset(t)));
                        let end = if t == 6 { x + size } else { x + (t + 1) as f64 * step };
                        ring.push(Coord::new(end, y + inset(t)));
                    }
                    ring.push(Coord::new(x + size, y + size));
                    for t in (1..=7).rev() {
                        let start = if t == 7 { x + size } else { x + t as f64 * step };
                        ring.push(Coord::new(start, y + size - inset(t + 7)));
                        ring.push(Coord::new(x + (t - 1) as f64 * step, y + size - inset(t + 7)));
                    }
                    ring.push(Coord::new(x, y + inset(0)));
                    let symbol = Symbol {
                        fill: colors[(i * 31 + j * 17) % colors.len()].with_alpha(alpha),
                        stroke: Rgba::rgb(30, 30, 30).with_alpha(alpha),
                        stroke_width,
                        size: 0.0,
                        marker: Marker::Circle,
                    };
                    let original = Geometry::Polygon(vec![vec![ring]]);
                    let extent = original.extent();
                    let geometry = if thinned { rustgis_map::lod::thin(&original, 0.25) } else { original };
                    (geometry, extent, symbol)
                })
                .collect();
            let draw = |fast: bool| {
                let mut pm = Pixmap::new(100, 100).unwrap();
                if alpha == 255 {
                    pm.fill(tiny_skia::Color::WHITE);
                }
                let mut used = 0;
                for (g, extent, sym) in &features {
                    if fast && crate::canvas::with_canvas(&mut pm, |c| ctx.small_polygon(c, extent, g, sym)) {
                        used += 1;
                    } else {
                        crate::canvas::with_canvas(&mut pm, |c| ctx.feature(c, g, sym));
                    }
                }
                (pm, used)
            };
            let ((reference, _), (fast, used)) = (draw(false), draw(true));
            let difference =
                reference.data().iter().zip(fast.data()).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / reference.data().len() as f64;
            let maximum = reference.data().iter().zip(fast.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(
                difference < 0.6 && maximum <= 100,
                "{size} px, stroke {stroke_width}, thinned {thinned}, alpha {alpha}: mean {difference}, max {maximum}"
            );
            if stroke_width > 0.0 && alpha == 255 {
                assert!(used >= features.len() * 95 / 100, "{size} px, thinned {thinned}: only {used} eligible");
            } else {
                assert_eq!(used, 0, "unoutlined or translucent styles keep their paths");
            }
        }
    }

    #[test]
    fn small_polygons_draw_like_the_path_in_a_thinned_map() {
        let mut ds = Dataset::new(
            "land cover",
            GeometryType::Polygon,
            vec![Field::new("fill", FieldType::Text), Field::new("outline", FieldType::Text), Field::new("width", FieldType::Double)],
        );
        let size = 0.0002;
        let step = size / 7.0;
        for i in 0usize..100 {
            for j in 0usize..80 {
                let (x, y) = (i as f64 * size * 1.1, j as f64 * size * 1.1);
                let inset = |t: usize| if (i * 31 + j * 17 + t).is_multiple_of(3) { step * 0.3 } else { 0.0 };
                let mut ring = Vec::new();
                for t in 0..7 {
                    ring.push(Coord::new(x + t as f64 * step, y + inset(t)));
                    let end = if t == 6 { x + size } else { x + (t + 1) as f64 * step };
                    ring.push(Coord::new(end, y + inset(t)));
                }
                ring.push(Coord::new(x + size, y + size));
                for t in (1..=7).rev() {
                    let start = if t == 7 { x + size } else { x + t as f64 * step };
                    ring.push(Coord::new(start, y + size - inset(t + 7)));
                    ring.push(Coord::new(x + (t - 1) as f64 * step, y + size - inset(t + 7)));
                }
                ring.push(Coord::new(x, y + inset(0)));
                ds.push_next(
                    Some(Geometry::Polygon(vec![vec![ring]])),
                    vec![Value::Text("#4A90D9".into()), Value::Text("#1F4E8C".into()), Value::Float(0.7)],
                );
            }
        }
        let mut map = Map::new("Map");
        map.basemap = rustgis_map::Basemap::Blank;
        map.graticule = false;
        let id = map.add_dataset(ds);
        let sym = Symbol {
            fill: Rgba::rgb(0x4A, 0x90, 0xD9),
            stroke: Rgba::rgb(0x1F, 0x4E, 0x8C),
            stroke_width: 0.7,
            size: 10.0,
            marker: Marker::Circle,
        };
        map.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(sym);
        let mut baseline = map.clone();
        baseline.layer_mut(id).unwrap().graphics = true; // The same symbol, but no splat shortcut.
        assert_eq!(baseline.layer(id).unwrap().symbol(0), sym);
        // About 1.5 device pixels per cell: thinning removes detail while enough rings remain
        // near-rectangular for the coverage shortcut (at 1 px, thinning can cut their corners).
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.011, 0.0088)), res: 30.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 100.0, height: 100.0, pixels_per_point: 2.0, camera, sky: false };
        let before = render(&mut baseline, &view).unwrap().pixmap;
        let after = render(&mut map, &view).unwrap().pixmap;
        let difference =
            before.data().iter().zip(after.data()).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / before.data().len() as f64;
        let maximum = before.data().iter().zip(after.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(difference < 0.6 && maximum <= 100, "map: mean {difference}, max {maximum}");
        let layer = map.layer(id).unwrap();
        // Plain layers draw from this cache and leave the full projection unallocated.
        let (drawn, extents) = layer.display_cache().unwrap();
        let vertices = |geometries: &[Option<Geometry>]| geometries.iter().flatten().map(rustgis_map::lod::vertices).sum::<usize>();
        let original_vertices =
            layer.dataset.features.iter().filter_map(|f| f.geometry.as_ref()).map(rustgis_map::lod::vertices).sum::<usize>();
        assert!(vertices(drawn) < original_vertices, "the map should use simplified geometry");
        let ctx = Ctx {
            view: &view,
            ppp: 2.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let mut scratch = Pixmap::new(200, 200).unwrap();
        let eligible = drawn
            .iter()
            .zip(extents)
            .filter(|(g, e)| g.as_ref().is_some_and(|g| crate::canvas::with_canvas(&mut scratch, |c| ctx.small_polygon(c, e, g, &sym))))
            .count();
        assert!(eligible >= 2_400, "only {eligible} of {} projected features use the shortcut", drawn.len());
        map.layer_mut(id).unwrap().transparency = 50.0;
        baseline.layer_mut(id).unwrap().transparency = 50.0;
        let before = render(&mut baseline, &view).unwrap().pixmap;
        let after = render(&mut map, &view).unwrap().pixmap;
        assert_eq!(before.data(), after.data(), "transparent layers keep the original rendering path");
    }

    /// A filled polygon a few pixels across has its 1.4 px outline mitred, which covers nearly the
    /// same pixels as round joins at that size; a larger polygon, an outline-only one and a wide
    /// outline keep round joins (#1064).
    #[test]
    fn small_filled_polygons_have_mitred_outlines_that_look_the_same() {
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 2.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 2.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        let sym =
            Symbol { fill: Rgba::rgb(200, 120, 0), stroke: Rgba::rgb(30, 30, 30), stroke_width: 0.7, size: 0.0, marker: Marker::Circle };
        // Polygons `cell` map units across (twice that in device px), tiled as land cover is, each
        // a staircase of 7 steps a side, as land cover traced from a raster is.
        let grid = |cell: f64| -> Vec<Geometry> {
            let n = (90.0 / cell) as usize;
            (0..n)
                .flat_map(|i| (0..n).map(move |j| (i, j)))
                .map(|(i, j)| {
                    let (x, y, s) = (-45.0 + i as f64 * cell, -45.0 + j as f64 * cell, cell / 7.0);
                    let step = |t: usize| if (i * 31 + j * 17 + t).is_multiple_of(3) { s * 0.3 } else { 0.0 };
                    let mut ring = Vec::new();
                    for t in 0..7 {
                        ring.push(Coord::new(x + t as f64 * s, y + step(t)));
                        ring.push(Coord::new(x + (t + 1) as f64 * s, y + step(t)));
                    }
                    ring.push(Coord::new(x + cell, y + cell));
                    for t in (1..=7).rev() {
                        ring.push(Coord::new(x + t as f64 * s, y + cell - step(t + 7)));
                        ring.push(Coord::new(x + (t - 1) as f64 * s, y + cell - step(t + 7)));
                    }
                    ring.push(Coord::new(x, y + step(0)));
                    Geometry::Polygon(vec![vec![ring]])
                })
                .collect()
        };
        let draw = |gs: &[Geometry], s: &Symbol, round: bool| {
            let mut pm = Pixmap::new(200, 200).unwrap();
            pm.fill(tiny_skia::Color::WHITE);
            for g in gs {
                match g {
                    Geometry::Polygon(polys) if round => crate::canvas::with_canvas(&mut pm, |c| {
                        ctx.polygon(c, polys, Some(paint(s.fill, 1.0)), Some((paint(s.stroke, 1.0), s.stroke_width)))
                    }),
                    _ => crate::canvas::with_canvas(&mut pm, |c| ctx.feature(c, g, s)),
                }
            }
            pm
        };
        // 1.5 and 1.9 points across: 3 and 3.8 device px.
        for cell in [1.5, 1.9] {
            let small = grid(cell);
            let (mitred, round) = (draw(&small, &sym, false), draw(&small, &sym, true));
            assert_ne!(mitred.data(), round.data(), "{cell}: mitred");
            let d = mitred.data().iter().zip(round.data()).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / round.data().len() as f64;
            assert!(d < 0.5, "{cell}: a mean difference of {d} per channel");
        }
        // Larger, without a fill or with a wide outline: as before, pixel for pixel.
        let large = grid(2.5);
        assert_eq!(draw(&large, &sym, false).data(), draw(&large, &sym, true).data());
        let small = grid(1.9);
        let hollow = Symbol { fill: Rgba::new(0, 0, 0, 0), ..sym };
        assert_eq!(draw(&small, &hollow, false).data(), draw(&small, &hollow, true).data());
        let wide = Symbol { stroke_width: 1.5, ..sym };
        assert_eq!(draw(&small, &wide, false).data(), draw(&small, &wide, true).data());
        // The limits themselves are mitred: a polygon 4 device px across, and a 2 px outline.
        let four = grid(2.0);
        assert_ne!(draw(&four, &sym, false).data(), draw(&four, &sym, true).data(), "4 px across");
        let two = Symbol { stroke_width: 1.0, ..sym };
        assert_ne!(draw(&small, &two, false).data(), draw(&small, &two, true).data(), "a 2 px outline");
        // Triangles with corners from 10° to 80°: the sharp ones are bevelled, so no corner grows
        // a spike. A corner pixel differs as a bevelled one does (98 levels at most here); with
        // tiny-skia's own limit of 4, mitres reach 141.
        let triangles: Vec<Geometry> = (0..64)
            .map(|k| {
                let (x, y) = (-44.0 + (k % 8) as f64 * 11.0, -44.0 + (k / 8) as f64 * 11.0);
                let a = (10.0 + k as f64 * 70.0 / 63.0).to_radians();
                let ring =
                    vec![Coord::new(x, y), Coord::new(x + 1.9, y), Coord::new(x + 1.9 * a.cos(), y + 1.9 * a.sin()), Coord::new(x, y)];
                Geometry::Polygon(vec![vec![ring]])
            })
            .collect();
        let (mitred, round) = (draw(&triangles, &sym, false), draw(&triangles, &sym, true));
        let max = mitred.data().iter().zip(round.data()).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        assert!(max <= 100, "a pixel {max} levels off");
        let d = mitred.data().iter().zip(round.data()).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / round.data().len() as f64;
        assert!(d < 0.5, "triangles: a mean difference of {d} per channel");
    }

    #[test]
    fn offset_polylines_shift_right_of_their_direction() {
        // Screen y points down: right of an eastward line is below it.
        assert_eq!(offset_polyline(&[(0.0, 0.0), (10.0, 0.0)], 3.0), vec![(0.0, 3.0), (10.0, 3.0)]);
        assert_eq!(offset_polyline(&[(10.0, 0.0), (0.0, 0.0)], 3.0), vec![(10.0, -3.0), (0.0, -3.0)]);
        assert_eq!(offset_polyline(&[(0.0, 0.0), (10.0, 0.0)], -3.0), vec![(0.0, -3.0), (10.0, -3.0)]);
        // A right-angle corner is mitred: east then south, shifted right (inside the turn).
        let p = offset_polyline(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], 2.0);
        assert_eq!(p.len(), 3);
        assert!((p[1].0 - 8.0).abs() < 1e-4 && (p[1].1 - 2.0).abs() < 1e-4, "{p:?}");
        // Doubling back is bevelled rather than mitred far away.
        let p = offset_polyline(&[(0.0, 0.0), (10.0, 0.0), (0.0, 0.1)], 2.0);
        assert!(p.iter().all(|q| q.0.abs() < 20.0 && q.1.abs() < 20.0), "{p:?}");
        // Repeated, non-finite and lone points give nothing to draw, and no NaN.
        assert!(offset_polyline(&[(1.0, 1.0), (1.0, 1.0)], 2.0).is_empty());
        assert!(offset_polyline(&[(f32::NAN, 0.0), (1.0, 1.0)], 2.0).is_empty());
        let p = offset_polyline(&[(0.0, 0.0), (0.0, 0.0), (5.0, 0.0), (5.0, 0.0)], 1.0);
        assert_eq!(p, vec![(0.0, 1.0), (5.0, 1.0)]);
    }

    /// A dot fill whose marker is an image draws it in a feature of no fill, as a point's image
    /// shows whatever its colour; a circle there has no colour to show.
    #[test]
    fn an_image_dot_fill_draws_in_a_feature_of_no_fill() {
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("fields", GeometryType::Polygon, vec![]);
        let ring = vec![Coord::new(-0.6, -0.5), Coord::new(0.6, -0.5), Coord::new(0.6, 0.5), Coord::new(-0.6, 0.5), Coord::new(-0.6, -0.5)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let id = m.add_dataset(d);
        let none = Rgba::new(0, 0, 0, 0);
        m.layer_mut(id).unwrap().renderer =
            rustgis_map::Renderer::Single(Symbol { fill: none, stroke: none, stroke_width: 0.0, size: 1.0, marker: Marker::Circle });
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let dots = |marker| FillLayer {
            color: None,
            pattern: FillPattern::Dots {
                marker,
                size: 12.0,
                outline: None,
                outline_width: 0.0,
                spacing: [20.0, 20.0],
                displacement: [0.0, 0.0],
                offset: [0.0, 0.0],
            },
        };
        let inked = |m: &mut Map, marker| {
            m.layer_mut(id).unwrap().fill_layers = vec![dots(marker)];
            let r = render(m, &view).unwrap();
            r.pixmap.pixels().iter().filter(|p| (p.red() > 200 || p.blue() > 200) && p.green() < 60).count()
        };
        assert!(inked(&mut m, Marker::Picture(rustgis_map::Picture::new(&picture_png()))) > 50, "the image's red and blue");
        assert_eq!(inked(&mut m, Marker::Circle), 0, "a circle in no colour");
    }

    #[test]
    fn stacked_fills_hatch_and_dot_polygons_anchored_to_the_map() {
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("fields", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text)]);
        let square = |x0: f64, x1: f64| {
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x0, -0.5),
                Coord::new(x1, -0.5),
                Coord::new(x1, 0.5),
                Coord::new(x0, 0.5),
                Coord::new(x0, -0.5),
            ]]])
        };
        d.push(Some(square(-0.6, 0.6)), vec![Value::Text("a".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let (red, blue) = (Rgba::rgb(255, 0, 0), Rgba::rgb(0, 0, 255));
        let rgb = |r: &Rendered, x: u32, y: u32| r.pixmap.pixel(x, y).map(|p| (p.red(), p.green(), p.blue())).unwrap();
        let before = render(&mut m, &view).unwrap();
        let plain = rgb(&before, 100, 100);
        // Hatched: red lines 6 points apart across the square's light fill, nothing outside it.
        m.layer_mut(id).unwrap().fill_layers = vec![
            FillLayer { color: Some(Rgba::rgb(240, 240, 240)), pattern: FillPattern::Solid },
            FillLayer { color: Some(red), pattern: FillPattern::Hatch { angle: 0.0, spacing: 6.0, width: 1.5, offset: 0.0 } },
        ];
        let r = render(&mut m, &view).unwrap();
        let rows: Vec<u32> = (60..140).filter(|&y| rgb(&r, 100, y).0 > 200 && rgb(&r, 100, y).1 < 120).collect();
        assert!(rows.len() >= 10, "hatch rows: {rows:?}");
        let starts: Vec<u32> = rows.iter().copied().filter(|y| !rows.contains(&(y - 1))).collect();
        assert!(starts.windows(2).all(|w| w[1] - w[0] == 6), "6 points apart: {starts:?}");
        assert_eq!(rgb(&r, 100, 5), rgb(&before, 100, 5), "nothing outside the polygon");
        assert!((60..140).any(|y| rgb(&r, 100, y) == (240, 240, 240)), "the solid fill under the lines");
        // Anchored to the map: panned 3 points, the lines move 3 points with it.
        let panned = View { camera: Camera { center: Coord::new(camera.center.x, camera.center.y + 3.0 * camera.res), ..camera }, ..view };
        let r2 = render(&mut m, &panned).unwrap();
        let moved: Vec<u32> = (60..140).filter(|&y| rgb(&r2, 100, y).0 > 200 && rgb(&r2, 100, y).1 < 120).collect();
        assert!(moved.iter().all(|y| rows.contains(&(y - 3)) || *y < 63 || *y > 137), "{rows:?} → {moved:?}");
        // Turned 90°: the lines run up and down.
        if let FillPattern::Hatch { angle, .. } = &mut m.layer_mut(id).unwrap().fill_layers[1].pattern {
            *angle = 90.0;
        }
        let r = render(&mut m, &view).unwrap();
        let red_at = |x: u32, y: u32| rgb(&r, x, y).0 > 200 && rgb(&r, x, y).1 < 120;
        let cols = (60..140).filter(|&x| red_at(x, 100)).count();
        // Between the lines, a column with no red at all.
        let clear = (60..140).any(|x| (60..140).all(|y| !red_at(x, y)));
        assert!(cols >= 10 && clear, "vertical: {cols} columns");
        // Dots: blue markers on a grid, in the feature's colour when the fill has none.
        let dots = FillPattern::Dots {
            marker: rustgis_map::Marker::Circle,
            size: 3.0,
            outline: None,
            outline_width: 0.0,
            spacing: [10.0, 10.0],
            displacement: [5.0, 0.0],
            offset: [0.0, 0.0],
        };
        m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { color: Some(blue), pattern: dots }];
        let r = render(&mut m, &view).unwrap();
        let bluish = (60..140).flat_map(|y| (60..140).map(move |x| (x, y))).filter(|&(x, y)| rgb(&r, x, y) == (0, 0, 255)).count();
        assert!(bluish > 20, "dots: {bluish}");
        // A class's own fills over the layer's (Unique Values).
        let base = rustgis_map::Symbol::default_for(GeometryType::Polygon, id);
        m.layer_mut(id).unwrap().renderer =
            rustgis_map::Renderer::unique(&m.layer(id).unwrap().dataset, &[], "kind", rustgis_map::Ramp::default(), base).unwrap();
        if let rustgis_map::Renderer::Unique { class_fills, .. } = &mut m.layer_mut(id).unwrap().renderer {
            class_fills.insert("a".into(), vec![FillLayer { color: Some(red), pattern: FillPattern::Solid }]);
        }
        let r = render(&mut m, &view).unwrap();
        assert_eq!(rgb(&r, 100, 100), (255, 0, 0), "its class's fill");
        // None: the symbol's fill, as before.
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol::default_for(GeometryType::Polygon, id));
        m.layer_mut(id).unwrap().fill_layers.clear();
        assert_eq!(rgb(&render(&mut m, &view).unwrap(), 100, 100), plain);
    }

    /// Gradient and shapeburst fills, as QGIS draws them (sampled from QGIS 4.2's renders): a
    /// gradient from its first colour at its first point (the box's top middle) to its second,
    /// turned anticlockwise, radial out to its second point, conical anticlockwise from it; a
    /// shapeburst from its first colour at the edge to its second deepest inside (or as deep as
    /// its distance), holes' edges shading too unless left out.
    #[test]
    fn gradient_and_shapeburst_fills_shade_as_qgis_does() {
        use rustgis_map::fills::{FillLayer, FillPattern, GradientPoint, GradientShape, Spread, Stops};
        let ring = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        // A map of one polygon of `parts` (each its rings), unoutlined.
        let map_of = |parts: Vec<Vec<Vec<Coord>>>| {
            let mut m = Map::new("Map");
            m.basemap = rustgis_map::Basemap::Blank;
            let mut d = Dataset::new("fields", GeometryType::Polygon, vec![]);
            d.push(Some(Geometry::Polygon(parts)), vec![]);
            let id = m.add_dataset(d);
            m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
                stroke: Rgba::new(0, 0, 0, 0),
                ..rustgis_map::Symbol::default_for(GeometryType::Polygon, id)
            });
            (m, id)
        };
        let (mut m, id) = map_of(vec![vec![ring(-0.5, -0.5, 0.5, 0.5)]]);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let (red, blue) = (Rgba::rgb(255, 0, 0), Rgba::rgb(0, 0, 255));
        // The square's edges on screen, and its red at a pixel (blue is the rest of it).
        let r0 = render(&mut m, &view).unwrap();
        let inside: Vec<u32> = (0..200).filter(|&x| r0.pixmap.pixel(x, 100).is_some_and(|p| p.red() < 250)).collect();
        let (lo, hi) = (*inside.first().unwrap(), *inside.last().unwrap());
        let (mid, span) = ((lo + hi) / 2, (hi - lo) as f32);
        let set = |m: &mut Map, pattern: FillPattern| {
            m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { color: Some(red), pattern }];
            render(m, &view).unwrap()
        };
        let redness = |r: &Rendered, x: u32, y: u32| {
            let p = r.pixmap.pixel(x, y).unwrap();
            assert!(p.green() < 10, "red to blue at ({x}, {y}): {p:?}");
            f32::from(p.red()) / 255.0
        };
        let near = |got: f32, want: f32, what: &str| assert!((got - want).abs() < 0.08, "{what}: {got} not {want}");
        let gradient = |shape, from, to, angle| FillPattern::Gradient {
            shape,
            color2: blue,
            stops: Stops::default(),
            discrete: false,
            from,
            to,
            spread: Spread::Pad,
            angle,
            in_view: false,
        };
        let top = GradientPoint::At([0.5, 0.0]);
        let bottom = GradientPoint::At([0.5, 1.0]);
        // Linear, top to bottom.
        let r = set(&mut m, gradient(GradientShape::Linear, top, bottom, 0.0));
        near(redness(&r, mid, lo + 2), 1.0, "top");
        near(redness(&r, mid, mid), 0.5, "middle");
        near(redness(&r, mid, hi - 2), 0.0, "bottom");
        near(redness(&r, lo + 2, mid), redness(&r, hi - 2, mid), "level across");
        // Turned 90° anticlockwise: left to right.
        let r = set(&mut m, gradient(GradientShape::Linear, top, bottom, 90.0));
        near(redness(&r, lo + 2, mid), 1.0, "turned: left");
        near(redness(&r, hi - 2, mid), 0.0, "turned: right");
        // Radial from the middle out to the right edge's middle.
        let centre = GradientPoint::At([0.5, 0.5]);
        let right = GradientPoint::At([1.0, 0.5]);
        let r = set(&mut m, gradient(GradientShape::Radial, centre, right, 0.0));
        near(redness(&r, mid, mid), 1.0, "radial: middle");
        near(redness(&r, mid + (span / 4.0) as u32, mid), 0.5, "radial: halfway out");
        near(redness(&r, mid, lo + 1), 0.0, "radial: top edge as far out");
        // Conical: anticlockwise from the right, a quarter of the way round at the top.
        let r = set(&mut m, gradient(GradientShape::Conical, centre, right, 0.0));
        near(redness(&r, mid, lo + 10), 0.75, "conical: top");
        near(redness(&r, lo + 10, mid), 0.5, "conical: left");
        near(redness(&r, mid, hi - 10), 0.25, "conical: bottom");
        // The centroid as its first point.
        let r = set(&mut m, gradient(GradientShape::Linear, GradientPoint::CENTROID, bottom, 0.0));
        near(redness(&r, mid, lo + 5), 1.0, "from the centroid: red above it");
        near(redness(&r, mid, mid + (span / 4.0) as u32), 0.5, "from the centroid: halfway down");
        // Reflected past its second point.
        let quarter = GradientPoint::At([0.5, 0.25]);
        let mut reflected = gradient(GradientShape::Linear, top, quarter, 0.0);
        if let FillPattern::Gradient { spread, .. } = &mut reflected {
            *spread = Spread::Reflect;
        }
        let r = set(&mut m, reflected);
        near(redness(&r, mid, lo + (span * 0.375) as u32), 0.5, "reflected: back halfway");
        near(redness(&r, mid, mid), 1.0, "reflected: back at the first colour");
        // A shapeburst over the whole shape: red at the edge, blue at the middle, a quarter in half.
        let burst = |distance, ignore_rings| FillPattern::Shapeburst {
            color2: blue,
            stops: Stops::default(),
            discrete: false,
            distance,
            blur: 0,
            ignore_rings,
        };
        let r = set(&mut m, burst(None, false));
        near(redness(&r, lo + 1, mid), 1.0, "shapeburst: edge");
        near(redness(&r, lo + (span / 4.0) as u32, mid), 0.5, "shapeburst: a quarter in");
        near(redness(&r, mid, mid), 0.0, "shapeburst: middle");
        // 10 points deep: blue past it.
        let r = set(&mut m, burst(Some(10.0), false));
        near(redness(&r, lo + 4, mid), 0.5, "10 points deep: 5 in (the edge a pixel out)");
        near(redness(&r, lo + 15, mid), 0.0, "10 points deep: past it");
        // A hole: shaded from its edge too, unless rings are left out.
        let (mut m, _) = map_of(vec![vec![ring(-0.5, -0.5, 0.5, 0.5), ring(-0.1, -0.1, 0.1, 0.1)]]);
        let hole = (span * 0.4) as u32;
        let r = set(&mut m, burst(None, false));
        assert!(redness(&r, lo + hole - 2, mid) > 0.7, "next to the hole: its edge");
        let r = set(&mut m, burst(None, true));
        assert!(redness(&r, lo + hole - 2, mid) < 0.4, "rings left out: deep inside");
        assert_eq!(r.pixmap.pixel(mid, mid).map(|p| p.alpha()), r0.pixmap.pixel(0, 0).map(|p| p.alpha()), "the hole stays empty");
        // Each part of a multi-part feature in its own box: two squares side by side, each red at
        // its own top.
        let (mut m, _) = map_of(vec![vec![ring(-0.5, -0.5, -0.1, 0.5)], vec![ring(0.1, -0.2, 0.5, 0.2)]]);
        let r = set(&mut m, gradient(GradientShape::Linear, top, bottom, 0.0));
        let top_of = |x: u32| (0..200).find(|&y| r.pixmap.pixel(x, y).is_some_and(|p| p.red() < 250 || p.blue() < 250)).unwrap();
        let right = mid + (span * 0.3) as u32;
        near(redness(&r, right, top_of(right) + 1), 1.0, "the smaller part red at its own top");
        near(redness(&r, lo + 5, lo + 2), 1.0, "the taller part red at its top");
        // Held, not blended: each colour up to the next stop.
        let mut held = gradient(GradientShape::Linear, top, bottom, 0.0);
        if let FillPattern::Gradient { stops, discrete, .. } = &mut held {
            *stops = Stops::new([rustgis_map::fills::Stop { at: 0.5, color: Rgba::rgb(0, 255, 0) }]);
            *discrete = true;
        }
        let (mut m, _) = map_of(vec![vec![ring(-0.5, -0.5, 0.5, 0.5)]]);
        let r = set(&mut m, held);
        let at = |y: u32| r.pixmap.pixel(mid, y).map(|p| (p.red(), p.green(), p.blue())).unwrap();
        assert_eq!((at(lo + 5), at(mid - 3), at(mid + 3)), ((255, 0, 0), (255, 0, 0), (0, 255, 0)), "red, then green from halfway");
        // In the view's box: the view's top red, its middle half way, whatever the feature's box.
        let mut in_view = gradient(GradientShape::Linear, top, bottom, 0.0);
        if let FillPattern::Gradient { in_view: v, .. } = &mut in_view {
            *v = true;
        }
        let r = set(&mut m, in_view);
        near(redness(&r, mid, lo + 2), 1.0 - (lo + 2) as f32 / 200.0, "in the view: by the view's height");
        near(redness(&r, mid, 100), 0.5, "in the view: half way down it");
        // A shapeburst larger than it works on at full resolution (scaled down) keeps its edges:
        // a square near 3,000 pixels across, red at its edge and blue at its middle.
        let big = View { width: 3000.0, height: 3000.0, camera: Camera { res: 37.0, ..camera }, ..view };
        let (mut m, id) = map_of(vec![vec![ring(-0.5, -0.5, 0.5, 0.5)]]);
        m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { color: Some(red), pattern: burst(None, false) }];
        let r = render(&mut m, &big).unwrap();
        let inside: Vec<u32> = (0..3000).filter(|&x| r.pixmap.pixel(x, 1500).is_some_and(|p| p.alpha() > 0 && (p.green() < 250))).collect();
        let (blo, bhi) = (*inside.first().unwrap(), *inside.last().unwrap());
        assert!(bhi - blo > 2500, "{blo}..{bhi}");
        near(redness(&r, blo + 3, 1500), 1.0, "large: its edge");
        near(redness(&r, (blo + bhi) / 2, 1500), 0.0, "large: its middle");
        near(redness(&r, blo + (bhi - blo) / 4, 1500), 0.5, "large: a quarter in");
        // Zoomed into the middle of a polygon shaded over its whole shape, no edge in sight: its
        // middle still the far colour (from the whole polygon's depth), not the edge's.
        let inside = View { camera: Camera { res: 25.0, ..camera }, ..view };
        let r = render(&mut m, &inside).unwrap();
        assert!(redness(&r, 100, 100) < 0.1, "zoomed into the middle: {}", redness(&r, 100, 100));
        // A radial gradient from the centroid of a polygon far larger than the view keeps its
        // place on the map as it pans: a map point the same colour before and after.
        let (mut m, id) = map_of(vec![vec![ring(-0.5, -0.5, 0.5, 0.5)]]);
        let far_out = GradientPoint::At([1.0, 0.5]);
        m.layer_mut(id).unwrap().fill_layers =
            vec![FillLayer { color: Some(red), pattern: gradient(GradientShape::Radial, GradientPoint::CENTROID, far_out, 0.0) }];
        let near_corner = Camera { center: lonlat_to_merc(Coord::new(0.3, 0.3)), res: 25.0, ..camera };
        let a = render(&mut m, &View { camera: near_corner, ..view }).unwrap();
        let panned = Camera { center: Coord::new(near_corner.center.x + 20.0 * 25.0, near_corner.center.y), ..near_corner };
        let b = render(&mut m, &View { camera: panned, ..view }).unwrap();
        near(redness(&b, 80, 100), redness(&a, 100, 100), "the same map point, panned 20 pixels");
        assert!(redness(&a, 100, 100) < 0.9 && redness(&a, 100, 100) > 0.1, "part way out: {}", redness(&a, 100, 100));
        // A thin diagonal strip (about 6 pixels wide) across a large export, too thin for the
        // coarse grid: red at its edges, blue down its middle, not one flat colour.
        let (mut m, id) = map_of(vec![vec![vec![
            Coord::new(-0.45, -0.45),
            Coord::new(-0.447, -0.45),
            Coord::new(0.45, 0.447),
            Coord::new(0.45, 0.45),
            Coord::new(-0.45, -0.45),
        ]]]);
        m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { color: Some(red), pattern: burst(None, false) }];
        let r = render(&mut m, &big).unwrap();
        let row: Vec<u32> = (0..3000).filter(|&x| r.pixmap.pixel(x, 1500).is_some_and(|p| p.alpha() > 0 && p.green() < 250)).collect();
        assert!(row.len() >= 5 && row.len() < 20, "the strip across the middle row: {row:?}");
        let (first, last) = (row[0], row[row.len() - 1]);
        // (A pixel in from the edge: the edge pixel is partly covered.)
        assert!(redness(&r, first + 1, 1500) > 0.5, "its edge: {}", redness(&r, first + 1, 1500));
        assert!(redness(&r, (first + last) / 2, 1500) < 0.4, "its middle: {}", redness(&r, (first + last) / 2, 1500));
    }

    #[test]
    fn a_polygon_under_a_pixel_is_drawn_with_its_stacked_fills() {
        // Smaller than a pixel (about 0.7 across), it isn't blended in the symbol's fill colour:
        // its own solid fill shows.
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("specks", GeometryType::Polygon, vec![]);
        let (x0, x1, y0, y1) = (-0.0045, 0.0045, -0.0045, 0.0045);
        let ring = vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 20.0, height: 20.0, pixels_per_point: 1.0, camera, sky: false };
        let symbol = rustgis_map::Symbol {
            fill: Rgba::rgb(0, 0, 255),
            stroke_width: 0.0,
            ..rustgis_map::Symbol::default_for(GeometryType::Polygon, id)
        };
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol);
        let ink = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            r.pixmap
                .pixels()
                .iter()
                .filter(|p| p.red() < 250 || p.green() < 250 || p.blue() < 250)
                .map(|p| (p.red(), p.blue()))
                .collect::<Vec<_>>()
        };
        let plain = ink(&mut m);
        assert!(!plain.is_empty() && plain.iter().all(|(r, b)| b >= r), "the symbol's blue: {plain:?}");
        m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { color: Some(Rgba::rgb(255, 0, 0)), pattern: FillPattern::Solid }];
        let filled = ink(&mut m);
        assert!(!filled.is_empty() && filled.iter().all(|(r, b)| r > b), "its red fill: {filled:?}");
        // Far smaller (0.15 across), still blended in, not lost as a path of no area.
        let mut small = Map::new("Map");
        small.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("specks", GeometryType::Polygon, vec![]);
        let t = 0.0045 * 0.15 / 0.67;
        let ring = vec![Coord::new(-t, -t), Coord::new(t, -t), Coord::new(t, t), Coord::new(-t, t), Coord::new(-t, -t)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let tiny = small.add_dataset(d);
        let l = small.layer_mut(tiny).unwrap();
        l.renderer = rustgis_map::Renderer::Single(symbol);
        l.fill_layers = vec![FillLayer { color: Some(Rgba::rgb(255, 0, 0)), pattern: FillPattern::Solid }];
        // (A faint speck: about 2 % of a pixel's area.)
        let r = render(&mut small, &view).unwrap();
        let specks: Vec<_> = r.pixmap.pixels().iter().filter(|p| p.green() < 255).map(|p| (p.red(), p.green(), p.blue())).collect();
        assert!(!specks.is_empty() && specks.iter().all(|(r, g, b)| r > g && g == b), "a speck of red: {specks:?}");
    }

    #[test]
    fn reference_scaled_hatch_stays_on_the_map_as_it_pans() {
        // With a reference scale twice the map's, a hatch 6 points apart is drawn 12 apart; panned
        // 3 points, its lines move 3 points with the polygons, not 6.
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("fields", GeometryType::Polygon, vec![]);
        let ring = vec![Coord::new(-0.6, -0.5), Coord::new(0.6, -0.5), Coord::new(0.6, 0.5), Coord::new(-0.6, 0.5), Coord::new(-0.6, -0.5)];
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let scale = m.ground_res_at(&camera) / rustgis_geom::PIXEL_M;
        let red = Rgba::rgb(255, 0, 0);
        let l = m.layer_mut(id).unwrap();
        l.reference_scale = Some(scale * 2.0);
        l.fill_layers =
            vec![FillLayer { color: Some(red), pattern: FillPattern::Hatch { angle: 0.0, spacing: 6.0, width: 1.5, offset: 0.0 } }];
        let starts = |r: &Rendered| -> Vec<u32> {
            let red_at = |y: u32| r.pixmap.pixel(100, y).is_some_and(|p| p.red() > 200 && p.green() < 120);
            (68..132).filter(|&y| red_at(y) && !red_at(y - 1)).collect()
        };
        let before = starts(&render(&mut m, &view).unwrap());
        assert!(before.len() >= 4 && before.windows(2).all(|w| w[1] - w[0] == 12), "12 points apart: {before:?}");
        let panned = View { camera: Camera { center: Coord::new(camera.center.x, camera.center.y + 3.0 * camera.res), ..camera }, ..view };
        let after = starts(&render(&mut m, &panned).unwrap());
        assert!(after.iter().filter(|y| (71..129).contains(*y)).all(|y| before.contains(&(y - 3))), "{before:?} → {after:?}");
    }

    #[test]
    fn stacked_line_strokes_draw_offset_by_direction() {
        // Two copies of one line in opposite directions (#478): with a stroke offset to the right
        // they land on opposite sides, and nothing draws on the shared centreline.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("edges", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(1.0, 0.0), Coord::new(-1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let red = Rgba::rgb(255, 0, 0);
        let is_red = |r: &Rendered, y: u32| {
            let p = r.pixmap.pixel(100, y).unwrap();
            (p.red(), p.green(), p.blue()) == (255, 0, 0)
        };
        let r = render(&mut m, &view).unwrap();
        let centre = r.pixmap.pixel(100, 100).unwrap();
        let blank = r.pixmap.pixel(100, 60).unwrap();
        assert_ne!(centre, blank, "the single stroke draws on the centreline");
        m.layer_mut(id).unwrap().line_strokes = vec![
            rustgis_map::LineStroke { color: Some(Rgba::rgb(0, 0, 0)), width: Some(5.0), offset: 10.0, ..Default::default() },
            rustgis_map::LineStroke { color: Some(red), width: Some(2.0), offset: 10.0, ..Default::default() },
        ];
        let r = render(&mut m, &view).unwrap();
        assert!(is_red(&r, 110) && is_red(&r, 90), "both copies, one on each side");
        assert_eq!(r.pixmap.pixel(100, 100).unwrap(), blank, "nothing on the centreline");
        // The casing shows around the core.
        let casing = r.pixmap.pixel(100, 111).unwrap();
        assert_eq!((casing.red(), casing.green(), casing.blue()), (0, 0, 0));
        // Selected, it still draws offset, with its halo; a hidden stroke gets no halo.
        m.layer_mut(id).unwrap().line_strokes.push(rustgis_map::LineStroke { width: Some(0.0), offset: -20.0, ..Default::default() });
        m.layer_mut(id).unwrap().selection = vec![0];
        let r = render(&mut m, &view).unwrap();
        assert!(is_red(&r, 110));
        assert_eq!(r.pixmap.pixel(100, 100).unwrap(), blank);
        assert_eq!(r.pixmap.pixel(100, 80).unwrap(), blank, "no halo for the hidden stroke");
        // A line under a pixel across still draws shifted, not splatted on its centreline.
        let mut d = Dataset::new("short", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.0005, 0.0)]])), vec![]);
        let short = m.add_dataset(d);
        m.layer_mut(id).unwrap().visible = false;
        m.layer_mut(short).unwrap().line_strokes =
            vec![rustgis_map::LineStroke { color: Some(red), width: Some(3.0), offset: 10.0, ..Default::default() }];
        let r = render(&mut m, &view).unwrap();
        assert_ne!(r.pixmap.pixel(100, 110).unwrap(), blank, "drawn 10 pt to the right");
        assert_eq!(r.pixmap.pixel(100, 100).unwrap(), blank, "nothing on the centreline");
    }

    #[test]
    fn a_points_marks_and_rotation_draw_on_the_cpu_and_old_layers_stay_on_the_gpu() {
        use rustgis_map::{LineMark, LineMarkers, LineStroke, MarkerRotation};
        // One point at the centre of a 200 px view, its angle 90 in field "a".
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("signs", GeometryType::Point, vec![rustgis_data::Field::new("a", rustgis_data::FieldType::Double)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Float(90.0)]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        // A plain point stays a GPU instance, as before.
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(cmd_kinds(&scene).contains(&"points"));
        // A red square 30 pt right of the point, turned with the field to 30 pt below it.
        let red = Rgba::rgb(255, 0, 0);
        let square = LineMarkers { mark: LineMark::Marker(Marker::Square), size: 10.0, offset_along: 30.0, ..LineMarkers::default() };
        let l = m.layer_mut(id).unwrap();
        l.line_strokes = vec![LineStroke { color: Some(red), width: Some(0.0), markers: Some(square), ..LineStroke::default() }];
        let is_red = |r: &Rendered, x: u32, y: u32| r.pixmap.pixel(x, y).is_some_and(|p| (p.red(), p.green(), p.alpha()) == (255, 0, 255));
        let r = render(&mut m, &view).unwrap();
        assert!(is_red(&r, 130, 100) && !is_red(&r, 100, 100), "right of the point, the symbol's own marker gone");
        // The point 20 px left of the view, past its cull margin: its mark still shows, 10 px in.
        let left = View { camera: Camera { center: Coord::new(camera.center.x + 120.0 * camera.res, camera.center.y), ..camera }, ..view };
        let r = render(&mut m, &left).unwrap();
        assert!(is_red(&r, 10, 100), "a mark shifted into the view");
        // At twice its reference scale's size: the point 60 px left, its mark 60 px right of it.
        let far = View { camera: Camera { center: Coord::new(camera.center.x + 160.0 * camera.res, camera.center.y), ..camera }, ..view };
        let scale = m.ground_res_at(&far.camera) / rustgis_geom::PIXEL_M;
        m.layer_mut(id).unwrap().reference_scale = Some(2.0 * scale);
        let r = render(&mut m, &far).unwrap();
        assert!(is_red(&r, 4, 100), "an enlarged mark shifted into the view");
        m.layer_mut(id).unwrap().reference_scale = None;
        m.layer_mut(id).unwrap().marker_rotation = Some(MarkerRotation { field: "a".into(), counterclockwise: false });
        let r = render(&mut m, &view).unwrap();
        assert!(is_red(&r, 100, 130) && !is_red(&r, 130, 100), "turned to below it");
        // Selected: a halo round it, where it is.
        m.layer_mut(id).unwrap().selection = vec![0];
        let r = render(&mut m, &view).unwrap();
        let p = r.pixmap.pixel(100, 136).unwrap();
        assert!((p.red(), p.green(), p.blue()) != (255, 255, 255) && p.alpha() > 0, "{p:?}");
        m.layer_mut(id).unwrap().selection.clear();
        // Turned or marked, the layer draws on the CPU.
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"image") && !kinds.contains(&"points"), "{kinds:?}");
        m.layer_mut(id).unwrap().line_strokes.clear();
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        assert!(!cmd_kinds(&scene).contains(&"points"), "turned alone, too");
    }

    #[test]
    fn a_marker_sized_and_coloured_by_expression_draws_on_the_cpu() {
        use rustgis_map::symbol_by::SymbolBy;
        // One point at the centre of a 200 px view, 40 in field "a".
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("p", GeometryType::Point, vec![rustgis_data::Field::new("a", rustgis_data::FieldType::Double)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Float(40.0)]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let is_green = |r: &Rendered, x: u32, y: u32| r.pixmap.pixel(x, y).is_some_and(|p| (p.red(), p.green(), p.blue()) == (0, 255, 0));
        let r = render(&mut m, &view).unwrap();
        assert!(!is_green(&r, 115, 100), "a 7 pt marker");
        let scale = m.ground_res_at(&camera) / rustgis_geom::PIXEL_M;
        m.layer_mut(id).unwrap().symbol_by = SymbolBy {
            size: Some("a".into()),
            fill: Some(format!("CASE WHEN @map_scale BETWEEN {} AND {} THEN '#00ff00' END", scale * 0.9, scale * 1.1)),
            ..Default::default()
        };
        let r = render(&mut m, &view).unwrap();
        assert!(is_green(&r, 115, 100) && is_green(&r, 100, 85), "40 pt across, green at this scale");
        // Zoomed out the fill is the symbol's own.
        let out = View { camera: Camera { res: camera.res * 4.0, ..camera }, ..view };
        let r = render(&mut m, &out).unwrap();
        assert!(!is_green(&r, 110, 100) && r.pixmap.pixel(110, 100).is_some_and(|p| p.alpha() == 255), "still 40 pt, not green");
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"image") && !kinds.contains(&"points"), "{kinds:?}");
    }

    #[test]
    fn a_character_marker_draws_its_character_where_qgis_does_and_on_the_cpu() {
        use ab_glyph::Font;
        use rustgis_map::Glyph;
        // A 60 pt "L" at the centre of a 200 px view: its advance centred, its baseline half the
        // font's ascent below the point.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("signs", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = m.add_dataset(d);
        let black = Rgba::rgb(0, 0, 0);
        let none = Rgba::new(0, 0, 0, 0);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(Symbol {
            fill: black,
            stroke: none,
            stroke_width: 0.0,
            size: 60.0,
            marker: Marker::Char(Glyph::new('L', "")),
        });
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let ink = |x: u32, y: u32| r.pixmap.pixel(x, y).is_some_and(|p| p.red() < 100 && p.alpha() > 200);
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for y in 0..200 {
            for x in 0..200 {
                if ink(x, y) {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                }
            }
        }
        let f = crate::text::label_font().unwrap();
        let upm = f.units_per_em().unwrap();
        let baseline = 100.0 + 60.0 * f.ascent_unscaled() / 2.0 / upm;
        assert!((y1 as f32 + 1.0 - baseline).abs() < 2.0, "foot on the baseline: {y1} vs {baseline}");
        assert!(y1 - y0 > x1 - x0 && x0 < 100 && x1 > 100, "an L, about the point: {x0},{y0} {x1},{y1}");
        assert!(ink(x0 + 1, y0 + 1) && !ink(x1 - 1, y0 + 1) && ink(x1 - 1, y1 - 1), "its stem and foot, not a blob");
        // The GPU has no character template: the layer is a CPU picture there.
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"image") && !kinds.contains(&"points"), "{kinds:?}");
        // A character no font here has still shows the point: a circle of its size.
        if let rustgis_map::Renderer::Single(sym) = &mut m.layer_mut(id).unwrap().renderer {
            sym.marker = Marker::Char(Glyph::new('\u{10FFFD}', ""));
        }
        let r = render(&mut m, &view).unwrap();
        let ink = |x: u32, y: u32| r.pixmap.pixel(x, y).is_some_and(|p| p.red() < 100 && p.alpha() > 200);
        assert!(ink(100, 100) && ink(100, 75) && !ink(100, 65), "a 60 pt circle");
        // Along a line too, turned with it.
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.5), Coord::new(1.0, 0.5)]])), vec![]);
        let line = m.add_dataset(d);
        let marks = rustgis_map::LineMarkers {
            mark: rustgis_map::LineMark::Marker(Marker::Char(Glyph::new('L', ""))),
            size: 20.0,
            interval: 40.0,
            ..Default::default()
        };
        m.layer_mut(line).unwrap().line_strokes =
            vec![rustgis_map::LineStroke { color: Some(black), markers: Some(marks), ..Default::default() }];
        m.layer_mut(id).unwrap().visible = false;
        let r = render(&mut m, &view).unwrap();
        let drawn = (0..200)
            .flat_map(|y| (0..200).map(move |x| (x, y)))
            .filter(|(x, y)| r.pixmap.pixel(*x, *y).is_some_and(|p| p.alpha() > 200 && p.red() < 100))
            .count();
        assert!(drawn > 40, "{drawn} px of characters along the line");
    }

    /// A picture marker's image for the tests: twice as wide as it is tall, its left half red and
    /// its right half blue.
    pub(crate) fn picture_png() -> String {
        use base64::Engine;
        let mut pm = tiny_skia::Pixmap::new(40, 20).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let right = tiny_skia::Rect::from_xywh(20.0, 0.0, 20.0, 20.0).unwrap();
        pm.fill_rect(right, &paint(Rgba::rgb(0, 0, 255), 1.0), Transform::identity(), None);
        base64::engine::general_purpose::STANDARD.encode(pm.encode_png().unwrap())
    }

    #[test]
    fn a_picture_marker_draws_its_image_as_wide_as_its_size_on_the_cpu() {
        use rustgis_map::Picture;
        // A 60 pt image at the centre of a 200 px view: 60 px wide and, as the image is, half as
        // tall (x 70 to 130, y 85 to 115).
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("icons", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = m.add_dataset(d);
        let set = |m: &mut Map, marker| {
            let (green, none) = (Rgba::rgb(0, 255, 0), Rgba::new(0, 0, 0, 0));
            m.layer_mut(id).unwrap().renderer =
                rustgis_map::Renderer::Single(Symbol { fill: green, stroke: none, stroke_width: 0.0, size: 60.0, marker });
        };
        let picture = Picture::new(&picture_png());
        set(&mut m, Marker::Picture(picture));
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let rgb = |x: u32, y: u32| r.pixmap.pixel(x, y).map(|p| (p.red(), p.green(), p.blue()));
        let red = |c: Option<(u8, u8, u8)>| c.is_some_and(|(r, g, b)| r > 200 && g < 60 && b < 60);
        let blue = |c: Option<(u8, u8, u8)>| c.is_some_and(|(r, g, b)| b > 200 && r < 60 && g < 60);
        assert!(red(rgb(80, 100)) && blue(rgb(120, 100)), "the image, its left half red and its right blue");
        assert!(red(rgb(72, 100)) && !red(rgb(66, 100)) && blue(rgb(128, 100)) && !blue(rgb(134, 100)), "60 px wide");
        assert!(red(rgb(80, 88)) && !red(rgb(80, 80)) && !red(rgb(80, 120)), "30 px tall");
        assert!((0..200).all(|x| rgb(x, 100).is_none_or(|(r, g, b)| !(g > 200 && r < 60 && b < 60))), "the fill doesn't show");
        assert!((marker_reach(Marker::Picture(picture)) - 0.5 * 1.25f32.sqrt()).abs() < 1e-4, "to its corners");
        // The GPU has no template for an image: the layer is a CPU picture there.
        let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view, Backend::Gpu) else { panic!("gpu scene") };
        let kinds = cmd_kinds(&scene);
        assert!(kinds.contains(&"image") && !kinds.contains(&"points"), "{kinds:?}");
        // An image that doesn't decode, or none kept, still shows the point: a circle of its size
        // in its fill.
        for marker in [Marker::Picture(Picture::new("bm90IGFuIGltYWdl")), Marker::Picture(Picture::default())] {
            set(&mut m, marker);
            let r = render(&mut m, &view).unwrap();
            let green = |x: u32, y: u32| r.pixmap.pixel(x, y).is_some_and(|p| p.green() > 200 && p.red() < 60 && p.alpha() > 200);
            assert!(green(100, 100) && green(100, 75) && !green(100, 65), "a 60 pt circle");
        }
    }

    #[test]
    fn a_picture_marker_shows_past_the_edge_fades_standing_up_and_bounds_its_size() {
        use base64::Engine;
        use rustgis_map::Picture;
        let red = |p: tiny_skia::PremultipliedColorU8| p.red() > 200 && p.green() < 60 && p.blue() < 60;
        // A red image ten times as tall as wide.
        let mut tall = tiny_skia::Pixmap::new(4, 40).unwrap();
        tall.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let tall = Picture::new(&base64::engine::general_purpose::STANDARD.encode(tall.encode_png().unwrap()));
        let symbol = |marker, size| Symbol { fill: Rgba::rgb(0, 255, 0), stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, size, marker };
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("icons", GeometryType::Point, vec![]);
        // 40 px above a 200 px view (140 px north of its centre), past its cull margin; 10 pt
        // wide, the image reaches 50 px down from it, 10 px into the view.
        d.push(Some(Geometry::Point(Coord::new(0.0, 140.0 * 1500.0 / 111_319.49))), vec![]);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol(Marker::Picture(tall), 10.0));
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        assert!(r.pixmap.pixel(100, 4).is_some_and(red), "the image's foot shows");
        // An image narrower than a 700 px thumbnail can keep keeps its own proportions.
        let mut narrow = tiny_skia::Pixmap::new(1, 1400).unwrap();
        narrow.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let narrow = Picture::new(&base64::engine::general_purpose::STANDARD.encode(narrow.encode_png().unwrap()));
        assert!(picture::marker_aspect(narrow).is_some_and(|a| (a - 1400.0).abs() < 1e-3));
        assert!(picture_marker_draws(narrow) && !picture_marker_draws(Picture::new("bm90IGFuIGltYWdl")));
        // A size past what a view holds is drawn as the circle, filling it, not as nothing.
        let mut d = Dataset::new("huge", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol(Marker::Picture(Picture::new(&picture_png())), 2e5));
        let r = render(&mut m, &view).unwrap();
        assert!(r.pixmap.pixel(100, 100).is_some_and(|p| p.green() > 200 && p.red() < 60), "the circle");
        // Standing up in a tilted view, the image takes its layer's transparency.
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(symbol(Marker::Picture(Picture::new(&picture_png())), 40.0));
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1000.0, bearing: 30.0, pitch: 70.0 };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        for (transparency, shows) in [(0.0, true), (100.0, false)] {
            m.layer_mut(id).unwrap().transparency = transparency;
            let up = upright_markers(&mut m, &view, 0.3);
            assert!(up.first().is_some_and(|u| (u.opacity - (1.0 - transparency / 100.0)).abs() < 1e-6));
            let r = render(&mut m, &view).unwrap();
            assert_eq!(r.pixmap.pixels().iter().any(|p| red(*p)), shows, "{transparency}");
        }
    }

    #[test]
    fn a_lines_markers_and_shifted_strokes_show_while_it_is_off_the_view() {
        use base64::Engine;
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Picture};
        // A line 40 px above a 200 px view (140 px north of its centre), past its cull margin.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        let lat = 140.0 * 1500.0 / 111_319.49;
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, lat), Coord::new(1.0, lat)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let red = |p: tiny_skia::PremultipliedColorU8| p.red() > 200 && p.green() < 60 && p.blue() < 60;
        // A red image ten times as tall as wide: 10 pt wide along the line, it reaches 50 px down
        // from it, 10 px into the view.
        let mut tall = tiny_skia::Pixmap::new(4, 40).unwrap();
        tall.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let tall = Picture::new(&base64::engine::general_purpose::STANDARD.encode(tall.encode_png().unwrap()));
        let images = LineMarkers { mark: LineMark::Marker(Marker::Picture(tall)), size: 10.0, interval: 30.0, ..LineMarkers::default() };
        let stroke = LineStroke { color: Some(Rgba::rgb(255, 0, 0)), width: Some(4.0), ..LineStroke::default() };
        // Its images, and a stroke 50 pt to the right of its direction (down the screen, going
        // east), 4 pt wide: y 8 to 12.
        for (stroke, rows) in [(LineStroke { markers: Some(images), ..stroke }, 0..8), (LineStroke { offset: 50.0, ..stroke }, 8..12)] {
            m.layer_mut(id).unwrap().line_strokes = vec![stroke];
            let r = render(&mut m, &view).unwrap();
            let shows = rows.clone().any(|y| (0..200).any(|x| r.pixmap.pixel(x, y).is_some_and(red)));
            assert!(shows, "{stroke:?} shows in rows {rows:?}");
        }
    }

    /// A selected picture marker's frame (a 3.5 pt stroke round its image, 1.75 pt of it outside)
    /// shows while only the frame is in the view, for a point and for a line whose stroke is 0 pt
    /// wide: the frame doesn't go by the reach `marked_in` culls the marker by, nor by the cull
    /// margin, so nothing needs the two to agree.
    #[test]
    fn a_selected_picture_markers_frame_shows_when_only_the_frame_is_in_the_view() {
        use base64::Engine;
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Picture};
        let cyan = |p: tiny_skia::PremultipliedColorU8| p.red() < 120 && p.green() > 150 && p.blue() > 150 && p.alpha() > 200;
        // A red image ten times as tall as wide: 10 pt wide, it reaches 50 px either side of the
        // point. Centred 150.5 px north of a 200 px view's centre, its foot is 0.5 px above the
        // view and the frame goes 1.25 px into it: row 0.
        let mut tall = tiny_skia::Pixmap::new(4, 40).unwrap();
        tall.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let tall = Picture::new(&base64::engine::general_purpose::STANDARD.encode(tall.encode_png().unwrap()));
        let lat = 150.5 * 1500.0 / 111_319.49;
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let none = Rgba::new(0, 0, 0, 0);
        let top_row = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            (0..200).filter(|x| r.pixmap.pixel(*x, 0).is_some_and(cyan)).count()
        };
        // A point.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("icons", GeometryType::Point, vec![]);
        d.push(Some(Geometry::Point(Coord::new(0.0, lat))), vec![]);
        let id = m.add_dataset(d);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(Symbol {
            fill: none,
            stroke: none,
            stroke_width: 0.0,
            size: 10.0,
            marker: Marker::Picture(tall),
        });
        assert_eq!(top_row(&mut m), 0, "nothing of it is in the view while it isn't selected");
        m.layer_mut(id).unwrap().selection = vec![0];
        assert!(top_row(&mut m) >= 10, "the frame shows once it is");
        // A line, its markers along it on a stroke of no width.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, lat), Coord::new(1.0, lat)]])), vec![]);
        let id = m.add_dataset(d);
        let images = LineMarkers { mark: LineMark::Marker(Marker::Picture(tall)), size: 10.0, interval: 30.0, ..LineMarkers::default() };
        m.layer_mut(id).unwrap().line_strokes = vec![LineStroke { width: Some(0.0), markers: Some(images), ..LineStroke::default() }];
        assert_eq!(top_row(&mut m), 0, "nothing of them is in the view while it isn't selected");
        m.layer_mut(id).unwrap().selection = vec![0];
        assert!(top_row(&mut m) >= 10, "the frames show once it is");
    }

    /// A picture marker drawn at many places, along lines and at points, is one picture to a vector
    /// export: kept once in the frame's drawing, written once into a PDF.
    #[test]
    fn a_picture_marker_is_one_picture_in_a_vector_export() {
        use base64::Engine;
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Picture};
        // Noise, which compresses little: its pixels outweigh what placing it takes.
        let mut noise = tiny_skia::Pixmap::new(300, 150).unwrap();
        let mut seed = 7u32;
        for px in noise.pixels_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_le_bytes();
            *px = tiny_skia::ColorU8::from_rgba(r, g, b, 255).premultiply();
        }
        let picture = Picture::new(&base64::engine::general_purpose::STANDARD.encode(noise.encode_png().unwrap()));
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("icons", GeometryType::Point, vec![]);
        for x in [-0.5, 0.0, 0.5] {
            d.push(Some(Geometry::Point(Coord::new(x, 0.3))), vec![]);
        }
        let id = m.add_dataset(d);
        let none = Rgba::new(0, 0, 0, 0);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(Symbol {
            fill: none,
            stroke: none,
            stroke_width: 0.0,
            size: 20.0,
            marker: Marker::Picture(picture),
        });
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, -0.3), Coord::new(1.0, -0.3)]])), vec![]);
        let line = m.add_dataset(d);
        let markers =
            LineMarkers { mark: LineMark::Marker(Marker::Picture(picture)), size: 12.0, interval: 40.0, ..LineMarkers::default() };
        m.layer_mut(line).unwrap().line_strokes = vec![LineStroke { markers: Some(markers), ..LineStroke::default() }];
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let mut record = || render_complete_recorded(&mut m, &view, &mut None).unwrap().recorded.unwrap().into_drawing().unwrap();
        let drawing = record();
        let cost = drawing.cost();
        let (_, _, items) = drawing.finish();
        fn images(items: &[vector::Item], out: &mut Vec<std::sync::Arc<vector::Pixels>>) {
            for i in items {
                match i {
                    vector::Item::Image(image) if image.shared => out.push(image.pixels.clone()),
                    vector::Item::Image(_) => panic!("a picture marker drawn as a picture of its own"),
                    vector::Item::Group(g) => images(&g.items, out),
                    _ => {}
                }
            }
        }
        let mut shared = Vec::new();
        images(&items, &mut shared);
        assert!(shared.len() >= 6, "three points and markers along the line: {}", shared.len());
        assert!(shared.iter().all(|p| std::sync::Arc::ptr_eq(p, &shared[0])), "one picture");
        let once = shared[0].cost();
        assert!(once > 50_000 && cost < 2 * once, "its pixels counted once: {cost} for {} of {once}", shared.len());
        let pdf = pdf::write(&[pdf::Page::drawing(record(), 50.0, 50.0)], "");
        let objects = pdf::tests::objects(&pdf);
        let written: Vec<&String> = objects.iter().map(|o| &o.0).filter(|dict| dict.contains("/Subtype /Image")).collect();
        assert_eq!(written.len(), 1, "the image written once: {written:?}");
        let placed: usize = objects.iter().map(|o| String::from_utf8_lossy(&o.1).matches(" Do\n").count()).sum();
        assert!(placed >= shared.len(), "and placed at each: {placed}");
    }

    /// The same picture marker placed on every page of a PDF is one image object, listed in each
    /// page's resources and drawn on each (`pdf::Doc::images` is the document's, not a page's).
    #[test]
    fn a_picture_marker_is_one_image_object_across_the_pages_of_a_pdf() {
        use base64::Engine;
        use rustgis_map::Picture;
        // Noise, which compresses little, so a second copy would not pass for the first.
        let mut noise = tiny_skia::Pixmap::new(120, 60).unwrap();
        let mut seed = 11u32;
        for px in noise.pixels_mut() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_le_bytes();
            *px = tiny_skia::ColorU8::from_rgba(r, g, b, 255).premultiply();
        }
        let picture = Picture::new(&base64::engine::general_purpose::STANDARD.encode(noise.encode_png().unwrap()));
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("icons", GeometryType::Point, vec![]);
        for x in [-0.5, 0.5] {
            d.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
        }
        let id = m.add_dataset(d);
        let none = Rgba::new(0, 0, 0, 0);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(Symbol {
            fill: none,
            stroke: none,
            stroke_width: 0.0,
            size: 20.0,
            marker: Marker::Picture(picture),
        });
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let mut record = || render_complete_recorded(&mut m, &view, &mut None).unwrap().recorded.unwrap().into_drawing().unwrap();
        // Two frames recorded on their own: each drawing holds the marker's image, and they are
        // the same one (the marker keeps its compressed copy for the run).
        let pdf = pdf::write(&[pdf::Page::drawing(record(), 50.0, 50.0), pdf::Page::drawing(record(), 50.0, 50.0)], "");
        let objects = pdf::tests::objects(&pdf);
        let image: Vec<usize> = objects.iter().enumerate().filter(|(_, o)| o.0.contains("/Subtype /Image")).map(|(i, _)| i + 1).collect();
        assert_eq!(image.len(), 1, "one image object for both pages: {image:?}");
        let pages: Vec<&String> = objects.iter().map(|o| &o.0).filter(|dict| dict.contains("/Type /Page ")).collect();
        assert_eq!(pages.len(), 2, "two pages");
        let named = format!("/X{} {} 0 R", image[0], image[0]);
        let placed = format!("/X{} Do\n", image[0]);
        // The object a page's dictionary names after `key` (`/Resources 7 0 R`: an object of its own).
        let object = |page: &str, key: &str| -> usize {
            page.split(key).nth(1).and_then(|s| s.split(' ').next()).and_then(|n| n.parse().ok()).unwrap()
        };
        for page in &pages {
            let resources = &objects[object(page, "/Resources ") - 1];
            assert!(resources.0.contains(&named), "each page lists it in its resources: {}", resources.0);
            let contents = &objects[object(page, "/Contents ") - 1];
            assert!(String::from_utf8_lossy(&contents.1).contains(&placed), "and its own content draws it: {page}");
        }
    }

    #[test]
    fn markers_and_hash_marks_draw_along_a_line() {
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Placements};
        // A line from lon -1 to 1 at 1,500 m a pixel: x 25.8 to 174.2, along y 100.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let red = Rgba::rgb(255, 0, 0);
        let draw = |m: &mut Map, markers: LineMarkers, offset: f32| {
            m.layer_mut(id).unwrap().line_strokes =
                vec![LineStroke { color: Some(red), width: Some(2.0), offset, markers: Some(markers), ..Default::default() }];
            render(m, &view).unwrap()
        };
        let is_red = |r: &Rendered, x: u32, y: u32| {
            let p = r.pixmap.pixel(x, y).unwrap();
            (p.red(), p.green(), p.blue()) == (255, 0, 0)
        };
        let squares = LineMarkers { mark: LineMark::Marker(Marker::Square), size: 8.0, interval: 30.0, ..LineMarkers::default() };
        // Every 30 pt from the start (x 25.8, 55.8, 85.8 …), nothing between, no line.
        let r = draw(&mut m, squares, 0.0);
        assert!([26, 56, 86, 116, 146].iter().all(|x| is_red(&r, *x, 100)));
        assert!([41, 71, 101, 131, 161].iter().all(|x| !is_red(&r, *x, 100)), "nothing between");
        // At the ends and the middle only.
        let places = LineMarkers { at: Placements::FIRST.with(Placements::LAST).with(Placements::MIDDLE), ..squares };
        let r = draw(&mut m, places, 0.0);
        assert!(is_red(&r, 26, 100) && is_red(&r, 100, 100) && is_red(&r, 174, 100));
        assert!(!is_red(&r, 56, 100) && !is_red(&r, 146, 100));
        // Shifted 10 pt to the right of the line's direction (down the screen, going east).
        let r = draw(&mut m, squares, 10.0);
        assert!(is_red(&r, 56, 110) && !is_red(&r, 56, 100));
        // Hash marks: across the line, 10 pt long, 2 pt wide.
        let hash = LineMarkers { mark: LineMark::Hash, size: 10.0, ..squares };
        let r = draw(&mut m, hash, 0.0);
        assert!(is_red(&r, 55, 96) && is_red(&r, 55, 104) && !is_red(&r, 60, 100) && !is_red(&r, 55, 108));
        // Selected: a halo around each marker.
        m.layer_mut(id).unwrap().selection = vec![0];
        let r = draw(&mut m, squares, 0.0);
        let p = r.pixmap.pixel(61, 100).unwrap();
        assert!(is_red(&r, 56, 100) && (p.red(), p.green(), p.blue()) != (255, 255, 255), "{p:?}");
        m.layer_mut(id).unwrap().selection.clear();
        // Zoomed far in on a line round the world, a mark every half point: only those that show
        // are visited (this would be 80 billion marks), and they draw.
        let mut d = Dataset::new("long", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-170.0, 0.0), Coord::new(170.0, 0.0)]])), vec![]);
        let long = m.add_dataset(d);
        m.layer_mut(id).unwrap().visible = false;
        let tiny = LineMarkers { size: 0.4, interval: 0.5, ..squares };
        m.layer_mut(long).unwrap().line_strokes = vec![LineStroke { color: Some(red), markers: Some(tiny), ..Default::default() }];
        let near = View { camera: Camera { res: 0.001, ..camera }, ..view };
        let r = render(&mut m, &near).unwrap();
        assert!((0..200).any(|x| r.pixmap.pixel(x, 100).unwrap().red() > 0), "marks show");
    }

    /// Images along a line draw whatever the stroke's colour, as a point's image does; a circle
    /// of no colour shows nothing. Selected, each image is framed in the selection colour.
    #[test]
    fn image_markers_draw_along_a_line() {
        use rustgis_map::{LineMark, LineMarkers, LineStroke, Picture};
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let marks = |mark| LineMarkers { mark: LineMark::Marker(mark), size: 20.0, interval: 40.0, ..LineMarkers::default() };
        let none = Rgba::new(0, 0, 0, 0);
        let drawn = |m: &mut Map, mark| {
            m.layer_mut(id).unwrap().line_strokes =
                vec![LineStroke { color: Some(none), width: Some(1.0), markers: Some(marks(mark)), ..Default::default() }];
            render(m, &view).unwrap()
        };
        let image = |r: &Rendered| r.pixmap.pixels().iter().filter(|p| (p.red() > 200 || p.blue() > 200) && p.green() < 60).count();
        let picture = Marker::Picture(Picture::new(&picture_png()));
        assert!(image(&drawn(&mut m, picture)) > 200, "the image's red and blue at each mark");
        assert_eq!(image(&drawn(&mut m, Marker::Circle)), 0, "a circle in no colour");
        // Selected: framed in the selection colour, the image still on top.
        m.layer_mut(id).unwrap().selection = vec![0];
        let r = drawn(&mut m, picture);
        let cyan = r.pixmap.pixels().iter().filter(|p| p.red() < 60 && p.green() > 200 && p.blue() > 200).count();
        assert!(cyan > 20 && image(&r) > 200, "{cyan} framed");
    }

    #[test]
    fn markers_on_the_globe_follow_the_line_up_to_the_horizon() {
        use rustgis_map::{LineMarkers, LineStroke};
        // A line from lon -120 over lon 10 to lon 120, seen over lon 10: both its ends are behind
        // the globe, its middle vertex alone shows, yet the parts up to the horizon on either side
        // show too, so their marks do.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        m.projection = rustgis_map::Projection::Globe;
        let mut d = Dataset::new("rail", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-120.0, 0.0), Coord::new(10.0, 0.0), Coord::new(120.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let red = Rgba::rgb(255, 0, 0);
        let squares =
            LineMarkers { mark: rustgis_map::LineMark::Marker(Marker::Square), size: 6.0, interval: 20.0, ..LineMarkers::default() };
        m.layer_mut(id).unwrap().line_strokes = vec![LineStroke { color: Some(red), markers: Some(squares), ..Default::default() }];
        let camera = Camera { center: lonlat_to_merc(Coord::new(10.0, 0.0)), res: 40_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let reds: Vec<u32> =
            (0..400).filter(|x| (0..400).any(|y| r.pixmap.pixel(*x, y).is_some_and(|p| p.red() > 200 && p.green() < 60))).collect();
        assert!(reds.len() > 20, "marks along the visible part: {reds:?}");
        // On both sides of the middle, from the horizon in.
        assert!(reds.iter().any(|x| *x < 150) && reds.iter().any(|x| *x > 250), "{reds:?}");
    }

    #[test]
    fn a_class_draws_its_own_stacked_strokes() {
        // Two lines of two Unique Values classes: "road" has a black casing and a red core of its
        // own, "path" takes the layer's single green stroke.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("kind", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.3), Coord::new(1.0, 0.3)]])), vec![Value::Text("road".into())]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, -0.3), Coord::new(1.0, -0.3)]])), vec![Value::Text("path".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let colour = |r: &Rendered, y: u32| {
            let p = r.pixmap.pixel(100, y).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let (black, red, green) = (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 0, 0), Rgba::rgb(0, 160, 0));
        let stroke = |c: Rgba, w: f32| rustgis_map::LineStroke { color: Some(c), width: Some(w), ..Default::default() };
        let l = m.layer_mut(id).unwrap();
        let s = Symbol::default_for(GeometryType::Polyline, 0);
        l.renderer = rustgis_map::Renderer::Unique {
            field: "kind".into(),
            classes: vec![("road".into(), s), ("path".into(), s)],
            other: s,
            ramp: rustgis_map::Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: [("road".to_string(), vec![stroke(black, 9.0), stroke(red, 3.0)])].into_iter().collect(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
        };
        l.line_strokes = vec![stroke(green, 3.0)];
        // 0.3° is about 22 px from the centre at this resolution.
        let r = render(&mut m, &view).unwrap();
        let (road, path) = ((0..100).find(|y| colour(&r, *y) == (255, 0, 0)), (100..200).find(|y| colour(&r, *y) == (0, 160, 0)));
        let (Some(road), Some(path)) = (road, path) else { panic!("the road's red core and the path's green stroke draw") };
        assert_eq!(colour(&r, road - 2), (0, 0, 0), "the road's casing shows around its core");
        assert!((path - 1..=path + 3).all(|y| colour(&r, y) != (0, 0, 0)), "the path has no casing");
        // Selected, the road keeps its own stack under the halo.
        m.layer_mut(id).unwrap().selection = vec![0];
        let r = render(&mut m, &view).unwrap();
        assert_eq!(colour(&r, road + 1), (255, 0, 0));
        // Without the layer's strokes, the path draws its symbol's single line; the road keeps its own.
        m.layer_mut(id).unwrap().line_strokes.clear();
        m.layer_mut(id).unwrap().selection.clear();
        let r = render(&mut m, &view).unwrap();
        assert_eq!(colour(&r, road + 1), (255, 0, 0));
        assert_eq!(colour(&r, road - 2), (0, 0, 0));
        assert!((100..200).all(|y| colour(&r, y) != (0, 160, 0)), "no green left");
    }

    #[test]
    fn stroke_levels_join_casings_under_the_cores() {
        // One road in two segments meeting at the centre, a black casing under a red core. Drawn
        // a feature at a time, the second segment's round casing covers the end of the first's
        // core; in levels, every casing goes down first and the core runs through the joint.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("road", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(0.0, 0.0)]])), vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let colour = |r: &Rendered, x: u32| {
            let p = r.pixmap.pixel(x, 100).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let stroke = |c: Rgba, w: f32| rustgis_map::LineStroke { color: Some(c), width: Some(w), ..Default::default() };
        m.layer_mut(id).unwrap().line_strokes = vec![stroke(Rgba::rgb(0, 0, 0), 12.0), stroke(Rgba::rgb(255, 0, 0), 4.0)];
        let r = render(&mut m, &view).unwrap();
        assert_eq!(colour(&r, 96), (0, 0, 0), "the second casing cuts across the first core");
        assert_eq!(colour(&r, 60), (255, 0, 0));
        m.layer_mut(id).unwrap().stroke_levels = true;
        let r = render(&mut m, &view).unwrap();
        assert!((60..140).all(|x| colour(&r, x) == (255, 0, 0)), "the core runs through the joint");
        // A level set by hand: the core at level 0 and the casing at 1 bury the cores.
        let l = m.layer_mut(id).unwrap();
        l.line_strokes[0].level = Some(1);
        l.line_strokes[1].level = Some(0);
        let r = render(&mut m, &view).unwrap();
        assert_eq!(colour(&r, 60), (0, 0, 0));
    }

    #[test]
    fn a_line_cut_at_the_clip_box_keeps_its_dashes_where_they_were() {
        // A dashed line from far left of the image (beyond the clip box, where it's cut) across it:
        // drawn cut, its dashes lie where the whole line, drawn uncut, has them. So do an offset
        // stroke's, shifted beside it (straight, so the shifted line is as long as the line).
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 100.0, height: 20.0, pixels_per_point: 1.0, camera, sky: false };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        // 1,003.5 px of line before the image, not a whole number of the pattern's 7 px rounds.
        let line = [Coord::new(-1053.5, 0.0), Coord::new(60.0, 0.0)];
        let (mut pb, mut starts) = (PathBuilder::new(), DashStarts::default());
        ctx.ring_path_at(&mut pb, &line, false, &mut starts);
        let cut = pb.finish().unwrap();
        assert!(cut.bounds().left() > -200.0, "cut at the clip box: {:?}", cut.bounds());
        for offset in [0.0, 3.0] {
            let stroke = LineStroke {
                color: Some(Rgba::rgb(0, 0, 0)),
                width: Some(2.0),
                offset,
                cap: rustgis_map::LineCap::Butt,
                dash: rustgis_map::symbology::Dash::new(&[4.0, 3.0]),
                ..Default::default()
            };
            let s = Symbol::default_for(GeometryType::Polyline, 0);
            let mut drawn = Pixmap::new(100, 20).unwrap();
            crate::canvas::with_canvas(&mut drawn, |c| ctx.stacked_path(c, &cut, &s, &[stroke], &starts, &[], line_markers::Pass::Ink));
            let mut whole = Pixmap::new(100, 20).unwrap();
            let mut pb = PathBuilder::new();
            let (x0, y) = view.to_screen(line[0]);
            let (x1, _) = view.to_screen(line[1]);
            // Right of the line's direction: left to right, that's down the screen.
            let y = y as f32 + offset;
            pb.move_to(x0 as f32, y);
            pb.line_to(x1 as f32, y);
            let st =
                Stroke { width: 2.0, line_cap: LineCap::Butt, dash: tiny_skia::StrokeDash::new(vec![4.0, 3.0], 0.0), ..Stroke::default() };
            whole.stroke_path(&pb.finish().unwrap(), &paint(Rgba::rgb(0, 0, 0), 1.0), &st, Transform::identity(), None);
            let row = |pm: &Pixmap| (0..100).map(|x| pm.pixel(x, (y as u32).min(19)).unwrap().alpha() > 128).collect::<Vec<bool>>();
            assert!(row(&whole).iter().any(|d| *d) && row(&whole).iter().any(|d| !*d), "dashed");
            let differ = row(&drawn).iter().zip(row(&whole)).filter(|(a, b)| **a != *b).count();
            assert!(differ <= 2, "offset {offset}: {differ} pixels differ:\n{:?}\n{:?}", row(&drawn), row(&whole));
        }
    }

    #[test]
    fn a_winding_path_counts_its_length_against_the_dash_limit() {
        // A zigzag inside a 10-pixel square, 20,000 times across it: 200,000 pixels of line in
        // bounds whose span is 40.
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 0.0);
        for i in 0..20_000 {
            pb.line_to(if i % 2 == 0 { 10.0 } else { 0.0 }, 0.0);
        }
        let zigzag = pb.finish().unwrap();
        assert!((path_length(&zigzag) - 200_000.0).abs() < 1.0);
        let mut pb = PathBuilder::new();
        pb.move_to(0.0, 0.0);
        pb.line_to(30.0, 0.0);
        pb.line_to(30.0, 40.0);
        pb.close();
        assert!((path_length(&pb.finish().unwrap()) - 120.0).abs() < 1e-3);
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let ctx = Ctx {
            view: &view,
            ppp: 1.0,
            wireframe: false,
            cull: Extent::EMPTY,
            globe: None,
            sprites: Default::default(),
            bursts: Default::default(),
        };
        // A 1-pixel period would cut it into 200,000 dashes: drawn solid. A 4-pixel one is fine.
        assert!(ctx.dash(&rustgis_map::symbology::Dash::new(&[0.5, 0.5]).unwrap(), &zigzag).is_none());
        assert!(ctx.dash(&rustgis_map::symbology::Dash::new(&[2.0, 2.0]).unwrap(), &zigzag).is_some());
        // Dashes count, not rounds of the pattern: four dashes a 4-pixel round is 200,000 too.
        let four = rustgis_map::symbology::Dash::new(&[0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5]).unwrap();
        assert!(ctx.dash(&four, &zigzag).is_none());
    }

    #[test]
    fn a_dashed_stroke_leaves_gaps() {
        // A line across the view, one 4-point black stroke: solid it covers the middle of the row;
        // dashed 10 on, 10 off (flat caps), about half of it, in runs about 10 pixels long.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("road", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let stroke = rustgis_map::LineStroke {
            color: Some(Rgba::rgb(0, 0, 0)),
            width: Some(4.0),
            cap: rustgis_map::LineCap::Butt,
            ..Default::default()
        };
        let dark = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            (40..160).map(|x| r.pixmap.pixel(x, 100).unwrap().red() < 128).collect::<Vec<bool>>()
        };
        m.layer_mut(id).unwrap().line_strokes = vec![stroke];
        assert!(dark(&mut m).iter().all(|d| *d), "solid");
        let dash = rustgis_map::symbology::Dash::new(&[10.0, 10.0]);
        m.layer_mut(id).unwrap().line_strokes = vec![rustgis_map::LineStroke { dash, ..stroke }];
        let row = dark(&mut m);
        let on = row.iter().filter(|d| **d).count();
        assert!((50..=70).contains(&on), "{on} of 120 pixels dark");
        let runs = row.windows(2).filter(|w| w[0] != w[1]).count();
        assert!((10..=13).contains(&runs), "{runs} changes along the row");
        // A pattern under a pixel a round draws solid rather than cut into slivers.
        // Dashes drawn as dashes say nothing (#2639).
        assert!(approximations::take().is_empty());
        let dash = rustgis_map::symbology::Dash::new(&[0.2, 0.2]);
        m.layer_mut(id).unwrap().line_strokes = vec![rustgis_map::LineStroke { dash, ..stroke }];
        assert!(dark(&mut m).iter().all(|d| *d), "too fine: solid");
        // Drawn solid, it says so once for the layer, however many frames draw it (#2639).
        dark(&mut m);
        let said = approximations::take();
        assert!(said.len() == 1 && said.iter().all(|e| e.starts_with("road: 1 dashed line(s) drawn solid")), "{said:?}");
        // An export reads it too.
        let (_, said) = shadows_said(|| render_png(&mut m, &view));
        assert!(said.notices.iter().any(|e| e.starts_with("road: 1 dashed line(s) drawn solid")), "{said:?}");
        // Keyed by kind for whoever says each once: the text's count changes, the kind doesn't.
        let at = said.notices.iter().position(|e| e.starts_with("road: ")).unwrap();
        assert_eq!(said.keys.get(at).map(String::as_str), Some("approximated\0road\0dashes"), "{said:?}");
        assert_eq!(said.keys.len(), said.notices.len());
        // The notice counts lines, not drawing passes: one line with two dashed strokes, selected
        // (its halo and its strokes drawn again over it), is still one line (#2657).
        let fine = rustgis_map::LineStroke { dash, ..stroke };
        let layer = m.layer_mut(id).unwrap();
        layer.line_strokes = vec![fine, rustgis_map::LineStroke { width: Some(2.0), ..fine }];
        layer.selection = vec![0];
        approximations::take();
        render(&mut m, &view).unwrap();
        let said = approximations::take();
        assert!(said.len() == 1 && said[0].starts_with("road: 1 dashed line(s) drawn solid"), "{said:?}");
    }

    #[test]
    fn a_reference_scale_scales_lines_with_the_map() {
        // A 4-point black line: as wide as set without a reference scale or at it, twice as wide
        // at half the reference scale (zoomed in), half as wide at twice it.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("road", GeometryType::Polyline, vec![]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.0), Coord::new(1.0, 0.0)]])), vec![]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let base = Symbol::default_for(GeometryType::Polyline, 0);
        m.layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(Symbol { stroke: Rgba::rgb(0, 0, 0), stroke_width: 4.0, ..base });
        let width = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            (0..200).filter(|&y| r.pixmap.pixel(100, y).unwrap().red() < 128).count()
        };
        let plain = width(&mut m);
        assert!((3..=5).contains(&plain), "{plain}");
        let scale = m.scale();
        for (reference, want) in [(scale, plain), (scale * 2.0, plain * 2), (scale / 2.0, plain / 2)] {
            m.layer_mut(id).unwrap().reference_scale = Some(reference);
            let got = width(&mut m);
            assert!(got.abs_diff(want) <= 1, "reference 1:{reference:.0} at 1:{scale:.0}: {got} px, not about {want}");
        }
        // The GPU path's meshes carry the same widths.
        let gpu_width = |m: &mut Map| {
            let Some(RenderOutput::Gpu(scene)) = render_backend(m, &view, Backend::Gpu) else { panic!("gpu scene") };
            let widths = scene.cmds.iter().flat_map(|c| match c {
                gpu_scene::DrawCmd::Mesh { vertices, .. } => vertices.iter().map(|v| v.stroke_px).collect(),
                _ => Vec::new(),
            });
            widths.fold(0.0f32, f32::max)
        };
        m.layer_mut(id).unwrap().reference_scale = None;
        let plain = gpu_width(&mut m);
        assert!(plain > 0.0, "the line is meshed");
        for (reference, k) in [(scale, 1.0), (scale * 2.0, 2.0), (scale / 2.0, 0.5)] {
            m.layer_mut(id).unwrap().reference_scale = Some(reference);
            assert!((gpu_width(&mut m) - plain * k).abs() < 1e-3, "gpu at reference 1:{reference:.0}");
        }
    }

    #[test]
    fn labels_run_along_lines_straight_or_curved() {
        // A road rising to the right, labelled along it: straight and turned to it, or a
        // character at a time; drawn either way, and a too sharp bend leaves a curved label out.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, -1.0), Coord::new(1.0, 1.0)]])), vec![Value::Text("Seestrasse".into())]);
        // A right angle at its middle.
        d.push(
            Some(Geometry::Line(vec![vec![Coord::new(-1.0, -1.6), Coord::new(0.6, -1.6), Coord::new(0.6, 0.0)]])),
            vec![Value::Text("Bahnhofstrasse".into())],
        );
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.3)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Parallel;
        let r = render(&mut m, &view).unwrap();
        let along = r.labels.iter().find(|l| l.text == "Seestrasse").expect("placed");
        // Up and to the right on the screen: −45°, about the middle of the line.
        assert!(along.angle.is_some_and(|a| (a + std::f32::consts::FRAC_PI_4).abs() < 0.02), "{:?}", along.angle);
        assert!(along.glyphs.is_empty());
        m.layer_mut(id).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let r = render(&mut m, &view).unwrap();
        let curved = r.labels.iter().find(|l| l.text == "Seestrasse").expect("placed");
        assert_eq!(curved.glyphs.iter().map(|g| g.text.as_str()).collect::<String>(), "Seestrasse");
        assert!(curved.glyphs.windows(2).all(|w| w[1].dx > w[0].dx && w[1].dy < w[0].dy), "left to right, rising");
        assert!(r.labels.iter().all(|l| l.text != "Bahnhofstrasse"), "the bend is too sharp to curve round");
        // Drawn: dark text along the line, and a square to collide with per character.
        let mut pm = Pixmap::new(400, 400).unwrap();
        crate::canvas::with_canvas(&mut pm, |c| text::draw(c, curved, 1.0));
        let dark = pm.pixels().iter().filter(|p| p.alpha() > 200 && p.red() < 120).count();
        assert!(dark > 30, "{dark} text pixels");
        assert_eq!(label_boxes(curved).0.len(), 10);
    }

    /// Fitted to its line (#2265): a name too long for a short line is abbreviated, one too long
    /// even then is left out, and on a line half zigzag, half straight, a long name goes on the
    /// straight half; off, each is placed as before.
    #[test]
    fn a_fitted_river_name_is_abbreviated_or_set_on_the_straightest_stretch() {
        let face = text::Face { bold: false, italic: false, serif: false, family: None };
        let width = |t: &str| t.graphemes(true).map(|c| text::measure_in(c, 12.0, face)).sum::<f32>();
        // 1° of longitude is about 74 points at this scale; a line between the full name's length
        // and its abbreviation's, less the overrun (the text's size) at each end.
        let degrees = |points: f32| points / (111_320.0 / 1500.0);
        let short_line = degrees((width("Ribeirão das Pedras") + width("Rib. das Pedras")) / 2.0 - 24.0);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        let level = |y: f64, len: f32| Geometry::Line(vec![vec![Coord::new(-1.0, y), Coord::new(-1.0 + f64::from(len), y)]]);
        d.push(Some(level(1.0, short_line)), vec![Value::Text("Ribeirão das Pedras".into())]);
        d.push(Some(level(0.5, degrees(20.0))), vec![Value::Text("Córrego Fundo".into())]);
        // A zigzag from -1.5° to 0°, then straight to 1.5°.
        let mut bent: Vec<Coord> =
            (0..=15).map(|i| Coord::new(-1.5 + f64::from(i) * 0.1, -1.0 + if i % 2 == 1 { 0.08 } else { 0.0 })).collect();
        bent.push(Coord::new(1.5, -1.0));
        d.push(Some(Geometry::Line(vec![bent])), vec![Value::Text("Rio Doce do Norte".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let r = render(&mut m, &view).unwrap();
        assert!(r.labels.iter().all(|l| !l.text.starts_with("Rib")), "off: too long for its line");
        m.layer_mut(id).unwrap().labels.default.fit = rustgis_map::symbology::LabelFit::Auto;
        let r = render(&mut m, &view).unwrap();
        let texts: Vec<&str> = r.labels.iter().map(|l| l.text.as_str()).collect();
        assert!(texts.contains(&"Rib. das Pedras"), "{texts:?}");
        let short = r.labels.iter().find(|l| l.text == "Rib. das Pedras").unwrap();
        assert_eq!(short.glyphs.iter().map(|g| g.text.as_str()).collect::<String>(), "Rib. das Pedras");
        assert!(texts.iter().all(|t| !t.starts_with("Cór")), "too short even abbreviated: {texts:?}");
        let doce = r.labels.iter().find(|l| l.text == "Rio Doce do Norte").expect("placed");
        assert!(doce.x > 220.0, "on the straight half: {}", doce.x);
        // A class's own word list goes first.
        m.layer_mut(id).unwrap().labels.default.abbreviations = [("Ribeirão".to_owned(), "Rb.".to_owned())].into();
        let r = render(&mut m, &view).unwrap();
        assert!(r.labels.iter().any(|l| l.text == "Rb. das Pedras"));
    }

    /// With a repeat, a fitted label's text is chosen where the repeats go: a name that fits only
    /// on the line's straight arms, away from its middle, is abbreviated to fit there (#2265).
    #[test]
    fn a_fitted_label_with_a_repeat_is_abbreviated_where_it_repeats() {
        let degrees = |points: f64| points / (111_320.0 / 1500.0);
        let (arm, rise) = (degrees(200.0), degrees(40.0));
        // Two level arms 200 points long, joined by a rise of 40 points: its middle on the rise.
        let steps = vec![Coord::new(-arm, 0.0), Coord::new(0.0, 0.0), Coord::new(0.0, rise), Coord::new(arm, rise)];
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![steps])), vec![Value::Text("Ribeirão".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, rise / 2.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 600.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
        l.labels.default.abbreviations = [("Ribeirão".to_owned(), "R.".to_owned())].into();
        l.labels.default.fit = rustgis_map::symbology::LabelFit::Auto;
        let texts = |m: &mut Map| render(m, &view).unwrap().labels.into_iter().map(|l| l.text).collect::<Vec<_>>();
        assert_eq!(texts(&mut m), ["Ribeirão"], "without a repeat, on an arm");
        m.layer_mut(id).unwrap().labels.default.repeat = Some(10_000.0);
        assert_eq!(texts(&mut m), ["R."], "repeated from its middle, on the rise");
    }

    /// Fitted to a line with room to spare (#2265): a name is spread over `stretch` of it (0.6 by
    /// default), its letters at most three widths apart; on a much longer line with a repeat, spread at its middle and close-set at the
    /// repeats clear of it; off, close-set.
    #[test]
    fn a_fitted_name_is_spread_along_a_long_line_and_repeated_close_set() {
        let face = text::Face { bold: false, italic: false, serif: false, family: None };
        let advances = |t: &str| t.graphemes(true).map(|c| text::measure_in(c, 12.0, face)).collect::<Vec<f32>>();
        // How far a label's first character's centre is from its last's.
        let span = |l: &PlacedLabel| l.glyphs.last().map_or(0.0, |g| g.dx) - l.glyphs.first().map_or(0.0, |g| g.dx);
        let ends = |t: &str| advances(t).first().unwrap() / 2.0 + advances(t).last().unwrap() / 2.0;
        let degrees = |points: f32| f64::from(points) / (111_320.0 / 1500.0);
        let name = "Ribeirão Santo Antônio";
        let room = 6.5 * line_labels::curved_len(&advances(name), 0.0);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        let level = |y: f64, len: f32| Geometry::Line(vec![vec![Coord::new(-degrees(len) / 2.0, y), Coord::new(degrees(len) / 2.0, y)]]);
        d.push(Some(level(0.5, room)), vec![Value::Text(name.into())]);
        d.push(Some(level(-0.5, 1200.0)), vec![Value::Text("Rio Doce".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: f64::from(room.max(1200.0) + 100.0), height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let r = render(&mut m, &view).unwrap();
        let close = r.labels.iter().find(|l| l.text == name).expect("placed");
        assert!((span(close) - (line_labels::curved_len(&advances(name), 0.0) - ends(name))).abs() < 1.0, "off: close-set");
        m.layer_mut(id).unwrap().labels.default.fit = rustgis_map::symbology::LabelFit::Auto;
        let r = render(&mut m, &view).unwrap();
        let spread = r.labels.iter().find(|l| l.text == name).expect("placed");
        // 60 % of the line, or as far as letters three widths apart reach.
        let a = advances(name);
        let widest = line_labels::curved_len(&a, 3.0 * a.iter().sum::<f32>() / a.len() as f32);
        assert!((span(spread) - ((0.6 * room).min(widest) - ends(name))).abs() < 2.0, "{} of {room}", span(spread));
        m.layer_mut(id).unwrap().labels.default.stretch = Some(0.3);
        let r = render(&mut m, &view).unwrap();
        let spread = r.labels.iter().find(|l| l.text == name).expect("placed");
        assert!((span(spread) - (0.3 * room - ends(name))).abs() < 2.0, "{} of {room}", span(spread));
        // 300 points between repeats: one spread at the middle, two close-set either side.
        m.layer_mut(id).unwrap().labels.default.repeat = Some(300.0);
        let r = render(&mut m, &view).unwrap();
        let doce: Vec<&PlacedLabel> = r.labels.iter().filter(|l| l.text == "Rio Doce").collect();
        let close = line_labels::curved_len(&advances("Rio Doce"), 0.0) - ends("Rio Doce");
        assert_eq!(doce.len(), 3);
        let (wide, narrow): (Vec<&PlacedLabel>, Vec<&PlacedLabel>) = doce.into_iter().partition(|l| span(l) > 2.0 * close);
        assert_eq!(wide.len(), 1);
        let mid = view.width as f32 / 2.0;
        assert!((wide[0].x - mid).abs() < 1.0, "spread at the middle: {}", wide[0].x);
        assert!(narrow.iter().all(|l| (span(l) - close).abs() < 1.0 && (l.x - mid).abs() > 390.0));
        // At 0.6 the name's line is too short for two spread names: it keeps its repeats,
        // close-set as without `fit`.
        m.layer_mut(id).unwrap().labels.default.stretch = None;
        let r = render(&mut m, &view).unwrap();
        let fitted: Vec<&PlacedLabel> = r.labels.iter().filter(|l| l.text == name).collect();
        let full = line_labels::curved_len(&advances(name), 0.0) - ends(name);
        assert!(fitted.len() > 1 && fitted.iter().all(|l| (span(l) - full).abs() < 1.0), "{} labels", fitted.len());
        m.layer_mut(id).unwrap().labels.default.fit = rustgis_map::symbology::LabelFit::Off;
        let r = render(&mut m, &view).unwrap();
        assert_eq!(r.labels.iter().filter(|l| l.text == name).count(), fitted.len());
        // Not fitted, with a `stretch` (#2262): a name covers that share of its line, its spacing
        // held at 50 points; with a repeat (300 points), that share of the room between its repeats.
        let l = m.layer_mut(id).unwrap();
        (l.labels.default.repeat, l.labels.default.stretch) = (None, Some(0.7));
        let r = render(&mut m, &view).unwrap();
        let covered = |l: &PlacedLabel| span(l) + ends(&l.text);
        let stretched = r.labels.iter().find(|l| l.text == name).expect("placed");
        assert!((covered(stretched) / room - 0.7).abs() < 0.05, "{} of {room}", covered(stretched));
        let doce = r.labels.iter().find(|l| l.text == "Rio Doce").expect("placed");
        assert!((covered(doce) - line_labels::curved_len(&advances("Rio Doce"), 50.0 * 1.33)).abs() < 1.0, "{}", covered(doce));
        m.layer_mut(id).unwrap().labels.default.repeat = Some(300.0);
        let r = render(&mut m, &view).unwrap();
        let doce: Vec<&PlacedLabel> = r.labels.iter().filter(|l| l.text == "Rio Doce").collect();
        assert!(doce.len() > 1 && doce.iter().all(|l| (covered(l) / (300.0 * 1.33) - 0.7).abs() < 0.05), "{doce:?}");
    }

    /// `stretch` without `fit` (#2262) on bent lines: a repeat that can follow its arm is
    /// stretched though the middle one, on the corner, can't; a name too long when stretched to
    /// follow its line goes at its own spacing.
    #[test]
    fn a_stretched_name_falls_back_to_its_own_spacing_place_by_place() {
        let face = text::Face { bold: false, italic: false, serif: false, family: None };
        let advances = |t: &str| t.graphemes(true).map(|c| text::measure_in(c, 12.0, face)).collect::<Vec<f32>>();
        // From the first character's start to the last one's end, along a straight arm.
        let covered = |l: &PlacedLabel| {
            let (a, b) = (l.glyphs.first().unwrap(), l.glyphs.last().unwrap());
            let ends = advances(&l.text).first().unwrap() / 2.0 + advances(&l.text).last().unwrap() / 2.0;
            (b.dx - a.dx).hypot(b.dy - a.dy) + ends
        };
        let deg = |points: f64| points / (111_320.0 / 1500.0);
        let line = |pts: &[(f64, f64)]| Geometry::Line(vec![pts.iter().map(|(x, y)| Coord::new(deg(*x), deg(*y))).collect()]);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        // Two arms 600 points long at a right angle, the middle on the corner; and a line whose
        // middle is 300 points short of its corner.
        let mut ids = Vec::new();
        for (name, pts) in [
            ("Rio Doce", vec![(-600.0, 0.0), (0.0, 0.0), (0.0, 600.0)]),
            ("Rio Torto", vec![(20.0, -100.0), (920.0, -100.0), (920.0, -400.0)]),
        ] {
            let mut d = Dataset::new(name, GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
            d.push(Some(line(&pts)), vec![Value::Text(name.into())]);
            let id = m.add_dataset(d);
            let l = m.layer_mut(id).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.size = 12.0;
            l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
            ids.push(id);
        }
        let l = m.layer_mut(ids[0]).unwrap();
        (l.labels.default.repeat, l.labels.default.stretch) = (Some(250.0), Some(0.7));
        m.layer_mut(ids[1]).unwrap().labels.default.stretch = Some(1.0);
        let camera = Camera { center: lonlat_to_merc(Coord::new(deg(160.0), deg(100.0))), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 2200.0, height: 1400.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        // The repeats 332.5 points either side of the corner, each over 70 % of that.
        let doce: Vec<&PlacedLabel> = r.labels.iter().filter(|l| l.text == "Rio Doce").collect();
        assert_eq!(doce.len(), 2, "{doce:?}");
        assert!(
            doce.iter().all(|l| (covered(l) / (250.0 * 1.33) - 0.7).abs() < 0.05),
            "{:?}",
            doce.iter().map(|l| covered(l)).collect::<Vec<_>>()
        );
        let torto = r.labels.iter().find(|l| l.text == "Rio Torto").expect("placed at its own spacing");
        assert!((covered(torto) - line_labels::curved_len(&advances("Rio Torto"), 0.0)).abs() < 1.0, "{}", covered(torto));
    }

    /// A stretched name (#2262) whose line's middle is taken by another label is still offered
    /// the places nearer the ends a close-set one reaches, and goes there at its own spacing, as
    /// the same name without `stretch` does.
    #[test]
    fn a_stretched_name_whose_middle_is_taken_goes_close_set_nearer_an_end() {
        let deg = |points: f64| points / (111_320.0 / 1500.0);
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(
            Some(Geometry::Line(vec![vec![Coord::new(deg(-600.0), 0.0), Coord::new(deg(600.0), 0.0)]])),
            vec![Value::Text("Rio Longo".into())],
        );
        let river = m.add_dataset(d);
        let l = m.layer_mut(river).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
        l.labels.default.other_positions = true;
        // A wide label on the line's middle, covering about 500 points of it.
        let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("MMMMMMMMMMMM".into())]);
        let town = m.add_dataset(d);
        let l = m.layer_mut(town).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 36.0;
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 1600.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let blocker = r.labels.iter().find(|l| l.text.starts_with('M')).expect("the town's label placed");
        let plain = r.labels.iter().find(|l| l.text == "Rio Longo").unwrap_or_else(|| {
            panic!("placed away from the middle without stretch: {:?}", r.labels.iter().map(|l| (&l.text, l.x, l.y)).collect::<Vec<_>>())
        });
        assert!((plain.x - blocker.x).abs() > 150.0, "{} {}", plain.x, blocker.x);
        m.layer_mut(river).unwrap().labels.default.stretch = Some(0.7);
        let r = render(&mut m, &view).unwrap();
        let stretched = r.labels.iter().find(|l| l.text == "Rio Longo").expect("placed with stretch too");
        assert!((stretched.x - blocker.x).abs() > 150.0, "{} {}", stretched.x, blocker.x);
    }

    #[test]
    fn a_line_mostly_off_screen_is_labelled_along_its_stretch_in_view() {
        // A river reaching far off to the east, its middle well out of view, and a road whose
        // longer part is out of view too: both labelled on what is on the screen, and the
        // river's accent (a combining one) kept on its letter.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.5, 0.5), Coord::new(30.0, 0.5)]])), vec![Value::Text("Rho\u{302}ne".into())]);
        d.push(
            Some(Geometry::Line(vec![
                vec![Coord::new(-1.5, -1.0), Coord::new(1.5, -1.0)],
                vec![Coord::new(10.0, -1.0), Coord::new(20.0, -1.0)],
            ])),
            vec![Value::Text("Seestrasse".into())],
        );
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, -0.3)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.size = 12.0;
        l.labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let r = render(&mut m, &view).unwrap();
        for name in ["Rho\u{302}ne", "Seestrasse"] {
            let l = r.labels.iter().find(|l| l.text == name).unwrap_or_else(|| panic!("{name} placed"));
            assert!((0.0..400.0).contains(&l.x) && (0.0..400.0).contains(&l.y), "{name} in view: {} {}", l.x, l.y);
        }
        let river = r.labels.iter().find(|l| l.text.starts_with("Rho")).unwrap();
        let glyphs: Vec<&str> = river.glyphs.iter().map(|g| g.text.as_str()).collect();
        assert_eq!(glyphs, ["R", "h", "o\u{302}", "n", "e"]);
    }

    #[test]
    fn a_curved_label_turned_upside_down_reads_from_its_other_end() {
        // "AB" along a level line, then the map turned half round: the characters swap ends and
        // stay upright.
        let glyph = |text: &str, dx: f32| LabelGlyph { text: text.into(), dx, dy: 0.0, angle: 0.0 };
        let mut l = PlacedLabel {
            text: "AB".into(),
            x: 100.0,
            y: 100.0,
            size: 10.0,
            color: Rgba::rgb(0, 0, 0),
            halo: None,
            halo_width: None,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: vec![glyph("A", -5.0), glyph("B", 5.0)],
            background: None,
        };
        turn_with(&mut l, &|x, y| Some((200.0 - x, 200.0 - y)));
        let order: Vec<(&str, f32)> = l.glyphs.iter().map(|g| (g.text.as_str(), g.dx)).collect();
        assert_eq!(order.iter().map(|g| g.0).collect::<Vec<_>>(), ["A", "B"]);
        assert!(order[0].1 < order[1].1, "A on the left, read first: {order:?}");
        assert!(l.glyphs.iter().all(|g| g.angle.cos() > 0.99), "upright");
        // Each placed by its own width: "Wi" turned round keeps "i" beside "W", not a "W" apart.
        let (w, i) = (text::measure("W", 10.0, false), text::measure("i", 10.0, false));
        l.glyphs = vec![glyph("W", -i / 2.0), glyph("i", w / 2.0)];
        turn_with(&mut l, &|x, y| Some((200.0 - x, 200.0 - y)));
        let (gw, gi) = (&l.glyphs[0], &l.glyphs[1]);
        assert_eq!((gw.text.as_str(), gi.text.as_str()), ("W", "i"));
        assert!(((gi.dx - gw.dx) - (w + i) / 2.0).abs() < 1e-3, "{gw:?} {gi:?}");
        assert!((gw.dx + i / 2.0).abs() < 1e-3, "W first, at the left end: {gw:?}");
    }

    #[test]
    fn a_curved_labels_halos_go_under_all_its_letters() {
        // Two letters close together along a line, with a halo: the second one's halo does not
        // cover the first one's strokes, so the letters are as dark as drawn without halos. Large
        // enough that even a thin system font's strokes (Segoe UI, SF) have solid middles.
        let glyph = |dx: f32| LabelGlyph { text: "l".into(), dx, dy: 0.0, angle: 0.0 };
        let label = |halo: Option<Rgba>, glyphs: Vec<LabelGlyph>| PlacedLabel {
            text: "ll".into(),
            x: 30.0,
            y: 40.0,
            size: 30.0,
            color: Rgba::rgb(0, 0, 0),
            halo,
            halo_width: None,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs,
            background: None,
        };
        let drawn = |halo, glyphs| {
            let mut pm = Pixmap::new(60, 80).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(128, 128, 128, 255));
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, &label(halo, glyphs), 1.0));
            pm
        };
        let pair = || vec![glyph(-1.0), glyph(1.0)];
        let (plain, haloed) = (drawn(None, pair()), drawn(Some(Rgba::rgb(255, 255, 255)), pair()));
        // Both letters are drawn: the pair's ink is wider than one letter's.
        let inked = |pm: &Pixmap| (0..60).filter(|&x| (0..80).any(|y| pm.pixel(x, y).is_some_and(|p| p.red() < 40))).count();
        let one = drawn(None, vec![glyph(-1.0)]);
        assert!(inked(&plain) > inked(&one), "two letters, not one: {} vs {}", inked(&plain), inked(&one));
        let mut letters = 0;
        for (a, b) in plain.pixels().iter().zip(haloed.pixels()) {
            if a.red() < 40 {
                letters += 1;
                assert!(b.red() < 80, "a letter's pixel covered by a halo: {} → {}", a.red(), b.red());
            }
        }
        assert!(letters > 5, "the letters are drawn: {letters}");
    }

    #[test]
    fn a_reference_scale_scales_labels_and_their_gap() {
        // A point labelled to its right: at twice the size, the label is twice as large and twice
        // as far from the point, the gap between them included.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("Winterthur".into())]);
        let id = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(id).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.placement = rustgis_map::LabelPlacement::Right;
        let label = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            let l = r.labels.first().expect("placed");
            (l.x - 200.0, l.size)
        };
        let (dx, size) = label(&mut m);
        assert!(dx > 0.0, "{dx}");
        let scale = m.scale();
        m.layer_mut(id).unwrap().reference_scale = Some(scale * 2.0);
        let (dx2, size2) = label(&mut m);
        assert!((size2 - size * 2.0).abs() < 1e-3 && (dx2 - dx * 2.0).abs() < 0.5, "{dx} {size} → {dx2} {size2}");
        // A halo's own colour and width, and the letter spacing, grow with the label too.
        let c = &mut m.layer_mut(id).unwrap().labels.default;
        (c.halo_color, c.halo_width, c.spacing) = (Some(Rgba::rgb(255, 0, 0)), Some(1.5), 1.0);
        let r = render(&mut m, &view).unwrap();
        let l = r.labels.first().expect("placed");
        assert_eq!((l.halo, l.halo_width, l.spacing), (Some(Rgba::rgb(255, 0, 0)), Some(3.0), 2.0));
        // Without them, as every label was drawn before: the automatic colour, thin, unspaced.
        let c = &mut m.layer_mut(id).unwrap().labels.default;
        (c.halo_color, c.halo_width, c.spacing) = (None, None, 0.0);
        let r = render(&mut m, &view).unwrap();
        let l = r.labels.first().expect("placed");
        assert_eq!((l.halo, l.halo_width, l.spacing), (Some(halo_for(c_color(&m, id))), None, 0.0));
    }

    fn c_color(m: &Map, id: u32) -> Rgba {
        m.layer(id).unwrap().labels.default.color
    }

    #[test]
    fn a_halo_of_its_own_width_spreads_round_the_letters_in_one_coat() {
        let label = |halo: Rgba, halo_width: Option<f32>| PlacedLabel {
            text: "H".into(),
            x: 50.0,
            y: 50.0,
            size: 20.0,
            color: Rgba::rgb(0, 0, 0),
            halo: Some(halo),
            halo_width,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: Vec::new(),
            background: None,
        };
        let drawn = |l: &PlacedLabel| {
            let mut pm = Pixmap::new(100, 100).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(128, 128, 128, 255));
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, l, 1.0));
            pm
        };
        // The leftmost column with a pixel matching `f`.
        let left = |pm: &Pixmap, f: &dyn Fn(tiny_skia::PremultipliedColorU8) -> bool| {
            (0..100).find(|&x| (0..100).any(|y| pm.pixel(x, y).is_some_and(f))).unwrap() as i32
        };
        let red = Rgba::new(255, 0, 0, 128);
        let thin = drawn(&label(red, None));
        let wide = drawn(&label(red, Some(3.0)));
        let ink = left(&wide, &|p| p.red() < 40 && p.green() < 40);
        let reach = ink - left(&wide, &|p| p.red() > 160 && p.green() < 100);
        // 3 pt beyond the letters: 4 pixels, as a 20 pt text is 26.6 pixels tall.
        assert!((3..=5).contains(&reach), "{reach}");
        assert!(ink - left(&thin, &|p| p.red() > 160 && p.green() < 100) <= 2, "the thin halo as before");
        // One coat of the see-through red over the grey: nowhere redder than one coat makes.
        let one_coat = (255.0 * 0.5 + 128.0 * 0.5_f32).round() as u8 + 2;
        assert!(wide.pixels().iter().all(|p| p.red() <= one_coat), "a pixel coated twice");
        // A width grown with its label at a reference scale isn't cut back, whatever the text's
        // size (a 10 pt halo on 9 pt text at twice the size: 20 pt); past the most a reference
        // scale grows a 10 pt width, and for no number, it is held.
        assert_eq!(
            (text::halo_reach(20.0), text::halo_reach(1e9), text::halo_reach(f32::NAN), text::halo_reach(-3.0)),
            (20.0, 320.0, 0.0, 0.0)
        );
        // No width, no halo: not even round the letters' edges.
        assert_eq!(drawn(&label(red, Some(0.0))).data(), drawn(&PlacedLabel { halo: None, ..label(red, None) }).data());
        // A spaced label is drawn with its letters farther apart.
        let two = |spacing: f32| drawn(&PlacedLabel { text: "II".into(), spacing, halo: None, ..label(red, None) });
        let span = |pm: &Pixmap| {
            let cols: Vec<u32> = (0..100).filter(|&x| (0..100).any(|y| pm.pixel(x, y).is_some_and(|p| p.red() < 40))).collect();
            cols.last().unwrap() - cols.first().unwrap()
        };
        let (tight, spaced) = (span(&two(0.0)), span(&two(4.0)));
        assert!(spaced >= tight + 4, "{tight} → {spaced}");
    }

    #[test]
    fn a_background_fills_behind_the_text_and_keeps_other_labels_off() {
        let bg = rustgis_map::LabelBackground {
            fill: Some(Rgba::rgb(255, 255, 0)),
            stroke: Some(Rgba::rgb(0, 0, 255)),
            stroke_width: 1.5,
            padding: [6.0, 3.0],
            radius: 0.0,
        };
        let label = |background: Option<rustgis_map::LabelBackground>| PlacedLabel {
            text: "HH".into(),
            x: 60.0,
            y: 50.0,
            size: 12.0,
            color: Rgba::rgb(0, 0, 0),
            halo: None,
            halo_width: None,
            bold: false,
            icon: None,
            align: 0.0,
            framed: false,
            italic: false,
            spacing: 0.0,
            font: None,
            line_align: TextAlign::Left,
            angle: None,
            collide: Default::default(),
            glyphs: Vec::new(),
            background,
        };
        let drawn = |l: &PlacedLabel| {
            let mut pm = Pixmap::new(120, 100).unwrap();
            pm.fill(tiny_skia::Color::from_rgba8(128, 128, 128, 255));
            crate::canvas::with_canvas(&mut pm, |c| text::draw(c, l, 1.0));
            pm
        };
        let yellow = |p: tiny_skia::PremultipliedColorU8| p.red() > 230 && p.green() > 230 && p.blue() < 40;
        let blue = |p: tiny_skia::PremultipliedColorU8| p.blue() > 200 && p.red() < 60;
        let l = label(Some(bg.clone()));
        let [x0, y0, x1, y1] = text::background_box(&l).unwrap();
        // The text's block grown by the padding (points × 1.33, as the text's size).
        let w = text::label_width(&l);
        assert!((x1 - x0 - (w + 2.0 * 6.0 * 1.33)).abs() < 0.01, "{x0} {x1} {w}");
        assert!(y1 - y0 > 12.0 * 1.33 + 2.0 * 3.0 * 1.33);
        let pm = drawn(&l);
        // Filled between the text's end and its edge, outlined at the edge, the text over it.
        let inside = pm.pixel((x1 - 4.0) as u32, 50).unwrap();
        assert!(yellow(inside), "{inside:?}");
        assert!(blue(pm.pixel(x1.round() as u32, 50).unwrap()), "{:?}", pm.pixel(x1.round() as u32, 50));
        assert!(pm.pixels().iter().any(|p| p.red() < 100 && p.green() < 100 && p.blue() < 100), "the text over it");
        // None, and one that draws nothing: the text alone, as before.
        let plain = drawn(&label(None));
        assert!(!plain.pixels().iter().any(|p| yellow(*p)));
        let nothing = rustgis_map::LabelBackground { fill: None, stroke: None, ..bg.clone() };
        assert_eq!(drawn(&label(Some(nothing.clone()))).data(), plain.data());
        assert_eq!(text::background_reach(&label(Some(nothing))), [0.0; 2]);
        // Turned along a line, it turns with the text.
        let turned = drawn(&PlacedLabel { angle: Some(0.6), ..l.clone() });
        // Its middle is the background, the text or the text's edge blended over it (whose glyphs
        // fall there depends on the platform's font): never the grey map.
        assert!(turned.pixel(60, 50).is_some_and(|p| p.blue() < 40), "{:?}", turned.pixel(60, 50));
        assert!(turned.pixels().iter().filter(|p| yellow(**p)).count() > 100);
        // Curved character by character: none.
        let glyph = LabelGlyph { text: "H".into(), dx: 0.0, dy: 0.0, angle: 0.0 };
        let curved = PlacedLabel { glyphs: vec![glyph.clone(), LabelGlyph { dx: 10.0, ..glyph }], ..l.clone() };
        assert!(text::background_box(&curved).is_none());
        assert!(!drawn(&curved).pixels().iter().any(|p| yellow(*p)));
        // Its reach widens the box other labels keep off: a label just past the text but on the
        // background is placed beside the plain one, not beside the one with a background.
        let [reach, up_down] = text::background_reach(&l);
        assert!((reach - (6.0 * 1.33 + 0.75 * 1.33)).abs() < 0.01, "{reach}");
        let (plain_box, _) = label_boxes(&label(None));
        let (bg_box, _) = label_boxes(&l);
        assert!((plain_box[0][0] - bg_box[0][0] - reach).abs() < 0.01, "{plain_box:?} {bg_box:?}");
        // Up and down only as far as it reaches there: less padding than across, less kept off.
        assert!(up_down < reach && (plain_box[0][1] - bg_box[0][1] - up_down).abs() < 0.01, "{up_down} {plain_box:?} {bg_box:?}");
        let beside = |first: PlacedLabel| {
            // A point clear of the two labels' padding (2 points each), not on its edge, where
            // fonts' rounding decides.
            let next = PlacedLabel { x: first.x + w + 5.0, ..label(None) };
            place_labels(vec![(first, 2.0, (0, 0, 0, 0)), (next, 1.0, (0, 1, 0, 0))], Vec::new(), 400.0, 100.0, false).labels.len()
        };
        assert_eq!((beside(label(None)), beside(l.clone())), (2, 1));
    }

    /// A line's label repeated along it: the one at its middle and more either side, each its own
    /// label (in a tilted view too, and under a lock only those placed come back); wrapped text
    /// in lines lined up as its class says, but not curved character by character.
    #[test]
    fn labels_repeat_along_lines_and_wrap_into_lines() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-2.0, 0.0), Coord::new(2.0, 0.0)]])), vec![Value::Text("Töss".into())]);
        let line = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let l = m.layer_mut(line).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        l.labels.default.placement = rustgis_map::LabelPlacement::Parallel;
        let xs = |m: &mut Map, view: &View| {
            let mut xs: Vec<f32> = render(m, view).unwrap().labels.iter().filter(|l| l.text == "Töss").map(|l| l.x).collect();
            xs.sort_by(f32::total_cmp);
            xs
        };
        // Once, at the middle, as always.
        let once = xs(&mut m, &view);
        assert_eq!(once.len(), 1);
        assert!((once[0] - 200.0).abs() < 1.0, "{once:?}");
        // Every 60 points (80 logical): the middle one where it was, and more either side.
        m.layer_mut(line).unwrap().labels.default.repeat = Some(60.0);
        let many = xs(&mut m, &view);
        assert!(many.len() >= 3, "{many:?}");
        assert!(many.iter().any(|x| (x - 200.0).abs() < 1.0), "{many:?}");
        assert!(many.windows(2).all(|w| (w[1] - w[0] - 80.0).abs() < 1.0), "{many:?}");
        // In a tilted view each is a label of its own, not one collapsed with the others.
        let tilted = View { camera: Camera { pitch: 30.0, ..camera }, ..view };
        assert!(xs(&mut m, &tilted).len() >= 2, "{:?}", xs(&mut m, &tilted));
        // Locked with some placed: only those come back (each repeat has its own key).
        m.label_display.locked = true;
        let placed = xs(&mut m, &view);
        let keys = m.label_lock.clone().unwrap();
        assert_eq!(keys.len(), placed.len());
        assert!(keys.iter().map(|(k, _)| k.3).collect::<std::collections::HashSet<_>>().len() == keys.len(), "{keys:?}");
        m.label_lock = Some(keys.into_iter().filter(|(k, _)| k.3 == 0).collect());
        assert_eq!(xs(&mut m, &view).len(), 1, "the middle one only");
        m.label_display.locked = false;
        m.label_lock = None;
        // Wrapped at its spaces, centred; not curved character by character.
        m.layer_mut(line).unwrap().dataset.features = vec![rustgis_data::Feature {
            id: 0,
            geometry: Some(Geometry::Line(vec![vec![Coord::new(-2.0, 0.0), Coord::new(2.0, 0.0)]])),
            attrs: vec![Value::Text("Obere Töss".into())],
        }]
        .into();
        m.layer_mut(line).unwrap().touch_geometry();
        let c = &mut m.layer_mut(line).unwrap().labels.default;
        (c.repeat, c.wrap_char, c.line_align) = (None, Some(" ".into()), TextAlign::Center);
        let r = render(&mut m, &view).unwrap();
        let label = r.labels.iter().find(|l| l.text.contains("Töss")).unwrap();
        assert_eq!((label.text.as_str(), label.line_align), ("Obere\nTöss", TextAlign::Center));
        m.layer_mut(line).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let r = render(&mut m, &view).unwrap();
        assert!(r.labels.iter().any(|l| l.text == "Obere Töss" && !l.glyphs.is_empty()), "curved in one line");
    }

    /// A distance from the line sets a line's label above it or below it, to the text's nearest
    /// edge, straight or curved; 0 leaves it on the line and a point's label isn't moved (#1187).
    #[test]
    fn a_distance_sets_a_line_label_above_or_below_its_line() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, -0.5))), vec![Value::Text("Winterthur".into())]);
        let id = m.add_dataset(d);
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.5), Coord::new(1.0, 0.5)]])), vec![Value::Text("Töss".into())]);
        let line = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        for (layer, placement) in [(id, rustgis_map::LabelPlacement::Right), (line, rustgis_map::LabelPlacement::Parallel)] {
            let l = m.layer_mut(layer).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.placement = placement;
        }
        let at = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            let find = |t: &str| r.labels.iter().find(|l| l.text == t).map(|l| (l.x, l.y, l.size)).unwrap();
            (find("Winterthur"), find("Töss"))
        };
        let (town, on) = at(&mut m);
        for layer in [id, line] {
            m.layer_mut(layer).unwrap().labels.default.line_offset = 4.0;
        }
        let (town2, above) = at(&mut m);
        assert_eq!(town, town2, "a point's label isn't moved");
        // Points × 1.33, as the text's size, to the text's nearest edge: half its height more.
        let gap = 4.0 * 1.33 + text::block_height("Töss", on.2) / 2.0;
        assert!((above.0 - on.0).abs() < 0.01 && (on.1 - above.1 - gap).abs() < 0.01, "{on:?} → {above:?}");
        m.layer_mut(line).unwrap().labels.default.line_offset = -4.0;
        let (_, below) = at(&mut m);
        assert!((below.1 - on.1 - gap).abs() < 0.01, "{on:?} → {below:?}");
        m.layer_mut(line).unwrap().labels.default.line_offset = 0.0;
        assert_eq!(at(&mut m).1, on, "0 is on the line, as before");
        // Curved, its characters go with it.
        m.layer_mut(line).unwrap().labels.default.placement = rustgis_map::LabelPlacement::Curved;
        let curved = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            let l = r.labels.iter().find(|l| l.text == "Töss").unwrap();
            assert!(!l.glyphs.is_empty(), "curved");
            l.glyphs.iter().map(|g| l.y + g.dy).sum::<f32>() / l.glyphs.len() as f32
        };
        let on = curved(&mut m);
        m.layer_mut(line).unwrap().labels.default.line_offset = 4.0;
        assert!((on - curved(&mut m) - gap).abs() < 0.05, "above, curved");
    }

    #[test]
    fn an_offset_moves_a_point_label_but_not_one_along_a_line() {
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("Winterthur".into())]);
        let id = m.add_dataset(d);
        let mut d = Dataset::new("rivers", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Line(vec![vec![Coord::new(-1.0, 0.5), Coord::new(1.0, 0.5)]])), vec![Value::Text("Töss".into())]);
        let line = m.add_dataset(d);
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1500.0, bearing: 0.0, pitch: 0.0 };
        m.camera = camera;
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        for (layer, placement) in [(id, rustgis_map::LabelPlacement::Right), (line, rustgis_map::LabelPlacement::Parallel)] {
            let l = m.layer_mut(layer).unwrap();
            l.labels.enabled = true;
            l.labels.default.field = "name".into();
            l.labels.default.placement = placement;
        }
        let at = |m: &mut Map| {
            let r = render(m, &view).unwrap();
            let find = |t: &str| r.labels.iter().find(|l| l.text == t).map(|l| (l.x, l.y)).unwrap();
            (find("Winterthur"), find("Töss"))
        };
        let (town, river) = at(&mut m);
        for layer in [id, line] {
            m.layer_mut(layer).unwrap().labels.default.offset = [6.0, -3.0];
        }
        let (town2, river2) = at(&mut m);
        // Points × 1.33, as the text's size: right and up.
        assert!((town2.0 - town.0 - 6.0 * 1.33).abs() < 0.01 && (town2.1 - town.1 + 3.0 * 1.33).abs() < 0.01, "{town:?} → {town2:?}");
        assert_eq!(river, river2, "along a line, not moved");
        // A reference scale grows it with the label.
        let scale = m.scale();
        m.layer_mut(id).unwrap().reference_scale = Some(scale * 2.0);
        m.layer_mut(id).unwrap().labels.default.offset = [0.0; 2];
        let (big, _) = at(&mut m);
        m.layer_mut(id).unwrap().labels.default.offset = [6.0, -3.0];
        let (big2, _) = at(&mut m);
        assert!((big2.0 - big.0 - 2.0 * 6.0 * 1.33).abs() < 0.01, "{big:?} → {big2:?}");
        // A point 30 points left of the view (past the culling margin) is labelled when its offset
        // brings the label into it.
        let mut d = Dataset::new("edge", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        d.push(Some(Geometry::Point(Coord::new(-3.1, 0.0))), vec![Value::Text("Elgg".into())]);
        let edge = m.add_dataset(d);
        let l = m.layer_mut(edge).unwrap();
        l.labels.enabled = true;
        l.labels.default.field = "name".into();
        let shown = |m: &mut Map| render(m, &view).unwrap().labels.iter().find(|l| l.text == "Elgg").map(|l| l.x);
        assert_eq!(shown(&mut m), None);
        m.layer_mut(edge).unwrap().labels.default.offset = [100.0, 0.0];
        assert!(shown(&mut m).is_some_and(|x| x > 0.0 && x < 400.0), "{:?}", shown(&mut m));
    }

    #[test]
    fn features_under_a_pixel_still_show() {
        // A dense grid of tiny squares seen whole: each is splatted rather than filled as a path,
        // and the area still comes out the colour of their outlines.
        let mut m = Map::new("Map");
        m.basemap = rustgis_map::Basemap::Blank;
        let mut d = Dataset::new("cells", GeometryType::Polygon, vec![]);
        for i in 0..100 {
            for j in 0..100 {
                let (x, y) = (i as f64 * 0.01, j as f64 * 0.01);
                let ring = vec![
                    Coord::new(x, y),
                    Coord::new(x + 0.005, y),
                    Coord::new(x + 0.005, y + 0.005),
                    Coord::new(x, y + 0.005),
                    Coord::new(x, y),
                ];
                d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
            }
        }
        let id = m.add_dataset(d);
        let sym = m.layer(id).map(|l| l.symbol(0)).unwrap();
        let camera = Camera { center: lonlat_to_merc(Coord::new(0.5, 0.5)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let r = render(&mut m, &view).unwrap();
        let px = |x: u32, y: u32| r.pixmap.pixel(x, y).unwrap();
        let (centre, corner) = (px(100, 100), px(2, 2));
        assert_ne!((centre.red(), centre.green(), centre.blue()), (corner.red(), corner.green(), corner.blue()));
        // Towards the outline's colour (darker than the blank basemap).
        let lum = |p: tiny_skia::PremultipliedColorU8| p.red() as u32 + p.green() as u32 + p.blue() as u32;
        assert!(lum(centre) < lum(corner), "{centre:?} vs {corner:?} ({sym:?})");
    }

    /// The globe and the tilted view on another body: no atmosphere glows past the limb, and the
    /// tilted sky is the black of space (#223).
    #[test]
    fn other_bodies_have_no_atmosphere() {
        let glow_at = |body: &str| {
            let mut m = Map::new("Map");
            m.body = body.into();
            m.graticule = false;
            m.projection = rustgis_map::Projection::Globe;
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 60_000.0, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: true };
            let g = Globe::new(&camera, 400.0, 400.0);
            let (cx, cy) = g.center();
            let pm = render(&mut m, &view).unwrap().pixmap;
            let p = pm.pixel((cx + g.disc_radius() * 1.03) as u32, cy as u32).unwrap();
            (p.red(), p.green(), p.blue())
        };
        let space = globe_space(true);
        assert_ne!(glow_at("earth"), (space.r(), space.g(), space.b()));
        assert_eq!(glow_at("moon"), (space.r(), space.g(), space.b()));
        let mut m = Map::new("Map");
        m.body = "mars".into();
        assert_eq!(tilt_sky(&m), (space, space));
    }
}

#[cfg(test)]
mod stream_tests;

#[cfg(test)]
mod budget_tests;

#[cfg(test)]
mod offset_normal_tests {
    use super::offset_polyline;

    /// Reusing a normal must preserve the previous algorithm's exact output, including signed zero.
    #[test]
    fn reused_normals_match_reference_bits() {
        let mut cases = vec![
            vec![],
            vec![(1.0, 2.0)],
            vec![(0.0, 0.0), (0.0, 0.0)],
            vec![(-0.0, 0.0), (10.0, -0.0)],
            vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 0.0)],
            vec![(0.0, 0.0), (0.0, 0.0), (0.00001, 0.0), (3.0, 4.0)],
            vec![(0.0, 0.0), (0.001, 0.0), (0.00101, 0.0), (3.0, 4.0)],
            vec![(0.0, 0.0), (10.0, 0.0), (0.01, 0.01), (-5.0, 8.0)],
            vec![(f32::NAN, 0.0), (0.0, 0.0), (3.0, 4.0), (f32::INFINITY, 0.0)],
            vec![(40_500_000.0, 3_500_000.0), (40_500_020.0, 3_500_040.0)],
            vec![(-f32::MAX, 0.0), (f32::MAX, 1.0), (0.0, -f32::MAX)],
        ];
        for variant in 0..32 {
            let path: Vec<_> = (0..80)
                .map(|i| {
                    let x = (i as f32 * 0.37 + variant as f32).sin() * 100.0;
                    let y = (i as f32 * 0.13 - variant as f32).cos() * 100.0;
                    (x, y)
                })
                .collect();
            cases.push(path.iter().rev().copied().collect());
            cases.push(path);
        }
        for (case, points) in cases.iter().enumerate() {
            for d in [-12.0, -0.0, 0.0, 0.25, 9.0] {
                let bits = |p: Vec<(f32, f32)>| p.into_iter().map(|(x, y)| (x.to_bits(), y.to_bits())).collect::<Vec<_>>();
                assert_eq!(bits(offset_polyline(points, d)), bits(reference_offset_polyline(points, d)), "case={case} offset={d}");
            }
        }
        println!("normal cases: {} paths x 5 offsets", cases.len());
    }

    /// Frozen pre-optimization oracle; keep independent of the optimized implementation.
    fn reference_offset_polyline(pts: &[(f32, f32)], d: f32) -> Vec<(f32, f32)> {
        let mut p: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        for &q in pts.iter().filter(|q| q.0.is_finite() && q.1.is_finite()) {
            if p.last().is_none_or(|l: &(f32, f32)| (l.0 - q.0).hypot(l.1 - q.1) > 1e-3) {
                p.push(q);
            }
        }
        // The unit normal to the right of a → b.
        let normal = |a: (f32, f32), b: (f32, f32)| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = dx.hypot(dy);
            (-dy / l, dx / l)
        };
        let mut out = Vec::with_capacity(p.len() + 4);
        let (Some(&[a, b]), Some(&[y, z])) = (p.first_chunk::<2>(), p.last_chunk::<2>()) else { return out };
        let n = normal(a, b);
        out.push((a.0 + n.0 * d, a.1 + n.1 * d));
        for w in p.windows(3) {
            let [a, v, b] = [w.first(), w.get(1), w.get(2)].map(|x| x.copied().unwrap_or_default());
            let (na, nb) = (normal(a, v), normal(v, b));
            let (sx, sy) = (na.0 + nb.0, na.1 + nb.1);
            let s2 = sx * sx + sy * sy;
            if s2 >= 0.25 {
                // The mitre: along the bisector, 2d / |na + nb|² times na + nb.
                let k = 2.0 * d / s2;
                out.push((v.0 + sx * k, v.1 + sy * k));
            } else {
                out.push((v.0 + na.0 * d, v.1 + na.1 * d));
                out.push((v.0 + nb.0 * d, v.1 + nb.1 * d));
            }
        }
        let n = normal(y, z);
        out.push((z.0 + n.0 * d, z.1 + n.1 * d));
        out
    }
}

#[cfg(test)]
mod lod_tests;

#[cfg(test)]
mod line_positions_tests;

#[cfg(test)]
mod polygon_labels_tests;

#[cfg(test)]
mod obstacle_labels_tests;
