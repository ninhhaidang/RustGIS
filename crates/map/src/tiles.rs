//! Web tile layers: basemaps and overlays drawn from tile services, under the map's own layers.
//!
//! A map keeps a stack of them ([`crate::Map::tiles`], index 0 on top) over its built-in basemap.
//! Three kinds of service are read: XYZ/TMS raster tiles (PNG, JPEG or WebP, and WMS through a
//! `{bbox-epsg-3857}` template), Mapbox Vector Tiles drawn with a built-in style, and MapLibre
//! style documents (vector and raster sources together). The tiles themselves are fetched and
//! drawn by `rustgis-tiles` and the renderer; this is only what the project saves.

use serde::{Deserialize, Serialize};

/// The most tile layers a map holds.
pub const MAX_TILE_LAYERS: usize = 32;

/// What a tile layer's address points at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TileKind {
    /// Raster tiles from a URL template (`{z}/{x}/{y}`, `{-y}`, `{s}`, `{q}`, `{bbox-epsg-3857}`).
    #[default]
    Raster,
    /// Mapbox Vector Tiles from a URL template, or a TileJSON document, in a built-in style.
    Vector,
    /// A MapLibre style document (`style.json`).
    Style,
    /// A PMTiles archive of raster or vector tiles: a web address (read by byte ranges) or, on the
    /// desktop, a file.
    #[serde(rename = "pmtiles")]
    PmTiles,
    /// An MBTiles archive of raster or vector tiles: a file on the desktop, or `upload:<name>`
    /// for one added to the web app (kept in memory, not in the project).
    #[serde(rename = "mbtiles")]
    MbTiles,
    /// A cloud-optimised GeoTIFF by its web address: drawn from the overview and tiles the view
    /// needs, read by byte range.
    #[serde(rename = "cog")]
    Cog,
}

impl TileKind {
    pub const ALL: [TileKind; 6] =
        [TileKind::Raster, TileKind::Vector, TileKind::Style, TileKind::PmTiles, TileKind::MbTiles, TileKind::Cog];
    pub fn code(self) -> &'static str {
        match self {
            TileKind::Raster => "raster",
            TileKind::Vector => "vector",
            TileKind::Style => "style",
            TileKind::PmTiles => "pmtiles",
            TileKind::MbTiles => "mbtiles",
            TileKind::Cog => "cog",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TileKind::Raster => "Raster tiles (XYZ)",
            TileKind::Vector => "Vector tiles (MVT)",
            TileKind::Style => "Map style (JSON)",
            TileKind::PmTiles => "PMTiles archive",
            TileKind::MbTiles => "MBTiles archive",
            TileKind::Cog => "Cloud-optimised GeoTIFF",
        }
    }
    pub fn from_code(s: &str) -> Option<TileKind> {
        let s = s.trim();
        match s.to_ascii_lowercase().as_str() {
            "raster" | "xyz" | "tms" | "wms" => Some(TileKind::Raster),
            "vector" | "mvt" | "pbf" => Some(TileKind::Vector),
            "style" | "maplibre" | "mapbox" => Some(TileKind::Style),
            "pmtiles" => Some(TileKind::PmTiles),
            "mbtiles" => Some(TileKind::MbTiles),
            "cog" | "geotiff" => Some(TileKind::Cog),
            _ => None,
        }
    }
    /// The kind an address most likely is, from how it looks.
    pub fn guess(url: &str) -> TileKind {
        let url = rustgis_data::login_address::inner(url);
        // A file's name is the whole path: `#` and `?` are characters of it, not a fragment or query.
        if is_local_style(url) && style_file_path(url).is_ok_and(|p| p.to_ascii_lowercase().ends_with(".json")) {
            return TileKind::Style;
        }
        let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
        if path.ends_with(".pmtiles") {
            TileKind::PmTiles
        } else if path.ends_with(".mbtiles") {
            TileKind::MbTiles
        } else if path.ends_with(".pbf") || path.ends_with(".mvt") || path.contains("/{z}/{x}/{y}.vector") {
            TileKind::Vector
        } else if path.ends_with("style.json") || (path.contains("/styles/") && !path.contains("{z}")) {
            TileKind::Style
        } else {
            TileKind::Raster
        }
    }
}

/// What an Earth Engine layer shows (#5550), as `ee.add` takes it: a tile layer's, whose map Earth
/// Engine keeps for a few hours, so that it can be made again (`ee.renew`), and where the cells of
/// a raster read from a box came from. Never the sign-in. Read from a project as it is: `ee.renew`
/// checks it as `ee.add` does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarthEngineSource {
    /// A stored image's asset ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// In its place, the expression graph of a computed image, as JSON text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bands: Vec<String>,
    /// The values drawn from the palette's first colour (or black) to its last (or full colour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette: Vec<String>,
    /// The box a raster was read from (west, south, east, north, in degrees) and its cells' size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_size: Option<f64>,
}

/// A tile layer.
// (`remote = "Self"` makes the derived reader and writer plain functions: the `Deserialize` below
// wraps the one to count the settings that didn't read.)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", remote = "Self")]
pub struct TileLayer {
    pub name: String,
    pub kind: TileKind,
    /// The URL template, TileJSON or style address.
    pub url: String,
    /// Advertised longitude/latitude coverage (west, south, east, north), kept from service
    /// capabilities so Zoom To Layer works without fetching the service again.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_bounds")]
    pub bounds: Option<[f64; 4]>,
    /// Subdomains that `{s}` takes in turn (`a`, `b`, `c` when empty and the URL has `{s}`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subdomains: Vec<String>,
    #[serde(default)]
    pub min_zoom: u8,
    #[serde(default = "max_zoom")]
    pub max_zoom: u8,
    /// Pixels per tile side (256, or 512 for most vector and high-density raster tiles).
    #[serde(default = "tile_size")]
    pub tile_size: u32,
    /// `y` counts from the south (TMS).
    #[serde(default, skip_serializing_if = "is_false")]
    pub tms: bool,
    /// The credit the provider asks for, shown in the corner of the map.
    #[serde(default)]
    pub attribution: String,
    /// The open guard of the run that added it, which its archive's later reads (its tiles and
    /// metadata, as the map is drawn) run under: an agent's admitted run's, none for the user's
    /// own (#4005). Never saved: a project opened is the user's. Compared as the same run's
    /// ([`Kept`](rustgis_data::open_guard::Kept)): a copy of the layer is equal, one another run
    /// put in its place isn't, so the map drawn for the one isn't kept for the other.
    #[serde(skip)]
    pub open_guard: rustgis_data::open_guard::Kept,
    #[serde(default = "yes")]
    pub visible: bool,
    /// 0 = invisible, 1 = opaque.
    #[serde(default = "one")]
    pub opacity: f32,
    /// A transparent layer meant to sit over a basemap (labels, roads, traffic).
    #[serde(default, skip_serializing_if = "is_false")]
    pub overlay: bool,
    /// The map layer it's drawn just over, under the next one up (#808): new overlays go on top
    /// of the map's layers, as every new layer does. None: under all the map layers, where
    /// basemaps sit, as every tile layer did before (and does in a project saved then).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<u32>,
    /// How it blends with the tile layers and basemap beneath (Multiply drapes imagery over a
    /// hillshade).
    #[serde(default, skip_serializing_if = "is_normal")]
    pub blend: crate::effects::Blend,
    /// How its pictures are drawn at a size other than their own: smooth (bilinear), as every
    /// tile layer was before, or crisp, each of the picture's pixels a block (#2804).
    #[serde(default = "smooth", skip_serializing_if = "is_smooth")]
    pub resampling: crate::raster::Resampling,
    /// A polygon layer (by name) outside whose shapes this layer is hidden (#2530), as a feature
    /// or raster layer's `mask` hides it; no polygon layer of that name, and it draws whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mask: Option<String>,
    /// What it shows of Earth Engine (#5550), shared by the copies Undo keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earth_engine: Option<std::sync::Arc<EarthEngineSource>>,
    /// Its colours greyed, lightened or changed in contrast (#5200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<crate::effects::Tone>,
    /// The catalog entry it came from (`osm`, `esri-imagery`), when it came from one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Vector tiles' layer names, when the service gave them (each drawn in a colour of its own).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
    /// MapLibre style layers (a JSON array) that draw vector tiles instead of their own colours,
    /// as a dataset's own look (Fields of the World's fields by score); each layer's `source` is
    /// the tiles' own. Empty for the default look.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub style_layers: String,
    /// Vector tiles' source layers switched off in the Layers pane (`roads`, `pois`): the style
    /// layers drawing them are left out, so they neither draw nor answer identify.
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "lenient_source_layers")]
    pub hidden_layers: Vec<String>,
    /// A URL with date placeholders (`{date:YYYY-MM-DD}`), filled from the time slider into
    /// `url` at each step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_url: Option<String>,
    /// The date `url` was last filled with.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub time_at: f64,
    /// A file per date, as a STAC data cube's tile lists them (opengeos/RustGIS#559): (date,
    /// address), in order. The time slider shows the last date in its window; `url` is it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_urls: Vec<(f64, String)>,
    /// The dates of `time_urls`, in order, whose files are public (a STAC item's `s3://` assets,
    /// #5922): read anonymously, whatever login the other dates' take. Kept in one form by
    /// [`TileLayer::settle_public_dates`], and empty when the whole layer is `anonymous`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_public: Vec<f64>,
    /// No date of `time_urls` falls in the slider's window: the layer draws nothing for now.
    #[serde(skip)]
    pub time_hidden: bool,
    /// Why the archive can't be read (a moved file, or a relative path with no project folder): it draws nothing.
    #[serde(skip)]
    pub error: Option<String>,
    /// A WMS layer's GetFeatureInfo request, from the service's capabilities: what identify asks
    /// it. Kept for the session only (a project's layer reads the capabilities again); the type
    /// can be saved, should projects keep it.
    #[serde(skip)]
    pub feature_info: Option<rustgis_data::ogc::FeatureInfo>,
    /// `feature_info` was learned from a document read from the internet: the request it makes is
    /// asked only there, whatever the addresses' records say later. For the session only, as it is.
    #[serde(skip)]
    pub feature_info_public: bool,
    /// Its legend pictures (a WMS or WMTS layer's, from its service's default style, or given to
    /// `map.addTiles`): the Layers pane shows the one for the map's scale under it, as ArcGIS
    /// Pro's Contents pane does. Web addresses only, at most [`MAX_LEGENDS`](rustgis_data::ogc::MAX_LEGENDS).
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "lenient_legends")]
    pub legends: Vec<rustgis_data::ogc::Legend>,
    /// Expanded in the Layers pane, its legend and source layers showing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub expanded: bool,
    /// The saved connection it was added from (its id, in the app's preferences), so a project
    /// reopened later logs in with that connection's login and never needs a token in its
    /// address. Empty for a layer that came from no connection. Never a secret.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub connection: String,
    /// Added by an anonymous plugin command: none of its addresses may acquire a saved
    /// web-service login, including after saving and reopening the project.
    #[serde(default, skip_serializing_if = "is_false")]
    pub anonymous: bool,
    /// Picked in the Layers pane (`map.selectTiles`), for the session only: it holds while no
    /// map layer is active (the engine's `Session::selected_tile`).
    #[serde(skip)]
    pub selected: bool,
    /// How many of its settings didn't read, until [`TileLayer::repair_counted`] counts them; 0 for
    /// a layer not read from a file.
    #[serde(skip)]
    pub unread: u32,
    /// A layer drawn on request ([`TileLayer::on_request`]: a WMS, a map service's export) asked
    /// for one picture of the view instead of tiles (#1162), so its symbols and labels aren't cut
    /// at tile edges. Where that can't be (the globe, a tilted map, a projection its service
    /// doesn't offer) it is drawn in tiles. Off in a project saved before: tiles, as then.
    #[serde(default, skip_serializing_if = "is_false")]
    pub single_image: bool,
    /// A cloud-optimised GeoTIFF's files whose header losses have been said (as it was added, or
    /// once a header landed: the engine's `Session::notice_landed_rasters`): each date's file of a
    /// dated series, as the slider shows it. For the session only, so a project opened again says
    /// them again.
    #[serde(skip)]
    pub headers_said: Vec<String>,
    /// The addresses a dated series has shown (each date's file, as the slider moved to it),
    /// for the session only: a file whose header lands after the slider moved on (or after an
    /// export of the time steps drew it) is still said, by the engine's
    /// `Session::notice_landed_rasters`. At most [`MAX_STEPS`](crate::time::MAX_STEPS).
    #[serde(skip)]
    pub headers_shown: Vec<String>,
    /// Process-local identity, preserved by snapshots and edits (rename, time steps) but never
    /// stored in a project.
    #[serde(skip)]
    pub instance: crate::layout::Instance,
}

/// The longest legend address kept.
pub const MAX_LEGEND_URL: usize = 4096;

/// Legend pictures as a tile layer keeps them: web addresses of a sane length, scales that are
/// positive numbers (others are open-ended), at most [`MAX_LEGENDS`](rustgis_data::ogc::MAX_LEGENDS).
pub fn checked_legends(legends: impl IntoIterator<Item = rustgis_data::ogc::Legend>) -> Vec<rustgis_data::ogc::Legend> {
    let scale = |v: Option<f64>| v.filter(|v| v.is_finite() && *v > 0.0);
    legends
        .into_iter()
        .map(|l| rustgis_data::ogc::Legend { url: l.url.trim().to_string(), min_scale: scale(l.min_scale), max_scale: scale(l.max_scale) })
        .filter(|l| {
            // Percent-escaping can use three bytes per original byte; advertised_len below
            // still enforces the original 4,096-byte budget after recognized escapes normalize.
            is_web(&l.url)
                && rustgis_data::login_address::inner(&l.url).len() <= MAX_LEGEND_URL * 3
                && rustgis_data::login_address::advertised_len(&l.url) <= MAX_LEGEND_URL
        })
        .take(rustgis_data::ogc::MAX_LEGENDS)
        .collect()
}

/// A project's legends, checked; one that isn't a legend is left out, and a value that isn't a
/// list is none, so a damaged entry doesn't make the project unreadable. Each is counted.
fn lenient_legends<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<rustgis_data::ogc::Legend>, D::Error> {
    let list = match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(list) => list,
        v => {
            crate::fills::kept_or_unread(!v.is_null(), None::<()>);
            Vec::new()
        }
    };
    // Each read field by field: a scale of no positive number is counted and open-ended (as
    // `checked_legends` makes it), not the legend's loss.
    let legend = |v: serde_json::Value| {
        let url = v.get("url")?.as_str()?.to_string();
        let scale = |k: &str| {
            let given = v.get(k)?;
            crate::fills::kept_or_unread(!given.is_null(), given.as_f64().filter(|s| s.is_finite() && *s > 0.0))
        };
        Some(rustgis_data::ogc::Legend { url, min_scale: scale("minScale"), max_scale: scale("maxScale") })
    };
    let given = list.len();
    let kept = checked_legends(list.into_iter().filter_map(legend));
    crate::fills::unread_settings(given.saturating_sub(kept.len()));
    Ok(kept)
}

/// The most dates a tile layer lists (as the time slider steps through at most).
pub const MAX_TIME_URLS: usize = crate::time::MAX_STEPS;

/// Whether an address is on the web (`http://` or `https://`, in any case).
pub fn is_web(url: &str) -> bool {
    let url = rustgis_data::login_address::inner(url);
    let scheme = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    scheme.starts_with("https://") || scheme.starts_with("http://")
}

/// The file an address is of: without the look at its end (`#bands=…`), nor the login it is bound to.
pub fn file_of(url: &str) -> &str {
    rustgis_data::login_address::inner(url).rsplit_once('#').map_or_else(|| rustgis_data::login_address::inner(url), |(file, _)| file)
}

/// Whether coverage is a finite, ordered geographic rectangle (west, south, east, north).
/// Half a degree of tolerance matches service capabilities parsing.
pub fn valid_bounds([w, s, e, n]: &[f64; 4]) -> bool {
    [*w, *s, *e, *n].iter().all(|v| v.is_finite()) && -180.5 <= *w && *w < *e && *e <= 180.5 && -90.5 <= *s && *s < *n && *n <= 90.5
}

/// Discards malformed optional project metadata after consuming its entire JSON value.
fn lenient_bounds<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<[f64; 4]>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(crate::fills::kept_or_unread(!value.is_null(), serde_json::from_value(value).ok().flatten()))
}

fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// The named look draws at most this many source layers, in the order given.
pub const MAX_NAMED_LAYERS: usize = 64;

/// A name the named look can keep in the project.
pub fn valid_named_layer(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 200 && !name.chars().any(char::is_control)
}

/// The longest `style_layers` kept (JSON text).
pub const MAX_STYLE_LAYERS: usize = 64 << 10;
/// The most style layers kept (as many as the tiles crate draws of a layer's own style).
pub const MAX_STYLE_LAYER_COUNT: usize = 256;

/// Style layers given for vector tiles, checked: a JSON array of objects, not too long.
pub fn checked_style_layers(text: &str) -> Result<String, String> {
    if text.len() > MAX_STYLE_LAYERS {
        return Err(format!("style layers are at most {} KB", MAX_STYLE_LAYERS >> 10));
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Array(a)) if a.len() > MAX_STYLE_LAYER_COUNT => Err(format!("at most {MAX_STYLE_LAYER_COUNT} style layers")),
        Ok(serde_json::Value::Array(a)) if a.iter().all(serde_json::Value::is_object) => Ok(text.to_string()),
        _ => Err("style layers are a JSON array of MapLibre style layers".into()),
    }
}

/// The most source layers a tile layer lists or hides.
pub const MAX_SOURCE_LAYERS: usize = rustgis_data::source_layers::MAX;

/// Source layer names as a tile layer keeps them: as
/// [`source_layers::distinct`](rustgis_data::source_layers::distinct) keeps an archive's, sorted
/// so the same set is the same list.
pub fn checked_source_layers<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut kept = rustgis_data::source_layers::distinct(names);
    kept.sort_unstable();
    kept.into_iter().map(str::to_string).collect()
}

/// A project's hidden source layers, checked; a name that isn't text is left out, and a value
/// that isn't a list is none, so a damaged entry doesn't make the project unreadable. Each is
/// counted, and so are the names past the most kept; a repeated one isn't.
fn lenient_source_layers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    let list = match &value {
        serde_json::Value::Array(list) => list.as_slice(),
        v => {
            crate::fills::kept_or_unread(!v.is_null(), None::<()>);
            &[]
        }
    };
    let names: std::collections::HashSet<&str> = list.iter().filter_map(serde_json::Value::as_str).collect();
    // The entries that differ: each that isn't text, and each name once.
    let unlike = list.iter().filter(|v| !v.is_string()).count() + names.len();
    let kept = checked_source_layers(list.iter().filter_map(serde_json::Value::as_str));
    crate::fills::unread_settings(unlike.saturating_sub(kept.len()));
    Ok(kept)
}

fn max_zoom() -> u8 {
    19
}
fn tile_size() -> u32 {
    256
}
fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}
fn is_false(b: &bool) -> bool {
    !*b
}
fn smooth() -> crate::raster::Resampling {
    crate::raster::Resampling::Bilinear
}

fn is_smooth(r: &crate::raster::Resampling) -> bool {
    *r == smooth()
}

fn is_normal(b: &crate::effects::Blend) -> bool {
    *b == crate::effects::Blend::Normal
}

/// The deepest zoom level tiles are requested at.
pub const MAX_ZOOM: u8 = 24;

pub use rustgis_data::ogc::warp::sized;

/// Whether a raster tile address is one its service draws on request, for any box and size
/// ([`TileLayer::on_request`]): asked for by its box, with a size [`sized`] can write (a WMS's
/// `WIDTH` and `HEIGHT`, a map service export's `size`, as numbers or size placeholders). An address
/// with a box and no such size (a generic template) is asked for at its service's default size,
/// so it is drawn in its own tiles.
pub fn drawn_on_request(url: &str) -> bool {
    let base = url.split('#').next().unwrap_or_default();
    (base.contains("{bbox-epsg-3857}") || base.contains("{nbbox}")) && sizable(base)
}

/// Whether a picture's size can be written into `base`: it has the size keys, each a number
/// ([`sized`] writes it) or a size placeholder (`{width}`, `{height}`, `{nw}`, `{nh}`).
fn sizable(base: &str) -> bool {
    let Some((path, query)) = base.split_once('?') else { return false };
    let lower = path.to_ascii_lowercase();
    let keys: &[&str] = if lower.ends_with("/export") || lower.ends_with("/exportimage") { &["size"] } else { &["width", "height"] };
    keys.iter().all(|key| {
        query.split('&').filter_map(|p| p.split_once('=')).any(|(k, v)| {
            k.eq_ignore_ascii_case(key)
                && (!v.contains('{') || matches!(v, "{nw}" | "{nh}" | "{nw},{nh}" | "{width}" | "{height}" | "{width},{height}"))
        })
    })
}

impl Serialize for TileLayer {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        TileLayer::serialize(self, s)
    }
}

impl<'de> Deserialize<'de> for TileLayer {
    /// Read as saved, keeping the count of its settings that didn't read.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let (read, n) = crate::fills::counted(|| TileLayer::deserialize(d));
        let mut tile = read?;
        tile.unread = n.settings;
        Ok(tile)
    }
}

/// Content discarded or settings changed while checking a tile layer read from a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileRepairs {
    /// Invalid, repeated or excess dated addresses removed.
    pub addresses: usize,
    /// Invalid or excess layer names and subdomain entries removed.
    pub entries: usize,
    /// Unreadable style definitions removed.
    pub styles: usize,
    /// Address, name, attribution or identifier fields shortened or replaced.
    pub text: usize,
    /// Settings that didn't read, and coverage or numeric ones removed or brought into range.
    pub settings: usize,
}

impl TileLayer {
    /// A tile layer whose source document or archive stays in a local file.
    pub fn local_file(&self) -> Option<&str> {
        self.archive_file().or_else(|| (self.kind == TileKind::Style && is_local_archive(&self.url)).then_some(self.url.as_str()))
    }

    /// The local archive that Repair Data Source replaces.
    pub fn archive_file(&self) -> Option<&str> {
        (matches!(self.kind, TileKind::PmTiles | TileKind::MbTiles) && is_local_archive(&self.url) && !self.url.starts_with(UPLOAD))
            .then_some(self.url.as_str())
    }

    /// A planetary basemap saved while USGS layers went through the opengeos tile service, whose
    /// retired warp (`tiles.geolibre.app/wms/<id>/`) now answers nothing, takes that basemap's
    /// address today, so it draws again rather than blank (#4010).
    fn renew_retired_planet_address(&mut self) {
        const RETIRED: &str = "https://tiles.geolibre.app/wms/";
        let Some(id) = self.url.strip_prefix(RETIRED).and_then(|rest| rest.split('/').next()) else { return };
        if let Some(b) = crate::planets::basemap(id) {
            (self.url, self.tms, self.max_zoom) = (b.url.to_string(), b.tms, b.max_zoom);
        }
    }

    pub fn new(name: impl Into<String>, kind: TileKind, url: impl Into<String>) -> TileLayer {
        TileLayer {
            name: name.into(),
            kind,
            url: url.into(),
            bounds: None,
            subdomains: Vec::new(),
            min_zoom: 0,
            max_zoom: max_zoom(),
            tile_size: tile_size(),
            tms: false,
            attribution: String::new(),
            open_guard: rustgis_data::open_guard::Kept::now(),
            visible: true,
            opacity: 1.0,
            overlay: false,
            over: None,
            blend: crate::effects::Blend::Normal,
            resampling: smooth(),
            mask: None,
            earth_engine: None,
            tone: None,
            id: String::new(),
            layers: Vec::new(),
            style_layers: String::new(),
            hidden_layers: Vec::new(),
            time_url: None,
            time_at: 0.0,
            time_urls: Vec::new(),
            time_public: Vec::new(),
            time_hidden: false,
            error: None,
            feature_info: None,
            feature_info_public: false,
            legends: Vec::new(),
            connection: String::new(),
            anonymous: false,
            expanded: false,
            selected: false,
            unread: 0,
            single_image: false,
            headers_said: Vec::new(),
            headers_shown: Vec::new(),
            instance: crate::layout::Instance::default(),
        }
    }

    /// Identifies this live tile layer, whatever its name or address.
    pub fn instance_id(&self) -> u64 {
        self.instance.id()
    }

    /// Whether the service draws its pictures on request, for any box and size (a WMS's GetMap,
    /// a map service's export), rather than cutting them from a tile set: what can be asked for
    /// as one picture of the view, or in tiles of another size.
    pub fn on_request(&self) -> bool {
        self.kind == TileKind::Raster && drawn_on_request(&self.url)
    }

    /// Whether its tiles are asked for in Web Mercator by their box, so their size in pixels is
    /// the layer's to choose (256, 512 or 1024): not one warped from a system of its own.
    pub fn sized_tiles(&self) -> bool {
        let (base, fragment) = self.url.split_once('#').unwrap_or((&self.url, ""));
        // Asked for in Web Mercator: with no mark, or one saying so (a WMS that offers other
        // systems too, drawn in Web Mercator as it comes). A `{width}` placeholder is filled
        // with 256 whatever the tiles' size.
        let mercator = fragment.is_empty() || fragment.split(';').any(|p| p == "crs=3857");
        self.kind == TileKind::Raster
            && base.contains("{bbox-epsg-3857}")
            && !base.contains("{width}")
            && !base.contains("{height}")
            && sizable(base)
            && mercator
    }

    /// Writes its tile size into its address (and its dated template's), for a layer asked for
    /// by its tiles' box: their pictures are asked for that many pixels a side.
    pub fn size_tiles(&mut self) {
        if !self.sized_tiles() {
            return;
        }
        let side = self.tile_size.to_string();
        self.url = sized(&self.url, &side, &side);
        if let Some(template) = self.time_url.as_mut() {
            *template = sized(template, &side, &side);
        }
    }

    /// Whether the layer draws now: shown, and with a date in the time slider's window when it
    /// follows one.
    pub fn draws(&self) -> bool {
        self.visible && self.draws_if_shown()
    }

    /// [`TileLayer::draws`], were the layer shown: a layout's frame may show what its map hides.
    pub fn draws_if_shown(&self) -> bool {
        !self.time_hidden && self.error.is_none()
    }

    /// The polygon layers its mask and its tone's name, as [`crate::Layer::mask_names`].
    pub fn mask_names(&self) -> impl Iterator<Item = &str> {
        self.mask.as_deref().into_iter().chain(self.tone.as_ref().and_then(crate::effects::Tone::mask_layer))
    }

    /// Selects this tile's date and address from a normalized slider, without fetching it.
    /// With no slider, a dated list shows its last entry and a template keeps its saved date.
    pub fn apply_time(&mut self, time: Option<&crate::time::TimeSlider>) {
        let window = time.map(crate::time::TimeSlider::window);
        let current = time.map(|t| t.current);
        // The date it leaves is kept too: its header's read may have started as it was drawn.
        if !self.time_urls.is_empty() || self.time_url.is_some() {
            self.note_shown();
        }
        if !self.time_urls.is_empty() {
            let at = match window {
                Some((from, to)) => self.time_urls.iter().rposition(|(d, _)| *d >= from && *d < to),
                None => self.time_urls.len().checked_sub(1),
            };
            self.time_hidden = at.is_none();
            if let Some((d, u)) = at.and_then(|i| self.time_urls.get(i)) {
                self.url.clone_from(u);
                self.time_at = *d;
                self.note_shown();
            }
            return;
        }
        // Only web addresses take dates (a file's template is dropped when it is repaired).
        if let Some(template) = self.time_url.as_ref().filter(|u| is_web(u)) {
            self.url = rustgis_data::time::fill_template(template, current.unwrap_or(self.time_at));
            self.time_at = current.unwrap_or(self.time_at);
            self.note_shown();
        }
    }

    /// Whether the date `d` of `time_urls` is one of `public` ([`TileLayer::time_public`], in order).
    pub fn is_public_date(public: &[f64], d: f64) -> bool {
        // (`+ 0.0` makes the other zero the one the list holds.)
        public.binary_search_by(|p| p.total_cmp(&(d + 0.0))).is_ok()
    }

    /// The files read anonymously though the layer isn't: its public dates', without the look at
    /// the address's end, which can change.
    pub fn public_files(&self) -> std::collections::HashSet<&str> {
        if self.time_public.is_empty() {
            return Default::default();
        }
        self.time_urls.iter().filter(|(d, _)| Self::is_public_date(&self.time_public, *d)).map(|(_, u)| file_of(u)).collect()
    }

    /// Whether `url`, the layer's address or one of its dates', is read anonymously: no saved login
    /// or connection may go with it. For many addresses, look in [`TileLayer::public_files`].
    pub fn reads_anonymously(&self, url: &str) -> bool {
        if self.anonymous || self.time_public.is_empty() {
            return self.anonymous;
        }
        let file = file_of(url);
        self.time_urls.iter().any(|(d, u)| file_of(u) == file && Self::is_public_date(&self.time_public, *d))
    }

    /// The address whose origin says which login the layer takes: the one it shows, or while that
    /// is a public date's, the first of its other dates'.
    pub fn login_url(&self) -> &str {
        if !self.reads_anonymously(&self.url) {
            return &self.url;
        }
        let private = self.time_urls.iter().find(|(d, _)| !Self::is_public_date(&self.time_public, *d));
        private.map_or(&self.url, |(_, u)| u)
    }

    /// Brings `time_public` to its one form: in order, each a date of `time_urls` (in order too)
    /// whose file no other date reads with a login, as one file is read one way. A layer whose
    /// every date is public is anonymous instead, and an anonymous one lists none. Only a file
    /// edited by hand holds another form, and nothing of it is lost: a layer public throughout
    /// sent no login, and a file read with one still is.
    pub fn settle_public_dates(&mut self) {
        let mut public = std::mem::take(&mut self.time_public);
        if self.anonymous || public.is_empty() || self.time_urls.is_empty() {
            return;
        }
        public.iter_mut().for_each(|d| *d += 0.0);
        public.sort_by(f64::total_cmp);
        let private: std::collections::HashSet<&str> =
            self.time_urls.iter().filter(|(d, _)| !Self::is_public_date(&public, *d)).map(|(_, u)| file_of(u)).collect();
        if private.is_empty() {
            self.anonymous = true;
            self.connection.clear();
            return;
        }
        let kept = self.time_urls.iter().filter(|(d, u)| Self::is_public_date(&public, *d) && !private.contains(file_of(u)));
        self.time_public = kept.map(|(d, _)| *d + 0.0).collect();
    }

    /// Keeps the address it now shows among those a dated series has shown ([`TileLayer::headers_shown`]):
    /// a cloud-optimised GeoTIFF's only, whose header's losses are said once it lands, and only
    /// while they haven't been (a date whose file was said, its look at the address's end or
    /// not, isn't kept again), so the list holds the dates still to say, not every date shown.
    pub fn note_shown(&mut self) {
        let file = self.url.rsplit_once('#').map_or(self.url.as_str(), |(file, _)| file);
        let said = self.headers_said.iter().any(|f| *f == self.url || f == file);
        if self.kind == TileKind::Cog
            && !said
            && self.headers_shown.len() < crate::time::MAX_STEPS
            && !self.headers_shown.contains(&self.url)
        {
            self.headers_shown.push(self.url.clone());
        }
    }

    /// Checks the address and brings the numbers into range, after reading one from a project
    /// file or a command.
    pub fn repair(&mut self) -> Result<(), String> {
        self.repair_counted().map(|_| ())
    }

    /// Applies the same checks, returning losses for a reader or command to report on success.
    pub fn repair_counted(&mut self) -> Result<TileRepairs, String> {
        let mut repairs = TileRepairs { settings: std::mem::take(&mut self.unread) as usize, ..TileRepairs::default() };
        // Spaces round the address or the name are trimmed without a word: only text cut short
        // is counted.
        let dated = self.time_urls.len() + usize::from(self.time_url.is_some());
        self.url = self.url.trim().to_string();
        self.renew_retired_planet_address();
        // A dated address is a web address whose date is filled in after the scheme and host.
        if self.time_url.as_ref().is_some_and(|u| !is_web(u) || rustgis_data::login_address::inner(u).len() > 4096) {
            self.time_url = None;
        }
        // A file per date: web addresses, finite dates, in order.
        self.time_urls.retain(|(d, u)| d.is_finite() && is_web(u) && rustgis_data::login_address::inner(u).len() <= 4096);
        // Sorted before the cap, so a list out of order keeps its first dates, not any.
        self.time_urls.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.time_urls.dedup_by(|a, b| a.0 == b.0);
        self.time_urls.truncate(MAX_TIME_URLS);
        self.settle_public_dates();
        repairs.addresses = dated - self.time_urls.len() - usize::from(self.time_url.is_some());
        let style_file = self.kind == TileKind::Style && is_local_archive(&self.url);
        let local = style_file || (matches!(self.kind, TileKind::PmTiles | TileKind::MbTiles) && is_local_archive(&self.url));
        if let Some(name) = self.url.strip_prefix(UPLOAD).filter(|_| self.kind == TileKind::MbTiles) {
            if name.is_empty() || name.len() > 512 || name.chars().any(char::is_control) {
                return Err("an uploaded MBTiles file needs a name".into());
            }
        } else if style_file {
            if self.error.is_none() {
                let decoded = style_file_path(&self.url).map_err(str::to_string)?;
                check_path(&decoded, "json")?;
                self.url = decoded;
            }
        } else if local {
            if self.error.is_none() {
                check_path(&self.url, if self.kind == TileKind::MbTiles { "mbtiles" } else { "pmtiles" })?;
            }
        } else {
            check_url(&self.url)?;
        }
        repairs.text += usize::from(self.name.trim().chars().nth(120).is_some());
        self.name = self.name.trim().chars().take(120).collect();
        if self.name.is_empty() {
            let file = || {
                std::path::Path::new(&if style_file {
                    style_file_path(&self.url).ok()?
                } else {
                    self.url.trim_start_matches(UPLOAD).trim_start_matches("file://").to_string()
                })
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            };
            self.name = if local { file() } else { host_of(&self.url).map(str::to_string) }.unwrap_or_else(|| "Tiles".into());
        }
        // Layer names (a project file is hostile input): at most 64, each short and printable.
        let entries = self.layers.len() + self.subdomains.len();
        self.layers.retain(|l| valid_named_layer(l));
        self.layers.truncate(MAX_NAMED_LAYERS);
        // A project file's style layers that don't read are dropped: the tiles keep their colours.
        if !self.style_layers.is_empty() && checked_style_layers(&self.style_layers).is_err() {
            self.style_layers.clear();
            repairs.styles += 1;
        }
        // Bounds from a project must describe a finite geographic rectangle. Invalid metadata
        // doesn't make the tiles unreadable; it only leaves their coverage unknown.
        let settings = (self.bounds, self.min_zoom, self.max_zoom, self.tile_size, self.opacity);
        let tone = self.tone.take();
        // Held to its range; one that changes nothing isn't kept.
        self.tone = tone.as_ref().map(|t| t.drawn()).filter(|t| t.shows());
        self.bounds = self.bounds.filter(valid_bounds);
        self.max_zoom = self.max_zoom.min(MAX_ZOOM);
        self.min_zoom = self.min_zoom.min(self.max_zoom);
        self.tile_size = match self.tile_size {
            ..384 => 256,
            // A layer asked for by its tiles' box takes tiles of 1024 pixels too.
            768.. if self.sized_tiles() => 1024,
            _ => 512,
        };
        if !self.opacity.is_finite() {
            self.opacity = 1.0;
        }
        self.opacity = self.opacity.clamp(0.0, 1.0);
        self.subdomains.retain(|s| !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        self.subdomains.truncate(16);
        repairs.entries = entries - self.layers.len() - self.subdomains.len();
        repairs.settings += usize::from(settings.0 != self.bounds)
            + usize::from(settings.1 != self.min_zoom)
            + usize::from(settings.2 != self.max_zoom)
            + usize::from(settings.3 != self.tile_size)
            + usize::from(settings.4 != self.opacity)
            + usize::from(tone.is_some_and(|t| t.check().is_err()));
        repairs.text += usize::from(self.attribution.chars().nth(500).is_some());
        repairs.text += usize::from(
            self.id.chars().any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))) || self.id.chars().nth(80).is_some(),
        );
        self.attribution = self.attribution.chars().take(500).collect();
        self.id = self.id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')).take(80).collect();
        Ok(repairs)
    }
}

/// The prefix of an MBTiles archive added to the web app, held in memory.
pub const UPLOAD: &str = "upload:";

/// Whether a PMTiles or MBTiles archive address is a file rather than a web address. An address
/// wrapped for an S3 connection or service login is never a file, well formed or not.
pub fn is_local_archive(url: &str) -> bool {
    if rustgis_data::s3_address::is_wrapper(url) || rustgis_data::login_address::is_wrapper(url) {
        return false;
    }
    let lower = url.to_ascii_lowercase();
    !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("s3://"))
}

/// Whether a MapLibre style's address is a file on this computer (#2388): a path from the root
/// or a drive, or a `file://` address, rather than a web address. Anything else is judged as a web
/// address, and refused as one.
pub fn is_local_style(url: &str) -> bool {
    if !is_local_archive(url) {
        return false;
    }
    let p = url.strip_prefix("file://").unwrap_or(url);
    let drive = p.as_bytes().get(1) == Some(&b':') && p.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    url.starts_with("file://") || p.starts_with('/') || p.starts_with('\\') || drive
}

/// The path a style file's address names for its checks: a `file://` address is percent-decoded
/// as its reader opens it (RFC 8089), so `file:///maps/topo%2Ejson` checks as `topo.json`; any
/// other address is its own text.
fn style_file_path(url: &str) -> Result<String, &'static str> {
    rustgis_data::address::local_file_path(url)
}

/// Whether an archive's or style's file path may be read: absolute, a `.<ext>` file (`pmtiles`,
/// `mbtiles`, `json`), no longer than 4096 bytes.
pub fn check_path(path: &str, ext: &str) -> Result<(), String> {
    let (file_url, p) = match path.strip_prefix("file://") {
        Some(p) => (true, p),
        None => (false, path),
    };
    if p.len() > 4096 || p.chars().any(char::is_control) {
        return Err("the path is too long or has control characters".into());
    }
    let sep = |b: Option<&u8>| matches!(b, Some(b'/' | b'\\'));
    let double_sep = |q: &str| sep(q.as_bytes().first()) && sep(q.as_bytes().get(1));
    let drive = |q: &str| q.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && q.as_bytes().get(1) == Some(&b':');
    let drive_abs = drive(p) && sep(p.as_bytes().get(2));
    // Not a network share (`\\server\share`, `//server/share`, `/\server\share`, `\/server/share`,
    // or `file://server/…`), which a project could use to make Windows connect to another machine,
    // nor a drive's working folder (`C:map.pmtiles`, `file:///C:map.pmtiles`).
    let share = double_sep(p)
        || (file_url
            && (!p.starts_with('/') || p.strip_prefix('/').is_some_and(|r| double_sep(r) || (drive(r) && !sep(r.as_bytes().get(2))))));
    if share || !(p.starts_with('/') || drive_abs) {
        return Err(format!("'{p}': give the full path of the archive on this computer"));
    }
    if !p.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
        return Err(format!("'{p}' isn't a .{ext} file"));
    }
    Ok(())
}

/// Whether `url` may be fetched: HTTP, HTTPS or S3, with a host, and no longer than 4096 bytes.
/// Connection and service-login wrappers are judged by their inner address and their own bound;
/// no live login is needed to keep a saved address.
pub fn check_url(url: &str) -> Result<(), String> {
    let url = match rustgis_data::login_address::parse(url) {
        Ok(Some(b)) => b.url,
        Ok(None) => url,
        Err(e) => return Err(e.to_string()),
    };
    let url = match rustgis_data::s3_address::parse(url) {
        Ok(Some(b)) => b.url,
        Ok(None) => url,
        Err(e) => return Err(e.to_string()),
    };
    if url.len() > 4096 {
        return Err("the address is too long".into());
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("s3://")) {
        return Err(format!(
            "'{}': tile addresses start with https://, http:// or s3://",
            rustgis_data::diagnostics::address_in_message(url)
        ));
    }
    if host_of(url).is_none_or(str::is_empty) {
        return Err(format!("'{}' has no host", rustgis_data::diagnostics::address_in_message(url)));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("'{}' has spaces in it", rustgis_data::diagnostics::address_in_message(url)));
    }
    Ok(())
}

/// The host part of an HTTP(S) address, inspecting the address inside a connection or login wrapper.
pub fn host_of(url: &str) -> Option<&str> {
    let url = rustgis_data::login_address::parse(url).ok()?.map_or(url, |b| b.url);
    let url = rustgis_data::s3_address::inner(url);
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    Some(host.split(':').next().unwrap_or(host))
}

impl TileLayer {
    /// All persisted tile addresses, with the archive URL also classified as a local path.
    pub(crate) fn output_slots(&self) -> Vec<(crate::TileRole, &str, bool)> {
        let TileLayer {
            name: _,
            kind: _,
            url,
            bounds: _,
            subdomains: _,
            min_zoom: _,
            max_zoom: _,
            tile_size: _,
            tms: _,
            attribution: _,
            open_guard: _,
            visible: _,
            opacity: _,
            overlay: _,
            over: _,
            blend: _,
            resampling: _,
            mask: _,
            earth_engine: _,
            tone: _,
            id: _,
            layers: _,
            style_layers: _,
            hidden_layers: _,
            time_url,
            time_at: _,
            time_urls,
            time_public: _,
            time_hidden: _,
            error: _,
            feature_info: _,
            feature_info_public: _,
            legends,
            connection: _,
            anonymous: _,
            expanded: _,
            selected: _,
            unread: _,
            single_image: _,
            headers_said: _,
            headers_shown: _,
            instance: _,
        } = self;
        use crate::TileRole as R;
        let mut out = vec![(R::Url, url.as_str(), self.local_file().is_some())];
        if let Some(v) = time_url {
            out.push((R::TimeUrl, v.as_str(), false));
        }
        out.extend(time_urls.iter().enumerate().map(|(i, (_, v))| (R::TimeAt(i), v.as_str(), false)));
        out.extend(legends.iter().enumerate().map(|(i, v)| {
            let rustgis_data::ogc::Legend { url, min_scale: _, max_scale: _ } = v;
            (R::Legend(i), url.as_str(), false)
        }));
        out
    }

    /// Resolves a fixed location, independent of the address's current spelling.
    pub(crate) fn output_slot_mut(&mut self, role: crate::TileRole) -> Option<&mut String> {
        match role {
            crate::TileRole::Url => Some(&mut self.url),
            crate::TileRole::TimeUrl => self.time_url.as_mut(),
            crate::TileRole::TimeAt(i) => Some(&mut self.time_urls.get_mut(i)?.1),
            crate::TileRole::Legend(i) => Some(&mut self.legends.get_mut(i)?.url),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A planetary basemap saved with the tile service's retired USGS warp takes the basemap's
    /// address today; other addresses on that host are left as they are.
    #[test]
    fn a_retired_planet_wms_address_takes_the_basemap_s_address() {
        let mut t = TileLayer::new("Mercury", TileKind::Raster, "https://tiles.geolibre.app/wms/mercury-messenger/{z}/{x}/{y}.png");
        t.tms = true;
        t.repair_counted().unwrap();
        let b = crate::planets::basemap("planet-mercury-messenger").unwrap();
        assert_eq!((t.url.as_str(), t.tms, t.max_zoom), (b.url, b.tms, b.max_zoom));
        for kept in [
            "https://tiles.geolibre.app/opm/moon-hillshaded-albedo/{z}/{x}/{y}.png",
            "https://tiles.geolibre.app/wms/unknown/{z}/{x}/{y}.png",
        ] {
            let mut t = TileLayer::new("Other", TileKind::Raster, kept);
            t.repair_counted().unwrap();
            assert_eq!(t.url, kept);
        }
    }

    #[test]
    fn archive_paths_refuse_shares_and_drive_relative_paths() {
        for refused in [
            "C:map.pmtiles",
            r"/\server\share\a.pmtiles",
            r"\/server/share/a.pmtiles",
            r"\\server\share\a.pmtiles",
            "//server/share/a.pmtiles",
            r"file:///\\server\share\a.pmtiles",
            "file:////server/share/a.pmtiles",
            "file://server/share/a.pmtiles",
            "file:///C:map.pmtiles",
            "relative/a.pmtiles",
        ] {
            assert!(check_path(refused, "pmtiles").is_err(), "{refused} was accepted");
        }
        for accepted in
            ["/data/a.pmtiles", r"C:\data\a.pmtiles", "C:/data/a.pmtiles", "file:///data/a.pmtiles", "file:///C:/data/a.pmtiles"]
        {
            assert_eq!(check_path(accepted, "pmtiles"), Ok(()), "{accepted}");
        }
    }

    #[test]
    fn invalid_secret_tile_addresses_keep_the_validation_reason() {
        for (url, reason) in [
            ("ftp://tiles.test/a?token=secret value", "tile addresses start with"),
            ("https://?token=secret value", "has no host"),
            ("https://tiles.test/a?token=secret value", "has spaces in it"),
            ("https://tiles.test/a#token=secret value", "has spaces in it"),
        ] {
            let error = check_url(url).unwrap_err();
            let error = rustgis_data::diagnostics::redact(&rustgis_data::diagnostics::redact(&error));
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("secret") && !error.contains("value"), "{error}");
        }
    }

    /// A MapLibre style may be a `.json` file on this computer (#2388), given by its full path:
    /// it is kept as a style, named after the file; a relative path, a network share or another
    /// kind of file is refused.
    #[test]
    fn a_style_file_on_this_computer_is_kept_by_its_path() {
        // A `#` or `?` in a file's name is part of it, not a web address's fragment or query.
        assert_eq!(TileKind::guess("/home/me/maps/day#night.json"), TileKind::Style);
        assert_eq!(TileKind::guess("C:\\Maps\\what?.json"), TileKind::Style);
        for path in ["/home/me/maps/topo.json", "C:\\Maps\\topo.json", "file:///home/me/maps/topo.json"] {
            assert!(is_local_style(path), "{path}");
            assert_eq!(TileKind::guess(path), TileKind::Style, "{path}");
            let mut t = TileLayer::new("", TileKind::Style, path);
            t.repair().unwrap();
            assert_eq!(t.url, style_file_path(path).unwrap());
            // (A path's separators are this system's: a Windows path is named on Windows.)
            if !path.starts_with("C:") || cfg!(windows) {
                assert_eq!(t.name, "topo", "{path}");
            }
        }
        for path in ["https://maps.test/style.json", "maps/topo.json", "rustgis-login:broken"] {
            assert!(!is_local_style(path), "{path}");
        }
        // Windows reads mixed separators as a share too, and `C:topo.json` from the drive's current folder.
        for path in [
            "\\\\server\\share\\topo.json",
            "//server/share/topo.json",
            "/\\server\\share\\topo.json",
            "\\/server/share/topo.json",
            "file:///\\server\\share\\topo.json",
            "C:topo.json",
            "/home/me/maps/topo.txt",
        ] {
            assert!(TileLayer::new("", TileKind::Style, path).repair().is_err(), "{path}");
        }
        assert!(TileLayer::new("", TileKind::Style, "maps/topo.json").repair().unwrap_err().contains("full path"));
    }

    #[test]
    fn runtime_bound_tile_and_legend_addresses_are_web_addresses() {
        let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://maps.test", "https://maps.test/style.json").unwrap();
        assert!(is_web(&bound));
        assert!(check_url(&bound).is_ok());
        assert_eq!(host_of(&bound), Some("maps.test"));
        assert_eq!(TileKind::guess(&bound), TileKind::Style);
        let legend = rustgis_data::ogc::Legend { url: bound.clone(), ..Default::default() };
        assert_eq!(checked_legends([legend]).first().unwrap().url, bound);
        assert!(check_url("rustgis-login:broken").is_err());
        assert!(!is_web("rustgis-login:broken"));
    }

    #[test]
    fn same_origin_legend_with_a_space_keeps_its_login() {
        let document = rustgis_data::login_address::bind("0123456789abcdef", "https://maps.test", "https://maps.test/wms").unwrap();
        let url = rustgis_data::login_address::inherit(&document, "https://maps.test/legend?LAYER=a b");
        let legend = rustgis_data::ogc::Legend { url: url.clone(), ..Default::default() };
        assert_eq!(checked_legends([legend]).first().map(|l| l.url.as_str()), Some(url.as_str()));
        assert_eq!(rustgis_data::login_address::inner(&url), "https://maps.test/legend?LAYER=a%20b");
        assert!(check_url(&url).is_ok());
    }

    #[test]
    fn a_near_limit_legend_keeps_spaces_encoded_for_its_login() {
        use rustgis_data::{login_address, ogc::Legend};
        let document = login_address::bind("0123456789abcdef", "https://maps.test", "https://maps.test/wms").unwrap();
        let prefix = "https://maps.test/legend?name=";
        let raw = format!("{prefix}{}x", " ".repeat(MAX_LEGEND_URL - prefix.len() - 1));
        assert_eq!(raw.len(), MAX_LEGEND_URL);
        let url = login_address::inherit(&document, &raw);
        assert!(login_address::inner(&url).len() > MAX_LEGEND_URL);
        assert_eq!(login_address::advertised_len(&url), raw.len());
        assert_eq!(checked_legends([Legend { url: url.clone(), ..Default::default() }]).len(), 1);
        let over = login_address::inherit(&document, &format!("{raw}x"));
        assert!(checked_legends([Legend { url: over, ..Default::default() }]).is_empty());
        // Arbitrary escapes do not bypass the advertised byte limit.
        let long = format!("{prefix}{}", "%41".repeat(MAX_LEGEND_URL));
        let long = login_address::inherit(&document, &long);
        assert!(checked_legends([Legend { url: long, ..Default::default() }]).is_empty());
        let encoded = login_address::inner(&url).to_string();
        assert_eq!(
            checked_legends([Legend { url: encoded, ..Default::default() }]).len(),
            1,
            "saved URLs retain the same budget after unbinding"
        );
    }

    #[test]
    fn style_layers_are_checked() {
        assert!(checked_style_layers(r#"[{"id": "a", "type": "fill"}]"#).is_ok());
        assert!(checked_style_layers("{}").is_err());
        assert!(checked_style_layers("[1]").is_err());
        let many = format!("[{}]", vec!["{}"; MAX_STYLE_LAYER_COUNT + 1].join(","));
        assert!(checked_style_layers(&many).is_err());
    }

    #[test]
    fn guesses_kinds() {
        assert_eq!(TileKind::guess("https://tile.openstreetmap.org/{z}/{x}/{y}.png"), TileKind::Raster);
        assert_eq!(TileKind::guess("https://example.com/tiles/{z}/{x}/{y}.pbf?key=1"), TileKind::Vector);
        assert_eq!(TileKind::guess("https://tiles.openfreemap.org/styles/liberty"), TileKind::Style);
        assert_eq!(TileKind::guess("https://api.maptiler.com/maps/streets/style.json?key=k"), TileKind::Style);
    }

    /// Only a cloud-optimised GeoTIFF's dates are kept as shown (their headers' losses are said once
    /// they land, #1331): the date it leaves and the one it goes to, from a list or a template;
    /// other dated tile layers keep none, however the slider moves.
    #[test]
    fn only_a_cogs_dates_are_kept_as_shown() {
        let (a, b) = ("https://a.example.com/2000.tif".to_string(), "https://a.example.com/2001.tif".to_string());
        for (kind, kept) in [(TileKind::Cog, vec![a.clone(), b.clone()]), (TileKind::Raster, Vec::new())] {
            let mut t = TileLayer::new("Series", kind, a.clone());
            t.time_urls = vec![(1.0, a.clone()), (2.0, b.clone())];
            t.apply_time(None);
            assert_eq!(t.headers_shown, kept, "{kind:?}");
            // A template: the address it fills in for its date is kept too.
            let mut t = TileLayer::new("Series", kind, a.clone());
            t.time_url = Some("https://a.example.com/{YYYY}.tif".into());
            t.apply_time(None);
            assert_eq!(t.headers_shown.contains(&t.url), kind == TileKind::Cog, "{kind:?}: {:?}", t.headers_shown);
            // A date whose file was said isn't kept again, its look at the address's end or not.
            let mut t = TileLayer::new("Series", kind, format!("{a}#bands=1"));
            t.headers_said = vec![a.clone()];
            t.time_urls = vec![(1.0, format!("{a}#bands=1")), (2.0, b.clone())];
            t.apply_time(None);
            assert_eq!(t.headers_shown, kept.iter().filter(|u| **u != a).cloned().collect::<Vec<_>>(), "{kind:?}");
        }
    }

    #[test]
    fn repairs() {
        let mut t = TileLayer::new("  ", TileKind::Raster, " https://a.tile.example.com/{z}/{x}/{y}.png ");
        t.max_zoom = 200;
        t.min_zoom = 250;
        t.opacity = f32::NAN;
        t.tile_size = 7;
        assert!(t.repair().is_ok());
        assert_eq!(t.name, "a.tile.example.com");
        assert_eq!((t.min_zoom, t.max_zoom, t.tile_size, t.opacity), (MAX_ZOOM, MAX_ZOOM, 256, 1.0));
        for bad in ["file:///etc/passwd", "ftp://x/{z}", "https://", "https:// x.com/{z}", "javascript:alert(1)"] {
            assert!(TileLayer::new("x", TileKind::Raster, bad).repair().is_err(), "{bad}");
        }
    }

    /// A style file's encoded `file://` address is checked as the file it names, so it is added
    /// and guessed as a style like its decoded form, while a share or a non-`.json` name written
    /// encoded is still refused.
    #[test]
    fn an_encoded_style_file_address_is_checked_as_decoded() {
        assert!(style_file_path("file:///maps/%FF.json").is_err());
        assert!(style_file_path("file:///C:topo.json").is_err());
        assert!(style_file_path("file://server/share/topo.json").is_err());

        assert_eq!(TileKind::guess("file:///maps/topo%2Ejson"), TileKind::Style);
        let mut t = TileLayer::new("Topo", TileKind::Style, "file:///maps/topo%2Ejson");
        assert!(t.repair().is_ok(), "{:?}", t.url);
        for bad in ["file:///%2F%2Fserver%2Fshare%2Ftopo.json", "file:///maps/topo%2Etxt"] {
            assert!(TileLayer::new("Topo", TileKind::Style, bad).repair().is_err(), "{bad}");
        }
    }

    /// Spaces round a name or an address are trimmed without counting as text shortened; a name
    /// cut to its limit is counted.
    #[test]
    fn trimming_isnt_counted_as_shortening() {
        let mut padded = TileLayer::new("  Streets  ", TileKind::Raster, "  https://a.tile.example.com/{z}/{x}/{y}.png ");
        assert_eq!(padded.repair_counted().map(|r| r.text), Ok(0));
        assert_eq!((padded.name.as_str(), padded.url.as_str()), ("Streets", "https://a.tile.example.com/{z}/{x}/{y}.png"));
        let mut long = TileLayer::new(format!(" {} ", "n".repeat(121)), TileKind::Raster, "https://a.tile.example.com/{z}/{x}/{y}.png");
        assert_eq!(long.repair_counted().map(|r| r.text), Ok(1));
        assert_eq!(long.name.chars().count(), 120);
    }

    #[test]
    fn invalid_coverage_does_not_hide_tiles() {
        let mut t = TileLayer::new("WMS", TileKind::Raster, "https://maps.example.com/wms");
        for bounds in [
            [f64::NAN, 40.0, 10.0, 50.0],
            [0.0, 40.0, f64::INFINITY, 50.0],
            [10.0, 40.0, 0.0, 50.0],
            [0.0, 50.0, 10.0, 40.0],
            [0.0, 40.0, 0.0, 50.0],
            [0.0, 91.0, 10.0, 92.0],
            [-200.0, 40.0, 10.0, 50.0],
        ] {
            t.bounds = Some(bounds);
            t.repair().unwrap();
            assert_eq!(t.bounds, None, "{bounds:?}");
            assert!(t.visible);
        }
        t.bounds = Some([-180.0, -90.0, 180.0, 90.0]);
        t.repair().unwrap();
        assert_eq!(t.bounds, Some([-180.0, -90.0, 180.0, 90.0]));
    }

    #[test]
    fn reads_old_and_short_json() {
        let t: TileLayer =
            serde_json::from_str(r#"{"name": "OSM", "kind": "raster", "url": "https://tile.openstreetmap.org/{z}/{x}/{y}.png"}"#)
                .unwrap_or_else(|e| panic!("{e}"));
        assert!(t.visible && t.opacity == 1.0 && t.max_zoom == 19 && t.tile_size == 256);
    }

    /// A tile layer's legends and whether they show are kept; a layer without them is written as
    /// it always was; damaged legends are left out without the rest failing to read.
    #[test]
    fn legends_are_kept_and_old_layers_save_as_before() {
        use rustgis_data::ogc::{Legend, MAX_LEGENDS};
        let old = r#"{"name":"WMS","kind":"raster","url":"https://maps.example.org/wms?{bbox-epsg-3857}"}"#;
        let t: TileLayer = serde_json::from_str(old).unwrap();
        assert!(t.legends.is_empty() && !t.expanded);
        let saved = serde_json::to_value(&t).unwrap();
        assert!(saved.get("legends").is_none() && saved.get("expanded").is_none());
        let mut t = t;
        t.legends = vec![
            Legend { url: "https://maps.example.org/legend.png".into(), ..Legend::default() },
            Legend { url: "https://maps.example.org/far.png".into(), min_scale: Some(5e4), max_scale: None },
        ];
        t.expanded = true;
        let text = serde_json::to_string(&t).unwrap();
        assert!(
            text.contains(
                r#""legends":[{"url":"https://maps.example.org/legend.png"},{"url":"https://maps.example.org/far.png","minScale":50000.0}]"#
            ),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<TileLayer>(&text).unwrap(), t);
        // Damaged: entries that aren't legends, not on the web, scales of no number, too many.
        let many: Vec<String> = (0..40).map(|i| format!(r#""https://x.org/{i}.png""#)).collect();
        for (legends, want) in [
            (r#""pink""#.to_string(), 0),
            (
                r#"[7, {"url": 3}, {"url": "file:///etc/passwd"}, {"url": "https://ok.org/l.png", "minScale": -4, "maxScale": "x"}]"#
                    .into(),
                1,
            ),
            (format!("[{}]", many.iter().map(|u| format!(r#"{{"url": {u}}}"#)).collect::<Vec<_>>().join(",")), MAX_LEGENDS),
        ] {
            let t: TileLayer =
                serde_json::from_str(&format!(r#"{{"name":"W","kind":"raster","url":"https://w.org/{{z}}","legends":{legends}}}"#))
                    .unwrap_or_else(|e| panic!("{legends}: {e}"));
            assert_eq!(t.legends.len(), want, "{legends}");
            assert!(t.legends.iter().all(|l| l.min_scale.is_none() && l.max_scale.is_none() || l.min_scale.is_some_and(|m| m > 0.0)));
        }
        assert_eq!(checked_legends([Legend { url: format!("https://x.org/{}", "a".repeat(MAX_LEGEND_URL)), ..Legend::default() }]), []);
    }

    /// #5115 (9b): each live tile layer has a runtime identity that is preserved across clones
    /// (undo snapshots), ignored by `PartialEq`, omitted from saved JSON, and assigned afresh on
    /// load.
    #[test]
    fn runtime_identity_is_transparent_and_not_saved() {
        let a = TileLayer::new("Places", TileKind::Vector, "https://places.test/{z}/{x}/{y}.pbf");
        let b = TileLayer::new("Places", TileKind::Vector, "https://places.test/{z}/{x}/{y}.pbf");
        assert_eq!(a, b);
        assert_ne!(a.instance_id(), b.instance_id());
        let cloned = a.clone();
        assert_eq!(cloned.instance_id(), a.instance_id());
        let saved = serde_json::to_value(&a).unwrap();
        assert!(saved.get("instance").is_none(), "runtime identity must not be serialized: {saved}");
        let loaded: TileLayer = serde_json::from_value(saved).unwrap();
        assert_eq!(loaded, a);
        assert_ne!(loaded.instance_id(), a.instance_id());
    }
}
