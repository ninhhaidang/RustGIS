//! OGC web services: what a service offers, from its capabilities document — WMS and WMTS map
//! layers (as tile templates in Web Mercator), WFS feature types, OGC API Features collections
//! (as GeoJSON addresses) and OGC API Tiles tilesets (map and vector tiles in WebMercatorQuad) —
//! and ArcGIS REST services (FeatureServer, MapServer, ImageServer,
//! VectorTileServer). The documents are hostile input: no DTD is read, nodes are capped, and
//! only layers RustGIS can draw are listed (the rest are counted in a note).

use roxmltree::{Node, ParsingOptions};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::rc::Rc;

mod dataset;
pub use dataset::DatasetDiscovery;

#[path = "ogc_info.rs"]
mod info;
#[path = "ogc_warp.rs"]
pub mod warp;
pub use info::{
    FeatureInfo, InfoFeature, MAX_INFO_BYTES, answer_text, at_map_time, map_time, may_answer_in_another_format, read_feature_info,
    wms_layer_of,
};

/// What a layer of a service becomes.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// Map tiles: an XYZ template (`{z}/{x}/{y}`, or `{bbox-epsg-3857}` for WMS).
    Tiles { template: String },
    /// Features: an address answering GeoJSON.
    Features { url: String },
    /// A MapLibre style document.
    Style { url: String },
    /// Vector tiles (`{z}/{x}/{y}`, Mapbox Vector Tiles) and the names of their layers, as an OGC
    /// API Tiles collection gives them.
    VectorTiles { template: String, layers: Vec<String> },
    /// A WCS coverage, added as a raster from GetCoverage (a GeoTIFF of the view, or of its
    /// bounds).
    Coverage(Coverage),
    /// Another service or a folder that an ArcGIS services directory lists: opened (its own
    /// layers listed) rather than added.
    Service { url: String },
}

/// A layer's time dimension (a WMTS `Dimension` named `Time`, a WMS `Dimension` named `time`):
/// its tile template has `{Time}`, which takes the default unless a time is asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerTime {
    /// The time the service draws when none is given (`default` is GIBS's latest day).
    pub default: String,
    /// The times or ranges it lists (`2000-02-24/2026-10-19/P1D`), the first few.
    pub values: Vec<String>,
    /// Whether several times may be asked for at once: a list or an interval (a WMS layer's
    /// `multipleValues`, WMS 1.3.0 Annex C.2); otherwise one time.
    pub multiple: bool,
    /// How many of its times are left out: the earliest past `MAX_TIME_VALUES`, and those past
    /// [`MAX_DOCUMENT_TIME_VALUES`], kept for all of a document's layers together.
    pub cut: usize,
}

/// Most time values kept for a layer: enough for every year of a century and more (swisstopo's
/// aerial photos list 92), as the time slider steps through them.
pub const MAX_TIME_VALUES: usize = 1000;

/// Most time values of a layer's dimension read for its default and latest, the last it lists
/// (each a few bytes of the document, whose size is capped).
const MAX_TIMES_READ: usize = 20_000;

/// The last `n` of `values` (lists of times run from the earliest to the latest).
fn last(mut values: Vec<String>, n: usize) -> Vec<String> {
    values.drain(..values.len().saturating_sub(n));
    values
}

/// Most time values kept for all of a WMS document's layers together (swisstopo's 56 list about
/// 2,000).
pub const MAX_DOCUMENT_TIME_VALUES: usize = 50_000;

/// The most steps the time slider takes (`rustgis_map::time::MAX_STEPS`).
const MAX_SLIDER_STEPS: usize = 20_000;

/// The date formats a layer's times may be written in, as `{date:…}` takes them: years, compact
/// dates (swisstopo's `19951231`), months, dates, date-times (with milliseconds, as GeoServer and
/// ncWMS write them, always zero there).
const DATE_FORMATS: [&str; 9] = [
    "YYYY",
    "YYYYMMDD",
    "YYYY-MM",
    "YYYY-MM-DD",
    "YYYY-MM-DD[T]HH:mm:ss[Z]",
    "YYYY-MM-DD[T]HH:mm:ss[.000Z]",
    "YYYY-MM-DD[T]HH:mm[Z]",
    "YYYY-MM-DD[T]HH:mm:ss",
    "YYYY-MM-DD[T]HH:mm",
];

/// The start of the year 3000 (milliseconds since 1970): times past it stand for the latest
/// (swisstopo's `9999`, `99991231`), no time the slider steps to.
const LATEST_STAND_IN: f64 = 32_503_680_000_000.0;

/// How a layer's times go on the time slider: the format they are written in (`{date:…}`'s), the
/// slider's steps, and the time it starts at (the layer's default, else its latest).
#[derive(Clone, Debug, PartialEq)]
pub struct SliderTime {
    pub format: &'static str,
    pub steps: SliderSteps,
    pub at: Option<f64>,
}

/// The time slider's steps for a layer: the times it lists, or every so often between two (one
/// period it lists, `1952/2026/P1Y`).
#[derive(Clone, Debug, PartialEq)]
pub enum SliderSteps {
    Dates(Vec<f64>),
    Every { start: f64, end: f64, unit: crate::time::Unit, interval: u32 },
}

/// A time written in `format` (and no stand-in for the latest), as milliseconds since 1970.
fn written_as(v: &str, format: &str) -> Option<f64> {
    let t = crate::time::parse_input(&serde_json::Value::String(v.to_string()))?;
    (t < LATEST_STAND_IN && crate::time::format(t, format) == v).then_some(t)
}

/// An ISO 8601 period the slider steps by: years, months, weeks, days or hours (`P1Y`, `PT6H`).
fn period_step(p: &str) -> Option<(crate::time::Unit, u32)> {
    use crate::time::Unit;
    let (body, hours) = match p.strip_prefix("PT") {
        Some(b) => (b, true),
        None => (p.strip_prefix('P')?, false),
    };
    let n: u32 = body.get(..body.len().checked_sub(1)?)?.parse().ok().filter(|n| *n > 0)?;
    match (hours, body.chars().last()?) {
        (true, 'H') => Some((Unit::Hour, n)),
        (false, 'Y') => Some((Unit::Year, n)),
        (false, 'M') => Some((Unit::Month, n)),
        (false, 'W') => Some((Unit::Day, n.checked_mul(7)?)),
        (false, 'D') => Some((Unit::Day, n)),
        _ => None,
    }
}

impl SliderTime {
    /// Whether `t` is one of its steps (each counted from the start, as the slider counts them).
    pub fn has(&self, t: f64) -> bool {
        match &self.steps {
            SliderSteps::Dates(dates) => dates.contains(&t),
            SliderSteps::Every { start, end, unit, interval } => {
                crate::time::steps(*start, *end, *unit, *interval, MAX_SLIDER_STEPS).contains(&t)
            }
        }
    }
}

impl LayerTime {
    /// Whether it lists more than one time (several, or a range): one that lists a single time
    /// (swisstopo's maps, most of them `current` alone) has no other to show and is a plain map.
    pub fn changes(&self) -> bool {
        match self.values.as_slice() {
            [] => false,
            [one] => one.contains('/'),
            _ => true,
        }
    }

    /// Its times on the time slider; `None` when they aren't dates it can step to (one time, as
    /// `current` alone, or written in no format of [`DATE_FORMATS`]).
    pub fn slider(&self) -> Option<SliderTime> {
        use crate::time::Unit;
        if !self.changes() {
            return None;
        }
        // The format: the first time listed (or a range's start) that reads as a date in one.
        let first =
            self.values.iter().flat_map(|v| v.split('/').take(2)).find(|v| DATE_FORMATS.iter().any(|f| written_as(v, f).is_some()))?;
        let format = DATE_FORMATS.iter().copied().find(|f| written_as(first, f).is_some())?;
        // A range without a period steps by the finest unit its times name.
        let finest = match format {
            "YYYY" => Unit::Year,
            "YYYY-MM" => Unit::Month,
            "YYYYMMDD" | "YYYY-MM-DD" => Unit::Day,
            _ => Unit::Hour,
        };
        let range = |v: &str| -> Option<(f64, f64, Unit, u32)> {
            let pieces: Vec<&str> = v.split('/').collect();
            let (a, z) = (written_as(pieces.first()?, format)?, written_as(pieces.get(1)?, format)?);
            let (unit, n) = match pieces.get(2) {
                Some(p) => period_step(p)?,
                None => (finest, 1),
            };
            (a <= z).then_some((a, z, unit, n))
        };
        let steps = match self.values.as_slice() {
            [one] if one.contains('/') => {
                let (start, end, unit, mut interval) = range(one)?;
                // Within the slider's steps, every second, fourth… of the period's: still times the
                // layer lists, from its start to (about) its end.
                while crate::time::steps(start, end, unit, interval, MAX_SLIDER_STEPS + 1).len() > MAX_SLIDER_STEPS {
                    interval = interval.checked_mul(2)?;
                }
                SliderSteps::Every { start, end, unit, interval }
            }
            values => {
                let mut dates = Vec::new();
                for v in values {
                    if v.contains('/') {
                        let Some((a, z, unit, n)) = range(v) else { continue };
                        // Each step from the start, as the slider counts them: a month-end range keeps
                        // to month ends (31 January, 29 February, 31 March), not one day earlier
                        // after February.
                        dates.extend(crate::time::steps(a, z, unit, n, (MAX_SLIDER_STEPS + 1).saturating_sub(dates.len())));
                    } else if let Some(t) = written_as(v, format) {
                        dates.push(t);
                    }
                    if dates.len() > MAX_SLIDER_STEPS {
                        return None;
                    }
                }
                dates.sort_by(f64::total_cmp);
                dates.dedup();
                if dates.is_empty() {
                    return None;
                }
                SliderSteps::Dates(dates)
            }
        };
        // At its default; one that isn't a date (`current`, swisstopo's `99991231`), its latest.
        let latest = match &steps {
            SliderSteps::Dates(dates) => dates.last().copied(),
            SliderSteps::Every { end, .. } => Some(*end),
        };
        let at = written_as(&self.default, format).or(latest);
        Some(SliderTime { format, steps, at })
    }
}

/// A time given for a layer's `{Time}`: an ISO 8601 date or date-time (or `default`, or OGC's
/// `current`), never anything else, since it goes into tile addresses.
pub fn checked_time(t: &str) -> Result<String, String> {
    let t = t.trim();
    // A date starts with a digit, so `.` and `..` (path segments, in a tile address) never pass.
    let dated = t.as_bytes().first().is_some_and(u8::is_ascii_digit);
    if (dated || t == "default" || t == "current")
        && t.len() <= 40
        && t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':' | b'.' | b'+'))
    {
        Ok(t.to_string())
    } else {
        Err(format!("'{}': a time is a date like 2024-06-01", t.chars().take(60).collect::<String>()))
    }
}

/// Whether `p` is an ISO 8601 duration, as a WMS interval's resolution is: `P`, then numbers each
/// with its designator in order (`Y`, `M`, `W`, `D`; after `T`, `H`, `M`, `S`, seconds with a
/// fraction too), at least one (`P1Y`, `P1DT12H`, `PT30M`, `PT0.5S`).
fn is_duration(p: &str) -> bool {
    let Some(rest) = p.strip_prefix('P').filter(|r| !r.is_empty() && p.len() <= 40) else { return false };
    let (date, time) = match rest.split_once('T') {
        Some((d, t)) if !t.is_empty() => (d, Some(t)),
        Some(_) => return false,
        None => (rest, None),
    };
    // Each part a number and a designator, in the order given; only seconds take a fraction.
    let parts = |s: &str, order: &[u8]| -> Option<usize> {
        let (mut at, mut next, mut count) = (0, 0, 0);
        let b = s.as_bytes();
        while at < b.len() {
            let start = at;
            while b.get(at).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                at += 1;
            }
            let number = s.get(start..at)?;
            let designator = *b.get(at)?;
            let place = order.iter().skip(next).position(|d| *d == designator)? + next;
            let fraction = number.contains('.');
            if number.matches('.').count() > 1
                || number.is_empty()
                || number.starts_with('.')
                || number.ends_with('.')
                || (fraction && designator != b'S')
            {
                return None;
            }
            (next, count, at) = (place + 1, count + 1, at + 1);
        }
        Some(count)
    };
    let dated = parts(date, b"YMWD");
    let timed = time.map_or(Some(0), |t| parts(t, b"HMS"));
    matches!((dated, timed), (Some(d), Some(t)) if d + t > 0)
}

/// Most characters of a WMS layer's time asked for (a list or interval of times).
const MAX_WMS_TIME: usize = 1000;

/// A time given for a WMS layer's `TIME` (WMS 1.3.0 Annex C, Table C.2): one time, a
/// comma-separated list of times, or an interval `start/end`, with its resolution or not
/// (`1952/2026/P1Y`); each time as [`checked_time`] takes it. It goes into a query, encoded.
pub fn checked_wms_time(t: &str) -> Result<String, String> {
    let t = t.trim();
    let error = || {
        format!(
            "'{}': a time is a date like 2024-06-01, a list (1990,2000) or an interval (1990/2000/P1Y)",
            t.chars().take(60).collect::<String>()
        )
    };
    if t.is_empty() || t.len() > MAX_WMS_TIME {
        return Err(error());
    }
    let one = |v: &str| checked_time(v).is_ok();
    // Each item and each part of an interval as `checked_time` takes it, trimmed.
    let parts: Vec<String> = t.split(',').map(|part| part.split('/').map(str::trim).collect::<Vec<_>>().join("/")).collect();
    let valid = |part: &String| {
        let pieces: Vec<&str> = part.split('/').collect();
        match pieces.as_slice() {
            [v] => one(v),
            [start, end] => one(start) && one(end),
            [start, end, p] => one(start) && one(end) && is_duration(p),
            _ => false,
        }
    };
    if parts.iter().all(valid) { Ok(parts.join(",")) } else { Err(error()) }
}

/// A tile template with its `{Time}` filled with `t` (a [`checked_time`], or for a WMS layer a
/// [`checked_wms_time`]): percent-encoded where
/// it is a query value (`TIME={Time}`, a WMS layer's or a WMTS one asked by key), as it is in a
/// path (a checked time has no `/`).
pub fn with_time(template: &str, t: &str) -> String {
    template.replace("={Time}", &format!("={}", encode(t))).replace("{Time}", t)
}

/// A time dimension from its default (`None` when the service gives none) and the values it
/// lists: the default when `check` takes it, else the latest time listed (a range's end); with
/// neither, none. Every value read is looked through for the latest; the last few are kept.
fn layer_time(default: Option<&str>, all: Vec<String>, check: fn(&str) -> Result<String, String>, multiple: bool) -> Option<LayerTime> {
    let all: Vec<String> = all.into_iter().filter(|v| v.len() <= 100).collect();
    let listed = all.iter().rev().find_map(|v| {
        let mut parts = v.split('/');
        let first = parts.next().unwrap_or("");
        checked_time(parts.next().unwrap_or(first)).ok()
    });
    let default = default.and_then(|t| check(t).ok()).or(listed)?;
    // The latest few: those the default and the latest are among.
    let cut = all.len().saturating_sub(MAX_TIME_VALUES);
    let values = all.into_iter().skip(cut).collect();
    Some(LayerTime { default, values, multiple, cut })
}

/// The note for layers whose own times run past [`MAX_TIME_VALUES`] (`layers` of them).
fn long_times_note(layers: usize) -> String {
    format!(
        "{layers} layers list more than {MAX_TIME_VALUES} times: RustGIS keeps the latest {MAX_TIME_VALUES} of each, and the earliest are left out"
    )
}

/// A WMS layer's own time dimension: its `Dimension` named `time` with its values (WMS 1.3.0
/// Annex C), or its `Extent` of that name (WMS 1.1.1, whose `Dimension` only declares it): a
/// comma-separated list of times and ranges (`1990,2000`, `1952/2026/P1Y`). Its default may be any
/// time `TIME` takes, a range too (`2005/2025`, swisstopo's strips of aerial photos).
/// `None` when the layer declares none of its own; `Some(None)` when it declares one that gives no
/// time to draw it at (in WMS 1.3.0, `v13`, an empty one too; a WMS 1.1.1 `Dimension` without its
/// `Extent` only declares the one it inherits).
fn wms_time(layer: &Node, v13: bool) -> Option<Option<LayerTime>> {
    let is_time = |n: &Node| n.attribute("name").is_some_and(|a| a.trim().eq_ignore_ascii_case("time"));
    let d = children(layer, "Dimension")
        .filter(is_time)
        .find(|d| !text_of(d).is_empty())
        .or_else(|| children(layer, "Extent").find(is_time))
        .or_else(|| children(layer, "Dimension").filter(|_| v13).find(is_time))?;
    let all: Vec<String> = text_of(&d).split(',').map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect();
    let all = last(all, MAX_TIMES_READ);
    let multiple = d.attribute("multipleValues").is_some_and(|m| m.trim() == "1" || m.trim().eq_ignore_ascii_case("true"));
    Some(layer_time(d.attribute("default").map(str::trim), all, checked_wms_time, multiple))
}

/// A layer a service offers.
#[derive(Clone, Debug, PartialEq)]
pub struct ServiceLayer {
    /// The name the service knows it by.
    pub name: String,
    pub title: String,
    pub offer: Offer,
    /// Its longitude/latitude bounds (west, south, east, north), when the service says.
    pub bbox: Option<[f64; 4]>,
    /// An OGC API tileset list (JSON) whose WebMercatorQuad tileset advertises the tile template:
    /// the offer's template is the standard path, used when the advertised one can't be read.
    pub tilesets: Option<String>,
    /// Its time dimension, when its tiles change with time (the template then has `{Time}`).
    pub time: Option<LayerTime>,
    /// A WMS layer's GetFeatureInfo request (its formats empty when the layer isn't queryable).
    pub feature_info: Option<FeatureInfo>,
    /// A WMS or WMTS layer's legend pictures, the first to show first: a WMS layer's from the
    /// service's GetLegendGraphic, then its default style's picture; a WMTS layer's default
    /// style's, each for its scales. None when the service gives none.
    pub legends: Vec<Legend>,
    /// The legend pictures its default style offers that RustGIS can't show: in a format other
    /// than PNG or JPEG, or at an address other than the web's (an `ftp:` one). A WMS style's
    /// `LegendURL`s are the one legend in other formats or sizes (WMS 1.3.0 §7.2.4.6.4), so a WMS
    /// layer keeps the first it can show and loses nothing while it has one: its count is 1 when
    /// none could be shown and the service draws none. A WMTS style's are for different scales,
    /// so each it can't keep is counted.
    pub legends_left_out: usize,
    /// The Web Mercator zooms its tiles are drawn at, least and greatest, when the service says:
    /// a WMS layer's scale hints, a WMTS layer's tile matrices. `None`: the usual range.
    pub zooms: Option<(u8, u8)>,
}

/// A map layer's legend picture as its service gives it: its address and, as a WMTS style's
/// legend may say, the scales it is for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Legend {
    pub url: String,
    /// The scale denominators it is for (WMTS 1.0.0's `minScaleDenominator`, inclusive, and
    /// `maxScaleDenominator`, exclusive); none is open-ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_scale: Option<f64>,
}

impl Legend {
    /// Whether it is for the map at scale 1:`scale`.
    pub fn covers(&self, scale: f64) -> bool {
        self.min_scale.is_none_or(|m| scale >= m) && self.max_scale.is_none_or(|m| scale < m)
    }
}

/// The legends among a layer's for the map at scale 1:`scale`, the one to show first first (the
/// next is for when it can't be shown).
pub fn legends_at(legends: &[Legend], scale: f64) -> impl Iterator<Item = &Legend> {
    legends.iter().filter(move |l| l.covers(scale))
}

/// The most legend pictures a layer keeps.
pub const MAX_LEGENDS: usize = 16;

/// Whether a legend picture's format is one RustGIS shows (PNG or JPEG); a legend that names
/// none is taken to be one.
fn legend_format(format: Option<&str>) -> bool {
    format.is_none_or(|f| {
        let f = f.trim().to_ascii_lowercase();
        f.is_empty() || f.starts_with("image/png") || f.starts_with("image/jpeg") || f.starts_with("image/jpg")
    })
}

/// A scale denominator a legend gives: a positive number.
fn scale_attr(n: &Node, key: &str) -> Option<f64> {
    n.attribute(key).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0)
}

/// A service's capabilities: its kind (`WMS`, `WMTS`, `WFS`, `OGC API Features`), title, the
/// layers RustGIS can add, and notes on what it left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Service {
    pub kind: String,
    pub title: String,
    pub layers: Vec<ServiceLayer>,
    pub notes: Vec<String>,
    /// An OGC API landing page's advertised JSON collections document, resolved against it.
    pub collections_url: Option<String>,
    /// Advertised dataset tiles and styles, read through the shared discovery document budget.
    pub dataset: Option<DatasetDiscovery>,
    /// How many of `layers` a listing shows, when not all of them: the others are read only to be
    /// added by name.
    pub listed: Option<usize>,
    /// Some advertised collections were left out (past the listing limit, or with an items
    /// address RustGIS doesn't fetch): the listing isn't the whole service.
    pub incomplete: bool,
    /// Destinations that did not inherit one or more query pairs; reported by the caller.
    pub withheld_addresses: u32,
    /// The document goes past what is read of it: the first note saying so, also in `notes`.
    /// (Notes can quote the document, so this isn't told from their text.)
    pub past_read_limit: Option<String>,
}

/// Most layers or collections `service.layers` lists from one document. An OGC API collection
/// can make up to three layers (features, map tiles, vector tiles), so its listing can pass this
/// many layers. In an OGC document the others are still read ([`Service::listed`]), so that they
/// can be added by name: which ones come first is up to the server, and some change their order
/// between answers (#1519). Reading stops at [`MAX_READ_LAYERS`], or sooner when the layers'
/// request addresses are long ([`read_limit`], [`MAX_COPIED_ADDRESS_BYTES`]); past that none is
/// read. An ArcGIS list is read only as far as it is listed.
pub const MAX_LISTED_LAYERS: usize = 2_000;
/// Most layers or collections read from one document, which is hostile input.
const MAX_READ_LAYERS: usize = if cfg!(test) { 3_000 } else { 100_000 };
/// Most bytes of a document's own request addresses (its GetMap's, GetFeature's…) copied into
/// its layers together: each layer's address repeats them, so long ones lower how many are read.
/// The same budget bounds the document addresses a listing repeats (`service.layers`).
pub const MAX_COPIED_ADDRESS_BYTES: usize = if cfg!(test) { 8 << 20 } else { 64 << 20 };

/// How many layers are read from a document whose layers each copy `per_layer` bytes of its
/// request addresses: [`MAX_READ_LAYERS`], fewer for long addresses, at least one. (Fewer than
/// are listed only for addresses over 32 KiB, which no service needs: 2000 copies of a 1 MB one
/// would take 2 GB.)
fn read_limit(per_layer: usize) -> usize {
    (MAX_COPIED_ADDRESS_BYTES / per_layer.max(1)).clamp(1, MAX_READ_LAYERS)
}

/// Says why a document past a [`read_limit`] lower than [`MAX_READ_LAYERS`] was read no further.
fn note_copied_addresses(service: &mut Service, per_layer: usize, limit: usize) {
    if limit < MAX_READ_LAYERS {
        service.notes.push(format!(
            "each of its layers copies {per_layer} bytes of the document's request addresses, so RustGIS reads {limit} of them, not {MAX_READ_LAYERS}"
        ));
    }
}
/// The bytes of addresses a layer holds: what its offer is fetched from, and its tile list.
fn address_bytes(layer: &ServiceLayer) -> usize {
    let offer = match &layer.offer {
        Offer::Tiles { template } | Offer::VectorTiles { template, .. } => template.len(),
        Offer::Features { url } | Offer::Style { url } | Offer::Service { url } => url.len(),
        Offer::Coverage(c) => c.endpoint.len() + c.id.len(),
    };
    offer + layer.tilesets.as_ref().map_or(0, String::len)
}

/// How a note says that a document went past what is read of it.
const PAST_READ_LIMIT: &str = "RustGIS reads at most";
/// Features asked of a WFS in one request.
pub const FEATURE_LIMIT: usize = 50_000;
/// Features asked of an OGC API in one request: servers cap their pages (often at 10,000) and
/// some refuse a larger `limit` outright.
pub const OGC_API_LIMIT: usize = 10_000;

/// Notes the layers of a document past the `limit` that is read of it, and keeps the first such
/// note as [`Service::past_read_limit`].
fn note_past_read_limit(service: &mut Service, left: usize, what: &str, limit: usize) {
    let note = format!("{PAST_READ_LIMIT} {limit} {what} from one document: {left} left out");
    service.past_read_limit.get_or_insert_with(|| note.clone());
    service.notes.push(note);
}

/// Stops the listing at [`MAX_LISTED_LAYERS`], for a document whose every entry makes one layer.
fn cut_listing(service: &mut Service) {
    if service.layers.len() > MAX_LISTED_LAYERS {
        service.listed = Some(MAX_LISTED_LAYERS);
    }
}

/// The address to fetch a service's capabilities from: OGC API landing pages and collection lists
/// are JSON; WMS, WMTS and WFS addresses get a GetCapabilities request unless they have one.
/// A runtime service-login binding stays attached only to same-origin derived requests.
pub fn capabilities_url(url: &str, kind: Option<&str>) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(url) {
        return crate::login_address::inherit(url, &capabilities_url(bound.url, kind));
    }
    // ArcGIS REST: the service's JSON description.
    if kind.is_some_and(|k| k.eq_ignore_ascii_case("arcgis")) || (kind.is_none() && is_arcgis(url)) {
        return if query_value(url, "f").is_some_and(|f| f.eq_ignore_ascii_case("json") || f.eq_ignore_ascii_case("pjson")) {
            url.to_string()
        } else {
            with_query(url, "f=json")
        };
    }
    if query_value(url, "request").is_some_and(|r| r.eq_ignore_ascii_case("getcapabilities"))
        || base(url).to_ascii_lowercase().ends_with(".xml")
    {
        return url.to_string();
    }
    // The guess reads the path and query, never the host (`rapid.example.org` isn't an API).
    let rest = after_host(url).to_ascii_lowercase();
    let segments: Vec<&str> = base(&rest).split('/').filter(|s| !s.is_empty()).collect();
    let service = match kind.map(str::to_ascii_lowercase).as_deref() {
        Some("wms") => "WMS",
        Some("wmts") => "WMTS",
        Some("wfs") => "WFS",
        Some("wcs") => "WCS",
        Some("ogcapi") | Some("features") => return json_url(url),
        _ if rest.contains("wmts") => "WMTS",
        _ if rest.contains("wfs") => "WFS",
        _ if rest.contains("wcs") => "WCS",
        _ if rest.contains("wms") => "WMS",
        // An OGC API (`…/collections`, `…/ogc/features`, `…/api/…`): asked as JSON.
        _ if segments.iter().any(|s| matches!(*s, "collections" | "api" | "ogcapi" | "ogc")) => return json_url(url),
        // Anything else is taken as a WMS (the commonest service).
        _ => "WMS",
    };
    with_query(url, &format!("SERVICE={service}&REQUEST=GetCapabilities"))
}

/// Requests JSON once, retaining the address's other query parameters.
pub fn json_url(address: &str) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(address) {
        return crate::login_address::inherit(address, &json_url(bound.url));
    }
    let Ok(mut url) = url::Url::parse(address) else { return with_query(address, "f=json") };
    // Authentication and signed query values can depend on their original byte encoding.
    let mut format_seen = false;
    let mut pairs: Vec<&str> = url
        .query()
        .filter(|q| !q.is_empty())
        .into_iter()
        .flat_map(|q| q.split('&'))
        .filter_map(|pair| {
            if url::form_urlencoded::parse(pair.as_bytes()).next().is_some_and(|(key, _)| key.eq_ignore_ascii_case("f")) {
                let first = !format_seen;
                format_seen = true;
                first.then_some("f=json")
            } else {
                Some(pair)
            }
        })
        .collect();
    if !format_seen {
        pairs.push("f=json");
    }
    let query = pairs.join("&");
    url.set_fragment(None);
    url.set_query(Some(&query));
    url.into()
}

/// A collections link uses either the short or full OGC data relation.
fn is_data_link(link: &serde_json::Value) -> bool {
    matches!(link.get("rel").and_then(|rel| rel.as_str()), Some("data" | "http://www.opengis.net/def/rel/ogc/1.0/data"))
}

/// Chooses JSON before an untyped data link, without guessing an endpoint or copying credentials.
fn collections_link(address: &str, links: &[serde_json::Value]) -> Option<(String, bool)> {
    discovery_link(address, links, is_data_link)
}

/// Chooses an advertised JSON representation without guessing paths or forwarding query keys.
fn discovery_link(address: &str, links: &[serde_json::Value], relation: impl Fn(&serde_json::Value) -> bool) -> Option<(String, bool)> {
    representation_link(address, links, relation, "application/json")
}

/// Selects a declared representation, retaining the advertised query and login policy.
fn representation_link(
    address: &str,
    links: &[serde_json::Value],
    relation: impl Fn(&serde_json::Value) -> bool,
    media: &str,
) -> Option<(String, bool)> {
    let base = url::Url::parse(crate::login_address::inner(address)).ok()?;
    links
        .iter()
        .filter(|l| relation(l))
        .filter_map(|l| {
            let priority = match l.get("type").and_then(|v| v.as_str()) {
                Some(t) if t.split(';').next().is_some_and(|t| t.trim().eq_ignore_ascii_case(media)) => 0,
                None => 1,
                _ => return None,
            };
            let href = l.get("href")?.as_str()?.trim();
            if href.is_empty() || href.len() > 8192 {
                return None;
            }
            let mut next = base.join(href).ok()?;
            if !matches!(next.scheme(), "http" | "https") {
                return None;
            }
            next.set_fragment(None);
            // A typed JSON link already selects its representation; its query is authoritative.
            let next: String = if priority == 0 { next.into() } else { json_url(next.as_str()) };
            let inherited =
                crate::address::inherit_query(crate::login_address::inner(address), &next, crate::address::Relation::Advertised, &["f"]);
            // The chosen representation/link stays authoritative. Count settings it omits,
            // including safe options we deliberately did not append to this advertised link.
            let withheld = inherited.withheld || inherited.url != next;
            Some((priority, (crate::login_address::inherit(address, &next), withheld)))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, url)| url)
}

/// Whether an address is an ArcGIS REST service (or its directory), not one of its OGC endpoints
/// (`…/MapServer/WMSServer`, `…/MapServer/WMTS`), which are read as WMS and WMTS.
fn is_arcgis(url: &str) -> bool {
    let b = base(url).trim_end_matches('/').to_ascii_lowercase();
    if ["/wmsserver", "/wfsserver", "/wmts"].iter().any(|k| b.contains(k)) {
        return false;
    }
    b.contains("/rest/services") || ["featureserver", "mapserver", "imageserver", "vectortileserver"].iter().any(|k| b.ends_with(k))
}

/// The part of an address after its host: the path, query and fragment.
fn after_host(url: &str) -> &str {
    let url = crate::login_address::inner(url);
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.find(['/', '?', '#']).and_then(|i| rest.get(i..)).unwrap_or("")
}

/// The scheme and host of an address (`https://x.org`).
fn origin(url: &str) -> &str {
    let host_at = url.find("://").map(|i| i + 3).unwrap_or(0);
    let end = url.get(host_at..).and_then(|r| r.find(['/', '?', '#'])).map(|i| host_at + i).unwrap_or(url.len());
    url.get(..end).unwrap_or(url)
}

/// Where the option that starts `whole`, a parameter between two `&`, ends at a `;` ([`query_params`]).
/// One pass, no further than that: an address can be long and hostile.
fn option_end(whole: &str) -> Option<usize> {
    let name = whole.split(['=', ';']).next().unwrap_or_default();
    // Quotes in other parameters (`map=O'Brien`) are only text.
    let mut quotes = ["filter", "cql_filter"].iter().any(|f| name.eq_ignore_ascii_case(f));
    let mut at = 0;
    while let Some(rest) = whole.get(at..).filter(|r| !r.is_empty()) {
        // A quoted part, plain or encoded, ends at the next quote of its kind.
        let kind =
            [["'", "%27"], ["\"", "%22"]].into_iter().find_map(|k| k.into_iter().find(|m| rest.starts_with(m)).map(|m| (k, m.len())));
        if quotes && let Some((kind, open)) = kind {
            let after = rest.get(open..).unwrap_or_default();
            let quote = |i: &usize| after.get(*i..).and_then(|r| kind.into_iter().find(|m| r.starts_with(m))).map(|m| i + m.len());
            match after.char_indices().find_map(|(i, _)| quote(&i)) {
                Some(close) => {
                    at += open + close;
                    continue;
                }
                // One that nothing closes is text, as are any after it.
                None => quotes = false,
            }
        }
        let named = |after: &str| {
            let name = after.find(|c: char| !(c.is_ascii_alphanumeric() || "_-.".contains(c))).unwrap_or(after.len());
            name > 0 && after.get(name..).is_some_and(|r| r.starts_with('='))
        };
        if rest.strip_prefix(';').is_some_and(named) {
            return Some(at);
        }
        at += rest.chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// A query's parameters, each with the separator before it. With `semicolons`, one also ends at a
/// `;` that another `name=` follows, as WFS servers take it (`map=m;sortBy=name`); any other `;`
/// is part of the value, as is one in a filter's quoted text (`CQL_FILTER=name='a;COUNT=1'`).
fn query_params(q: &str, semicolons: bool) -> impl Iterator<Item = (char, &str)> {
    let mut parameters = q.split('&').map(|p| ('&', p));
    let mut rest = parameters.next();
    std::iter::from_fn(move || {
        let (sep, text) = rest?;
        let Some(at) = semicolons.then(|| option_end(text)).flatten() else {
            rest = parameters.next();
            return Some((sep, text));
        };
        rest = text.get(at + 1..).map(|r| (';', r));
        Some((sep, text.get(..at).unwrap_or_default()))
    })
}

/// Whether a query is a WFS's, whose parameters `;` separates too. Other services' values can hold
/// one (an ArcGIS `where`), so theirs are left whole.
fn asks_wfs(q: &str) -> bool {
    q.contains(';')
        && query_params(q, true).any(|(_, kv)| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (k.eq_ignore_ascii_case("SERVICE") && v.eq_ignore_ascii_case("WFS"))
                || (k.eq_ignore_ascii_case("REQUEST") && v.eq_ignore_ascii_case("GetFeature"))
        })
}

/// A query with only the parameters whose name `keep` takes, and the separators between them.
fn kept_params(q: &str, keep: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(q.len());
    // What stood after a removed `&` parameter isn't joined to the one before it by its `;`.
    let mut removed = None;
    for (sep, kv) in query_params(q, asks_wfs(q)) {
        let sep = if removed == Some('&') { '&' } else { sep };
        if kv.is_empty() || !keep(kv.split('=').next().unwrap_or_default()) {
            removed = Some(sep);
            continue;
        }
        removed = None;
        if !out.is_empty() {
            out.push(sep);
        }
        out.push_str(kv);
    }
    out
}

/// The value of a query parameter, by its whole name (any case).
pub(crate) fn query_value<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    let url = crate::login_address::inner(url);
    let q = url.split('#').next()?.split_once('?')?.1;
    query_params(q, asks_wfs(q)).find_map(|(_, kv)| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (if key == "token" { crate::address::normalized_name(k).as_deref() == Some("token") } else { k.eq_ignore_ascii_case(key) })
            .then_some(v)
    })
}

/// Whether an address is a web address (`http://` or `https://`), not another scheme that only
/// starts with those letters.
fn is_web(url: &str) -> bool {
    let url = crate::login_address::inner(url);
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// A link from a document at `from`, resolved: absolute, scheme-relative (`//host/…`),
/// host-relative (`/…`) or relative to the document's folder. `None` for other schemes.
/// A supplied runtime wrapper contributes only its URL, never its authority: only the bound
/// document's canonical origin retains that document's runtime login binding.
fn resolve(from: &str, href: &str) -> Option<String> {
    crate::login_address::parse(from).ok()?;
    crate::login_address::parse(href.trim()).ok()?;
    let url = resolve_inner(crate::login_address::inner(from), crate::login_address::inner(href.trim()))?;
    Some(crate::login_address::inherit(from, &url))
}

fn resolve_inner(from: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if is_web(href) {
        return Some(href.to_string());
    }
    if href.starts_with('?') {
        return Some(format!("{}{href}", base(from)));
    }
    if href.starts_with('#') {
        return Some(format!("{}{href}", from.split('#').next().unwrap_or(from)));
    }
    let has_scheme = href.split_once(':').is_some_and(|(scheme, _)| {
        let mut bytes = scheme.bytes();
        bytes.next().is_some_and(|b| b.is_ascii_alphabetic()) && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    });
    if has_scheme || href.is_empty() {
        return None;
    }
    if let Some(rest) = href.strip_prefix("//") {
        let scheme = from.split_once("://").map(|(s, _)| s).unwrap_or("https");
        let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let mut url = String::with_capacity(scheme.len() + 3 + rest.len());
        url.push_str(scheme);
        url.push_str("://");
        url.push_str(rest.get(..host_end)?);
        let root = url.len();
        push_resolved_path(&mut url, rest.get(host_end..)?, root);
        return Some(url);
    }
    let host = origin(from);
    let b = base(from);
    let path = b.get(host.len()..).unwrap_or("");
    let dir = if href.starts_with('/') { "" } else { path.rfind('/').and_then(|i| path.get(..=i)).unwrap_or("/") };
    let mut url = String::with_capacity(host.len() + dir.len() + href.len());
    url.push_str(host);
    push_resolved_path(&mut url, dir, host.len());
    push_resolved_path(&mut url, href, host.len());
    Some(url)
}

/// Appends a relative URL's path with literal dot segments resolved (RFC 3986). Templates,
/// percent escapes and the query/fragment tail stay byte-for-byte; parents stop at the root.
fn push_resolved_path(out: &mut String, href: &str, root: usize) {
    let tail_at = href.find(['?', '#']).unwrap_or(href.len());
    let path = href.get(..tail_at).unwrap_or(href);
    if !path.split('/').any(|segment| matches!(segment, "." | "..")) {
        out.push_str(href);
        return;
    }
    for segment in path.split_inclusive('/') {
        match segment.strip_suffix('/').unwrap_or(segment) {
            "." => {}
            ".." => {
                let end = out.len().saturating_sub(usize::from(out.ends_with('/')));
                let parent = out.get(root..end).and_then(|path| path.rfind('/')).map(|i| root + i + 1).unwrap_or(root);
                out.truncate(parent);
                if out.len() == root {
                    out.push('/');
                }
            }
            _ => out.push_str(segment),
        }
    }
    out.push_str(href.get(tail_at..).unwrap_or(""));
}

/// The words in the notes on OGC API collections left out as 3D content, by which
/// `service.add` finds why a layer isn't listed.
pub const LEFT_OUT_3D: &str = "which RustGIS doesn't draw";

/// What an OGC API collection's items link, in the document at `from`, offers when it is 3D
/// content, not features: 3D Tiles (its type, or an address ending in `/3dtiles`) or quantized
/// mesh terrain (an address ending in `/quantized-mesh`; its type is only `application/json`).
/// A relative address is judged resolved, so a bare `3dtiles` counts.
fn items_3d(from: &str, link: &serde_json::Value) -> Option<&'static str> {
    let kind = link.get("type").and_then(|t| t.as_str()).unwrap_or_default().to_ascii_lowercase();
    let href = link.get("href").and_then(|h| h.as_str()).unwrap_or_default();
    let href = resolve(from, href).unwrap_or_else(|| href.to_string());
    let path = href.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/').to_ascii_lowercase();
    if kind.contains("3dtiles") || path.ends_with("/3dtiles") {
        Some("3D Tiles")
    } else if kind.contains("quantized-mesh") || path.ends_with("/quantized-mesh") {
        Some("quantized mesh terrain")
    } else {
        None
    }
}

fn with_query(url: &str, q: &str) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(url) {
        return crate::login_address::inherit(url, &with_query(bound.url, q));
    }
    let (base, frag) = url.split_once('#').map(|(b, f)| (b, Some(f))).unwrap_or((url, None));
    let sep = if base.contains('?') { if base.ends_with('?') || base.ends_with('&') { "" } else { "&" } } else { "?" };
    match frag {
        Some(f) => format!("{base}{sep}{q}#{f}"),
        None => format!("{base}{sep}{q}"),
    }
}

/// A service request endpoint without OGC operation parameters, keeping unrelated query values
/// (MapServer's `map=`, a token), whether advertised or used as a fallback.
fn endpoint(url: &str) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(url) {
        return crate::login_address::inherit(url, &endpoint(bound.url));
    }
    let b = base(url);
    let q = url.split('#').next().and_then(|u| u.split_once('?')).map_or("", |(_, q)| q);
    let operation = ["service", "request", "version", "acceptversions", "sections", "f"];
    let kept = kept_params(q, |k| !operation.iter().any(|o| k.eq_ignore_ascii_case(o)));
    if kept.is_empty() { b.to_string() } else { format!("{b}?{kept}") }
}

/// The part of an address before its query.
fn base(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

/// Reads a capabilities document (XML or OGC API JSON) fetched from `url`.
pub fn parse(url: &str, body: &[u8]) -> Result<Service, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the service's answer isn't UTF-8 text".to_string())?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    if text.starts_with('{') || text.starts_with('[') {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("the service's JSON: {e}"))?;
        if let Some(e) = v.get("error") {
            let message = e.get("message").and_then(|m| m.as_str()).unwrap_or("(no message)");
            // ArcGIS's "Token Required" (499) and "Invalid Token" (498): say how to sign in.
            let hint = match e.get("code").and_then(serde_json::Value::as_i64) {
                Some(499) => {
                    " (the service is secured: sign in to its ArcGIS portal with Sign in to ArcGIS or arcgis.signIn, or add its address with ?token=…)"
                }
                Some(498) => " (the ArcGIS token was refused, perhaps expired: sign in to the portal again)",
                _ => "",
            };
            return Err(format!("the service answered with an error: {message}{hint}"));
        }
        if is_arcgis(url) || v.get("currentVersion").is_some() {
            return arcgis(url, &v);
        }
        return ogc_api(url, &v);
    }
    let doc = xml(text, 5_000_000).map_err(|e| format!("the service's XML: {e}"))?;
    let root = doc.root_element();
    match local(&root) {
        "WMS_Capabilities" | "WMT_MS_Capabilities" => Ok(wms(url, &root)),
        "Capabilities" if root.descendants().any(|n| n.is_element() && local(&n) == "CoverageSummary") => Ok(wcs(url, &root)),
        "Capabilities" if child(&root, "Contents").is_some() => Ok(wmts(url, &root)),
        "WFS_Capabilities" => Ok(wfs(url, &root)),
        // WCS 1.0 (`WCS_Capabilities`), 1.1 and 2.0 (`Capabilities` with coverage summaries).
        "WCS_Capabilities" => Ok(wcs(url, &root)),
        "ServiceExceptionReport" | "ExceptionReport" => {
            Err(format!("the service answered with an error: {}", text_of(&root).chars().take(300).collect::<String>()))
        }
        // The name has no brackets: the redactor reads `<name>` as a body's start and cuts the notice there.
        other => {
            Err(format!("not a WMS, WMTS, WFS or WCS capabilities document (root element {})", other.chars().take(40).collect::<String>()))
        }
    }
}

/// Parses a service's XML document through [`crate::xml::parse`], which refuses deep nesting
/// (a stack-overflow hazard) and, with the DTD allowed here, entities holding markup.
fn xml(text: &str, nodes_limit: u32) -> Result<roxmltree::Document<'_>, String> {
    // WMS 1.1.1 documents start with a DOCTYPE, so DTDs are allowed; what its entities expand to
    // is bounded by `check_limits`, roxmltree reads no external entity, and the node count is capped.
    let opts = ParsingOptions { allow_dtd: true, nodes_limit, ..ParsingOptions::default() };
    crate::xml::parse(text.trim_start(), opts)
}

fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn child<'a, 'i>(n: &Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && local(c) == name)
}

fn children<'a, 'i>(n: &Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| c.is_element() && local(c) == name)
}

fn text_of(n: &Node) -> String {
    n.descendants().filter(|c| c.is_text()).filter_map(|c| c.text()).collect::<String>().trim().to_string()
}

fn child_text(n: &Node, name: &str) -> Option<String> {
    child(n, name).map(|c| text_of(&c)).filter(|t| !t.is_empty())
}

fn href(n: &Node) -> Option<String> {
    n.attributes().find(|a| a.name() == "href").map(|a| a.value().to_string())
}

/// A finite longitude/latitude box.
fn lonlat_box(w: f64, s: f64, e: f64, n: f64) -> Option<[f64; 4]> {
    ([w, s, e, n].iter().all(|v| v.is_finite()) && w < e && s < n && w >= -180.5 && e <= 180.5 && s >= -90.5 && n <= 90.5)
        .then_some([w, s, e, n])
}

/// Codes a server uses for Web Mercator.
fn is_web_mercator(code: &str) -> bool {
    let c = code.to_ascii_uppercase();
    ["EPSG:3857", "EPSG:900913", "EPSG:102100", "EPSG:102113", "EPSG::3857", "OSGEO:41001"].iter().any(|k| c.contains(k))
        || c.ends_with(":3857")
}

// ---------------------------------------------------------------------------------------------
// WMS

/// The greatest zoom a WMS layer is drawn at when its service gives no scale hint: a GetMap is
/// drawn at any scale, and this is about 4 cm a pixel at the equator (an aerial photo's 10 cm
/// fills it).
const WMS_MAX_ZOOM: u8 = 22;

/// A WMS layer's scale hints: the scale denominators it is drawn between (WMS 1.3.0's
/// `MinScaleDenominator` and `MaxScaleDenominator`; 1.1.1's `ScaleHint`, a pixel's diagonal on
/// the ground in metres).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Scales {
    min: Option<f64>,
    max: Option<f64>,
}

impl Scales {
    /// A layer's hints, each its own or else its parent's (`inherited`): WMS 1.3.0 replaces
    /// each element on its own (Table 7).
    fn of(layer: &Node, inherited: Scales) -> Scales {
        let num = |t: Option<&str>| t.and_then(|t| t.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0);
        let hint = child(layer, "ScaleHint");
        let scale = |k: &str| num(hint.as_ref().and_then(|h| h.attribute(k))).map(|d| d / std::f64::consts::SQRT_2 / 0.000_28);
        let min = num(child_text(layer, "MinScaleDenominator").as_deref()).or_else(|| scale("min"));
        let max = num(child_text(layer, "MaxScaleDenominator").as_deref()).or_else(|| scale("max"));
        Scales { min: min.or(inherited.min), max: max.or(inherited.max) }
    }

    /// The Web Mercator zooms the layer is drawn at: down to the last whose scale is at or above
    /// its least (else [`WMS_MAX_ZOOM`]), out to the first at or below its greatest. A service
    /// works out the scale of a request in Web Mercator in its metres, as the zooms' scales are
    /// (a hair past a hint counts: hints are rounded).
    fn zooms(self) -> (u8, u8) {
        let at = |scale: f64| (Z0_SCALE / scale).log2();
        let max = self.min.map_or(WMS_MAX_ZOOM, |s| (at(s) + 0.05).floor().clamp(0.0, 24.0) as u8);
        let min = self.max.map_or(0, |s| (at(s) - 0.05).ceil().clamp(0.0, 24.0) as u8).min(max);
        (min, max)
    }
}

fn wms(url: &str, root: &Node) -> Service {
    let v13 = root.attribute("version").is_none_or(|v| v.starts_with("1.3"));
    let title = child(root, "Service").and_then(|s| child_text(&s, "Title")).unwrap_or_default();
    let get_map = root
        .descendants()
        .find(|n| n.is_element() && local(n) == "GetMap")
        .and_then(|g| g.descendants().find(|n| n.is_element() && local(n) == "Get"))
        .and_then(|g| child(&g, "OnlineResource"))
        .and_then(|o| href(&o))
        .and_then(|h| resolve(url, &h))
        // The request's own parameters replace any the advertised address carries (a `TIME`).
        .map(|h| info::without_wms_keys(&h))
        .unwrap_or_else(|| endpoint(url));
    let formats: Vec<String> = root
        .descendants()
        .find(|n| n.is_element() && local(n) == "GetMap")
        .map(|g| children(&g, "Format").map(|f| text_of(&f)).collect())
        .unwrap_or_default();
    let format = ["image/png", "image/png8", "image/jpeg"]
        .iter()
        .find(|f| formats.iter().any(|g| g.eq_ignore_ascii_case(f)))
        .copied()
        .unwrap_or("image/png");
    let version = if v13 { "1.3.0" } else { "1.1.1" };
    let info_request = info::request_of(root, url, version, format);
    let mut service = Service { kind: "WMS".into(), title, ..Service::default() };
    let (mut skipped, mut too_long) = (0, 0);
    let mut time_budget = MAX_DOCUMENT_TIME_VALUES;
    // The layers whose times were cut short (per layer past MAX_TIME_VALUES, and for the document).
    let (mut cut_times, mut long_times) = (0, 0);
    let mut layer_boxes = LayerBoxes::new();
    // Layers inherit their parents' coordinate systems, nearest valid geographic bounds, queryable
    // attribute and time dimension.
    // The SLD profile's GetLegendGraphic (WMS 1.3.0 with SLD 1.1, 1.1.1 with SLD 1.0), when the
    // service offers it in a format RustGIS shows: a layer's legend, drawn from its default style.
    let legend_graphic = wms_legend_graphic(root, url, &get_map, version);
    let per_layer =
        get_map.len() + info_request.as_ref().map_or(0, |r| r.url.len()) + legend_graphic.as_ref().map_or(0, |g| g("").url.len());
    let limit = read_limit(per_layer);
    // (What a layer passes on is shared by its sublayers, not copied for each: a hostile document
    // may give one layer a great many.)
    type Inherited<'a, 'i> = (Node<'a, 'i>, Rc<Systems>, Option<[f64; 4]>, bool, Rc<[Node<'a, 'i>]>, Option<Rc<LayerTime>>, Scales);
    let mut stack: Vec<Inherited<'_, '_>> = root
        .descendants()
        .filter(|n| n.is_element() && local(n) == "Capability")
        .flat_map(|c| children(&c, "Layer").collect::<Vec<_>>())
        .map(|l| (l, Rc::default(), None, false, Rc::from([]), None, Scales::default()))
        .collect();
    // Read in document order (the last pushed is the first read), so the layers past the read
    // limit are the document's last, and a parent comes before its sublayers.
    stack.reverse();
    while let Some((layer, inherited_crs, inherited_bbox, inherited_queryable, inherited_styles, inherited_time, inherited_scales)) =
        stack.pop()
    {
        if service.layers.len() >= limit {
            let named = |l: &Node| l.descendants().filter(|n| n.is_element() && local(n) == "Layer" && child(n, "Name").is_some()).count();
            let left = named(&layer) + stack.iter().map(|entry| named(&entry.0)).sum::<usize>();
            if left > 0 {
                note_past_read_limit(&mut service, left, "layers", limit);
                note_copied_addresses(&mut service, per_layer, limit);
            }
            break;
        }
        // (A layer naming none of its own shares its parent's list, and what is worked out of it.)
        let own: Vec<String> =
            layer.children().filter(|c| c.is_element() && matches!(local(c), "CRS" | "SRS")).map(|c| text_of(&c)).collect();
        let crs: Rc<Systems> = if own.is_empty() { inherited_crs } else { Rc::new(Systems::with_own(&inherited_crs, &own)) };
        let bbox = child(&layer, "EX_GeographicBoundingBox")
            .and_then(|b| {
                let f = |k: &str| child_text(&b, k).and_then(|t| t.parse::<f64>().ok());
                lonlat_box(f("westBoundLongitude")?, f("southBoundLatitude")?, f("eastBoundLongitude")?, f("northBoundLatitude")?)
            })
            .or_else(|| {
                let b = child(&layer, "LatLonBoundingBox")?;
                let f = |k: &str| b.attribute(k).and_then(|t| t.parse::<f64>().ok());
                lonlat_box(f("minx")?, f("miny")?, f("maxx")?, f("maxy")?)
            })
            .or(inherited_bbox);
        let queryable =
            layer.attribute("queryable").map_or(inherited_queryable, |q| q.trim() == "1" || q.trim().eq_ignore_ascii_case("true"));
        // Its own styles first, then those it inherits (a few: its parents' are each kept).
        let styles: Rc<[Node]> = children(&layer, "Style").chain(inherited_styles.iter().copied()).take(MAX_STYLES).collect();
        // Its own time dimension replaces the one it inherits (WMS 1.3.0 §7.2.4.8), even one it
        // can't be drawn at.
        let time = match wms_time(&layer, v13) {
            Some(own) => own.map(Rc::new),
            None => inherited_time,
        };
        // Its own scale hints replace those it inherits (WMS 1.3.0 §7.2.4.8).
        let scales = Scales::of(&layer, inherited_scales);
        for sub in children(&layer, "Layer").collect::<Vec<_>>().into_iter().rev() {
            stack.push((sub, Rc::clone(&crs), bbox, queryable, Rc::clone(&styles), time.clone(), scales));
        }
        let Some(name) = child_text(&layer, "Name") else { continue };
        // In Web Mercator, as the service draws it, else in a system of its own, warped (#769);
        // with the other systems it is offered in, for a map drawn in one of them.
        let mercator = crs.mercator;
        let mut native = wms_native(&layer, &crs.first, v13, bbox, mercator, &mut layer_boxes);
        if !mercator && native.is_none() {
            skipped += 1;
            continue;
        }
        let crs_key = if v13 { "CRS" } else { "SRS" };
        let (code, area) = match &native {
            Some((_, w)) if w.epsg != 3857 => ("{ncrs}".to_string(), "BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}"),
            _ => ("EPSG:3857".to_string(), "BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256"),
        };
        let template = with_query(
            &get_map,
            &format!(
                "SERVICE=WMS&VERSION={version}&REQUEST=GetMap&LAYERS={}&STYLES=&{crs_key}={code}&{area}&FORMAT={}&TRANSPARENT=TRUE",
                encode(&name),
                encode(format)
            ),
        );
        // At its time: the service's default, unless another is asked for when it is added.
        let template = if time.is_some() { with_query(&template, "TIME={Time}") } else { template };
        // An address the map can fetch (4096 bytes at most): the last of the other systems go
        // first, then, for a layer offered in Web Mercator, all of them.
        let mut address = native.as_ref().map(|(_, w)| w.address(&template));
        while let (Some(a), Some((_, w))) = (&address, &mut native)
            && a.len() > MAX_ADDRESS
            && w.systems.len() > 1
        {
            w.systems.pop();
            address = Some(w.address(&template));
        }
        if address.as_ref().is_some_and(|a| a.len() > MAX_ADDRESS) {
            if !mercator {
                too_long += 1;
                continue;
            }
            (native, address) = (None, None);
        }
        let template = address.unwrap_or(template);
        let title = child_text(&layer, "Title").unwrap_or_else(|| name.clone());
        // A service without GetFeatureInfo still gives each layer one, never asked, so Identify
        // doesn't fetch the capabilities again to find out.
        let feature_info = Some(
            info_request
                .as_ref()
                .map_or_else(|| FeatureInfo { layer: name.clone(), ..FeatureInfo::default() }, |r| r.for_layer(&name, queryable)),
        )
        .map(|f| match &native {
            // Asked in the system the layer is drawn in.
            Some((code, warp::Warp { epsg, grid: warp::Grid::Map { lat_first }, .. })) if *epsg != 3857 => {
                FeatureInfo { crs: code.clone(), lat_first: *lat_first, ..f }
            }
            _ => f,
        });
        // Its legend: the one the service draws from the layer's styling (the SLD profile's
        // GetLegendGraphic, symbols with their names, as ArcGIS Pro and QGIS show a WMS layer's),
        // then its default style's `LegendURL` picture (WMS 1.3.0 §7.2.4.6.4, 1.1.1 §7.1.4.5.14: of
        // its own styles and those it inherits), which some services make a cover page only; the
        // Layers pane shows the first it can.
        let mut legends: Vec<Legend> = legend_graphic.as_ref().map(|g| g(&name)).into_iter().collect();
        if let Some(l) = wms_legend(url, &styles).filter(|l| !legends.contains(l)) {
            legends.push(l);
        }
        // Its style offers a picture, and none can be shown: its legend is lost.
        let legends_left_out = usize::from(legends.is_empty() && wms_offers_legend(&styles));
        service.layers.push(ServiceLayer {
            zooms: Some(scales.zooms()),
            name,
            title,
            offer: Offer::Tiles { template },
            bbox,
            tilesets: None,
            // The values listed for the whole document are capped (a parent's many, inherited by a
            // great many layers, aren't copied to each), spent in document order: those a listing
            // shows first.
            time: time.as_deref().map(|t| {
                let keep = t.values.len().min(time_budget);
                let values: Vec<String> = t.values.iter().skip(t.values.len() - keep).cloned().collect();
                time_budget -= values.len();
                cut_times += usize::from(keep < t.values.len());
                long_times += usize::from(t.cut > 0);
                LayerTime { cut: t.cut + t.values.len() - keep, values, default: t.default.clone(), multiple: t.multiple }
            }),
            feature_info,
            legends,
            legends_left_out,
        });
    }
    if cut_times > 0 {
        service.notes.push(format!(
            "{cut_times} layers keep fewer or none of their times: RustGIS keeps {MAX_DOCUMENT_TIME_VALUES} for one document, and they come after them"
        ));
    }
    if long_times > 0 {
        service.notes.push(long_times_note(long_times));
    }
    cut_listing(&mut service);
    if skipped > 0 {
        service.notes.push(format!("{skipped} layers aren't offered in a coordinate system RustGIS can draw and are left out"));
    }
    if too_long > 0 {
        service.notes.push(format!(
            "{too_long} layers in another coordinate system are left out: their addresses are longer than {MAX_ADDRESS} bytes"
        ));
    }
    service
}

/// The coordinate systems a WMS layer is offered in, its own and those it inherits: whether Web
/// Mercator is among them, and the first [`warp::MAX_SYSTEMS`] RustGIS can draw the layer in, in
/// order of preference (see [`wms_candidates`]), the only ones [`wms_native`] takes. A layer
/// naming systems of its own adds them to its parent's first ones, so the many a service's root
/// may list (a GeoServer's thousands) are worked out once, not again for each layer (#1519).
#[derive(Default)]
struct Systems {
    /// Where a sublayer's own names are numbered from: all the names its parents list, those
    /// RustGIS leaves out included (only the order matters).
    names: usize,
    mercator: bool,
    first: Vec<Candidate>,
}

impl Systems {
    fn with_own(parent: &Systems, own: &[String]) -> Systems {
        // Each with whether it is known to be usable: the parent's are. Whether one is depends only
        // on its code, and finding out makes its transformer, so it is asked only of those that
        // come before the first `MAX_SYSTEMS` usable ones, as `wms_native` did of the whole list.
        let mut all: Vec<(Candidate, bool)> = parent.first.iter().map(|c| (c.clone(), true)).collect();
        let inherited = all.len();
        // (`wms_candidates` gives one name for each system: only the parent's can repeat one.)
        for mut c in wms_candidates(own) {
            c.3 += parent.names;
            // One name for each system, as in `wms_candidates`: CRS:84 over EPSG:4326, else the
            // first listed. (A system past the parent's first ones comes after them all here too.)
            match all[..inherited].iter_mut().find(|(p, _)| p.1 == c.1) {
                Some((p, _)) if warp::is_crs84(&c.0) && !warp::is_crs84(&p.0) => *p = c,
                Some(_) => {}
                None => all.push((c, false)),
            }
        }
        all.sort_by_key(|(c, _)| (candidate_rank(c), c.3));
        Systems {
            names: parent.names + own.iter().map(|c| c.split_whitespace().count()).sum::<usize>(),
            mercator: parent.mercator || own.iter().any(|c| c.split_whitespace().any(is_web_mercator)),
            first: all
                .into_iter()
                .filter(|(c, known)| *known || warp::usable(c.1).is_some())
                .take(warp::MAX_SYSTEMS)
                .map(|(c, _)| c)
                .collect(),
        }
    }
}

/// Where a system comes in a WMS layer's order of preference: projected, CRS:84, other
/// geographic.
fn candidate_rank((name, _, c, _): &Candidate) -> u8 {
    match (c.is_geographic(), warp::is_crs84(name)) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => 2,
    }
}

/// A system of a WMS layer's list that RustGIS knows: its name there, its EPSG code, it, and its
/// place in the list.
type Candidate = (String, u32, crate::raster::Crs, usize);

/// The systems of a WMS layer's list that RustGIS knows, one name each, in order of preference:
/// projected ones first (the service's own, as a rule), then CRS:84, then other
/// longitude/latitude ones, each kind as listed. (A GeoServer lists some 5,000 systems by
/// default, each layer inheriting them: only a system's definition is looked up here, once a
/// list; [`wms_native`] builds transformers, in this order, until `MAX_SYSTEMS` are kept.)
fn wms_candidates(crs: &[String]) -> Vec<Candidate> {
    let mut seen = std::collections::HashSet::new();
    let mut listed: Vec<Candidate> = crs
        .iter()
        .flat_map(|c| c.split_whitespace())
        .filter(|c| c.len() <= warp::MAX_SYSTEM_NAME && !is_web_mercator(c) && seen.insert(c.to_ascii_uppercase()))
        .enumerate()
        .filter_map(|(i, c)| {
            let code = warp::epsg_of(c)?;
            let system = crate::raster::Crs::from_epsg(code).filter(|s| *s != crate::raster::Crs::WebMercator)?;
            Some((c.to_string(), code, system, i))
        })
        .collect();
    // One name for each system (EPSG:4326 and CRS:84 differ only in their axes: CRS:84 kept).
    listed.sort_by_cached_key(|(name, code, _, _)| (*code, !warp::is_crs84(name)));
    listed.dedup_by_key(|(_, code, _, _)| *code);
    // In the order the service lists them, the preferred first.
    listed.sort_by_key(|l| (candidate_rank(l), l.3));
    listed
}

/// The systems a WMS layer is offered in that RustGIS can draw (#769), of its `listed`
/// candidates (see [`wms_candidates`]), and the one a Web Mercator map takes its pictures in: Web
/// Mercator itself (`mercator`), else the first. `None` for a layer offered in Web Mercator
/// alone (its address stays as it was) or in nothing usable. In WMS 1.3.0 a bounding box follows
/// the system's axes as EPSG defines them ([`crate::raster::crs::epsg_north_first`]); for a system whose
/// order RustGIS doesn't know, as the layer's own `BoundingBox` in it is written (else latitude
/// first in a geographic system other than CRS:84).
fn wms_native<'a, 'i>(
    layer: &Node<'a, 'i>,
    listed: &[Candidate],
    v13: bool,
    area: Option<[f64; 4]>,
    mercator: bool,
    read: &mut LayerBoxes<'a, 'i>,
) -> Option<(String, warp::Warp)> {
    // Its boxes by system (its own, else the nearest it inherits: WMS 1.3.0 §7.2.4.6.8), read
    // once for each layer they belong to.
    if v13 {
        for a in layer.ancestors().filter(|a| a.is_element() && local(a) == "Layer") {
            read.entry(a.id()).or_insert_with(|| {
                let mut boxes = std::collections::HashMap::new();
                for b in children(&a, "BoundingBox") {
                    // (By code: the box may name the system otherwise than the list, `EPSG:2056` for
                    // `urn:ogc:def:crs:EPSG::2056`; but a CRS:84 box, longitude first, isn't an
                    // EPSG:4326 one.)
                    if let Some(code) = b.attribute("CRS").or(b.attribute("SRS")).filter(|c| !warp::is_crs84(c)).and_then(warp::epsg_of) {
                        boxes.entry(code).or_insert(b);
                    }
                }
                boxes
            });
        }
    }
    let read = &*read;
    let lat_first = |name: &str, system: crate::raster::Crs| {
        v13 && !warp::is_crs84(name) && {
            // In the order of the system's axes as EPSG defines them (WMS 1.3.0 §6.7.3.3); for a
            // system newer than RustGIS's table, the layer's box in it, against its area there.
            if let Some(north) = epsg_north_first(system) {
                return north;
            }
            let own = warp::epsg_of(name).and_then(|code| layer.ancestors().find_map(|a| read.get(&a.id())?.get(&code)));
            let written = own.and_then(|b| {
                let f = |k: &str| b.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
                Some([f("minx")?, f("miny")?, f("maxx")?, f("maxy")?])
            });
            match written {
                Some(b) => {
                    let native = area.and_then(|a| warp::native_box(&*warp::transformer(u32::from(system.epsg()))?, a));
                    warp::north_first(b, native, system.is_geographic())
                }
                None => system.is_geographic(),
            }
        }
    };
    let systems: Vec<warp::System> = listed
        .iter()
        .filter(|(_, code, _, _)| warp::usable(*code).is_some())
        .take(warp::MAX_SYSTEMS)
        .filter_map(|(name, code, system, _)| {
            Some(warp::System { epsg: u16::try_from(*code).ok()?, name: name.clone(), lat_first: lat_first(name, *system) })
        })
        .collect();
    let first = systems.first()?.clone();
    let (epsg, lat_first) = if mercator { (3857, false) } else { (first.epsg, first.lat_first) };
    Some((first.name, warp::Warp { epsg, grid: warp::Grid::Map { lat_first }, area, systems }))
}

/// The `BoundingBox`es of the WMS layers read so far, by system. A service's layers often share one
/// parent: looking through its children or its boxes again for each would take the square of
/// their number.
type LayerBoxes<'a, 'i> = std::collections::HashMap<roxmltree::NodeId, std::collections::HashMap<u32, Node<'a, 'i>>>;

/// Whether `system` is written north (or latitude) first as EPSG defines its axes, when
/// it is known ([`crate::raster::crs::epsg_north_first`]).
fn epsg_north_first(system: crate::raster::Crs) -> Option<bool> {
    match system {
        crate::raster::Crs::Custom(_) => None,
        s => crate::raster::crs::epsg_north_first(s.epsg()),
    }
}

/// The longest address a layer in another system keeps (the map's own limit on an address).
const MAX_ADDRESS: usize = 4096;

/// The most styles a WMS layer's legend is looked for among, its own and those it inherits.
const MAX_STYLES: usize = 64;

/// A WMS layer's legend: its default style's (the one a GetMap with `STYLES=` draws: the one
/// named `default`, else the first), the first of its `LegendURL`s in a format RustGIS shows.
fn wms_legend(url: &str, styles: &[Node]) -> Option<Legend> {
    let style = wms_default_style(styles)?;
    children(style, "LegendURL").find_map(|l| {
        if !legend_format(child_text(&l, "Format").as_deref()) {
            return None;
        }
        let href = child(&l, "OnlineResource").and_then(|o| href(&o))?;
        let url = resolve(url, &href).filter(|h| is_web(h))?;
        Some(Legend { url, ..Legend::default() })
    })
}

/// The style a GetMap with `STYLES=` draws: the one named `default`, else the first.
fn wms_default_style<'s, 'a, 'i>(styles: &'s [Node<'a, 'i>]) -> Option<&'s Node<'a, 'i>> {
    styles.iter().find(|s| child_text(s, "Name").is_some_and(|n| n.eq_ignore_ascii_case("default"))).or_else(|| styles.first())
}

/// Whether a WMS layer's default style ([`wms_default_style`]) offers any legend picture.
fn wms_offers_legend(styles: &[Node]) -> bool {
    wms_default_style(styles).is_some_and(|s| children(s, "LegendURL").next().is_some())
}

/// A service's GetLegendGraphic request for a layer, when its capabilities offer one (the SLD
/// profile's `GetLegendGraphic` among its requests) in PNG or JPEG.
fn wms_legend_graphic(root: &Node, url: &str, get_map: &str, version: &str) -> Option<impl Fn(&str) -> Legend + use<>> {
    let request = root.descendants().find(|n| n.is_element() && local(n) == "GetLegendGraphic")?;
    let formats: Vec<String> = children(&request, "Format").map(|f| text_of(&f)).collect();
    let format = ["image/png", "image/jpeg"].into_iter().find(|f| formats.iter().any(|g| g.trim().eq_ignore_ascii_case(f)))?;
    let get = request
        .descendants()
        .find(|n| n.is_element() && local(n) == "Get")
        .and_then(|g| child(&g, "OnlineResource"))
        .and_then(|o| href(&o))
        .and_then(|h| resolve(url, &h))
        .filter(|h| is_web(h))
        .unwrap_or_else(|| get_map.to_string());
    // WMS 1.3.0 asks for the SLD version the request is of (SLD 1.1.0's profile).
    let sld = if version.starts_with("1.3") { "&SLD_VERSION=1.1.0" } else { "" };
    let version = version.to_string();
    Some(move |layer: &str| Legend {
        url: with_query(
            &get,
            &format!("SERVICE=WMS&VERSION={version}&REQUEST=GetLegendGraphic&LAYER={}&FORMAT={}{sld}", encode(layer), encode(format)),
        ),
        ..Legend::default()
    })
}

/// Percent-encodes a query value.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' | b',' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// WMTS

/// The scale denominator of Web Mercator zoom 0 for 256-pixel tiles (OGC's 0.28 mm pixels).
const Z0_SCALE: f64 = 559_082_264.028_717_8;

/// A tile matrix set's zoom levels, when it is Web Mercator's own pyramid: each matrix's
/// identifier and its zoom.
fn mercator_matrices(tms: &Node) -> Option<Vec<(String, u8)>> {
    let crs = child_text(tms, "SupportedCRS")?;
    if !is_web_mercator(&crs) {
        return None;
    }
    let mut out = Vec::new();
    for m in children(tms, "TileMatrix") {
        let id = child_text(&m, "Identifier")?;
        let sd = child_text(&m, "ScaleDenominator")?.parse::<f64>().ok()?;
        let w = child_text(&m, "TileWidth").and_then(|t| t.parse::<u32>().ok()).unwrap_or(256);
        // Zoom from the scale: a pyramid of 512 px tiles has half the scale denominator of a
        // 256 px one at the same zoom.
        let z = (Z0_SCALE / sd * 256.0 / f64::from(w)).log2();
        let zr = z.round();
        if (z - zr).abs() > 0.02 || !(0.0..=30.0).contains(&zr) {
            return None;
        }
        // The pyramid's corner must be Web Mercator's.
        let corner: Vec<f64> = child_text(&m, "TopLeftCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
        let ok = |a: f64, b: f64| (a.abs() - b).abs() < 1.0;
        if corner.len() != 2 || !corner.iter().all(|c| ok(*c, 20_037_508.342_789_244)) {
            return None;
        }
        out.push((id, zr as u8));
    }
    (!out.is_empty()).then_some(out)
}

/// The zooms a WMTS layer's tiles are at in its Web Mercator tile matrix set `set` (of `sets`,
/// each matrix's identifier and zoom): its matrices', or only those its link's
/// `TileMatrixSetLimits` names when it gives them (WMTS 1.0.0 §7.2.4.6.3).
fn wmts_zooms(layer: &Node, set: &str, sets: &[(String, Vec<(String, u8)>)]) -> Option<(u8, u8)> {
    let matrices = &sets.iter().find(|(id, _)| id == set)?.1;
    children(layer, "TileMatrixSetLink").find(|l| child_text(l, "TileMatrixSet").as_deref() == Some(set))?;
    let limited = wmts_limits(layer, set);
    let zooms = matrices.iter().filter(|(id, _)| limited.is_empty() || limited.contains(id)).map(|(_, z)| *z);
    let (lo, hi) = zooms.fold((u8::MAX, 0), |(lo, hi), z| (lo.min(z), hi.max(z)));
    (lo <= hi.min(24)).then_some((lo, hi.min(24)))
}

/// The tile matrices of `set` a WMTS layer's link limits it to (its `TileMatrixSetLimits`);
/// none when it doesn't.
fn wmts_limits(layer: &Node, set: &str) -> Vec<String> {
    children(layer, "TileMatrixSetLink")
        .find(|l| child_text(l, "TileMatrixSet").as_deref() == Some(set))
        .and_then(|link| child(&link, "TileMatrixSetLimits"))
        .map(|l| children(&l, "TileMatrixLimits").filter_map(|m| child_text(&m, "TileMatrix")).collect())
        .unwrap_or_default()
}

/// A tile matrix as a WMTS document gives it, its corner in the order written.
struct RawMatrix {
    id: String,
    scale: f64,
    corner: (f64, f64),
    tile: (u32, u32),
    size: (u32, u32),
}

/// The most `TileMatrix` entries read of a tile matrix set in another system.
const MAX_RAW_MATRICES: usize = 256;

/// A tile matrix set in another system than Web Mercator that RustGIS can draw (#769): its EPSG
/// code and its matrices RustGIS can draw, coarsest first.
fn native_matrices(tms: &Node) -> Option<(u16, crate::raster::Crs, Vec<RawMatrix>)> {
    let name = child_text(tms, "SupportedCRS")?;
    let code = warp::epsg_of(&name)?;
    let system = warp::usable(code)?;
    let unit = warp::metres_per_unit(code);
    let mut out = Vec::new();
    // (In any order, up to `MAX_RAW_MATRICES` read: a real set has a few dozen.)
    for m in children(tms, "TileMatrix").take(MAX_RAW_MATRICES) {
        // One that can't be read or drawn is left out, not the set; only one RustGIS can draw
        // counts towards `MAX_MATRICES`.
        if let Some(raw) = raw_matrix(&m)
            && warp::Matrix::from_scale(raw.id.clone(), raw.scale, unit, raw.corner, raw.tile, raw.size).is_some()
        {
            out.push(raw);
        }
    }
    // Coarsest first. (Each layer keeps those its limits name, at most `MAX_MATRICES`; the
    // corners' order is settled per layer, against its area.)
    out.sort_by(|a, b| b.scale.total_cmp(&a.scale));
    (!out.is_empty()).then_some((u16::try_from(code).ok()?, system, out))
}

/// A `TileMatrix` as the document gives it, if it gives all a matrix needs.
fn raw_matrix(m: &Node) -> Option<RawMatrix> {
    let n = |k: &str| child_text(m, k).and_then(|t| t.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let u = |k: &str| child_text(m, k).and_then(|t| t.trim().parse::<u32>().ok()).filter(|v| *v > 0);
    let corner: Vec<f64> = child_text(m, "TopLeftCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
    let [a, b] = corner.as_slice() else { return None };
    Some(RawMatrix {
        id: child_text(m, "Identifier")?,
        scale: n("ScaleDenominator").filter(|v| *v > 0.0)?,
        corner: (*a, *b),
        tile: (u("TileWidth")?, u("TileHeight")?),
        size: (u("MatrixWidth")?, u("MatrixHeight")?),
    })
}

/// Past `MAX_MATRICES` the middle of `ms` (coarsest first) goes, the coarsest half kept for a
/// wide view and the finest half for a close one.
fn keep_matrices<T>(ms: &mut Vec<T>) {
    let (coarse, len) = (warp::MAX_MATRICES / 2, ms.len());
    if len > warp::MAX_MATRICES {
        ms.drain(coarse..len - (warp::MAX_MATRICES - coarse));
    }
}

fn wmts(url: &str, root: &Node) -> Service {
    let title = child(root, "ServiceIdentification").and_then(|s| child_text(&s, "Title")).unwrap_or_default();
    let mut service = Service { kind: "WMTS".into(), title, ..Service::default() };
    let Some(contents) = child(root, "Contents") else { return service };
    // Tile matrix sets that are Web Mercator pyramids, with a zoom per matrix identifier.
    let sets: Vec<(String, Vec<(String, u8)>)> =
        children(&contents, "TileMatrixSet").filter_map(|t| Some((child_text(&t, "Identifier")?, mercator_matrices(&t)?))).collect();
    // Others in a system RustGIS can transform, drawn warped into the map's tiles (#769).
    let natives: Vec<(String, u16, crate::raster::Crs, bool, Vec<RawMatrix>)> = children(&contents, "TileMatrixSet")
        .filter_map(|t| {
            let id = child_text(&t, "Identifier")?;
            let crs84 = child_text(&t, "SupportedCRS").is_some_and(|c| warp::is_crs84(&c));
            let (code, system, ms) = native_matrices(&t)?;
            Some((id, code, system, crs84, ms))
        })
        .collect();
    let kvp = root
        .descendants()
        .find(|n| n.is_element() && local(n) == "GetTile")
        .and_then(|g| g.descendants().find(|n| n.is_element() && local(n) == "Get"))
        .and_then(|g| href(&g))
        .and_then(|h| resolve(url, &h))
        .map(|h| endpoint(&h))
        .unwrap_or_else(|| endpoint(url));
    let (mut skipped, mut too_long, mut long_times) = (0, 0, 0);
    let limit = read_limit(kvp.len());
    let left = children(&contents, "Layer").count().saturating_sub(limit);
    if left > 0 {
        note_past_read_limit(&mut service, left, "layers", limit);
        note_copied_addresses(&mut service, kvp.len(), limit);
    }
    for layer in children(&contents, "Layer").take(limit) {
        let Some(name) = child_text(&layer, "Identifier") else { continue };
        let title = child_text(&layer, "Title").unwrap_or_else(|| name.clone());
        let default_style = children(&layer, "Style").find(|s| s.attribute("isDefault") == Some("true")).or_else(|| child(&layer, "Style"));
        let style = default_style.and_then(|s| child_text(&s, "Identifier")).unwrap_or_else(|| "default".into());
        // Its default style's legends (WMTS 1.0.0 §7.1.1.1.1), each for the scales it gives.
        // The first [`MAX_LEGENDS`] it can show are kept; those it can't, and those past them,
        // are lost (counted, not held).
        let (mut legends, mut legends_left_out) = (Vec::new(), 0usize);
        for l in default_style.iter().flat_map(|s| children(s, "LegendURL")) {
            let shown =
                legend_format(l.attribute("format")).then(|| href(&l).and_then(|h| resolve(url, &h)).filter(|h| is_web(h))).flatten();
            match shown {
                Some(url) if legends.len() < MAX_LEGENDS => legends.push(Legend {
                    url,
                    min_scale: scale_attr(&l, "minScaleDenominator"),
                    max_scale: scale_attr(&l, "maxScaleDenominator"),
                }),
                _ => legends_left_out += 1,
            }
        }
        let linked: Vec<String> = children(&layer, "TileMatrixSetLink").filter_map(|l| child_text(&l, "TileMatrixSet")).collect();
        let bbox = child(&layer, "WGS84BoundingBox").and_then(|b| {
            let lo: Vec<f64> = child_text(&b, "LowerCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
            let hi: Vec<f64> = child_text(&b, "UpperCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
            lonlat_box(*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?)
        });
        // A Web Mercator set whose matrix identifiers are a fixed prefix then the zoom, drawn as
        // it is; else a set in another system, warped.
        let mercator = sets.iter().filter(|(id, _)| linked.contains(id)).find_map(|(set, matrices)| {
            let prefix = matrices.iter().find_map(|(id, z)| id.strip_suffix(&z.to_string()).map(str::to_string));
            let consistent = prefix.as_ref().is_some_and(|p| matrices.iter().all(|(id, z)| *id == format!("{p}{z}")));
            prefix.filter(|_| consistent).map(|p| (set.clone(), p))
        });
        let native = match mercator {
            Some(_) => None,
            None => natives.iter().filter(|n| linked.contains(&n.0)).find_map(|(set, code, system, crs84, raw)| {
                let geographic = system.is_geographic();
                let area = bbox.and_then(|b| warp::native_box(&*warp::transformer(u32::from(*code))?, b));
                // Only the matrices the layer's link limits it to (WMTS 1.0.0 §7.2.4.6.3), when it does.
                let limited = wmts_limits(&layer, set);
                let mut raw: Vec<&RawMatrix> = raw.iter().filter(|m| limited.is_empty() || limited.contains(&m.id)).collect();
                keep_matrices(&mut raw);
                let unit = warp::metres_per_unit(u32::from(*code));
                let first = raw.first()?;
                let m = warp::Matrix::from_scale(first.id.clone(), first.scale, unit, first.corner, first.tile, first.size)?;
                let span = (m.cell * f64::from(m.tile_w) * f64::from(m.cols), m.cell * f64::from(m.tile_h) * f64::from(m.rows));
                // In the order of the system's axes as EPSG defines them (WMTS 1.0.0 §6.1). A
                // geographic corner is often written longitude first anyway: one whose first number
                // can't be a latitude is so; one whose numbers could be either is read longitude
                // first only when its matrix, read in EPSG's order, misses the layer and read the
                // other way doesn't. For a system newer than RustGIS's table, the order whose
                // matrix covers more of the layer, else latitude first in a geographic system.
                let swap = !*crs84
                    && match epsg_north_first(*system) {
                        Some(_) if geographic && first.corner.0.abs() > 90.0 => false,
                        // Read the other way only when EPSG's reading misses the layer altogether
                        // and that one doesn't: a correct corner is kept, however the other covers.
                        Some(north) if geographic => match warp::corner_coverage(first.corner, span, area) {
                            Some((east, north_cov)) => {
                                let (kept, other) = if north { (north_cov, east) } else { (east, north_cov) };
                                if kept <= 0.0 && other > 0.0 { !north } else { north }
                            }
                            None => north,
                        },
                        Some(north) => north,
                        None => warp::corner_north_first(first.corner, span, area).unwrap_or(geographic),
                    };
                let matrices: Vec<warp::Matrix> = raw
                    .iter()
                    .filter_map(|m| {
                        let corner = if swap { (m.corner.1, m.corner.0) } else { m.corner };
                        warp::Matrix::from_scale(m.id.clone(), m.scale, unit, corner, m.tile, m.size)
                    })
                    .collect();
                (!matrices.is_empty())
                    .then(|| (set.clone(), warp::Warp { epsg: *code, grid: warp::Grid::Tiles(matrices), area: bbox, systems: Vec::new() }))
            }),
        };
        let (set, matrix, row, col) = match (&mercator, &native) {
            (Some((set, prefix)), _) => (set.clone(), format!("{prefix}{{z}}"), "{y}", "{x}"),
            (None, Some((set, _))) => (set.clone(), "{nm}".to_string(), "{nrow}", "{ncol}"),
            (None, None) => {
                skipped += 1;
                continue;
            }
        };
        let set = &set;
        // A time dimension: the template with `{Time}` is preferred, which takes the time asked
        // for (its default otherwise); without one, a template with no `{Time}` is.
        // Its default: the one given, else the last time its values list (a range's end); with
        // neither, the layer is drawn without a time.
        let time = children(&layer, "Dimension")
            .find(|d| child_text(d, "Identifier").is_some_and(|i| i.eq_ignore_ascii_case("time")))
            .and_then(|d| {
                layer_time(
                    child_text(&d, "Default").as_deref(),
                    last(children(&d, "Value").map(|v| text_of(&v)).collect(), MAX_TIMES_READ),
                    checked_time,
                    false,
                )
            });
        let templates: Vec<String> = children(&layer, "ResourceURL")
            .filter(|r| r.attribute("resourceType") == Some("tile"))
            .filter(|r| {
                let f = r.attribute("format").unwrap_or("");
                !f.contains("pbf") && !f.contains("mvt")
            })
            .filter_map(|r| r.attribute("template").and_then(|t| resolve(url, t)))
            .collect();
        let timed = |t: &&String| t.contains("{Time}");
        let resource =
            if time.is_some() { templates.iter().find(timed).or_else(|| templates.first()) } else { templates.iter().find(|t| !timed(t)) }
                .cloned();
        // A `{Time}` the layer has no dimension for can't be filled.
        let time = time.filter(|_| resource.as_ref().is_none_or(|t| t.contains("{Time}")));
        let template = match resource {
            Some(t) => t
                .replace("{TileMatrixSet}", set)
                .replace("{Style}", &style)
                .replace("{TileMatrix}", &matrix)
                .replace("{TileRow}", row)
                .replace("{TileCol}", col),
            None => {
                let format =
                    children(&layer, "Format").map(|f| text_of(&f)).find(|f| f.starts_with("image/")).unwrap_or_else(|| "image/png".into());
                let get = with_query(
                    &kvp,
                    &format!(
                        "SERVICE=WMTS&REQUEST=GetTile&VERSION=1.0.0&LAYER={}&STYLE={}&TILEMATRIXSET={}&TILEMATRIX={matrix}&TILEROW={row}&TILECOL={col}&FORMAT={}",
                        encode(&name),
                        encode(&style),
                        encode(set),
                        encode(&format)
                    ),
                );
                if time.is_some() { format!("{get}&TIME={{Time}}") } else { get }
            }
        };
        let template = match &native {
            Some((_, w)) => w.address(&template),
            None => template,
        };
        // An address in another system no longer than a tile layer keeps (a set of a great many
        // matrices, in its fragment).
        if native.is_some() && template.len() > MAX_ADDRESS {
            too_long += 1;
            continue;
        }
        long_times += usize::from(time.as_ref().is_some_and(|t| t.cut > 0));
        service.layers.push(ServiceLayer {
            // A Web Mercator set's own zooms, else those a warped set's matrices make (#769).
            zooms: wmts_zooms(&layer, set, &sets).or_else(|| native.as_ref().and_then(|(_, w)| w.zooms())),
            name,
            title,
            offer: Offer::Tiles { template },
            bbox,
            tilesets: None,
            time,
            feature_info: None,
            legends,
            legends_left_out,
        });
    }
    cut_listing(&mut service);
    if skipped > 0 {
        service.notes.push(format!("{skipped} layers have no tile matrix set RustGIS can draw and are left out"));
    }
    if too_long > 0 {
        service.notes.push(format!(
            "{too_long} layers in another coordinate system are left out: their addresses are longer than {MAX_ADDRESS} bytes"
        ));
    }
    if long_times > 0 {
        service.notes.push(long_times_note(long_times));
    }
    service
}

// ---------------------------------------------------------------------------------------------
// WFS

/// The output formats an `outputFormat` parameter lists among `scope`'s nodes.
fn output_formats<'a, 'i: 'a>(scope: impl Iterator<Item = Node<'a, 'i>>) -> Vec<String> {
    scope
        .filter(|n| {
            n.is_element() && local(n) == "Parameter" && n.attribute("name").is_some_and(|a| a.eq_ignore_ascii_case("outputFormat"))
        })
        .flat_map(|p| p.descendants().filter(|v| v.is_element() && local(v) == "Value").map(|v| text_of(&v)).collect::<Vec<_>>())
        .collect()
}

/// Whether a coordinate system code is OGC's CRS84 (longitude/latitude by definition).
fn is_crs84(code: &str) -> bool {
    let c = code.to_ascii_uppercase();
    c.contains("CRS84") || c.contains("CRS:84")
}

fn wfs(url: &str, root: &Node) -> Service {
    let title =
        child(root, "ServiceIdentification").or_else(|| child(root, "Service")).and_then(|s| child_text(&s, "Title")).unwrap_or_default();
    let mut service = Service { kind: "WFS".into(), title, ..Service::default() };
    let version = root.attribute("version").unwrap_or("1.1.0");
    // GetFeature's address: an `xlink:href` (WFS 1.1, 2.0) or an `onlineResource` attribute
    // (WFS 1.0); the capabilities address when the document gives no web address.
    let get = root
        .descendants()
        .find(|n| {
            n.is_element()
                && matches!(local(n), "Operation" | "GetFeature")
                && (local(n) == "GetFeature" || n.attribute("name") == Some("GetFeature"))
        })
        .and_then(|g| g.descendants().find(|n| n.is_element() && local(n) == "Get"))
        .and_then(|g| href(&g).or_else(|| g.attribute("onlineResource").map(str::to_string)))
        .and_then(|h| resolve(url, &h))
        .map(|h| endpoint(&h))
        .unwrap_or_else(|| endpoint(url));
    // The GeoJSON output format the server names (GetFeature's, else the service-wide list);
    // `application/json` when it lists none.
    let formats: Vec<String> = {
        let op = root.descendants().find(|n| n.is_element() && local(n) == "Operation" && n.attribute("name") == Some("GetFeature"));
        let in_op = output_formats(op.iter().flat_map(|o| o.descendants()));
        if in_op.is_empty() { output_formats(root.descendants()) } else { in_op }
    };
    let json = if formats.is_empty() {
        Some("application/json".to_string())
    } else {
        formats.iter().find(|f| f.to_ascii_lowercase().contains("json")).cloned()
    };
    let Some(json) = json else {
        service.notes.push("the service offers no GeoJSON output, so its feature types can't be added".into());
        return service;
    };
    // Keep a non-empty `sortBy` the user put in the service address unless GetFeature already sets one.
    let sort_by = wfs_sort_param(url).filter(|_| query_value(&get, "sortby").is_none() && wfs_sort_param(&get).is_none());
    let Some(list) = child(root, "FeatureTypeList") else { return service };
    let per_layer = get.len() + json.len() + sort_by.map_or(0, |s| s.len() + 1);
    let limit = read_limit(per_layer);
    let left = children(&list, "FeatureType").count().saturating_sub(limit);
    if left > 0 {
        note_past_read_limit(&mut service, left, "feature types", limit);
        note_copied_addresses(&mut service, per_layer, limit);
    }
    // Types whose own systems RustGIS doesn't read, and the first of those systems.
    let mut unread: (usize, Option<String>) = (0, None);
    for ft in children(&list, "FeatureType").take(limit) {
        let Some(name) = child_text(&ft, "Name") else { continue };
        let title = child_text(&ft, "Title").unwrap_or_else(|| name.clone());
        let bbox = child(&ft, "WGS84BoundingBox")
            .and_then(|b| {
                let lo: Vec<f64> = child_text(&b, "LowerCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                let hi: Vec<f64> = child_text(&b, "UpperCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                lonlat_box(*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?)
            })
            .or_else(|| {
                let b = child(&ft, "LatLongBoundingBox")?;
                let f = |k: &str| b.attribute(k).and_then(|t| t.parse::<f64>().ok());
                lonlat_box(f("minx")?, f("miny")?, f("maxx")?, f("maxy")?)
            });
        // CRS84 when the type offers it: longitude first by definition. Otherwise EPSG:4326 (MapServer
        // refuses a CRS84 the type doesn't list), which every server tried in #1053 answered
        // longitude first; deegree answers latitude first when asked in the URN form instead. The
        // `crs` an answer names doesn't tell the order (GeoServer names its longitude-first GeoJSON
        // `urn:ogc:def:crs:EPSG::4326`), so an answer is turned round only when its positions miss
        // the type's bounds and fit them turned (`fix_axes`).
        let crs84 = ft.children().any(|c| {
            c.is_element() && matches!(local(&c), "DefaultCRS" | "OtherCRS" | "DefaultSRS" | "OtherSRS" | "SRS") && is_crs84(&text_of(&c))
        });
        // The type's own system first, when it is a projected one RustGIS reads (#2032): asked
        // as `EPSG:<code>`, east first at the servers tried, and its answer judged against the
        // type's bounds (`place_answer`). A system RustGIS doesn't read is asked as above, and said.
        let default =
            ft.children().find(|c| c.is_element() && matches!(local(c), "DefaultCRS" | "DefaultSRS" | "SRS")).map(|c| text_of(&c));
        // By its canonical code: an alias (`EPSG:102100`) is asked as the system's own (3857), as
        // ArcGIS's `outSR` is.
        let own = default.as_deref().and_then(projected_system).map(|(_, crs)| format!("EPSG:{}", crs.epsg()));
        // Said too: a projected one RustGIS reads but by a name it can't ask a server in (an
        // `ESRI:` code, a WKT); a geographic one is asked as longitude/latitude anyway.
        if own.is_none()
            && let Some(d) = default.as_deref().map(str::trim)
            && !is_crs84(d)
            && unread_default(d)
        {
            unread.0 += 1;
            unread.1.get_or_insert_with(|| d.to_string());
        }
        let srs = own.as_deref().unwrap_or(if crs84 { "urn:ogc:def:crs:OGC:1.3:CRS84" } else { "EPSG:4326" });
        // WFS 2.0 names the type and the count differently.
        let query = if version.starts_with('2') {
            format!(
                "SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES={}&OUTPUTFORMAT={}&SRSNAME={srs}&COUNT={FEATURE_LIMIT}",
                encode(&name),
                encode(&json)
            )
        } else {
            let v = if version.starts_with("1.0") { "1.0.0" } else { "1.1.0" };
            format!(
                "SERVICE=WFS&VERSION={v}&REQUEST=GetFeature&TYPENAME={}&OUTPUTFORMAT={}&SRSNAME={srs}&MAXFEATURES={FEATURE_LIMIT}",
                encode(&name),
                encode(&json)
            )
        };
        let url = with_wfs_sort(with_query(&get, &query), sort_by);
        service.layers.push(ServiceLayer {
            zooms: None,
            name,
            title,
            offer: Offer::Features { url },
            bbox,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    }
    if let (n, Some(first)) = unread {
        let which = if n == 1 { "1 feature type is".to_string() } else { format!("{n} feature types are") };
        service.notes.push(format!(
            "{which} asked for in longitude/latitude, converted by the server: RustGIS can't ask for {} own system ({}{})",
            if n == 1 { "its" } else { "their" },
            if n == 1 { "" } else { "the first: " },
            clip_code(&first)
        ));
    }
    cut_listing(&mut service);
    service
}

/// A system's code as a note shows it: at most 80 characters.
fn clip_code(code: &str) -> String {
    if code.chars().count() <= 80 { code.to_string() } else { format!("{}…", code.chars().take(80).collect::<String>()) }
}

// ---------------------------------------------------------------------------------------------
// Features over an area

/// Whether an address's path ends in `/items` (an OGC API collection's), in any case.
fn ends_with_items(path: &str) -> bool {
    let p = path.trim_end_matches('/');
    p.len() >= 6 && p.get(p.len() - 6..).is_some_and(|tail| tail.eq_ignore_ascii_case("/items"))
}

/// Query parameters that already filter a request by place or by feature, or that name another
/// coordinate system for a box (OGC API's `bbox-crs`): an address carrying one is left as it is.
const SPATIAL_KEYS: [&str; 7] = ["bbox", "bbox-crs", "filter", "cql_filter", "featureid", "resourceid", "geometry"];

/// An [`Offer::Features`] address that asks only for the features crossing a longitude/latitude
/// `area` (west, south, east, north), in each service's own terms:
/// - a WFS 1.1 or 2.0 GetFeature: `BBOX` in CRS84 (longitude first) when its `SRSNAME` is
///   CRS84, else in `urn:ogc:def:crs:EPSG::4326`, latitude first as that URN fixes (a bare
///   `EPSG:4326` is read either way by different servers);
/// - an ArcGIS layer's query: an envelope in EPSG:4326 that the features intersect;
/// - an OGC API collection's items: `bbox`, longitude first by the standard (its `next` links
///   keep it).
///
/// `None` when the request can't carry the box: a WFS 1.0 GetFeature (its `BBOX` is in the
/// type's own coordinate system, which its capabilities may not give as longitude/latitude), an
/// address that already filters, or an area across the antimeridian or off the globe.
pub fn features_in_area(url: &str, area: [f64; 4]) -> Option<String> {
    let [w, s, e, n] = area;
    let lon = |x: f64| (-180.0..=180.0).contains(&x);
    let lat = |y: f64| (-90.0..=90.0).contains(&y);
    if !(lon(w) && lon(e) && lat(s) && lat(n) && w <= e && s <= n) {
        return None;
    }
    if SPATIAL_KEYS.iter().any(|k| query_value(url, k).is_some()) {
        return None;
    }
    let is = |key: &str, value: &str| query_value(url, key).is_some_and(|v| v.eq_ignore_ascii_case(value));
    let q = if is("service", "wfs") && is("request", "getfeature") {
        if query_value(url, "version").is_none_or(|v| v.starts_with("1.0")) {
            return None;
        }
        if query_value(url, "srsname").is_some_and(is_crs84) {
            format!("BBOX={w},{s},{e},{n},urn:ogc:def:crs:OGC:1.3:CRS84")
        } else {
            format!("BBOX={s},{w},{n},{e},urn:ogc:def:crs:EPSG::4326")
        }
    } else if is_arcgis_query(url) {
        format!("geometry={w},{s},{e},{n}&geometryType=esriGeometryEnvelope&inSR=4326&spatialRel=esriSpatialRelIntersects")
    } else if ends_with_items(base(url)) {
        format!("bbox={w},{s},{e},{n}")
    } else {
        return None;
    };
    Some(with_query(url, &q))
}

// ---------------------------------------------------------------------------------------------
// WCS

/// The largest side, in pixels, of a coverage asked for (GetCoverage scales it to fit).
pub const COVERAGE_MAX_PIXELS: u32 = 2048;

/// A WCS coverage: what DescribeCoverage and GetCoverage need.
#[derive(Clone, Debug, PartialEq)]
pub struct Coverage {
    /// The service's address for its requests (the capabilities' GetCoverage address).
    pub endpoint: String,
    /// The protocol asked in: `2.0.1` or `1.0.0` (a WCS 1.1 service is asked in 1.0, which the
    /// common servers answer too, rather than 1.1's multipart answers).
    pub version: String,
    pub id: String,
    /// The output formats the capabilities list (WCS 2.0's `formatSupported`): one list for all
    /// of a document's coverages, which may be a great many.
    pub formats: std::sync::Arc<[String]>,
}

/// What DescribeCoverage says a coverage is: the GeoTIFF format to ask for, the names of its
/// longitude-like and latitude-like axes (WCS 2.0's subsets), and its longitude/latitude bounds
/// when they can be known without reprojecting.
#[derive(Clone, Debug, PartialEq)]
pub struct CoverageInfo {
    pub format: String,
    pub axes: Option<(String, String)>,
    pub bbox: Option<[f64; 4]>,
    /// The coverage's own system, when it is a projected one RustGIS reads: it is asked for in
    /// it, and resampled once, by the map (#2032).
    pub native: Option<CoverageSystem>,
}

/// A coverage's own projected system, as its description gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct CoverageSystem {
    pub crs: crate::raster::Crs,
    /// The system as the description names it (WCS 1.0's `CRS`).
    pub name: String,
    /// The coverage's envelope in it, east first: `[min x, min y, max x, max y]`.
    pub envelope: [f64; 4],
    /// WCS 2.0's axis labels, the east-west one first.
    pub axes: Option<(String, String)>,
    /// WCS 2.0's grid axis labels for the same axes (`i j`), east-west first, which scaling names
    /// ([`grid_labels`]); `None` when the grid gives no two labels, and the system's are used.
    pub grid_axes: Option<(String, String)>,
}

fn wcs(url: &str, root: &Node) -> Service {
    let title =
        child(root, "ServiceIdentification").or_else(|| child(root, "Service")).and_then(|s| child_text(&s, "Title")).unwrap_or_default();
    let doc_version = root.attribute("version").unwrap_or("1.0.0");
    let v2 = doc_version.starts_with('2');
    let version = if v2 { "2.0.1" } else { "1.0.0" };
    let mut service = Service { kind: "WCS".into(), title, ..Service::default() };
    if doc_version.starts_with("1.1") {
        service.notes.push("a WCS 1.1 service: its coverages are asked for in WCS 1.0".into());
    }
    // GetCoverage's address: an `ows:Operation` (1.1, 2.0) or a `GetCoverage` request's
    // `OnlineResource` (1.0); the capabilities address when the document gives no web address.
    let get = root
        .descendants()
        .find(|n| n.is_element() && (local(n) == "GetCoverage" || (local(n) == "Operation" && n.attribute("name") == Some("GetCoverage"))))
        .and_then(|g| g.descendants().find(|n| n.is_element() && local(n) == "Get"))
        .and_then(|g| href(&g).or_else(|| g.descendants().find(|n| n.is_element() && local(n) == "OnlineResource").and_then(|o| href(&o))))
        // MapServer escapes its `&` twice: `&amp;` is still there after the XML is read.
        .map(|h| h.replace("&amp;", "&"))
        .and_then(|h| resolve(url, &h))
        .map(|h| endpoint(&h))
        .unwrap_or_else(|| endpoint(url));
    let formats: std::sync::Arc<[String]> = root
        .descendants()
        .filter(|n| n.is_element() && matches!(local(n), "formatSupported" | "SupportedFormat"))
        .map(|n| text_of(&n))
        .filter(|f| !f.is_empty() && f.len() < 200)
        .take(64)
        .collect();
    let corners = |b: &Node| -> Option<[f64; 4]> {
        let lo: Vec<f64> = child_text(b, "LowerCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
        let hi: Vec<f64> = child_text(b, "UpperCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
        lonlat_box(*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?)
    };
    let mut add = |id: String, title: Option<String>, bbox: Option<[f64; 4]>| {
        let coverage =
            Coverage { endpoint: get.clone(), version: version.into(), id: id.clone(), formats: std::sync::Arc::clone(&formats) };
        service.layers.push(ServiceLayer {
            zooms: None,
            title: title.filter(|t| !t.is_empty()).unwrap_or_else(|| id.clone()),
            name: id,
            offer: Offer::Coverage(coverage),
            bbox,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    };
    let (mut n, mut left, mut long_ids) = (0, 0, 0);
    let limit = read_limit(get.len());
    // WCS 1.1 and 2.0: `CoverageSummary` (nested ones too), named by `CoverageId` or `Identifier`.
    for s in root.descendants().filter(|n| n.is_element() && local(n) == "CoverageSummary") {
        let Some(id) = child_text(&s, "CoverageId").or_else(|| child_text(&s, "Identifier")) else { continue };
        if id.len() > 500 {
            long_ids += 1;
            continue;
        }
        if n >= limit {
            left += 1;
            continue;
        }
        n += 1;
        let bbox = child(&s, "WGS84BoundingBox").and_then(|b| corners(&b));
        add(id, child_text(&s, "Title"), bbox);
    }
    // WCS 1.0: `CoverageOfferingBrief`, named by `name`, its bounds a `lonLatEnvelope`.
    for b in root.descendants().filter(|n| n.is_element() && local(n) == "CoverageOfferingBrief") {
        let Some(id) = child_text(&b, "name") else { continue };
        if id.len() > 500 {
            long_ids += 1;
            continue;
        }
        if n >= limit {
            left += 1;
            continue;
        }
        n += 1;
        let bbox = child(&b, "lonLatEnvelope").and_then(|e| {
            let pos: Vec<f64> = children(&e, "pos")
                .flat_map(|p| text_of(&p).split_whitespace().filter_map(|t| t.parse().ok()).collect::<Vec<f64>>())
                .collect();
            lonlat_box(*pos.first()?, *pos.get(1)?, *pos.get(2)?, *pos.get(3)?)
        });
        add(id, child_text(&b, "label"), bbox);
    }
    cut_listing(&mut service);
    if left > 0 {
        note_past_read_limit(&mut service, left, "coverages", limit);
        note_copied_addresses(&mut service, get.len(), limit);
    }
    if long_ids > 0 {
        service.notes.push(format!("{long_ids} coverages are left out: their identifiers are longer than 500 bytes"));
    }
    service
}

/// The DescribeCoverage request of a coverage.
pub fn describe_coverage_url(c: &Coverage) -> String {
    let q = if c.version.starts_with('2') {
        format!("SERVICE=WCS&VERSION={}&REQUEST=DescribeCoverage&COVERAGEID={}", c.version, encode(&c.id))
    } else {
        format!("SERVICE=WCS&VERSION=1.0.0&REQUEST=DescribeCoverage&COVERAGE={}", encode(&c.id))
    };
    with_query(&c.endpoint, &q)
}

/// The GeoTIFF format among those offered: one naming TIFF (`image/tiff`, `GeoTIFF`,
/// `GEOTIFF_INT16`), else `image/tiff`.
fn tiff_format<'a>(offered: impl IntoIterator<Item = &'a str>) -> String {
    offered.into_iter().find(|f| f.to_ascii_lowercase().contains("tif")).unwrap_or("image/tiff").to_string()
}

/// Which of a coverage's axes, by their labels, runs east-west and which north-south: by name
/// (`Long`/`Lat`, `x`/`y`, `E`/`N`), else in the order given (latitude first for EPSG:4326).
fn lonlat_axes(labels: &[&str], srs: &str) -> Option<(String, String)> {
    let (a, b) = (*labels.first()?, *labels.get(1)?);
    let ok = |s: &str| !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    if !ok(a) || !ok(b) {
        return None;
    }
    let is_lat = |s: &str| matches!(s.to_ascii_lowercase().as_str(), "lat" | "latitude" | "y" | "n" | "north" | "northing");
    let is_lon = |s: &str| matches!(s.to_ascii_lowercase().as_str(), "long" | "lon" | "longitude" | "x" | "e" | "east" | "easting");
    Some(if is_lon(a) || is_lat(b) {
        (a.to_string(), b.to_string())
    } else if is_lat(a) || is_lon(b) || srs.ends_with("/4326") || srs.ends_with(":4326") {
        (b.to_string(), a.to_string())
    } else {
        (a.to_string(), b.to_string())
    })
}

/// Reads a coverage's DescribeCoverage answer.
pub fn parse_describe(c: &Coverage, body: &[u8]) -> Result<CoverageInfo, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the coverage's description isn't UTF-8 text".to_string())?;
    let doc = xml(text, 1_000_000).map_err(|e| format!("the coverage's description: {e}"))?;
    let root = doc.root_element();
    if matches!(local(&root), "ServiceExceptionReport" | "ExceptionReport") {
        return Err(format!("the service answered with an error: {}", text_of(&root).chars().take(300).collect::<String>()));
    }
    if c.version.starts_with('2') {
        let Some(env) = root.descendants().find(|n| n.is_element() && local(n) == "Envelope") else {
            return Err(format!("{}: the description gives no envelope", c.id));
        };
        let srs = env.attribute("srsName").unwrap_or("").to_string();
        let labels_text = env.attribute("axisLabels").unwrap_or("").to_string();
        let labels: Vec<&str> = labels_text.split_whitespace().collect();
        let axes = lonlat_axes(&labels, &srs);
        let corner = |k: &str| -> Option<Vec<f64>> {
            let t = child_text(&env, k)?;
            Some(t.split_whitespace().filter_map(|v| v.parse().ok()).collect())
        };
        let s = srs.to_ascii_lowercase();
        let bbox = (|| {
            let (lo, hi) = (corner("lowerCorner")?, corner("upperCorner")?);
            let (lo0, lo1, hi0, hi1) = (*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?);
            // Which corner value is the longitude: by the axes' order in the labels; without
            // labels, EPSG:4326's own order (latitude first), CRS84's and others' longitude first.
            let lon_first = match &axes {
                Some((lon, _)) => labels.first() == Some(&lon.as_str()),
                None => !(s.ends_with("/4326") || s.ends_with(":4326")),
            };
            if s.ends_with("/4326") || s.ends_with(":4326") || s.contains("crs84") {
                if lon_first { lonlat_box(lo0, lo1, hi0, hi1) } else { lonlat_box(lo1, lo0, hi1, hi0) }
            } else if is_web_mercator(&srs) {
                let (w, so) = merc_to_lonlat(lo0, lo1);
                let (e, n) = merc_to_lonlat(hi0, hi1);
                lonlat_box(w, so, e, n)
            } else {
                None
            }
        })();
        let own = projected_system(&srs).and_then(|(_, crs)| {
            let (lo, hi) = (corner("lowerCorner")?, corner("upperCorner")?);
            let (lo0, lo1, hi0, hi1) = (*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?);
            let (a, b) = (labels.first()?.to_string(), labels.get(1)?.to_string());
            let ok = |s: &str| !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
            if !ok(&a) || !ok(&b) {
                return None;
            }
            // Labels naming east and north (`E N`) say the order; `x` and `y` don't (LV03 calls its
            // east axis Y, Gauss-Krüger its north axis X), so then EPSG's order of the system's
            // axes decides, and the names only when that isn't known.
            let north_first =
                north_first_labels(&a, &b, false).or_else(|| epsg_north_first(crs)).or_else(|| north_first_labels(&a, &b, true))?;
            let grid_axes = grid_labels(&root, [&a, &b], north_first);
            let (envelope, axes) = if north_first { ([lo1, lo0, hi1, hi0], (b, a)) } else { ([lo0, lo1, hi0, hi1], (a, b)) };
            Some(CoverageSystem { crs, name: srs.clone(), envelope: ordered(envelope)?, axes: Some(axes), grid_axes })
        });
        let bbox = bbox.or_else(|| own.as_ref().and_then(|o| lonlat_of(o.envelope, o.crs)));
        let native = root.descendants().find(|n| n.is_element() && local(n) == "nativeFormat").map(|n| text_of(&n));
        let offered: Vec<&str> =
            native.iter().map(String::as_str).filter(|f| !f.is_empty()).chain(c.formats.iter().map(String::as_str)).collect();
        return Ok(CoverageInfo { format: tiff_format(offered), axes, bbox, native: own });
    }
    // WCS 1.0: the formats it answers in, and its longitude/latitude envelope.
    let formats: Vec<String> = root
        .descendants()
        .filter(|n| n.is_element() && local(n) == "formats")
        .map(|n| text_of(&n))
        .filter(|f| !f.is_empty() && f.len() < 200)
        .take(64)
        .collect();
    if root.descendants().all(|n| !(n.is_element() && local(&n) == "CoverageOffering")) {
        return Err(format!("{}: not a coverage description", c.id));
    }
    let bbox = root.descendants().find(|n| n.is_element() && local(n) == "lonLatEnvelope").and_then(|e| {
        let pos: Vec<f64> =
            children(&e, "pos").flat_map(|p| text_of(&p).split_whitespace().filter_map(|t| t.parse().ok()).collect::<Vec<f64>>()).collect();
        lonlat_box(*pos.first()?, *pos.get(1)?, *pos.get(2)?, *pos.get(3)?)
    });
    // Its own system: its `nativeCRSs` (else its spatial domain's), when the spatial domain's
    // envelope is in it, written east first as WCS 1.0 has it.
    let own = (|| {
        let domain = root.descendants().find(|n| n.is_element() && local(n) == "spatialDomain")?;
        let envelopes: Vec<Node> = domain.descendants().filter(|n| n.is_element() && local(n) == "Envelope").take(16).collect();
        let srs_of = |e: &Node| e.attribute("srsName").unwrap_or("").trim().to_string();
        let native = root
            .descendants()
            .find(|n| n.is_element() && local(n) == "nativeCRSs")
            .map(|n| text_of(&n))
            .and_then(|t| t.split_whitespace().next().map(str::to_string));
        // The native system's envelope (MapServer writes one in EPSG:4326 first); without a
        // native system named, the first envelope in a projected one.
        // A system the server takes in requests and answers: listed among `requestResponseCRSs`,
        // or both `requestCRSs` and `responseCRSs`, when it lists any.
        // (Each list's codes as written, looked through until one names the system.)
        let listed = |kind: &str| -> Option<Vec<String>> {
            let lists: Vec<String> =
                root.descendants().filter(|n| n.is_element() && local(n) == kind).take(4096).map(|n| text_of(&n)).collect();
            (!lists.is_empty()).then(|| lists.iter().flat_map(|t| t.split_whitespace().take(4096)).map(str::to_string).collect())
        };
        let (both, request, response) = (listed("requestResponseCRSs"), listed("requestCRSs"), listed("responseCRSs"));
        let names = |list: &Option<Vec<String>>, crs: crate::raster::Crs| {
            list.as_ref().is_some_and(|l| l.iter().any(|c| projected_system(c).is_some_and(|(_, found)| found == crs)))
        };
        let takes = |crs: crate::raster::Crs| match (&both, &request, &response) {
            (None, None, None) => true,
            _ => names(&both, crs) || (names(&request, crs) && names(&response, crs)),
        };
        let (env, (n, crs)) = match native {
            Some(name) => {
                let (n, crs) = projected_system(&name)?;
                (envelopes.into_iter().find(|e| projected_system(&srs_of(e)).map(|(_, c)| c) == Some(crs))?, (n, crs))
            }
            None => envelopes.into_iter().find_map(|e| projected_system(&srs_of(&e)).map(|found| (e, found)))?,
        };
        if !takes(crs) {
            return None;
        }
        let name = format!("EPSG:{n}");
        let pos: Vec<f64> = children(&env, "pos")
            .flat_map(|p| text_of(&p).split_whitespace().filter_map(|t| t.parse().ok()).collect::<Vec<f64>>())
            .collect();
        let envelope = ordered([*pos.first()?, *pos.get(1)?, *pos.get(2)?, *pos.get(3)?])?;
        Some(CoverageSystem { crs, name, envelope, axes: None, grid_axes: None })
    })();
    let bbox = bbox.or_else(|| own.as_ref().and_then(|o| lonlat_of(o.envelope, o.crs)));
    Ok(CoverageInfo { format: tiff_format(formats.iter().map(String::as_str)), axes: None, bbox, native: own })
}

/// A WCS 2.0 coverage's grid axis labels (its `RectifiedGrid`'s), the east-west one first, for
/// the system axes the envelope labels `env` name in its order (`north_first` when its first is
/// the north one). A grid axis goes with the system axis its offset vector runs along, else the
/// one of the same name (rasdaman repeats them), else the grid's first axis is the east one (its
/// columns, as GeoServer's `i`). Scaling must name grid axes, so the grid's labels are used
/// whenever it has two; `None` when it doesn't.
fn grid_labels(root: &Node, env: [&str; 2], north_first: bool) -> Option<(String, String)> {
    let grid = root.descendants().find(|n| n.is_element() && local(n) == "RectifiedGrid")?;
    let text = child_text(&grid, "axisLabels").or_else(|| grid.attribute("axisLabels").map(str::to_string))?;
    let labels: Vec<&str> = text.split_whitespace().collect();
    let ok = |s: &str| !s.is_empty() && s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    let [l0, l1] = labels[..] else { return None };
    if !ok(l0) || !ok(l1) {
        return None;
    }
    // The system axis each offset vector runs along: its larger component.
    let along = |v: &Node| -> Option<usize> {
        let c: Vec<f64> = text_of(v).split_whitespace().filter_map(|t| t.parse().ok()).collect();
        let (x, y) = (c.first()?.abs(), c.get(1)?.abs());
        (x != y).then_some(usize::from(y > x))
    };
    // The grid's labels in the envelope's axis order: by the direction each offset vector runs
    // (what places the grid), else by name, else the grid's first axis runs east-west.
    let offsets: Option<Vec<usize>> = children(&grid, "offsetVector").take(3).map(|v| along(&v)).collect();
    let in_order = match offsets.as_deref() {
        Some([0, 1]) => [l0, l1],
        Some([1, 0]) => [l1, l0],
        _ if [l0, l1] == env => [l0, l1],
        _ if [l1, l0] == env => [l1, l0],
        _ => return Some((l0.to_string(), l1.to_string())),
    };
    let [first, second] = in_order;
    Some(if north_first { (second.to_string(), first.to_string()) } else { (first.to_string(), second.to_string()) })
}

/// The projected system a WCS GetCoverage address asks its coverage in, when the address says
/// one (WCS 2.0's `OUTPUTCRS`, WCS 1.0's `RESPONSE_CRS`, else its `CRS`): a GeoTIFF answer that
/// doesn't say its system is read in it. `None` for longitude/latitude, a system RustGIS doesn't
/// read, and any other address.
pub fn coverage_request_system(url: &str) -> Option<crate::raster::Crs> {
    let decoded = |v: &str| v.replace("%3A", ":").replace("%3a", ":").replace("%2F", "/").replace("%2f", "/");
    let named = coverage_request_named(url).map(decoded)?;
    projected_system(&named).map(|(_, crs)| crs)
}

/// The system a WCS GetCoverage address names, as written: WCS 2.0's `OUTPUTCRS`, WCS 1.0's
/// `RESPONSE_CRS`, else its `CRS`. `None` for an address naming none, and any other address.
fn coverage_request_named(url: &str) -> Option<&str> {
    let is = |key: &str, value: &str| query_value(url, key).is_some_and(|v| v.eq_ignore_ascii_case(value));
    if !(is("service", "wcs") && is("request", "getcoverage")) {
        return None;
    }
    // An empty value names nothing.
    ["outputcrs", "response_crs", "crs"].iter().find_map(|k| query_value(url, k).filter(|v| !v.trim().is_empty()))
}

/// Whether a WCS GetCoverage address names the system it asks its coverage in at all (as
/// [`coverage_request_system`] reads it), whichever system that is.
pub fn coverage_request_names_system(url: &str) -> bool {
    coverage_request_named(url).is_some()
}

/// Whether a coverage's axis labels name the north-south axis first (`N E`), the east-west one
/// first, or neither; with `xy`, `x` and `y` count as east and north too.
fn north_first_labels(a: &str, b: &str, xy: bool) -> Option<bool> {
    let is_north = |s: &str| {
        let s = s.to_ascii_lowercase();
        matches!(s.as_str(), "n" | "north" | "northing") || (xy && s == "y")
    };
    let is_east = |s: &str| {
        let s = s.to_ascii_lowercase();
        matches!(s.as_str(), "e" | "east" | "easting") || (xy && s == "x")
    };
    if is_east(a) || is_north(b) {
        Some(false)
    } else if is_north(a) || is_east(b) {
        Some(true)
    } else {
        None
    }
}

/// A box `[x0, y0, x1, y1]` of finite corners, lower first; `None` for one that isn't.
fn ordered(b: [f64; 4]) -> Option<[f64; 4]> {
    let [x0, y0, x1, y1] = b;
    (b.iter().all(|v| v.is_finite()) && x0 < x1 && y0 < y1).then_some(b)
}

/// A box in `crs` as a longitude/latitude one: its edges' places, sixteen along each; `None`
/// when one has no place in longitude/latitude.
fn lonlat_of(b: [f64; 4], crs: crate::raster::Crs) -> Option<[f64; 4]> {
    // A box, its probes too: not a missing grid's loss.
    let t = crs.transformer().ok()?.unnoted();
    let [x0, y0, x1, y1] = b;
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    const STEPS: usize = 16;
    // Along each edge in turn, so a jump of more than half the globe between neighbouring places
    // says the edge crosses the antimeridian (a world-wide one changes by a sixteenth of it).
    let mut crosses = false;
    for edge in 0..4 {
        let mut last: Option<f64> = None;
        for i in 0..=STEPS {
            let f = i as f64 / STEPS as f64;
            let (x, y) = (x0 + (x1 - x0) * f, y0 + (y1 - y0) * f);
            let (px, py) = [(x, y0), (x, y1), (x0, y), (x1, y)][edge];
            let c = t.to_lonlat(rustgis_geom::Coord::new(px, py)).filter(|c| c.x.is_finite() && c.y.is_finite())?;
            crosses |= last.is_some_and(|l| (c.x - l).abs() > 180.0);
            last = Some(c.x);
            out = [out[0].min(c.x), out[1].min(c.y), out[2].max(c.x), out[3].max(c.y)];
        }
    }
    // A pole within it (a polar coverage): its edges miss it, so the box reaches it, at every
    // longitude.
    let mut polar = false;
    for lat in [90.0, -90.0] {
        if t.from_lonlat(rustgis_geom::Coord::new(0.0, lat))
            .is_some_and(|p| p.x.is_finite() && p.y.is_finite() && p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1)
        {
            out = [-180.0, out[1].min(lat), 180.0, out[3].max(lat)];
            polar = true;
        }
    }
    // An edge across the antimeridian, without a pole within: a west-east box can't hold it, so
    // its bounds aren't known (the view is asked for as it is, unclipped).
    if !polar && crosses {
        return None;
    }
    lonlat_box(out[0], out[1], out[2], out[3])
}

/// A longitude/latitude `area` as a box in `crs` (its edges' places, sixteen along each), within
/// `envelope`; `None` when an edge has no place there or they don't meet.
fn area_in(area: [f64; 4], crs: crate::raster::Crs, envelope: [f64; 4]) -> Option<[f64; 4]> {
    let t = crs.transformer().ok()?.unnoted();
    let [w, s, e, n] = area;
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    const STEPS: usize = 16;
    for i in 0..=STEPS {
        let f = i as f64 / STEPS as f64;
        let (x, y) = (w + (e - w) * f, s + (n - s) * f);
        for (lon, lat) in [(x, s), (x, n), (w, y), (e, y)] {
            let c = t.from_lonlat(rustgis_geom::Coord::new(lon, lat)).filter(|c| c.x.is_finite() && c.y.is_finite())?;
            out = [out[0].min(c.x), out[1].min(c.y), out[2].max(c.x), out[3].max(c.y)];
        }
    }
    ordered([out[0].max(envelope[0]), out[1].max(envelope[1]), out[2].min(envelope[2]), out[3].min(envelope[3])])
}

/// The pixel size of a coverage asked for over an `area` (in longitude/latitude, or in the
/// coverage's own system): its longer side [`COVERAGE_MAX_PIXELS`], square pixels in its units.
pub fn coverage_size(area: [f64; 4]) -> (u32, u32) {
    let (dx, dy) = ((area[2] - area[0]).abs().max(1e-9), (area[3] - area[1]).abs().max(1e-9));
    let m = f64::from(COVERAGE_MAX_PIXELS);
    let (w, h) = if dx >= dy { (m, (m * dy / dx).round()) } else { ((m * dx / dy).round(), m) };
    (w.clamp(1.0, m) as u32, h.clamp(1.0, m) as u32)
}

/// The GetCoverage request of a coverage over a longitude/latitude `area`, as a GeoTIFF in the
/// coverage's own system when it is a projected one RustGIS reads ([`CoverageInfo::native`]):
/// the area's box there, within the coverage's envelope, and no conversion by the server (#2032).
/// Otherwise, or when the area has no place there, in EPSG:4326 (the server reprojects; WCS 2.0
/// through its CRS extension). Scaled to fit [`COVERAGE_MAX_PIXELS`].
pub fn get_coverage_url(c: &Coverage, info: &CoverageInfo, area: [f64; 4]) -> String {
    get_coverage(c, info, area).0
}

/// [`get_coverage_url`], with the system it asks the coverage in when that is its own (not
/// EPSG:4326): an answer that doesn't say its system is read in it.
pub fn get_coverage(c: &Coverage, info: &CoverageInfo, area: [f64; 4]) -> (String, Option<crate::raster::Crs>) {
    // An area holding the whole coverage asks for its envelope, not for that converted there and
    // back.
    let whole = info.bbox.is_some_and(|b| area[0] <= b[0] && area[1] <= b[1] && area[2] >= b[2] && area[3] >= b[3]);
    if let Some(own) = &info.native
        && let Some(b) = if whole { Some(own.envelope) } else { area_in(area, own.crs, own.envelope) }
    {
        let [x0, y0, x1, y1] = b;
        let (pw, ph) = coverage_size(b);
        let q = match (&own.axes, c.version.starts_with('2')) {
            // In the coverage's own system, named (as EPSG:4326 was: the CRS extension the
            // servers answering that request have), so the address says which system its answer
            // is in ([`coverage_request_system`]); scaling names the grid's axes.
            (Some((e, n)), true) => Some(format!(
                "SERVICE=WCS&VERSION={}&REQUEST=GetCoverage&COVERAGEID={}&FORMAT={}&SUBSETTINGCRS={crs}&OUTPUTCRS={crs}&SUBSET={e}({x0},{x1})&SUBSET={n}({y0},{y1})&SCALESIZE={ge}({pw}),{gn}({ph})",
                c.version,
                encode(&c.id),
                encode(&info.format),
                // The code as the description writes it (a server lists its aliases, as 900913).
                crs = format!(
                    "http://www.opengis.net/def/crs/EPSG/0/{}",
                    projected_system(&own.name).map_or(u32::from(own.crs.epsg()), |(n, _)| n)
                ),
                ge = own.grid_axes.as_ref().map_or(e, |g| &g.0),
                gn = own.grid_axes.as_ref().map_or(n, |g| &g.1),
            )),
            (_, false) => Some(format!(
                "SERVICE=WCS&VERSION=1.0.0&REQUEST=GetCoverage&COVERAGE={}&CRS={}&BBOX={x0},{y0},{x1},{y1}&WIDTH={pw}&HEIGHT={ph}&FORMAT={}",
                encode(&c.id),
                encode(&own.name),
                encode(&info.format)
            )),
            (None, true) => None,
        };
        if let Some(q) = q {
            return (with_query(&c.endpoint, &q), Some(own.crs));
        }
    }
    let [w, s, e, n] = area;
    let (pw, ph) = coverage_size(area);
    let q = if c.version.starts_with('2') {
        let (lon, lat) = info.axes.clone().unwrap_or_else(|| ("x".into(), "y".into()));
        let crs = "http://www.opengis.net/def/crs/EPSG/0/4326";
        format!(
            "SERVICE=WCS&VERSION={}&REQUEST=GetCoverage&COVERAGEID={}&FORMAT={}&SUBSETTINGCRS={crs}&OUTPUTCRS={crs}&SUBSET={lon}({w},{e})&SUBSET={lat}({s},{n})&SCALESIZE={lon}({pw}),{lat}({ph})",
            c.version,
            encode(&c.id),
            encode(&info.format)
        )
    } else {
        format!(
            "SERVICE=WCS&VERSION=1.0.0&REQUEST=GetCoverage&COVERAGE={}&CRS=EPSG:4326&BBOX={w},{s},{e},{n}&WIDTH={pw}&HEIGHT={ph}&FORMAT={}",
            encode(&c.id),
            encode(&info.format)
        )
    };
    (with_query(&c.endpoint, &q), None)
}

/// The part of `area` a coverage covers (all of `area` when its bounds aren't known); `None` when
/// they don't meet.
pub fn coverage_area(info: &CoverageInfo, area: [f64; 4]) -> Option<[f64; 4]> {
    let Some([w, s, e, n]) = info.bbox else { return lonlat_box(area[0], area[1], area[2], area[3]) };
    lonlat_box(area[0].max(w), area[1].max(s), area[2].min(e), area[3].min(n))
}

// ---------------------------------------------------------------------------------------------
// CSW

/// Records asked of a catalogue in one request.
pub const RECORDS_PAGE: u32 = 20;

/// A catalogue record's link: a service (`wms`, `wmts`, `wfs`, `wcs`, `ogcapi`, `arcgis`) RustGIS
/// can open, a file to download, or another web page.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordLink {
    pub url: String,
    pub kind: &'static str,
    /// The layer the link names, when it names one (a WMS link's layer).
    pub name: Option<String>,
    pub protocol: String,
}

/// A catalogue record (Dublin Core): its identifier, title, abstract, bounds and links.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub bbox: Option<[f64; 4]>,
    pub links: Vec<RecordLink>,
}

/// A page of a catalogue search: how many records match, the next page's first position, and the
/// records.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordPage {
    pub matched: u64,
    pub next: Option<u64>,
    pub records: Vec<Record>,
}

/// Characters of a search's words a catalogue is asked for.
pub const MAX_SEARCH_WORDS: usize = 200;

/// A search's words as a catalogue is asked for them, and how many characters were left out:
/// other control characters and U+FFFE/U+FFFF, which XML can't hold, and those past
/// [`MAX_SEARCH_WORDS`]. A tab or line break (any control character that is white space) is a
/// space between words, not left out, so the words on either side stay apart.
pub fn search_words(words: &str) -> (String, usize, usize) {
    let words = words.trim();
    let spaced = words.chars().map(|c| if c.is_control() && c.is_whitespace() { ' ' } else { c });
    let kept: Vec<char> = spaced.filter(|c| !c.is_control() && !matches!(c, '\u{FFFE}' | '\u{FFFF}')).collect();
    let left_out = words.chars().count() - kept.len();
    let text: String = kept.iter().take(MAX_SEARCH_WORDS).collect();
    (text.trim().to_string(), left_out, kept.len().saturating_sub(MAX_SEARCH_WORDS))
}

/// The GetRecords request (CSW 2.0.2, Dublin Core records) of a search: words anywhere in the
/// records, within a longitude/latitude box, from position `start` (1-based). The search is a
/// filter in XML (OGC Filter 1.1.0), which GeoNetwork, pycsw and Esri Geoportal all read; they
/// don't share a form of CQL (#2889).
///
/// `named` says the box is in CRS84, which tells its longitudes from its latitudes. Not every
/// catalogue reads that name: one that answers with an exception ([`records_refused`]) is asked
/// again without it. It isn't left out at first: pycsw then takes the corners latitude first.
pub fn records_url(endpoint_url: &str, words: &str, bbox: Option<[f64; 4]>, named: bool, start: u64) -> String {
    let (mut names, mut terms) = (String::from(r#"xmlns:ogc="http://www.opengis.net/ogc""#), Vec::new());
    let (words, ..) = search_words(words);
    if !words.is_empty() {
        names.push_str(r#" xmlns:csw="http://www.opengis.net/cat/csw/2.0.2""#);
        // Found as written: a wildcard or an escape among them stands for itself.
        let mut literal = String::new();
        for c in words.chars() {
            if matches!(c, '%' | '_' | '\\') {
                literal.push('\\');
            }
            literal.push(c);
        }
        let literal = literal.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        terms.push(format!(
            r#"<ogc:PropertyIsLike wildCard="%" singleChar="_" escapeChar="\"><ogc:PropertyName>csw:AnyText</ogc:PropertyName><ogc:Literal>%{literal}%</ogc:Literal></ogc:PropertyIsLike>"#
        ));
    }
    if let Some([w, s, e, n]) = bbox {
        names.push_str(r#" xmlns:ows="http://www.opengis.net/ows" xmlns:gml="http://www.opengis.net/gml""#);
        let crs = if named { r#" srsName="urn:ogc:def:crs:OGC:1.3:CRS84""# } else { "" };
        terms.push(format!(
            "<ogc:BBOX><ogc:PropertyName>ows:BoundingBox</ogc:PropertyName><gml:Envelope{crs}><gml:lowerCorner>{w} {s}</gml:lowerCorner><gml:upperCorner>{e} {n}</gml:upperCorner></gml:Envelope></ogc:BBOX>"
        ));
    }
    let mut q = format!(
        "SERVICE=CSW&VERSION=2.0.2&REQUEST=GetRecords&typeNames=csw:Record&resultType=results&elementSetName=full&outputSchema={}&maxRecords={RECORDS_PAGE}&startPosition={}",
        encode("http://www.opengis.net/cat/csw/2.0.2"),
        start.max(1)
    );
    if !terms.is_empty() {
        let all = if terms.len() > 1 { format!("<ogc:And>{}</ogc:And>", terms.concat()) } else { terms.concat() };
        let filter = format!("<ogc:Filter {names}>{all}</ogc:Filter>");
        q.push_str(&format!("&constraintLanguage=FILTER&constraint_language_version=1.1.0&constraint={}", encode(&filter)));
    }
    with_query(&endpoint(endpoint_url), &q)
}

/// Whether a GetRecords answer is an exception: the catalogue refusing the request, rather than
/// its records or something else's answer.
pub fn records_refused(body: &[u8]) -> bool {
    let text = std::str::from_utf8(body).unwrap_or_default();
    xml(text, 2_000_000).is_ok_and(|doc| is_exception(local(&doc.root_element())))
}

/// Whether a document's root says it is a service's exception.
fn is_exception(root: &str) -> bool {
    matches!(root, "ServiceExceptionReport" | "ExceptionReport")
}

/// What a link's protocol (or, when it says nothing useful, its address) makes it.
fn link_kind(protocol: &str, url: &str) -> &'static str {
    let p = protocol.to_ascii_lowercase();
    let u = url.to_ascii_lowercase();
    let says = |k: &str| p.contains(k);
    if says("wmts") {
        "wmts"
    } else if says("wms") {
        "wms"
    } else if says("wfs") {
        "wfs"
    } else if says("wcs") {
        "wcs"
    } else if says("ogc:api") || says("ogcapi") || says("ogc api") {
        "ogcapi"
    } else if says("esri:rest") || says("arcgis") {
        "arcgis"
    } else if says("download") {
        "download"
    } else if u.contains("service=wmts") || u.contains("/wmts") {
        "wmts"
    } else if u.contains("service=wms") || u.contains("/wms") {
        "wms"
    } else if u.contains("service=wfs") || u.contains("/wfs") {
        "wfs"
    } else if u.contains("service=wcs") || u.contains("/wcs") {
        "wcs"
    } else if u.contains("/rest/services/") {
        "arcgis"
    } else {
        "web"
    }
}

/// The first line of an attribute or text that repeats itself across languages (geocat's).
fn first_line(s: &str) -> String {
    s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(500).collect()
}

/// Reads a GetRecords answer fetched from `url`.
pub fn parse_records(url: &str, body: &[u8]) -> Result<RecordPage, String> {
    let text = std::str::from_utf8(body).map_err(|_| "the catalogue's answer isn't UTF-8 text".to_string())?;
    let doc = xml(text, 2_000_000).map_err(|e| format!("the catalogue's XML: {e}"))?;
    let root = doc.root_element();
    match local(&root) {
        "GetRecordsResponse" => {}
        name if is_exception(name) => {
            return Err(format!("the catalogue answered with an error: {}", text_of(&root).chars().take(300).collect::<String>()));
        }
        other => return Err(format!("not a catalogue's (CSW) answer (root element {})", other.chars().take(40).collect::<String>())),
    }
    let mut page = RecordPage::default();
    if let Some(r) = root.descendants().find(|n| n.is_element() && local(n) == "SearchResults") {
        let num = |k: &str| r.attribute(k).and_then(|v| v.trim().parse::<u64>().ok());
        page.matched = num("numberOfRecordsMatched").unwrap_or(0);
        page.next = num("nextRecord").filter(|n| *n > 0 && *n <= page.matched);
    }
    for rec in root
        .descendants()
        .filter(|n| n.is_element() && matches!(local(n), "Record" | "SummaryRecord" | "BriefRecord"))
        .take(RECORDS_PAGE as usize * 5)
    {
        let field = |k: &str| child(&rec, k).map(|c| first_line(&text_of(&c))).filter(|t| !t.is_empty());
        let id = field("identifier").unwrap_or_default();
        let title = field("title").unwrap_or_else(|| id.clone());
        let summary: String =
            child(&rec, "abstract").or_else(|| child(&rec, "description")).map(|c| first_line(&text_of(&c))).unwrap_or_default();
        // Bounds: a WGS84 box (longitude first), else a box in EPSG:4326 (latitude first when
        // given by URN, as the standard has it), else CRS84.
        let bbox = child(&rec, "WGS84BoundingBox")
            .and_then(|b| {
                let lo: Vec<f64> = child_text(&b, "LowerCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                let hi: Vec<f64> = child_text(&b, "UpperCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                lonlat_box(*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?)
            })
            .or_else(|| {
                let b = child(&rec, "BoundingBox")?;
                let crs = b.attribute("crs").unwrap_or("").to_ascii_lowercase();
                let lo: Vec<f64> = child_text(&b, "LowerCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                let hi: Vec<f64> = child_text(&b, "UpperCorner")?.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                let (a, b0, c, d) = (*lo.first()?, *lo.get(1)?, *hi.first()?, *hi.get(1)?);
                if crs.contains("urn:") && crs.contains("4326") { lonlat_box(b0, a, d, c) } else { lonlat_box(a, b0, c, d) }
            });
        let mut links: Vec<RecordLink> = Vec::new();
        for l in rec.children().filter(|c| c.is_element() && matches!(local(c), "URI" | "references")).take(50) {
            let Some(href) = text_of(&l).split_whitespace().next().and_then(|u| resolve(url, u)) else { continue };
            if href.len() > 2000 || links.iter().any(|k| k.url == href) {
                continue;
            }
            let protocol = l.attribute("protocol").or_else(|| l.attribute("scheme")).map(first_line).unwrap_or_default();
            let name = l.attribute("name").map(first_line).filter(|n| !n.is_empty());
            links.push(RecordLink { kind: link_kind(&protocol, &href), url: href, name, protocol });
        }
        page.records.push(Record { id, title, summary, bbox, links });
    }
    Ok(page)
}

// ---------------------------------------------------------------------------------------------
// ArcGIS REST

/// Web Mercator metres to longitude/latitude.
fn merc_to_lonlat(x: f64, y: f64) -> (f64, f64) {
    const R: f64 = 6_378_137.0;
    ((x / R).to_degrees(), (2.0 * (y / R).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees())
}

/// An ArcGIS extent (`{xmin, ymin, xmax, ymax, spatialReference}`) in longitude/latitude, for
/// WGS 84 and Web Mercator extents.
fn arcgis_extent(e: &serde_json::Value) -> Option<[f64; 4]> {
    let f = |k: &str| e.get(k).and_then(|v| v.as_f64());
    let (x0, y0, x1, y1) = (f("xmin")?, f("ymin")?, f("xmax")?, f("ymax")?);
    // The first of latestWkid and wkid that RustGIS reads, as a layer's own system is chosen: an
    // extent it can't convert in that system has no box, not one read in the other.
    let mercator = |c: u32| matches!(c, 3857 | 102100 | 102113 | 900913);
    let wkid = crate::filegdb::arcgis_codes(e.get("spatialReference")?)
        .find(|c| *c == 4326 || mercator(*c) || crate::filegdb::crs_of_code(*c).is_some())?;
    match wkid {
        4326 => lonlat_box(x0, y0, x1, y1),
        3857 | 102100 | 102113 | 900913 => {
            let (w, s) = merc_to_lonlat(x0, y0);
            let (e, n) = merc_to_lonlat(x1, y1);
            lonlat_box(w.max(-180.0), s.max(-85.06), e.min(180.0), n.min(85.06))
        }
        // Another system RustGIS reads: its box converted, its edges followed.
        _ => {
            let crs = crate::filegdb::crs_of_code(wkid)?;
            let b = crs.to(crate::raster::Crs::LonLat).ok()?.extent(&rustgis_geom::Extent { min_x: x0, min_y: y0, max_x: x1, max_y: y1 });
            if b.is_empty() {
                return None;
            }
            lonlat_box(b.min_x.max(-180.0), b.min_y.max(-90.0), b.max_x.min(180.0), b.max_y.min(90.0))
        }
    }
}

/// Whether a cached map service's tiles are Web Mercator's own pyramid (zoom 0 at 156543 m/px).
fn arcgis_mercator_cache(v: &serde_json::Value) -> bool {
    let Some(ti) = v.get("tileInfo") else { return false };
    // The first of latestWkid and wkid that RustGIS reads, as an extent's code is chosen.
    let mercator = |c: u32| matches!(c, 3857 | 102100 | 102113);
    let wkid = ti
        .get("spatialReference")
        .and_then(|r| crate::filegdb::arcgis_codes(r).find(|c| mercator(*c) || crate::filegdb::crs_of_code(*c).is_some()));
    let first = ti.pointer("/lods/0/resolution").and_then(|r| r.as_f64());
    let level0 = ti.pointer("/lods/0/level").and_then(|l| l.as_i64());
    let rows = ti.get("rows").and_then(|r| r.as_i64()).unwrap_or(256);
    matches!(wkid, Some(3857 | 102100 | 102113))
        && rows == 256
        && level0 == Some(0)
        && first.is_some_and(|r| (r - 156_543.033_928_041).abs() < 0.01)
}

fn arcgis(url: &str, v: &serde_json::Value) -> Result<Service, String> {
    let b = base(url).trim_end_matches('/').to_string();
    let lower = b.to_ascii_lowercase();
    // A name, never the service's description (often a paragraph of HTML). "Layers" and "Map"
    // are ArcGIS's defaults, which say nothing: the service's own name in the address does.
    let title = ["/mapName", "/name", "/documentInfo/Title"]
        .iter()
        .filter_map(|k| v.pointer(k).and_then(|t| t.as_str()).map(str::trim))
        .find(|t| !t.is_empty() && !["Layers", "Map"].contains(t) && !t.contains(['<', '\n']) && t.chars().count() <= 200)
        .unwrap_or_else(|| b.rsplit('/').nth(1).filter(|n| !n.is_empty()).unwrap_or("ArcGIS"))
        .to_string();
    let full = v.get("fullExtent").or_else(|| v.get("extent")).and_then(arcgis_extent);
    let mut service = Service { kind: "ArcGIS".into(), title: title.clone(), ..Service::default() };
    // A directory of services: its folders and the services RustGIS can add, each to open. Known
    // by its answer (services or folders, and no layers or capabilities of a service's own), not
    // its address: a folder may be named like a service.
    let service_answer = ["layers", "capabilities", "serviceDescription", "tileInfo"].iter().any(|k| v.get(k).is_some());
    if (v.get("services").is_some() || v.get("folders").is_some()) && !service_answer {
        return Ok(arcgis_directory(&b, v));
    }
    // Feature layers (FeatureServer, and a MapServer's layers): queried as GeoJSON, so only from a
    // service that allows queries: "Query", or "Data" on a MapServer (a cached basemap's
    // capabilities are often just "Map,Tilemap").
    // The service's own system, when it is a projected one RustGIS reads (#2032): its layers are
    // asked in it, by its EPSG code (3857 for 102100), else in longitude/latitude.
    let wkids: Vec<u32> = [
        "/spatialReference/latestWkid",
        "/spatialReference/wkid",
        "/fullExtent/spatialReference/latestWkid",
        "/fullExtent/spatialReference/wkid",
    ]
    .iter()
    .filter_map(|k| v.pointer(k).and_then(|w| w.as_u64()).and_then(|w| u32::try_from(w).ok()))
    .filter(|w| *w != 0)
    .collect();
    let own = wkids.iter().find_map(|&w| crate::filegdb::crs_of_code(w));
    let out_sr = own.and_then(own_system).map_or(4326, |c| u32::from(c.epsg()));
    // Said when its features are asked in 4326 though its system is projected (a code RustGIS
    // doesn't read, one without an EPSG code to ask by, or projected WKT only).
    let asked_own = own.and_then(own_system).is_some() || own.is_some_and(|c| c == crate::raster::Crs::LonLat || c.is_geographic());
    let unread_system = wkids.first().map(u32::to_string).or_else(|| {
        // A system given only as WKT has no code to ask for it by.
        let wkt = ["/spatialReference/wkt", "/fullExtent/spatialReference/wkt"].iter().find_map(|k| v.pointer(k)?.as_str())?;
        // A geographic one is asked as longitude/latitude anyway. Told by its keyword, not parsed:
        // the service's text would be kept in the process's table of systems defined by files.
        (!geographic_text(wkt)).then(|| "WKT only".to_string())
    });
    let unread_system = unread_system.filter(|_| !asked_own);
    let features = |service: &mut Service| {
        let queries = v
            .get("capabilities")
            .and_then(|c| c.as_str())
            .is_none_or(|c| c.split(',').any(|k| ["query", "data"].iter().any(|q| k.trim().eq_ignore_ascii_case(q))));
        if !queries {
            if v.get("layers").and_then(|l| l.as_array()).is_some_and(|a| !a.is_empty()) {
                service.notes.push("the service doesn't allow queries, so its layers' features can't be read".into());
            }
            return;
        }
        let mut listed = false;
        for l in v.get("layers").and_then(|l| l.as_array()).into_iter().flatten().take(MAX_LISTED_LAYERS) {
            let (Some(id), Some(name)) = (l.get("id").and_then(|i| i.as_i64()), l.get("name").and_then(|n| n.as_str())) else { continue };
            // Group layers have sub-layers and no features of their own.
            if l.get("subLayerIds").is_some_and(|s| s.as_array().is_some_and(|a| !a.is_empty())) {
                continue;
            }
            let url = format!("{b}/{id}/query?where=1%3D1&outFields=*&returnGeometry=true&outSR={out_sr}&f=geojson");
            service.layers.push(ServiceLayer {
                zooms: None,
                name: id.to_string(),
                title: name.to_string(),
                offer: Offer::Features { url },
                bbox: full,
                tilesets: None,
                time: None,
                feature_info: None,
                legends: Vec::new(),
                legends_left_out: 0,
            });
            listed = true;
        }
        if let (true, Some(wkid)) = (listed, unread_system) {
            service.notes.push(format!(
                "its layers' features are asked for in longitude/latitude, converted by the server: RustGIS can't ask for its coordinate system ({wkid})"
            ));
        }
    };
    if lower.ends_with("/featureserver") {
        service.kind = "ArcGIS FeatureServer".into();
        features(&mut service);
    } else if lower.ends_with("/mapserver") {
        service.kind = "ArcGIS MapServer".into();
        // The whole map: its cache when it is Web Mercator's pyramid, else exported images.
        let template = if v.get("singleFusedMapCache").and_then(|c| c.as_bool()) == Some(true) && arcgis_mercator_cache(v) {
            format!("{b}/tile/{{z}}/{{y}}/{{x}}")
        } else {
            format!("{b}/export?bbox={{bbox-epsg-3857}}&bboxSR=3857&imageSR=3857&size=256,256&format=png32&transparent=true&f=image")
        };
        service.layers.push(ServiceLayer {
            zooms: None,
            name: "map".into(),
            title: format!("{title} (map)"),
            offer: Offer::Tiles { template },
            bbox: full,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
        features(&mut service);
        // A dynamic map's layers, each drawn alone (`layers=show:<id>`): a national layer is
        // seen whole this way, where its features would stop at the server's record limit.
        if !template_is_cache(&service) {
            for l in v.get("layers").and_then(|l| l.as_array()).into_iter().flatten().take(MAX_LISTED_LAYERS) {
                let (Some(id), Some(name)) = (l.get("id").and_then(|i| i.as_i64()), l.get("name").and_then(|n| n.as_str())) else {
                    continue;
                };
                let template = format!(
                    "{b}/export?bbox={{bbox-epsg-3857}}&bboxSR=3857&imageSR=3857&size=256,256&format=png32&transparent=true&f=image&layers=show:{id}"
                );
                service.layers.push(ServiceLayer {
                    zooms: None,
                    name: format!("map:{id}"),
                    title: format!("{name} (map)"),
                    offer: Offer::Tiles { template },
                    bbox: full,
                    tilesets: None,
                    time: None,
                    feature_info: None,
                    legends: Vec::new(),
                    legends_left_out: 0,
                });
            }
        }
    } else if lower.ends_with("/imageserver") {
        service.kind = "ArcGIS ImageServer".into();
        let template = format!("{b}/exportImage?bbox={{bbox-epsg-3857}}&bboxSR=3857&imageSR=3857&size=256,256&format=png&f=image");
        service.layers.push(ServiceLayer {
            zooms: None,
            name: "image".into(),
            title: title.clone(),
            offer: Offer::Tiles { template },
            bbox: full,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    } else if lower.ends_with("/vectortileserver") {
        service.kind = "ArcGIS VectorTileServer".into();
        let style = v
            .get("defaultStyles")
            .and_then(|s| s.as_str())
            .map(|s| format!("{b}/{}/root.json", s.trim_matches('/')))
            .unwrap_or_else(|| format!("{b}/resources/styles/root.json"));
        service.layers.push(ServiceLayer {
            zooms: None,
            name: "style".into(),
            title: title.clone(),
            offer: Offer::Style { url: style },
            bbox: full,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    } else {
        if let Some((root, id)) = b.rsplit_once('/')
            && id.parse::<u32>().is_ok()
            && ["/mapserver", "/featureserver"].iter().any(|s| root.to_ascii_lowercase().ends_with(s))
        {
            let root = crate::diagnostics::address_in_message(root);
            return Err(format!(
                "this is layer '{id}': list its service with service.layers using url '{root}', then use service.add with that url and layer '{id}'"
            ));
        }
        return Err("an ArcGIS address, but not a FeatureServer, MapServer, ImageServer or VectorTileServer".into());
    }
    let left = v.get("layers").and_then(|l| l.as_array()).map_or(0, Vec::len).saturating_sub(MAX_LISTED_LAYERS);
    if left > 0 {
        note_past_read_limit(&mut service, left, "layers", MAX_LISTED_LAYERS);
    }
    // A feature layer is read past the server's record limit, page by page, where the layer
    // supports it ([`begin`]). A cut-off answer is pointed out when it lands.
    if let Some(max) = v.get("maxRecordCount").and_then(|m| m.as_i64())
        && service.layers.iter().any(|l| matches!(l.offer, Offer::Features { .. }))
    {
        service.notes.push(format!(
            "a feature layer is read up to {} features on this computer, {max} per request, where the server pages its layers",
            max_paged_features()
        ));
    }
    // Offers are constructed under the service. A suffix supplied by its document still has
    // to pass the raw-path check before it may receive the service's token.
    if let Some(token) = query_value(url, "token").filter(|t| !t.is_empty()) {
        for l in &mut service.layers {
            match &mut l.offer {
                Offer::Tiles { template: u }
                | Offer::Features { url: u }
                | Offer::Style { url: u }
                | Offer::VectorTiles { template: u, .. }
                | Offer::Service { url: u }
                | Offer::Coverage(Coverage { endpoint: u, .. }) => {
                    if crate::address::Scope::of(crate::login_address::inner(url))
                        .is_some_and(|scope| scope.covers_below(crate::login_address::inner(u)))
                    {
                        *u = with_query(u, &format!("token={token}"));
                    } else {
                        service.withheld_addresses = service.withheld_addresses.saturating_add(1);
                    }
                }
            }
        }
    }
    Ok(service)
}

/// Whether a MapServer's whole map was offered as its tile cache (which draws no layer alone).
fn template_is_cache(service: &Service) -> bool {
    service.layers.first().is_some_and(|l| matches!(&l.offer, Offer::Tiles { template } if template.contains("/tile/{z}/")))
}

/// The ArcGIS service types a directory lists that RustGIS can add.
const ARCGIS_TYPES: [&str; 4] = ["MapServer", "FeatureServer", "ImageServer", "VectorTileServer"];

/// A name an ArcGIS directory gives a folder or service, checked: it goes into addresses, so only
/// letters, digits, `_`, `-`, `.` and `/` between non-empty parts that aren't `.` or `..`.
fn arcgis_name(n: &str) -> Option<&str> {
    let ok = !n.is_empty()
        && n.len() <= 200
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
        && n.split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    ok.then_some(n)
}

/// An ArcGIS services directory (`…/rest/services`, or a folder of it): its folders and the
/// services RustGIS can add, each offered to open. Services are named with their folder
/// (`Folder/Name`), so their addresses start at the directory's root, not at the folder.
fn arcgis_directory(b: &str, v: &serde_json::Value) -> Service {
    let lower = b.to_ascii_lowercase();
    let found = lower.find("/rest/services").and_then(|i| b.get(..i + "/rest/services".len()));
    // Without `/rest/services` (a proxy's own path) the address is taken as where the listing
    // is, so a folder's services (`Folder/Name`) go under it by their own names.
    let rooted = found.is_some();
    let root = found.unwrap_or(b);
    let here = b.get(root.len()..).unwrap_or("").trim_matches('/');
    let title = if here.is_empty() { "ArcGIS services".to_string() } else { here.to_string() };
    let mut service = Service { kind: "ArcGIS Services Directory".into(), title, ..Service::default() };
    let mut skipped = 0;
    // Names RustGIS won't put into an address (spaces, `?`, `..`): counted in a note.
    let mut unnamed = 0;
    // ArcGIS's own system folder holds geometry and printing tools, never maps.
    for f in v.get("folders").and_then(|f| f.as_array()).into_iter().flatten().take(MAX_LISTED_LAYERS) {
        let Some(name) = f.as_str().and_then(|n| {
            let ok = arcgis_name(n);
            unnamed += usize::from(ok.is_none());
            ok
        }) else {
            continue;
        };
        if name.eq_ignore_ascii_case("Utilities") {
            continue;
        }
        let path = if here.is_empty() { name.to_string() } else { format!("{here}/{name}") };
        service.layers.push(ServiceLayer {
            zooms: None,
            name: format!("{path}/"),
            title: format!("{name}/"),
            offer: Offer::Service { url: format!("{root}/{path}") },
            bbox: None,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    }
    for s in v.get("services").and_then(|s| s.as_array()).into_iter().flatten().take(MAX_LISTED_LAYERS) {
        let Some(kind) = s.get("type").and_then(|t| t.as_str()) else {
            skipped += 1;
            continue;
        };
        let Some(name) = s.get("name").and_then(|n| n.as_str()).and_then(arcgis_name) else {
            unnamed += 1;
            continue;
        };
        let Some(kind) = ARCGIS_TYPES.iter().find(|t| t.eq_ignore_ascii_case(kind)) else {
            skipped += 1;
            continue;
        };
        let short = name.rsplit('/').next().unwrap_or(name);
        service.layers.push(ServiceLayer {
            zooms: None,
            name: format!("{name}/{kind}"),
            title: format!("{short} ({kind})"),
            offer: Offer::Service { url: format!("{root}/{}/{kind}", if rooted { name } else { short }) },
            bbox: None,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    }
    if skipped > 0 {
        service.notes.push(format!("{skipped} services of other or unknown types (geoprocessing, geometry, …) are left out"));
    }
    if unnamed > 0 {
        service.notes.push(format!("{unnamed} folders or services with names RustGIS can't put in an address are left out"));
    }
    for (key, what) in [("folders", "folders"), ("services", "services")] {
        let left = v.get(key).and_then(|l| l.as_array()).map_or(0, Vec::len).saturating_sub(MAX_LISTED_LAYERS);
        if left > 0 {
            note_past_read_limit(&mut service, left, what, MAX_LISTED_LAYERS);
        }
    }
    service
}

// ---------------------------------------------------------------------------------------------
// OGC API Features

/// Reads collections or starts dataset discovery only from advertised links.
fn ogc_api(url: &str, v: &serde_json::Value) -> Result<Service, String> {
    let collections = v.get("collections").and_then(|c| c.as_array()).filter(|collections| {
        !collections.is_empty()
            || !v.get("links").and_then(serde_json::Value::as_array).is_some_and(|links| {
                links.iter().any(|link| dataset::relation(link, "tilesets-map") || dataset::relation(link, "tilesets-vector"))
            })
    });
    let Some(collections) = collections else {
        // A landing page can offer both dataset tiles and a collections document to discover.
        let title = v.get("title").and_then(|t| t.as_str()).unwrap_or_default().to_string();
        let mut service = Service { kind: "OGC API Tiles".into(), title: title.clone(), ..Service::default() };
        let links = v.get("links").and_then(|l| l.as_array()).cloned().unwrap_or_default();
        if let Some((next, withheld)) = collections_link(url, &links) {
            service.collections_url = Some(next);
            service.withheld_addresses = u32::from(withheld);
        }
        let dataset = DatasetDiscovery::landing(url, &links, &mut service.withheld_addresses);
        let map_url = dataset.as_ref().and_then(DatasetDiscovery::map_url).map(str::to_string);
        if service.collections_url.is_none() {
            service.dataset = dataset;
        } else if let Some(dataset) = dataset {
            let notes = dataset.collections_notes();
            service.incomplete |= !notes.is_empty();
            service.notes.extend(notes);
        }
        let name = if title.is_empty() { "tiles".to_string() } else { title };
        // Collections discovery keeps its existing map resolver, enabled only by a usable
        // JSON metadata link. Dataset-only landings use the validated plan instead.
        if service.dataset.is_none()
            && let Some(map_url) = map_url
            && let Some((t, list, withheld)) = tileset(url, &[serde_json::json!({"rel":"tilesets-map","href":map_url})], TileRel::Map)
        {
            service.withheld_addresses = service.withheld_addresses.saturating_add(u32::from(withheld));
            service.layers.push(ServiceLayer {
                zooms: None,
                name: "map".into(),
                title: format!("{name} (map tiles)"),
                offer: Offer::Tiles { template: t },
                bbox: None,
                tilesets: Some(list),
                time: None,
                feature_info: None,
                legends: Vec::new(),
                legends_left_out: 0,
            });
        }
        if !service.layers.is_empty() || service.collections_url.is_some() || service.dataset.is_some() {
            if service.layers.is_empty() && service.dataset.is_none() {
                service.kind = "OGC API Features".into();
            }
            return Ok(service);
        }
        return Err(if links.iter().any(is_data_link) {
            "the OGC API landing page has no usable JSON collections link".into()
        } else {
            "not an OGC API collections document (no \"collections\")".into()
        });
    };
    let title = v.get("title").and_then(|t| t.as_str()).unwrap_or_default().to_string();
    let mut service = Service { kind: "OGC API Features".into(), title, ..Service::default() };
    let root = base(url).trim_end_matches('/').to_string();
    let mut unreadable = 0;
    let mut tiled = 0;
    // Collections whose items are 3D content, not features, by what it is and whether their tiles
    // are listed.
    let mut three_d: Vec<((&str, bool), Vec<&str>)> = Vec::new();
    // A collection's layers copy the document's own address when their items or tiles links are
    // missing or relative, and nothing bounds that address: reading stops once the layers'
    // addresses reach `MAX_COPIED_ADDRESS_BYTES` (after the first collection, as `read_limit`).
    let (mut copied, mut counted) = (0usize, 0);
    let mut read = collections.len().min(MAX_READ_LAYERS);
    for (i, c) in collections.iter().take(MAX_READ_LAYERS).enumerate() {
        copied = service.layers.get(counted..).unwrap_or_default().iter().map(address_bytes).fold(copied, usize::saturating_add);
        counted = service.layers.len();
        // A collection may make several layers: the list stops at a collection, with all its own.
        if i == MAX_LISTED_LAYERS {
            service.listed = Some(service.layers.len());
        }
        if i > 0 && copied > MAX_COPIED_ADDRESS_BYTES {
            read = i;
            break;
        }
        let Some(id) = c.get("id").and_then(|i| i.as_str()) else { continue };
        let links = c.get("links").and_then(|l| l.as_array()).cloned().unwrap_or_default();
        let title = c.get("title").and_then(|t| t.as_str()).unwrap_or(id).to_string();
        // Its extent in CRS84, the standard's default: a box in another system it names isn't
        // read as longitude/latitude (its features' axes are judged against it, `fix_axes`). Four
        // numbers, or six with heights.
        let lonlat = c.pointer("/extent/spatial/crs").and_then(|v| v.as_str()).is_none_or(is_crs84);
        let bbox = c.pointer("/extent/spatial/bbox/0").and_then(|b| b.as_array()).filter(|_| lonlat).and_then(|b| {
            let f = |i: usize| b.get(i).and_then(|v| v.as_f64());
            let (e, n) = match b.len() {
                4 => (2, 3),
                6 => (3, 4),
                _ => return None,
            };
            lonlat_box(f(0)?, f(1)?, f(e)?, f(n)?)
        });
        // OGC API Tiles: the collection's map and vector tiles in WebMercatorQuad. Its vector
        // tiles' layer is named after the collection, as the standard has it.
        let map = tileset(url, &links, TileRel::Map);
        let vector = tileset(url, &links, TileRel::Vector);
        if let Some((t, list, withheld)) = &map {
            service.withheld_addresses = service.withheld_addresses.saturating_add(u32::from(*withheld));
            service.layers.push(ServiceLayer {
                zooms: None,
                name: format!("{id} (map tiles)"),
                title: format!("{title} (map tiles)"),
                offer: Offer::Tiles { template: t.clone() },
                bbox,
                tilesets: Some(list.clone()),
                time: None,
                feature_info: None,
                legends: Vec::new(),
                legends_left_out: 0,
            });
        }
        if let Some((t, list, withheld)) = &vector {
            service.withheld_addresses = service.withheld_addresses.saturating_add(u32::from(*withheld));
            service.layers.push(ServiceLayer {
                zooms: None,
                name: format!("{id} (vector tiles)"),
                title: format!("{title} (vector tiles)"),
                offer: Offer::VectorTiles { template: t.clone(), layers: vec![id.chars().take(200).collect()] },
                bbox,
                tilesets: Some(list.clone()),
                time: None,
                feature_info: None,
                legends: Vec::new(),
                legends_left_out: 0,
            });
        }
        if map.is_some() || vector.is_some() {
            tiled += 1;
        }
        let json_items: Vec<&serde_json::Value> = links
            .iter()
            .filter(|l| l.get("rel").and_then(|r| r.as_str()) == Some("items"))
            .filter(|l| {
                items_3d(url, l).is_some() || l.get("type").and_then(|t| t.as_str()).is_none_or(|t| t.to_ascii_lowercase().contains("json"))
            })
            .collect();
        let link = json_items.iter().copied().find(|l| items_3d(url, l).is_none());
        let tiles = map.is_some() || vector.is_some();
        // Items that are only 3D content (PDOK links 3D Tiles and quantized meshes as items, for
        // 3D viewers) aren't offered, and the notes say so: the collection is left out, or listed
        // by its tiles alone.
        if let (None, Some(what)) = (link, json_items.first().and_then(|l| items_3d(url, l))) {
            match three_d.iter_mut().find(|(k, _)| *k == (what, tiles)) {
                Some((_, ids)) => ids.push(id),
                None => three_d.push(((what, tiles), vec![id])),
            }
            continue;
        }
        // A collection with tiles and no items link has no features to offer.
        if link.is_none() && tiles {
            continue;
        }
        let declared_geojson =
            link.and_then(|l| l.get("type").and_then(|t| t.as_str())).is_some_and(|t| t.to_ascii_lowercase().contains("geo+json"));
        // Without an items link: the standard path under the collections address. A relative
        // link is resolved against the document's address.
        let items = match link.and_then(|l| l.get("href").and_then(|h| h.as_str())) {
            Some(h) => match resolve(url, h) {
                Some(u) => u,
                None => {
                    unreadable += 1;
                    continue;
                }
            },
            None => format!("{root}/{}/items", encode(id)),
        };
        let items = if query_value(&items, "limit").is_some() { items } else { with_query(&items, &format!("limit={OGC_API_LIMIT}")) };
        // GeoJSON asked for unless the link says it is already.
        let items = if declared_geojson || query_value(&items, "f").is_some() { items } else { with_query(&items, "f=json") };
        service.layers.push(ServiceLayer {
            zooms: None,
            name: id.to_string(),
            title,
            offer: Offer::Features { url: items },
            bbox,
            tilesets: None,
            time: None,
            feature_info: None,
            legends: Vec::new(),
            legends_left_out: 0,
        });
    }
    if unreadable > 0 {
        service.notes.push(format!("{unreadable} collections link to their items with an address RustGIS doesn't fetch and are left out"));
    }
    for ((what, tiles), ids) in &three_d {
        let mut named = ids.iter().take(20).map(|i| format!("'{i}'")).collect::<Vec<_>>().join(", ");
        if ids.len() > 20 {
            named.push_str(&format!(", and {} more", ids.len() - 20));
        }
        let one = ids.len() == 1;
        let (noun, verb) = if one { ("collection", "offers") } else { ("collections", "offer") };
        service.notes.push(match (tiles, one) {
            (false, true) => format!("{noun} {named} {verb} {what}, {LEFT_OUT_3D}, so it is left out"),
            (false, false) => format!("{noun} {named} {verb} {what}, {LEFT_OUT_3D}, so they are left out"),
            (true, true) => format!("{noun} {named} also {verb} {what}, {LEFT_OUT_3D}; its tiles are listed"),
            (true, false) => format!("{noun} {named} also {verb} {what}, {LEFT_OUT_3D}; their tiles are listed"),
        });
    }
    if collections.len() > read {
        note_past_read_limit(&mut service, collections.len() - read, "collections", read);
        note_copied_addresses(&mut service, copied.div_ceil(read.max(1)), read);
    }
    service.incomplete = unreadable > 0 || collections.len() > MAX_LISTED_LAYERS.min(read);
    if service.layers.iter().any(|l| matches!(l.offer, Offer::Features { .. })) {
        service.notes.push(format!("a collection is read up to {} features on this computer, page by page", max_paged_features()));
    }
    if tiled > 0 {
        service.kind = if service.layers.iter().any(|l| matches!(l.offer, Offer::Features { .. })) {
            "OGC API Features and Tiles".into()
        } else {
            "OGC API Tiles".into()
        };
    }
    Ok(service)
}

/// Which tiles of an OGC API: map (pictures) or vector (Mapbox Vector Tiles).
#[derive(Clone, Copy, PartialEq)]
enum TileRel {
    Map,
    Vector,
}

/// The tiles of a dataset or collection in WebMercatorQuad, from its `tilesets-map` or
/// `tilesets-vector` link: the template at the usual path under the tileset list
/// (`…/WebMercatorQuad/{tileMatrix}/{tileRow}/{tileCol}`), and the list's address (JSON), whose
/// WebMercatorQuad tileset advertises the template [`resolve_tiles`] reads (the usual path is what
/// is used when that can't be read). The constructed template keeps the link's query except
/// `f` only under its checked source path; the third result counts a withheld destination.
fn tileset(from: &str, links: &[serde_json::Value], which: TileRel) -> Option<(String, String, bool)> {
    let suffix = match which {
        TileRel::Map => "tilesets-map",
        TileRel::Vector => "tilesets-vector",
    };
    let link = links
        .iter()
        .take(200)
        .filter(|l| l.get("rel").and_then(|r| r.as_str()).is_some_and(|r| r == suffix || r.ends_with(&format!("/{suffix}"))));
    // The JSON link first (or one that names no type), else any.
    let chosen: Vec<&serde_json::Value> = link.collect();
    let l = chosen.iter().find(|l| l.get("type").and_then(|t| t.as_str()).is_none_or(|t| t.contains("json"))).or_else(|| chosen.first())?;
    let href = resolve(from, l.get("href")?.as_str()?)?;
    let at = base(&href).trim_end_matches('/');
    if at.contains(['{', '}']) || at.len() > 2000 {
        return None;
    }
    // Map tiles come in the server's own image format (PNG or JPEG, which it picks); vector
    // tiles are asked as MVT.
    let template = match which {
        TileRel::Map => format!("{at}/WebMercatorQuad/{{z}}/{{y}}/{{x}}"),
        TileRel::Vector => format!("{at}/WebMercatorQuad/{{z}}/{{y}}/{{x}}?f=mvt"),
    };
    let list = if query_value(&href, "f").is_some() { href.clone() } else { with_query(&href, "f=json") };
    let inherited = crate::address::inherit_query(
        crate::login_address::inner(&href),
        crate::login_address::inner(&template),
        crate::address::Relation::Constructed,
        &["f"],
    );
    Some((crate::login_address::inherit(&template, &inherited.url), list, inherited.withheld))
}

/// Notice template shared by native discovery and the translated asynchronous UI resolver.
pub const QUERY_WITHHELD_NOTICE: &str = "{n} address(es) the service listed didn't get its keys or other settings: RustGIS sends those only to addresses it builds itself from the one given; add such an address with its own key if it needs one";

/// What an OGC API tiles document says on the way to a tile template: the template, or the
/// address of the document to read next (a tileset list's WebMercatorQuad tileset).
#[derive(Clone, Debug, PartialEq)]
pub enum TilesStep {
    Template(String),
    Next(String),
}

/// One discovery result and the number of destinations that lost query settings. Callers must
/// report this count, including when a later fetch fails and falls back to a constructed URL.
#[derive(Clone, Debug, PartialEq)]
pub struct TilesResolution {
    pub step: TilesStep,
    pub withheld_addresses: u32,
}

/// Applies the advertised-link policy; the document cannot claim a constructed relationship.
fn advertised_tiles(list: &str, to: &str, next: bool) -> TilesResolution {
    let inherited = crate::address::inherit_query(
        crate::login_address::inner(list),
        crate::login_address::inner(to),
        crate::address::Relation::Advertised,
        &["f"],
    );
    // Preserve only the destination's binding: a foreign document cannot recover a login
    // merely by linking back to the original query source's origin.
    let url = crate::login_address::inherit(to, &inherited.url);
    let step = if next {
        TilesStep::Next(if query_value(&url, "f").is_some() { url } else { with_query(&url, "f=json") })
    } else {
        TilesStep::Template(url)
    };
    TilesResolution { step, withheld_addresses: u32::from(inherited.withheld) }
}

/// One step of reading an OGC API tile template: `body` is the tileset list (or a tileset)
/// fetched from `doc`; `list` is the query source. Advertised links receive SAFE_OPTIONS only;
/// withheld settings are counted for the caller's notice. `None` when
/// the document names no WebMercatorQuad tileset or tile template.
pub fn resolve_tiles(list: &str, doc: &str, body: &[u8], vector: bool) -> Option<TilesResolution> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let links = |v: &serde_json::Value| v.get("links").and_then(|l| l.as_array()).cloned().unwrap_or_default();
    let Some(sets) = v.get("tilesets").and_then(|t| t.as_array()) else {
        // A tileset: its tile template.
        if !tile_data_type(&v, vector) {
            return None;
        }
        return item_template(doc, &links(&v), vector).map(|t| advertised_tiles(list, &t, false));
    };
    let t = sets.iter().take(200).find(|t| web_mercator_tileset(t) && tile_data_type(t, vector))?;
    let ls = links(t);
    if let Some(template) = item_template(doc, &ls, vector) {
        return Some(advertised_tiles(list, &template, false));
    }
    let next = ls
        .iter()
        .find(|l| l.get("rel").and_then(|r| r.as_str()).is_some_and(|r| r == "self" || r.ends_with("/tileset")))
        .and_then(|l| resolve(doc, l.get("href")?.as_str()?))?;
    Some(advertised_tiles(list, &next, true))
}

/// Keeps an absent declaration compatible with older services, but never treats coverage or
/// an unknown declared type as a map. OGC API Tiles 1.0 distinguishes map, vector and coverage.
fn tile_data_type(t: &serde_json::Value, vector: bool) -> bool {
    match t.get("dataType") {
        None => true,
        Some(declared) => match declared.as_str() {
            Some("map") => !vector,
            Some("vector") => vector,
            _ => false,
        },
    }
}

/// Recognizes the supported global tile pyramid from declared tileset metadata. A canonical
/// declaration identifies the grid; a tiling-scheme link locates a definition and may use an
/// arbitrary server path (OGC API Tiles 1.0, section 5.2).
fn web_mercator_tileset(t: &serde_json::Value) -> bool {
    let links = t.get("links").and_then(|l| l.as_array());
    let mut named: Vec<&str> =
        ["tileMatrixSetURI", "tileMatrixSetId", "tileMatrixSet"].iter().filter_map(|k| t.get(*k).and_then(|x| x.as_str())).collect();
    if named.is_empty() {
        named.extend(
            links
                .into_iter()
                .flatten()
                .filter(|l| {
                    l.get("rel")
                        .and_then(|r| r.as_str())
                        .is_some_and(|r| r == "tiling-scheme" || r == "http://www.opengis.net/def/rel/ogc/1.0/tiling-scheme")
                })
                .filter_map(|l| l.get("href").and_then(|h| h.as_str())),
        );
    }
    if named.is_empty()
        && let Some(id) = t.get("id").and_then(|id| id.as_str())
    {
        named.push(id);
    }
    !named.is_empty()
        && named.iter().all(|n| {
            base(n)
                .trim_end_matches('/')
                .rsplit(['/', ':'])
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case("WebMercatorQuad") || n.eq_ignore_ascii_case("GoogleMapsCompatible"))
        })
}

/// A tileset's advertised tile template (its `item` link, `{tileMatrix}/{tileRow}/{tileCol}`) as
/// `{z}/{y}/{x}`, in the tiles' format: MVT for vector tiles, an image (PNG first) for map tiles.
fn item_template(from: &str, links: &[serde_json::Value], vector: bool) -> Option<String> {
    let items: Vec<&serde_json::Value> = links
        .iter()
        .take(200)
        .filter(|l| l.get("rel").and_then(|r| r.as_str()).is_some_and(|r| r == "item" || r.ends_with("/item")))
        .filter(|l| l.get("href").and_then(|h| h.as_str()).is_some_and(|h| h.contains("{tileMatrix}")))
        .collect();
    let ty = |l: &&&serde_json::Value| l.get("type").and_then(|t| t.as_str()).unwrap_or("").to_ascii_lowercase();
    let pick = if vector {
        items.iter().find(|l| {
            let t = ty(l);
            t.contains("mapbox-vector-tile") || t.contains("mvt") || t.contains("protobuf")
        })
    } else {
        items.iter().find(|l| ty(l) == "image/png").or_else(|| items.iter().find(|l| ty(l).starts_with("image/")))
    }
    .or_else(|| items.iter().find(|link| link.get("type").is_none()))?;
    let href = pick.get("href")?.as_str()?;
    if href.len() > 2000 {
        return None;
    }
    let t = href.replace("{tileMatrix}", "{z}").replace("{tileRow}", "{y}").replace("{tileCol}", "{x}");
    // Only the three coordinates are filled in.
    let rest = t.replace("{z}", "").replace("{y}", "").replace("{x}", "");
    if rest.contains(['{', '}']) {
        return None;
    }
    let t = resolve(from, &t)?;
    is_web(&t).then_some(t)
}

// ---------------------------------------------------------------------------------------------
// Feature answers

/// How much of an answer's head and tail is searched for its paging members (they sit at the
/// start or the end of a feature collection).
const EDGE: usize = 64 * 1024;

/// The head and tail of an answer, as text.
fn edges(bytes: &[u8]) -> (String, String) {
    let head = bytes.get(..bytes.len().min(EDGE)).unwrap_or(bytes);
    let tail = bytes.get(bytes.len().saturating_sub(EDGE)..).unwrap_or(bytes);
    (String::from_utf8_lossy(head).into_owned(), String::from_utf8_lossy(tail).into_owned())
}

/// Whether `text` holds `"key": true`.
fn is_true(text: &str, key: &str) -> bool {
    text.match_indices(&format!("\"{key}\"")).any(|(i, m)| {
        text.get(i + m.len()..).and_then(|r| r.trim_start().strip_prefix(':')).is_some_and(|r| r.trim_start().starts_with("true"))
    })
}

/// Whether an address is one whose features RustGIS can read page by page past one answer: an
/// ArcGIS layer's query for JSON, GeoJSON or protocol buffers (`f`) that doesn't ask for a window
/// of its own (`resultOffset`, `resultRecordCount`), a WFS 2.0 `GetFeature` request for GeoJSON or
/// an OGC API `items` address that doesn't ask for another format (`f`).
pub fn pageable(url: &str) -> bool {
    let format = |key| query_value(url, key).map(|f| f.to_ascii_lowercase());
    let arcgis = || {
        is_arcgis_query(url) && !asks_window(url) && format("f").is_some_and(|f| ["json", "pjson", "geojson", "pbf"].contains(&f.as_str()))
    };
    let wfs = || is_wfs_query(url) && format("OUTPUTFORMAT").is_some_and(|f| f.contains("json"));
    let items = || ends_with_items(base(url)) && format("f").is_none_or(|f| f.contains("json"));
    arcgis() || wfs() || items()
}

/// The value of a query parameter that says something: not blank. Only the first of a repeated
/// parameter is judged, as the ArcGIS service of #4307 reads it, so a blank one ahead of a real
/// one counts as none (a blank `resultOffset=` is the same as none, as the query form leaves it).
pub(crate) fn given<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    query_value(url, key).filter(|v| !v.is_empty())
}

/// Whether an ArcGIS query asks for a window of its own, which is read as asked.
fn asks_window(url: &str) -> bool {
    ["resultOffset", "resultRecordCount"].iter().any(|k| given(url, k).is_some())
}

/// What to say beside a service address's answer added as it came, when it is only part of what
/// the service holds, with how to read every page when the address is [`pageable`]. A protocol
/// buffer answer's cut is already said by its reader: only how is added.
pub fn unread_pages(url: &str, bytes: &[u8]) -> Option<String> {
    const HOW: &str = "to read every page: Add Data From URL › Advanced › Read every page, or layer.addUrl with \"allPages\": true";
    let pages = pageable(url);
    // Any `GetFeature` request says its cut, also one paging leaves as asked (WFS 1.x, its own
    // `COUNT` or `STARTINDEX`).
    if !(pages || is_arcgis_query(url) || is_get_feature(url)) {
        return None;
    }
    if crate::esripbf::is_esripbf(bytes) {
        // No feature is decoded to learn that the answer was cut.
        let cut = pages && crate::esripbf::read_page_within(bytes, "", 0).is_ok_and(|p| p.exceeded_transfer_limit);
        return cut.then(|| HOW.to_string());
    }
    cut_note(url, bytes, true).map(|(note, read_on)| if pages && read_on { format!("{note}; {HOW}") } else { note })
}

/// What to say beside a service's features as its reader left them, when they are only part of
/// what it holds. A JSON answer short only by its total isn't judged here: joined pages keep the
/// first page's `totalFeatures`, and the paged and WFS 1.x readers say their own shortfall, so
/// it would be said twice or wrongly. A single answer short only by its total goes unsaid.
pub fn answer_cut(url: &str, bytes: &[u8]) -> Option<String> {
    cut_note(url, bytes, false).map(|(note, _)| note)
}

/// The members of a feature answer that can say it is cut, each by its last value when repeated,
/// as the readers that add the features keep it.
#[derive(Default)]
struct CutMembers<'a> {
    exceeded: Option<serde_json::Value>,
    properties: Option<&'a RawValue>,
    matched: Option<serde_json::Value>,
    returned: Option<serde_json::Value>,
    total: Option<serde_json::Value>,
    links: Option<serde_json::Value>,
    features: Option<Count>,
}

impl<'de: 'a, 'a> Deserialize<'de> for CutMembers<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Members<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> serde::de::Visitor<'de> for Members<'a> {
            type Value = CutMembers<'a>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<CutMembers<'a>, A::Error> {
                let mut found = CutMembers::default();
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "exceededTransferLimit" => found.exceeded = map.next_value()?,
                        "properties" => found.properties = map.next_value()?,
                        "numberMatched" => found.matched = map.next_value()?,
                        "numberReturned" => found.returned = map.next_value()?,
                        "totalFeatures" => found.total = map.next_value()?,
                        "links" => found.links = map.next_value()?,
                        "features" => found.features = map.next_value()?,
                        _ => {
                            map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(found)
            }
        }
        d.deserialize_map(Members(std::marker::PhantomData))
    }
}

/// The `exceededTransferLimit` of a feature answer's `properties` object, by its last value when
/// repeated, as [`CutMembers`] keeps the top-level one; its other members are skipped, not built,
/// and anything but an object holds no flag.
struct RecordLimit(Option<serde_json::Value>);

impl<'de> Deserialize<'de> for RecordLimit {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Members;
        impl<'de> serde::de::Visitor<'de> for Members {
            type Value = RecordLimit;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<RecordLimit, A::Error> {
                let mut exceeded = None;
                while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if key == "exceededTransferLimit" {
                        exceeded = map.next_value()?;
                    } else {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(RecordLimit(exceeded))
            }
        }
        d.deserialize_map(Members)
    }
}

/// How many items an array holds, none of them kept.
struct Count(usize);

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Items;
        impl<'de> serde::de::Visitor<'de> for Items {
            type Value = Count;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut items: A) -> std::result::Result<Count, A::Error> {
                let mut n = 0;
                while items.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    n += 1;
                }
                Ok(Count(n))
            }
        }
        d.deserialize_seq(Items)
    }
}

/// Whether a feature answer is cut, judged in JSON by its top-level members wherever they sit,
/// in one pass that keeps no feature (a feature's attributes of those names say nothing), and in
/// GML by its root ([`gml_cut`]). With the note, whether paging reads on from this answer: an OGC
/// API one only by a `next` link it follows, a GML one never. `totals` also judges a JSON WFS
/// answer by its total ([`wfs_short_note`]). None for an answer that is neither.
fn cut_note(url: &str, bytes: &[u8], totals: bool) -> Option<(String, bool)> {
    // A count asked for holds no features by design.
    if is_get_feature(url) && query_value(url, "RESULTTYPE").is_some_and(|v| v.eq_ignore_ascii_case("hits")) {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if bytes.trim_ascii_start().starts_with(b"<") {
        return gml_cut(url, bytes).map(|note| (note, false));
    }
    let answer: CutMembers = serde_json::from_slice(bytes).ok()?;
    let in_properties = answer.properties.and_then(|p| serde_json::from_str::<RecordLimit>(p.get()).ok()).and_then(|p| p.0);
    let flagged = |v: Option<&serde_json::Value>| v.and_then(serde_json::Value::as_bool) == Some(true);
    if flagged(answer.exceeded.as_ref()) || flagged(in_properties.as_ref()) {
        return Some((RECORD_LIMIT.into(), true));
    }
    let followed = answer.links.as_ref().is_some_and(|links| next_page(url, &serde_json::json!({ "links": links })).is_some());
    let read_on = followed || !ends_with_items(base(url));
    let number = |v: &Option<serde_json::Value>| v.as_ref().and_then(serde_json::Value::as_u64);
    // OGC API Features may leave `numberReturned` out: its features say it.
    let counted = || answer.features.as_ref().filter(|_| ends_with_items(base(url))).map(|count| count.0 as u64);
    if let (Some(matched), Some(returned)) = (number(&answer.matched), number(&answer.returned).or_else(counted))
        && matched > returned
    {
        return Some((one_page_of(returned, matched), read_on));
    }
    let next = |link: &serde_json::Value| link.get("rel").and_then(serde_json::Value::as_str) == Some("next");
    if answer.links.as_ref().and_then(serde_json::Value::as_array).is_some_and(|links| links.iter().any(next)) {
        return Some((ONE_PAGE.into(), read_on));
    }
    let total = number(&answer.total).or_else(|| number(&answer.matched));
    answer
        .features
        .filter(|_| totals && is_get_feature(url))
        .and_then(|Count(read)| wfs_short_note(url, total, read))
        .map(|note| (note, true))
}

/// A note when a GML feature collection says it is only part of what the service holds, by its
/// root's attributes: WFS 2.0's `numberMatched` above `numberReturned` or a `next` address, or
/// WFS 1.1's `numberOfFeatures` reaching the `MAXFEATURES` asked for. Reading stops at the root's
/// start tag: the answer's head is read, then twice as much while the tag isn't whole in it.
fn gml_cut(url: &str, bytes: &[u8]) -> Option<String> {
    let mut end = EDGE;
    loop {
        let head = String::from_utf8_lossy(bytes.get(..end).unwrap_or(bytes));
        if let Some(root) = root_tag(&head) {
            return root_cut(url, &root);
        }
        if end >= bytes.len() {
            return None;
        }
        end = end.saturating_mul(2);
    }
}

/// The first element's start tag in `text`, when it is whole there.
fn root_tag(text: &str) -> Option<quick_xml::events::BytesStart<'_>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(text);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => return Some(e),
            Ok(Event::Eof) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// [`gml_cut`] of a root element's start tag.
fn root_cut(url: &str, root: &quick_xml::events::BytesStart) -> Option<String> {
    if root.local_name().into_inner() != "FeatureCollection" {
        return None;
    }
    let attribute = |name: &str| root.attributes().flatten().find(|a| a.key.local_name().into_inner() == name);
    let number = |name: &str| attribute(name)?.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?.trim().parse::<u64>().ok();
    if let (Some(matched), Some(returned)) = (number("numberMatched"), number("numberReturned"))
        && matched > returned
    {
        return Some(one_page_of(returned, matched));
    }
    if attribute("next").is_some() {
        return Some(ONE_PAGE.into());
    }
    let read = usize::try_from(number("numberOfFeatures")?).ok()?;
    wfs_short_note(url, None, read)
}

/// A note when a WFS answer of `read` features may be short of what the service holds, by its
/// total (`totalFeatures`, or `numberMatched`), or, for WFS 1.x with no total, by reaching the
/// `MAXFEATURES` it asked for.
fn wfs_short_note(url: &str, total: Option<u64>, read: usize) -> Option<String> {
    match total {
        Some(total) => (total > read as u64).then(|| {
            format!("{read} of {total} WFS features read: the server reported more features than it returned; the read may be incomplete")
        }),
        None => query_value(url, "MAXFEATURES")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&limit| is_legacy_wfs_query(url) && limit > 0 && read >= limit)
            .map(|limit| {
                format!(
                    "{read} WFS features read: the requested limit of {limit} was reached without a next link; the read may be incomplete"
                )
            }),
    }
}

const RECORD_LIMIT: &str = "the server sent its first features only (its record limit); the rest aren't read";
const ONE_PAGE: &str = "the server sent one page of its features; the rest aren't read";

fn one_page_of(returned: u64, matched: u64) -> String {
    format!("the server sent {returned} of its {matched} features (one page); the rest aren't read")
}

/// The fewest features [`max_paged_features`] allows, and its limit in the browser.
pub const PAGED_FEATURES_FLOOR: usize = 100_000;
/// The most [`max_paged_features`] allows, however much memory the computer has.
pub const PAGED_FEATURES_CEILING: usize = 1_000_000;

/// Most features read from a collection that comes in pages: on the desktop, as many as a quarter
/// of the computer's memory holds at 20 KB each (about 100,000 for every 8 GB, the pages read
/// included), from [`PAGED_FEATURES_FLOOR`] up to [`PAGED_FEATURES_CEILING`] (#1318).
/// Less once RustGIS holds more than half the memory, never below the floor ([`crate::memory::planned`], #2431).
pub fn max_paged_features() -> usize {
    crate::memory::planned(PAGED_FEATURES_FLOOR, PAGED_FEATURES_CEILING, 20 << 10)
}

/// The most bytes of why a layer's protocol buffer pages couldn't be read that its note says.
const MAX_REASON: usize = 200;

/// The note of a layer read in GeoJSON because its protocol buffer pages couldn't be read (`why`),
/// before the reading's own `note` (preserving any loss code on `note`).
fn read_in_geojson(why: &str, note: Option<crate::loss::Note>) -> crate::loss::Note {
    let said = format!("its protocol buffer pages couldn't be read ({why}), so it is read in GeoJSON");
    match note {
        Some(note) => note.map_text(|t| format!("{said}; {t}")),
        None => crate::loss::Note::plain(said),
    }
}

/// The least memory [`max_decoded_bytes`] allows, and its limit in the browser.
pub const DECODED_FLOOR: usize = 512 << 20;
/// The most memory [`max_decoded_bytes`] allows, however much the computer has.
pub const DECODED_CEILING: usize = 3 << 30;

/// Most memory, in bytes, an ArcGIS layer's protocol buffer pages may take once read: on the
/// desktop a quarter of the computer's memory, from [`DECODED_FLOOR`] up to [`DECODED_CEILING`].
/// The download budget doesn't bound it: a vertex takes 1 to 3 bytes in a page and 16 read.
/// Less once RustGIS holds more than half the memory, never below the floor ([`crate::memory::planned`], #2431).
pub fn max_decoded_bytes() -> usize {
    crate::memory::planned(DECODED_FLOOR, DECODED_CEILING, 1)
}

/// A non-empty `sortBy=...` query parameter in `url`, in any case.
/// A `;` separates here whatever the address, not only a WFS's ([`asks_wfs`]): this is copied from a
/// service's address to its requests, which can go to another host, so what follows a `;`, any `;`
/// (a token, say), never rides along with `sortBy`.
fn wfs_sort_param(url: &str) -> Option<&str> {
    let q = crate::login_address::inner(url).split('#').next().and_then(|u| u.split_once('?')).map_or("", |(_, q)| q);
    query_params(q, true)
        .map(|(_, kv)| kv.split(';').next().unwrap_or(kv))
        .find(|kv| kv.split_once('=').is_some_and(|(k, v)| k.eq_ignore_ascii_case("sortby") && !v.trim().is_empty()))
}

/// Appends `sort_by` (`sortBy=…`) when `url` does not already set `SORTBY`.
fn with_wfs_sort(url: String, sort_by: Option<&str>) -> String {
    match sort_by {
        Some(s) if query_value(&url, "sortby").is_none() && wfs_sort_param(&url).is_none() => with_query(&url, s),
        _ => url,
    }
}

/// Keeps the first request's `sortBy` on a WFS KVP `GetFeature` next link that lacks one;
/// opaque links (cursors or tokens without `REQUEST`) are left unchanged.
fn carry_wfs_sort(first_url: &str, url: String) -> String {
    if query_value(&url, "REQUEST").is_some_and(|v| v.eq_ignore_ascii_case("GetFeature")) {
        with_wfs_sort(url, wfs_sort_param(first_url))
    } else {
        url
    }
}

/// Whether a link followed from a sorted WFS request doesn't ask for its order ([`carry_wfs_sort`]).
fn leaves_sort_out(first_url: &str, next: &str) -> bool {
    is_get_feature(first_url) && wfs_sort_param(first_url).is_some() && wfs_sort_param(next).is_none()
}

/// What a read says that may hold a row without an id twice, and so lack another.
const IDLESS_OVERLAP: &str = "possible overlap in rows without ids; all returned rows are kept and the read may be incomplete";

/// Removes a query parameter in any case, preserving login bindings and fragments.
fn without_query_param(query: &str, key: &str) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(query) {
        return crate::login_address::inherit(query, &without_query_param(bound.url, key));
    }
    let (url, fragment) = query.split_once('#').map_or((query, None), |(u, f)| (u, Some(f)));
    let (base, q) = url.split_once('?').unwrap_or((url, ""));
    let kept = kept_params(q, |k| !k.eq_ignore_ascii_case(key));
    let out = if kept.is_empty() { base.to_string() } else { format!("{base}?{kept}") };
    if let Some(f) = fragment { format!("{out}#{f}") } else { out }
}

/// Decodes `%XX` and `+` in a query value for matching against exception messages.
fn decode_query_value(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'+' {
            out.push(b' ');
            i += 1;
        } else if b == b'%'
            && let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2))
            && let (Some(hi), Some(lo)) = ((hi as char).to_digit(16), (lo as char).to_digit(16))
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `haystack` (already ASCII-lowercased) contains `token` (already ASCII-lowercased)
/// bounded away from adjacent identifier characters.
fn contains_word_token(haystack: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let step = token.chars().next().map_or(1, char::len_utf8);
    let bytes = haystack.as_bytes();
    let mut from = 0;
    while let Some(rel) = haystack.get(from..).and_then(|s| s.find(token)) {
        let start = from + rel;
        let end = start + token.len();
        let before_ok = start == 0 || bytes.get(start - 1).is_none_or(|&b| !is_ident(b));
        let after_ok = bytes.get(end).is_none_or(|&b| !is_ident(b));
        if before_ok && after_ok {
            return true;
        }
        from = start + step;
    }
    false
}

/// Whether a WFS answer refused a request carrying the address's `SORTBY` (HTTP 400, or a
/// bounded XML exception report naming `sortBy` or one of its sorted properties).
fn wfs_sort_refused(answer: &Result<Vec<u8>, String>, sort_by: &str) -> bool {
    match answer {
        Err(error) => page_error_status(error) == Some(400),
        Ok(bytes) => {
            if bytes.len() > DESCRIPTION_MAX {
                return false;
            }
            let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes).trim_ascii_start();
            if !trimmed.starts_with(b"<") {
                return false;
            }
            let Ok(text) = std::str::from_utf8(trimmed) else { return false };
            let Ok(doc) = xml(text, 1024) else { return false };
            let root = doc.root_element();
            if !is_exception(local(&root)) {
                return false;
            }
            if root.descendants().any(|n| {
                n.is_element()
                    && n.attributes().any(|a| a.name().eq_ignore_ascii_case("locator") && a.value().to_ascii_lowercase().contains("sortby"))
            }) {
                return true;
            }
            let body = text_of(&root).to_ascii_lowercase();
            if body.contains("sortby") || body.contains("sort by") {
                return true;
            }
            let decoded = decode_query_value(sort_by).to_ascii_lowercase();
            decoded.split(',').any(|term| {
                let Some(prop) = term.split_whitespace().next() else { return false };
                let local_prop = prop.rsplit(':').next().unwrap_or(prop);
                contains_word_token(&body, prop) || (local_prop != prop && contains_word_token(&body, local_prop))
            })
        }
    }
}

/// A feature collection page's JSON `next` link, resolved against the page's address.
fn next_page(url: &str, page: &serde_json::Value) -> Option<String> {
    page.get("links")?
        .as_array()?
        .iter()
        .filter(|link| {
            link.get("rel").and_then(|rel| rel.as_str()) == Some("next")
                && link.get("type").and_then(|kind| kind.as_str()).is_none_or(|kind| kind.contains("json"))
        })
        .find_map(|link| resolve(url, link.get("href")?.as_str()?))
}

/// Whether an ArcGIS answer says it stopped at the server's record limit (`exceededTransferLimit`,
/// a member of the collection or, in GeoJSON, of its `properties`).
fn exceeded(page: &serde_json::Value) -> bool {
    [page.get("exceededTransferLimit"), page.pointer("/properties/exceededTransferLimit")]
        .iter()
        .any(|v| v.and_then(|v| v.as_bool()) == Some(true))
}

/// What an ArcGIS layer read from a query asking for a window of its own says of its symbology,
/// which its description says and isn't asked for (#2152).
const WINDOW_DRAWING: &str = "its service's symbology, not read for an address that asks for its own resultOffset or resultRecordCount, drawn with RustGIS's single symbol";

/// What an ArcGIS layer says of its symbology when its description couldn't be read (`why`), cut
/// and with any secret left out (#2152).
fn drawing_unread(why: &str) -> String {
    // An error holding an address isn't repeated: `redact` keeps its path, which can hold a key.
    let mut why = if why.contains("://") { "its description couldn't be fetched".to_string() } else { crate::diagnostics::redact(why) };
    crate::diagnostics::cut_with_ellipsis(&mut why, MAX_REASON);
    format!("its service's symbology, which RustGIS couldn't read ({why}), drawn with RustGIS's single symbol")
}

/// Whether an address is an ArcGIS layer's query (`…/FeatureServer/0/query`, `…/MapServer/3/query`).
pub(crate) fn is_arcgis_query(url: &str) -> bool {
    let b = base(url).trim_end_matches('/').to_ascii_lowercase();
    b.ends_with("/query") && (b.contains("/featureserver/") || b.contains("/mapserver/"))
}

/// How an ArcGIS layer is read past its record limit: pages of `size` features, in the order of
/// its object ids (`order`) so that no feature is skipped or read twice.
#[derive(Debug, PartialEq)]
pub(crate) struct ArcgisPaging {
    pub(crate) size: Option<usize>,
    pub(crate) order: Option<String>,
}

/// How a layer's description (`…/FeatureServer/0?f=json`) lets it be read in pages: `None` unless it
/// says it supports them (`advancedQueryCapabilities.supportsPagination`, from ArcGIS Server 10.3).
/// Its `maxRecordCount` is the page size when it is a count RustGIS would ask for; its object id
/// field, the order, when it is a plain field name (it goes into the address).
pub(crate) fn arcgis_paging(layer: &serde_json::Value) -> Option<ArcgisPaging> {
    if layer.pointer("/advancedQueryCapabilities/supportsPagination").and_then(|p| p.as_bool()) != Some(true) {
        return None;
    }
    let size = layer
        .get("maxRecordCount")
        .and_then(|m| m.as_u64())
        .and_then(|m| usize::try_from(m).ok())
        .filter(|m| (1..=max_paged_features()).contains(m));
    let oid_field = || {
        layer
            .get("fields")?
            .as_array()?
            .iter()
            .find(|f| f.get("type").and_then(|t| t.as_str()) == Some("esriFieldTypeOID"))?
            .get("name")?
            .as_str()
    };
    let order = layer
        .get("objectIdField")
        .and_then(|o| o.as_str())
        .or_else(oid_field)
        .filter(|n| !n.is_empty() && n.len() <= 128 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .map(str::to_string);
    Some(ArcgisPaging { size, order })
}

/// Whether a layer's description lists protocol buffers among the formats its queries answer in
/// (`supportedQueryFormats`, such as `"JSON, geoJSON, PBF"`).
pub(crate) fn supports_pbf(layer: &serde_json::Value) -> bool {
    layer.get("supportedQueryFormats").and_then(|f| f.as_str()).is_some_and(|f| f.split(',').any(|f| f.trim().eq_ignore_ascii_case("pbf")))
}

/// An ArcGIS query asking for its answer as `format` (`f`, in any case), in place of the format
/// it named; its fragment kept, as [`with_query`] keeps it.
fn with_format(query: &str, format: &str) -> String {
    with_query_value(query, "f", format)
}

/// An ArcGIS query asking for its features' heights (`returnZ`) and measures (`returnM`) too, where
/// `z` and `m` say: a server leaves them out unasked, without a word (#5867). A query that says
/// itself whether it wants them is left as it is.
pub(crate) fn with_heights(query: &str, z: bool, m: bool) -> String {
    [("returnZ", z), ("returnM", m)]
        .into_iter()
        .filter(|(_, has)| *has)
        .fold(query.to_string(), |q, (key, _)| if given(&q, key).is_some() { q } else { with_query_value(&q, key, "true") })
}

/// The vertical system an ArcGIS layer's description says its heights are in.
#[derive(Debug)]
pub(crate) struct ArcgisVertical {
    pub(crate) block: crate::crs_block::CrsBlock,
    /// The loss to say for heights in one that can't be recorded (EPSG doesn't have it), which
    /// `block` has as unknown.
    pub(crate) dropped: Option<crate::loss::Note>,
    /// Whether the description says the layer has heights. A map service's may not say.
    pub(crate) has_z: bool,
}

/// What `layer`'s description says of the vertical system of its heights; its answers name none.
/// `None` when the description names none, or says the layer has no heights, and for a `query` that
/// asks for no heights or for a vertical system of its own (`outSR`). A server asked for another
/// horizontal system leaves the heights as they are.
pub(crate) fn arcgis_vertical(layer: &serde_json::Value, query: &str) -> Option<ArcgisVertical> {
    use crate::crs_block::CrsBlock;
    let off = |key: &str| given(query, key).is_some_and(|v| v.eq_ignore_ascii_case("false"));
    let own = given(query, "outSR").is_some_and(|v| {
        let system = crate::address::percent_decode(v).to_ascii_uppercase();
        ["VCS", "VERT"].iter().any(|k| system.contains(k))
    });
    let has_z = layer.get("hasZ").and_then(serde_json::Value::as_bool);
    if has_z == Some(false) || off("returnZ") || off("returnGeometry") || own {
        return None;
    }
    let has_z = has_z == Some(true);
    // How the layer is stored, then the system its extent is given in.
    [layer.get("sourceSpatialReference"), layer.pointer("/extent/spatialReference")].into_iter().flatten().find_map(|reference| {
        let code =
            |key: &str| reference.get(key).and_then(serde_json::Value::as_u64).and_then(|c| u32::try_from(c).ok()).filter(|c| *c != 0);
        let codes = [code("latestVcsWkid"), code("vcsWkid")];
        if let Some(block) = codes.into_iter().flatten().find_map(CrsBlock::of_epsg) {
            return Some(ArcgisVertical { block, dropped: None, has_z });
        }
        if let Some(code) = codes.into_iter().flatten().next() {
            let dropped = crate::raster::wkt::vertical_dropped(&format!("code {code}"));
            return Some(ArcgisVertical { block: CrsBlock::unknown(), dropped: Some(dropped), has_z });
        }
        let wkt = reference.get("wkt")?.as_str()?;
        let mut notes: crate::loss::Notes = crate::raster::wkt::vertical_note(wkt).into_iter().collect();
        // Heights above an ellipsoid are unknown below, whichever datum's: its horizontal system isn't
        // read for that, as one without a code would take a place among the custom ones.
        let block = crate::raster::wkt::vertical_recorded(wkt, None, &mut notes)?;
        if block.is_ellipsoidal() {
            // Its answers can be in another datum than the description's, their heights as stored.
            let dropped = crate::raster::wkt::vertical_dropped("heights above the ellipsoid");
            return Some(ArcgisVertical { block: CrsBlock::unknown(), dropped: Some(dropped), has_z });
        }
        Some(ArcgisVertical { block, dropped: notes.into_iter().next(), has_z })
    })
}

/// Whether a GeoJSON answer (`bytes`) holds at least one 3D position (`[x, y, z]`) inside its
/// geometries, scanned without allocating a JSON tree.
fn geojson_has_height(bytes: &[u8]) -> bool {
    use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use std::fmt;

    const MAX_DEPTH: usize = 64;

    enum Mode {
        Root,
        Features,
        Feature,
        Geometries,
        Geometry,
        Coords,
    }

    struct Scan<'a> {
        mode: Mode,
        depth: usize,
        found: &'a mut bool,
    }

    impl<'de> DeserializeSeed<'de> for Scan<'_> {
        type Value = ();

        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
            if *self.found || self.depth >= MAX_DEPTH {
                IgnoredAny::deserialize(d)?;
                return Ok(());
            }
            d.deserialize_any(self)
        }
    }

    enum Elem {
        Number(bool),
        Other,
    }

    struct CoordElem<'a> {
        depth: usize,
        found: &'a mut bool,
    }

    impl<'de> DeserializeSeed<'de> for CoordElem<'_> {
        type Value = Elem;

        fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> std::result::Result<Elem, D::Error> {
            if *self.found || self.depth >= MAX_DEPTH {
                IgnoredAny::deserialize(d)?;
                return Ok(Elem::Other);
            }
            d.deserialize_any(self)
        }
    }

    impl<'de> Visitor<'de> for CoordElem<'_> {
        type Value = Elem;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a coordinate value or nested coordinate array")
        }

        fn visit_i64<E: de::Error>(self, _: i64) -> std::result::Result<Elem, E> {
            Ok(Elem::Number(true))
        }

        fn visit_u64<E: de::Error>(self, _: u64) -> std::result::Result<Elem, E> {
            Ok(Elem::Number(true))
        }

        fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Elem, E> {
            Ok(Elem::Number(v.is_finite()))
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Elem, A::Error> {
            scan_coords(&mut seq, self.depth + 1, self.found)?;
            Ok(Elem::Other)
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> std::result::Result<Elem, E> {
            Ok(Elem::Other)
        }

        fn visit_str<E: de::Error>(self, _: &str) -> std::result::Result<Elem, E> {
            Ok(Elem::Other)
        }

        fn visit_unit<E: de::Error>(self) -> std::result::Result<Elem, E> {
            Ok(Elem::Other)
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Elem, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Elem::Other)
        }
    }

    fn scan_coords<'de, A: SeqAccess<'de>>(seq: &mut A, depth: usize, found: &mut bool) -> std::result::Result<(), A::Error> {
        let mut index = 0usize;
        let mut finite_xy = true;
        while let Some(elem) = seq.next_element_seed(CoordElem { depth, found })? {
            if *found {
                return Err(de::Error::custom("found"));
            }
            match elem {
                Elem::Number(finite) => {
                    if index < 2 {
                        finite_xy &= finite;
                    } else if index == 2 && finite_xy && finite {
                        *found = true;
                        return Err(de::Error::custom("found"));
                    }
                }
                Elem::Other => {
                    finite_xy = false;
                }
            }
            index = index.saturating_add(1);
        }
        Ok(())
    }

    impl<'de> Visitor<'de> for Scan<'_> {
        type Value = ();

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("GeoJSON")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                let next = match (&self.mode, key.as_ref()) {
                    (Mode::Root, "features") => Some(Mode::Features),
                    (Mode::Root | Mode::Feature, "geometry") => Some(Mode::Geometry),
                    (Mode::Root | Mode::Geometry, "geometries") => Some(Mode::Geometries),
                    (Mode::Root | Mode::Geometry, "coordinates") => Some(Mode::Coords),
                    _ => None,
                };
                match next {
                    Some(mode) => map.next_value_seed(Scan { mode, depth: self.depth + 1, found: self.found })?,
                    None => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                if *self.found {
                    return Err(de::Error::custom("found"));
                }
            }
            Ok(())
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
            match self.mode {
                Mode::Features => {
                    while seq.next_element_seed(Scan { mode: Mode::Feature, depth: self.depth + 1, found: self.found })?.is_some() {
                        if *self.found {
                            return Err(de::Error::custom("found"));
                        }
                    }
                }
                Mode::Geometries => {
                    while seq.next_element_seed(Scan { mode: Mode::Geometry, depth: self.depth + 1, found: self.found })?.is_some() {
                        if *self.found {
                            return Err(de::Error::custom("found"));
                        }
                    }
                }
                Mode::Coords => scan_coords(&mut seq, self.depth + 1, self.found)?,
                _ => while seq.next_element::<IgnoredAny>()?.is_some() {},
            }
            Ok(())
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> std::result::Result<(), E> {
            Ok(())
        }
        fn visit_i64<E: de::Error>(self, _: i64) -> std::result::Result<(), E> {
            Ok(())
        }
        fn visit_u64<E: de::Error>(self, _: u64) -> std::result::Result<(), E> {
            Ok(())
        }
        fn visit_f64<E: de::Error>(self, _: f64) -> std::result::Result<(), E> {
            Ok(())
        }
        fn visit_str<E: de::Error>(self, _: &str) -> std::result::Result<(), E> {
            Ok(())
        }
        fn visit_unit<E: de::Error>(self) -> std::result::Result<(), E> {
            Ok(())
        }
    }

    let mut found = false;
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let _ = Scan { mode: Mode::Root, depth: 0, found: &mut found }.deserialize(&mut de);
    found
}

/// Applies `vertical` from an ArcGIS layer's description to a decoded dataset, reporting an
/// unrecordable vertical system once when the features have heights.
fn apply_arcgis_vertical(ds: &mut crate::Dataset, report: &mut crate::ReadReport, vertical: Option<ArcgisVertical>) {
    let (block, dropped) = vertical.map(|v| (v.block, v.dropped)).unzip();
    if ds.features.rows().any(crate::has_height) {
        report.messages.extend(dropped.flatten());
    }
    // Heights without one are in an unknown one.
    ds.record_vertical(block);
}

/// The note of an ArcGIS layer with measures read in GeoJSON, which its server writes without them
/// even when asked.
fn measures_left_out() -> crate::loss::Note {
    crate::loss::Note::loss(
        crate::loss::LossCode::DroppedZm,
        "the layer has M values (measures), which its server leaves out of GeoJSON, so they aren't read",
    )
}

/// Applies `wrap` to the first note (or `None` when empty) and keeps any remaining notes intact.
fn with_first_note(notes: crate::loss::Notes, wrap: impl FnOnce(Option<crate::loss::Note>) -> crate::loss::Note) -> crate::loss::Notes {
    let mut iter = notes.into_iter();
    let first = wrap(iter.next());
    std::iter::once(first).chain(iter).collect()
}

/// Replaces one query value in any case, preserving opaque settings, login bindings and fragments.
pub(crate) fn with_query_value(query: &str, key: &str, value: &str) -> String {
    with_query(&without_query_param(query, key), &format!("{key}={}", encode(value)))
}

/// An ArcGIS feature query with its SQL where clause replaced as one encoded value. Other
/// service protocols return None, so a caller cannot silently ignore an unsupported filter.
pub fn features_where(query: &str, clause: &str) -> Option<String> {
    is_arcgis_query(query).then(|| with_query_value(query, "where", clause))
}

/// A bounded service error envelope, including those returned with HTTP 200 instead of 5xx.
/// Feature collections and binary pages are left to their own readers.
fn arcgis_page_error(bytes: &[u8]) -> Option<String> {
    if bytes.len() > EDGE {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    arcgis_error_text(&v)
}

/// What an ArcGIS answer already read (`v`) says when it is the service's error (`{"error": …}`),
/// whatever its size, as [`arcgis_page_error`] says it.
pub(crate) fn arcgis_error_text(v: &serde_json::Value) -> Option<String> {
    let error = v.get("error")?.as_object()?;
    let code = error.get("code").and_then(serde_json::Value::as_u64).unwrap_or(0);
    let message = error.get("message").and_then(serde_json::Value::as_str).unwrap_or("query refused");
    let mut message = crate::diagnostics::redact(message);
    crate::diagnostics::cut_with_ellipsis(&mut message, MAX_REASON);
    Some(format!("service error: {code}: {message}"))
}

/// What [`page_error_detail`] says of a cause it can't show: a constant, so no address leaks.
const HIDDEN_CAUSE: &str = " (its cause isn't shown, as it holds the address)";

/// An optional detail for a page notice. URL paths can hold keys. When an error contains
/// an address, repeat only a parsed status or a fixed reason from the fetcher; another cause is
/// said to exist ([`HIDDEN_CAUSE`]) but not shown.
fn page_error_detail(error: &str) -> String {
    use crate::diagnostics::fetch_reason::*;
    // A leading code (a browser fetch's timer, #4972) isn't part of the reason said in brackets.
    let failure = crate::error::Fail::from_legacy(error);
    let error = failure.body();
    if error.contains("://") {
        if let Some(status) = page_error_status(error) {
            return format!(" (HTTP {status})");
        }
        let reasons = [PAGES_TIMED_OUT, ADDRESS_HAS_SPACES, HTTP_ONLY, DOWNGRADE_REDIRECT, FORBIDDEN_ADDRESS, PUBLIC_TO_LOCAL];
        // The transport can prefix a URL and append details such as a size or browser error.
        // Only emit a literal from the allowlist, even if the surrounding text is hostile.
        let reason =
            std::iter::once(error).chain(error.match_indices(": ").filter_map(|(at, sep)| error.get(at + sep.len()..))).find_map(|tail| {
                reasons.into_iter().find(|&reason| tail == reason).or_else(|| {
                    [(BROWSER_UNREACHABLE, " ("), (STALLED, " "), (LARGER_THAN, " ")]
                        .into_iter()
                        .find_map(|(reason, separator)| tail.strip_prefix(reason)?.starts_with(separator).then_some(reason))
                })
            });
        // A cause that matches none holds the address, so it isn't shown; that one exists is.
        return reason.map_or_else(|| HIDDEN_CAUSE.to_string(), |reason| format!(" ({reason})"));
    }
    let mut error = crate::diagnostics::redact(error);
    crate::diagnostics::cut_with_ellipsis(&mut error, MAX_REASON);
    format!(" ({error})")
}

/// Reads only transport status prefixes or our own service-error prefix, never a number in a URL.
fn page_error_status(error: &str) -> Option<u16> {
    let error = error.trim();
    let rest =
        error.strip_prefix("http status: ").or_else(|| error.strip_prefix("HTTP ")).or_else(|| error.strip_prefix("service error: "))?;
    let (code, after) = rest.split_at_checked(3)?;
    (after.is_empty() || after.starts_with(':') || after.starts_with(" (retry after ")).then(|| code.parse().ok()).flatten()
}

/// Size-sensitive failures only. Cancellation, exhausted read budgets, authorization and invalid
/// queries must not cause extra requests; an individual transport timeout leaves room to retry.
fn smaller_page_may_help(error: &str) -> bool {
    // A requested wait isn't a size failure.
    if error.contains(" (retry after ") {
        return false;
    }
    if let Some(status) = page_error_status(error) {
        return status == 408 || (500..600).contains(&status);
    }
    let error = error.to_ascii_lowercase();
    error != crate::diagnostics::fetch_reason::PAGES_TIMED_OUT
        && !error.contains("cancelled")
        && ["timeout", "timed out", "connection reset", "connection aborted", "unexpected eof"].iter().any(|s| error.contains(s))
}

/// The description of the layer an ArcGIS query reads (`…/FeatureServer/0?f=json`), with the
/// query's token.
pub(crate) fn arcgis_layer_url(query: &str) -> String {
    if let Ok(Some(bound)) = crate::login_address::parse(query) {
        return crate::login_address::inherit(query, &arcgis_layer_url(bound.url));
    }
    let b = base(query).trim_end_matches('/');
    let layer = b.get(..b.len().saturating_sub("/query".len())).unwrap_or(b);
    match query_value(query, "token").filter(|t| !t.is_empty()) {
        Some(token) => format!("{layer}?f=json&token={token}"),
        None => format!("{layer}?f=json"),
    }
}

/// The page of an ArcGIS query that starts after `offset` features (`resultOffset`), `size` long.
fn arcgis_page_url(query: &str, offset: usize, size: usize, order: Option<&str>) -> String {
    // Replaced, not appended: the service of #4307 obeys the first of a repeated parameter, a blank one included.
    let url = with_query_value(&with_query_value(query, "resultOffset", &offset.to_string()), "resultRecordCount", &size.to_string());
    match order {
        Some(o) if given(&url, "orderByFields").is_none() => with_query_value(&url, "orderByFields", o),
        _ => url,
    }
}

/// Whether a request can use WFS 2.0 offset paging (OGC 09-025r2 §7.6.3).
/// Explicit windows and hits requests are left as the caller asked for them.
fn is_wfs_query(url: &str) -> bool {
    let is = |key, value: &str| query_value(url, key).is_some_and(|v| v.eq_ignore_ascii_case(value));
    is("SERVICE", "WFS")
        && is("REQUEST", "GetFeature")
        && query_value(url, "VERSION").is_some_and(|v| v.starts_with("2.0"))
        && query_value(url, "STARTINDEX").is_none()
        && query_value(url, "COUNT").is_none_or(|c| c.trim().parse::<usize>().ok() == Some(FEATURE_LIMIT))
        && !is("RESULTTYPE", "hits")
}

/// Whether a request asks a WFS for features, in any version.
fn is_get_feature(url: &str) -> bool {
    [("SERVICE", "WFS"), ("REQUEST", "GetFeature")].iter().all(|(k, v)| query_value(url, k).is_some_and(|s| s.eq_ignore_ascii_case(v)))
}

/// Whether a feature request uses legacy WFS, whose reported totals can expose a short read.
fn is_legacy_wfs_query(url: &str) -> bool {
    is_get_feature(url) && query_value(url, "VERSION").is_some_and(|v| v.starts_with("1."))
}

/// Replaces WFS presentation parameters, retaining the query, filters and authentication.
/// Hits use the default XML format; feature pages retain the requested GeoJSON format.
fn wfs_page_url(url: &str, offset: Option<usize>, size: usize, order: Option<&str>) -> String {
    let q = url.split('#').next().and_then(|u| u.split_once('?')).map_or("", |(_, q)| q);
    let kept = kept_params(q, |key| {
        !["STARTINDEX", "COUNT", "RESULTTYPE"].iter().any(|k| key.eq_ignore_ascii_case(k))
            && (offset.is_some() || !key.eq_ignore_ascii_case("OUTPUTFORMAT"))
    });
    let url = with_query(base(url), &kept);
    match offset {
        Some(offset) => {
            let url = with_query(&url, &format!("STARTINDEX={offset}&COUNT={size}"));
            match order {
                Some(key) if query_value(&url, "SORTBY").is_none() => with_query(&url, &format!("SORTBY={}", encode(key))),
                _ => url,
            }
        }
        None => with_query(&url, "RESULTTYPE=hits"),
    }
}

/// A description for the same feature type and service, without GetFeature selectors.
fn wfs_schema_url(url: &str) -> Option<String> {
    wfs_type_name(url)?;
    let inner = crate::login_address::inner(url).split('#').next()?;
    let (base, query) = inner.split_once('?')?;
    let kept = kept_params(query, |key| {
        ![
            "REQUEST",
            "OUTPUTFORMAT",
            "SRSNAME",
            "COUNT",
            "STARTINDEX",
            "RESULTTYPE",
            "BBOX",
            "FILTER",
            "CQL_FILTER",
            "FEATUREID",
            "RESOURCEID",
            "PROPERTYNAME",
            "SORTBY",
        ]
        .iter()
        .any(|k| key.eq_ignore_ascii_case(k))
    });
    let schema = format!("{base}?REQUEST=DescribeFeatureType&{kept}");
    Some(crate::login_address::inherit(url, &schema))
}

/// The local name of a single requested feature type; joins can have several schemas and keys.
fn wfs_type_name(url: &str) -> Option<String> {
    let name = query_value(url, "TYPENAMES").or_else(|| query_value(url, "TYPENAME"))?;
    let name = name.replace("%3A", ":").replace("%3a", ":");
    let local = name.rsplit(':').next()?;
    (!local.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:-.".contains(&b))).then(|| local.to_string())
}

const XSD: &str = "http://www.w3.org/2001/XMLSchema";

/// The feature type's property sequence in a DescribeFeatureType schema.
fn wfs_schema_sequence<'a, 'i>(url: &str, root: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    let name = wfs_type_name(url)?;
    if !root.has_tag_name((XSD, "schema")) {
        return None;
    }
    let layer = children(&root, "element").find(|n| n.has_tag_name((XSD, "element")) && n.attribute("name") == Some(name.as_str()))?;
    let ty = match layer.attribute("type") {
        Some(ty) => {
            let ty = ty.rsplit(':').next()?;
            children(&root, "complexType").find(|n| n.has_tag_name((XSD, "complexType")) && n.attribute("name") == Some(ty))?
        }
        None => child(&layer, "complexType")?,
    };
    child(&ty, "sequence").or_else(|| child(&child(&child(&ty, "complexContent")?, "extension")?, "sequence"))
}

/// The XSD type local name in `attr`, if it resolves to the XML Schema namespace.
fn xsd_type<'a>(n: &Node<'a, '_>, attr: &str) -> Option<&'a str> {
    let ty = n.attribute(attr)?;
    let (prefix, local) = ty.split_once(':').map_or((None, ty), |(p, t)| (Some(p), t));
    (n.lookup_namespace_uri(prefix) == Some(XSD)).then_some(local)
}

/// Whether `key` is a safe property name to send in `SORTBY`.
fn valid_wfs_sort_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 128 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// A DescribeFeatureType can expose a candidate without declaring a unique constraint.
/// Use the sole required scalar property, and check its values at page boundaries.
fn wfs_schema_order(url: &str, root: Node<'_, '_>) -> Option<String> {
    let seq = wfs_schema_sequence(url, root)?;
    let mut keys = children(&seq, "element").filter(|n| {
        n.has_tag_name((XSD, "element"))
            && n.attribute("minOccurs").unwrap_or("1") == "1"
            && n.attribute("maxOccurs").unwrap_or("1") == "1"
            && matches!(n.attribute("nillable"), None | Some("false" | "0"))
            && xsd_type(n, "type")
                .is_some_and(|ty| matches!(ty, "ID" | "string" | "integer" | "int" | "long" | "short" | "unsignedInt" | "unsignedLong"))
    });
    let key = keys.next()?.attribute("name")?;
    (keys.next().is_none() && valid_wfs_sort_key(key)).then(|| key.to_string())
}

/// Resolves an `<xsd:element>`'s scalar type to an XSD built-in local name, following inline
/// `<xsd:simpleType>` restrictions and named top-level `<xsd:simpleType>` definitions in the
/// schema's own `targetNamespace` up to a bounded depth so cycles end.
fn resolve_schema_simple_type<'a, 'i>(root: Node<'a, 'i>, n: &Node<'a, 'i>) -> Option<&'a str> {
    const MAX_STEPS: usize = 16;
    let target_ns = root.attribute("targetNamespace");
    let lookup = |node: &Node<'a, 'i>, attr: &str| -> Option<Result<&'a str, Node<'a, 'i>>> {
        let ty = node.attribute(attr)?;
        let (prefix, local) = ty.split_once(':').map_or((None, ty), |(p, t)| (Some(p), t));
        if local.is_empty() {
            return None;
        }
        let ns = node.lookup_namespace_uri(prefix);
        if ns == Some(XSD) {
            return Some(Ok(local));
        }
        let same_schema = match prefix {
            Some(_) => target_ns.is_some() && ns == target_ns,
            None => ns == target_ns,
        };
        if !same_schema {
            return None;
        }
        let st = children(&root, "simpleType").find(|s| s.has_tag_name((XSD, "simpleType")) && s.attribute("name") == Some(local))?;
        Some(Err(st))
    };
    let mut current = if n.attribute("type").is_some() {
        match lookup(n, "type")? {
            Ok(builtin) => return Some(builtin),
            Err(st) => st,
        }
    } else {
        child(n, "simpleType").filter(|s| s.has_tag_name((XSD, "simpleType")))?
    };
    for _ in 0..MAX_STEPS {
        let r = child(&current, "restriction").filter(|r| r.has_tag_name((XSD, "restriction")))?;
        if r.attribute("base").is_some() {
            match lookup(&r, "base")? {
                Ok(builtin) => return Some(builtin),
                Err(st) => current = st,
            }
        } else {
            current = child(&r, "simpleType").filter(|s| s.has_tag_name((XSD, "simpleType")))?;
        }
    }
    None
}

/// For a second pass after overlapping pages: `wfs_schema_order` first, else the feature type's
/// first simple XSD scalar property (maxOccurs 1, never a geometry, optional and nillable allowed).
fn wfs_second_pass_order(url: &str, root: Node<'_, '_>) -> Option<String> {
    if let Some(key) = wfs_schema_order(url, root) {
        return Some(key);
    }
    let seq = wfs_schema_sequence(url, root)?;
    children(&seq, "element").find_map(|n| {
        if !n.has_tag_name((XSD, "element")) || n.attribute("maxOccurs").unwrap_or("1") != "1" {
            return None;
        }
        let ty = resolve_schema_simple_type(root, &n)?;
        let scalar = matches!(
            ty,
            "ID" | "string"
                | "integer"
                | "nonPositiveInteger"
                | "negativeInteger"
                | "long"
                | "int"
                | "short"
                | "byte"
                | "nonNegativeInteger"
                | "unsignedLong"
                | "unsignedInt"
                | "unsignedShort"
                | "unsignedByte"
                | "positiveInteger"
                | "decimal"
                | "double"
                | "float"
                | "date"
                | "dateTime"
        );
        scalar.then(|| n.attribute("name").filter(|k| valid_wfs_sort_key(k)).map(str::to_string)).flatten()
    })
}

/// Parses a bounded DescribeFeatureType XML document (BOM and leading space skipped, DTDs refused).
fn parse_wfs_schema(bytes: &[u8]) -> Option<roxmltree::Document<'_>> {
    std::str::from_utf8(bytes).ok().and_then(|text| {
        let text = text.trim_start_matches('\u{feff}').trim_start();
        crate::xml::parse(text, ParsingOptions { nodes_limit: 4096, ..ParsingOptions::default() }).ok()
    })
}

#[derive(Debug, PartialEq, Eq)]
enum WfsSortValue {
    Text(String),
    Number { negative: bool, digits: String, exponent: i64 },
}

impl WfsSortValue {
    /// Restrict text to ASCII letters and digits. Collations can ignore accents, width,
    /// punctuation and spaces, and may equate digit runs that differ only in leading zeroes.
    /// Folding case and digit runs covers those ties. A server can still define its own collation.
    fn text(value: &str) -> Option<Self> {
        let value = serde_json::from_str::<String>(value).ok()?;
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let mut normalized = String::with_capacity(value.len());
        for run in value.as_bytes().chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit()) {
            let run = std::str::from_utf8(run).ok()?;
            let trimmed = run.trim_start_matches('0');
            if trimmed.is_empty() {
                normalized.push('0');
            } else {
                normalized.extend(trimmed.chars().map(|c| c.to_ascii_lowercase()));
            }
        }
        Some(Self::Text(normalized))
    }

    /// Normalizes a raw JSON number to significant digits times a power of ten without rounding.
    fn number(value: &str) -> Option<Self> {
        let (mantissa, exponent) = match value.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().ok()?),
            None => (value, 0),
        };
        let negative = mantissa.starts_with('-');
        let mantissa = mantissa.trim_start_matches('-');
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{whole}{fraction}");
        let digits = digits.trim_start_matches('0');
        if digits.is_empty() {
            return Some(Self::Number { negative: false, digits: "0".into(), exponent: 0 });
        }
        let significant = digits.trim_end_matches('0');
        let trailing = i64::try_from(digits.len() - significant.len()).ok()?;
        let decimals = i64::try_from(fraction.len()).ok()?;
        let exponent = exponent.checked_add(trailing - decimals)?;
        Some(Self::Number { negative, digits: significant.into(), exponent })
    }
}

/// A tie cut by a page boundary can repeat or skip rows when the server sorts again.
fn wfs_page_last_key(features: &[Box<RawValue>], key: &str, last: Option<&WfsSortValue>) -> Option<WfsSortValue> {
    #[derive(serde::Deserialize)]
    struct Properties<'a> {
        #[serde(borrow)]
        properties: std::collections::BTreeMap<String, &'a RawValue>,
    }
    let sort_value = |feature: &RawValue| {
        let properties = serde_json::from_str::<Properties<'_>>(feature.get()).ok()?.properties;
        let value = properties.get(key)?.get();
        match value.as_bytes().first()? {
            b'"' => WfsSortValue::text(value),
            b'-' | b'0'..=b'9' => WfsSortValue::number(value),
            _ => None,
        }
    };
    let first = sort_value(features.first()?)?;
    // The schema names one scalar type. A number and a string may sort as the same
    // value after server-side coercion, so stop when the types change at a boundary.
    if last.is_some_and(|last| last == &first || std::mem::discriminant(last) != std::mem::discriminant(&first)) {
        return None;
    }
    sort_value(features.last()?)
}

/// The total from a bounded WFS hits response; unknown counts and exception reports aren't totals.
fn wfs_matched(bytes: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(bytes).ok()?;
    let doc = xml(text, 1024).ok()?;
    let root = doc.root_element();
    if local(&root) != "FeatureCollection" {
        return None;
    }
    root.attribute("numberMatched").or_else(|| root.attribute("numberOfFeatures"))?.trim().parse().ok()
}

/// A feature's service id, retaining numeric text without rounding and normalizing strings.
/// JSON quoting distinguishes string ids from numeric ids with the same characters.
fn feature_id(feature: &RawValue) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Id<'a> {
        #[serde(borrow)]
        id: Option<&'a RawValue>,
    }
    let id = serde_json::from_str::<Id<'_>>(feature.get()).ok()?.id?.get();
    match id.as_bytes().first()? {
        b'"' => serde_json::from_str::<String>(id).ok().map(|s| serde_json::Value::String(s).to_string()),
        b'-' | b'0'..=b'9' => Some(id.to_string()),
        _ => None,
    }
}

/// A content fingerprint for an ID-less row, used only to warn about possible overlap.
/// Rows remain distinct: equal content (or a hash collision) never causes one to be dropped.
fn unidentified_hash(feature: &RawValue) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    if feature_id(feature).is_some() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(feature.get()).ok()?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hash);
    Some(hash.finish())
}

/// A service's features at `url` read page by page, each answer `get` returns, up to `max`
/// features, as [`begin`] leads (the blocking way to drive it). The pages' features in one
/// collection, and any notes when features or values were left unread; a first page that leads
/// nowhere comes back unchanged. An error when the features couldn't be fetched at all.
pub fn join_pages(
    url: &str,
    max: usize,
    mut get: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<(Vec<u8>, crate::loss::Notes), String> {
    let mut step = begin(url, max);
    loop {
        match step {
            Step::Done(bytes, notes) => return Ok((bytes, notes)),
            // Not given by [`begin`], which reads in GeoJSON.
            Step::Decoded(..) => return Err("the pages were read as protocol buffers".into()),
            Step::Failed(e) => return Err(e),
            Step::Fetch(pages) => {
                let answer = get(pages.next_url());
                step = (*pages).land(answer);
            }
        }
    }
}

/// Where reading a collection page by page has got to ([`begin`]).
#[derive(Debug)]
pub enum Step {
    /// The next answer to fetch ([`Pages::next_url`]), to hand to [`Pages::land`].
    Fetch(Box<Pages>),
    /// The collection as read (the pages joined, or the first page as it came) and any notes when
    /// features or values were left unread, or it was read in GeoJSON because its protocol buffer
    /// pages couldn't be read.
    Done(Vec<u8>, crate::loss::Notes),
    /// An ArcGIS layer read in protocol buffer pages (`f=pbf`, see [`begin_with_pbf`]): its
    /// features, what reading them said, and a note when some were left unread.
    Decoded(Box<crate::Dataset>, Box<crate::ReadReport>, Option<crate::loss::Note>),
    /// The features couldn't be fetched at all: why.
    Failed(String),
}

/// A feature collection being read page by page, sans I/O: it says which address to fetch next
/// and takes the answer, so a blocking command ([`join_pages`]) and the app, which can't wait,
/// read the same way.
#[derive(Debug)]
pub struct Pages {
    /// The first page's address.
    url: String,
    /// The first page, without its features (null until a page is read).
    doc: serde_json::Value,
    /// The features read, each its JSON text as the server wrote it: read into values, a
    /// feature's every coordinate would be one, several times the text's size (#830).
    features: Vec<Box<RawValue>>,
    max: usize,
    seen: std::collections::HashSet<String>,
    /// The address to fetch now, and the one it was found from.
    next: String,
    from: String,
    phase: Phase,
    /// The protocol buffer pages read, as one layer, and what reading them said.
    decoded: Option<(crate::Dataset, crate::ReadReport, crate::esripbf::Losses)>,
    /// What the joined pages with positions say of their system ([`placed_as`]); `None` until a
    /// page has positions.
    placed_as: Option<PlacedAs>,
    /// The memory those pages take, in bytes, and the most they may ([`max_decoded_bytes`]).
    decoded_bytes: usize,
    decoded_budget: usize,
    /// Why the layer's first protocol buffer page couldn't be read, when it is read in GeoJSON
    /// pages instead: said in the note it ends with.
    pbf_failed: Option<String>,
    /// Why an ArcGIS layer's pages from its start failed, when its query is fetched as it is
    /// instead: said in the note it ends with.
    paging_failed: Option<String>,
    /// Notice carried when the server refused the service address's `sortBy` for this layer and
    /// the read continued without it.
    sort_dropped: Option<String>,
    /// Whether an ArcGIS layer read in GeoJSON would lack measures it has ([`measures_left_out`]).
    measures: bool,
    /// The vertical system an ArcGIS layer's description gives its heights ([`arcgis_vertical`]).
    vertical: Option<ArcgisVertical>,
    /// Whether the caller accepts [`Step::Decoded`] from protocol buffer answers ([`begin_with_pbf`]).
    decode_pbf: bool,
    /// How an ArcGIS layer's description says it is drawn (its `drawingInfo`, an object), or what
    /// says why it couldn't be read, until taken ([`Pages::take_drawing_info`]).
    drawing_info: Option<Result<serde_json::Value, String>>,
}

/// What the answer being fetched is.
#[derive(Debug)]
enum Phase {
    /// An ArcGIS layer's description, fetched before its first page: it says whether the layer
    /// can be read in pages, and how long they may be. `pbf`: in protocol buffer pages when it
    /// lists them.
    Describe { pbf: bool },
    /// The address asked for, as it is: the first page. `paging`: how the ArcGIS layer it queries
    /// is read in pages when this one is cut off (its description named no page size RustGIS
    /// asks for, so the pages are as long as this one).
    First { paging: Option<ArcgisPaging> },
    /// A WFS hits response, used when its GeoJSON gives no next link.
    /// `unordered`: as in [`Phase::Linked`].
    WfsHits { received: usize, duplicates: usize, ids: Option<std::collections::HashSet<String>>, unordered: bool },
    /// WFS offsets count returned rows, while ids prevent overlapping pages adding duplicates.
    WfsOffsets {
        matched: u64,
        offset: usize,
        size: usize,
        ids: std::collections::HashSet<String>,
        unidentified: std::collections::HashSet<u64>,
        overlap: bool,
        duplicates: usize,
        order: WfsOrder,
    },
    /// An OGC API or WFS page, retaining the largest reported legacy total across the chain.
    Linked {
        total: Option<u64>,
        pages: usize,
        empty_streak: usize,
        received: usize,
        duplicates: usize,
        ids: Option<std::collections::HashSet<String>>,
        /// Whether a link of a sorted read left out its `sortBy` ([`carry_wfs_sort`]), so its page
        /// may be in another order and repeat rows, which only ids show.
        unordered: bool,
    },
    /// An ArcGIS page, `size` long from an offset, in `order`. `start` is the first such page's
    /// first feature (a server that ignores the offset sends it again), once it is read; until
    /// then `first` keeps the first page as it came, to fall back on (none: the address asked
    /// for is fetched as it is instead). `pbf`: the pages are asked for as protocol buffers.
    /// `smaller` counts failed page requests retried at a smaller size, for the final notice.
    /// `fallback_size` lets a format fallback try the original size before shrinking anew.
    Offsets {
        size: usize,
        order: Option<String>,
        start: Option<serde_json::Value>,
        first: Option<Vec<u8>>,
        pbf: bool,
        smaller: usize,
        fallback_size: usize,
    },
}

/// Identifies a feature on a second-pass page to spot a server repeating the previous page.
#[derive(Debug, PartialEq, Eq, Hash)]
enum WfsPageMark {
    Id(String),
    Hash(u64),
}

/// WFS offsets normally use the service's default order. On a rejection, try one schema
/// and restart in its order while retaining the original rows until a usable replacement lands.
/// After overlapping pages miss rows, fetch the schema once and make one ordered second pass
/// that only adds missing service ids.
#[derive(Debug)]
enum WfsOrder {
    FirstOffset,
    Original,
    Describe {
        refusal: String,
    },
    /// No last value until the first sorted page replaces the original rows.
    Sorted {
        key: String,
        last: Option<WfsSortValue>,
        refusal: String,
    },
    /// Fetching DescribeFeatureType to choose a sort key after overlapping pages missed rows.
    OverlapDescribe,
    /// One ordered second pass after overlapping pages, adding only missing service ids.
    OverlapSecondPass {
        key: String,
        prev_page: std::collections::HashSet<WfsPageMark>,
        /// Pages read, at most [`MAX_LINKED_PAGES`] whatever total the server gave: how many the
        /// rows take isn't known, as it may cap these pages below the first pass's.
        pages: usize,
    },
}

/// A feature collection page's members other than its features (an object), and its features
/// as their JSON text; `None` when it is JSON but not a feature collection, an error when it can't
/// be read (as when it nests deeper than [`MAX_DEPTH`]).
fn split_page(bytes: &[u8]) -> Result<Option<(serde_json::Value, Vec<Box<RawValue>>)>, String> {
    if too_deep(bytes) {
        return Err("recursion limit exceeded".into());
    }
    let mut members: std::collections::BTreeMap<String, Box<RawValue>> = match serde_json::from_slice(bytes) {
        Ok(members) => members,
        // JSON that isn't an object is read, but isn't a collection.
        Err(e) => return serde_json::from_slice::<serde::de::IgnoredAny>(bytes).map(|_| None).map_err(|_| e.to_string()),
    };
    let Some(features) = members.remove("features").and_then(|f| serde_json::from_str::<Vec<Box<RawValue>>>(f.get()).ok()) else {
        return Ok(None);
    };
    let rest = members.into_iter().map(|(k, v)| Ok((k, serde_json::from_str(v.get())?))).collect::<serde_json::Result<_>>();
    Ok(Some((serde_json::Value::Object(rest.map_err(|e| e.to_string())?), features)))
}

/// Most linked pages (`Phase::Linked`), or pages of a second WFS pass, followed in one read, even if each page returns few items.
const MAX_LINKED_PAGES: usize = 10_000;
/// Most consecutive linked pages without a new feature followed before stopping an endless chain of `next` links.
const MAX_EMPTY_LINKED_PAGES: usize = 50;

/// Most arrays and objects a page may nest, as reading it into values allows (serde_json's limit).
const MAX_DEPTH: usize = 127;

/// Whether JSON text nests arrays and objects deeper than [`MAX_DEPTH`]: kept as text, a feature
/// isn't held to the limit reading it into values holds it to, and the joined collection would be
/// unreadable as a whole.
fn too_deep(text: &[u8]) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in text {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'[' | b'{' => {
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return true;
                    }
                }
                b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    false
}

/// The first of a page's features as a value, to compare with another page's (the same feature
/// may be spaced differently).
fn first_value(features: &[Box<RawValue>]) -> Option<serde_json::Value> {
    serde_json::from_str(features.first()?.get()).ok()
}

/// What tells a protocol buffer page from another, to find a page sent again: its first feature's
/// object id, or else (no id, or an empty one) its fingerprint, taken from the page as it was sent
/// (ids are numbered within each page, two pages may start with the same row, and a page sent
/// again may be cut shorter by the limit).
fn first_mark(page: &crate::esripbf::Page) -> Option<serde_json::Value> {
    let f = page.dataset.features.row(0)?;
    let id = page.object_id_field.and_then(|i| f.get(i)).filter(|id| !id.is_null()).and_then(|id| serde_json::to_value(id).ok());
    id.or_else(|| Some(serde_json::Value::String(format!("{:016x}", page.fingerprint))))
}

/// Starts reading a service's features at `url`, up to `max`, before anything is fetched.
///
/// An ArcGIS layer's query (one that doesn't ask for a window of its own: `resultOffset`,
/// `resultRecordCount`) fetches the layer's description first. When it says the layer can be read
/// in pages (`advancedQueryCapabilities.supportsPagination`) of a size it names
/// (`maxRecordCount`), the layer is read in pages (`resultOffset`, `resultRecordCount`) in the
/// order of its object ids from the start, so a layer past its record limit isn't read once in no
/// order and again in pages. Otherwise, or when the paging fails before a page is read, the query
/// is fetched as it is; a description naming no page size pages it, when it is cut off
/// (`exceededTransferLimit`), in pages as long as its answer.
///
/// Any other address is fetched as it is. An OGC API or WFS page leads to the next by its `next`
/// link. A WFS request without a next link uses a hits count and STARTINDEX pages (WFS 2.0).
/// If the first unsorted offset is rejected, it can retry from the start, sorted by a field
/// from the layer's schema. Legacy WFS without links warns when its requested MAXFEATURES limit is reached.
///
/// The pages' features end up in one collection, with the first page's other members and
/// without its paging ones. A first page that leads nowhere is done at once, unchanged (and
/// [`answer_cut`] says what it holds).
pub fn begin(url: &str, max: usize) -> Step {
    start(url, max, false)
}

/// Like [`begin`], but an ArcGIS layer whose description lists protocol buffers among its query
/// formats (`supportedQueryFormats`) is read in `f=pbf` pages, which end in [`Step::Decoded`]. When
/// its first page can't be fetched or read as one, the layer is read in GeoJSON pages instead. A
/// layer whose description names no page size is read in GeoJSON, as [`begin`] reads it: its pages are as
/// long as its first answer, asked for as it is.
pub fn begin_with_pbf(url: &str, max: usize) -> Step {
    start(url, max, true)
}

/// [`begin`], reading an ArcGIS layer in protocol buffer pages when `pbf` and it lists them.
fn start(url: &str, max: usize, pbf: bool) -> Step {
    // A query that asks for a window of its own is read as asked.
    let arcgis = is_arcgis_query(url);
    let paged = arcgis && !asks_window(url);
    // Without the layer's description to say whether it has heights, they are asked for.
    let asked = if arcgis && !paged { with_heights(url, true, true) } else { url.to_string() };
    let url = asked.as_str();
    let (next, phase) =
        if paged { (arcgis_layer_url(url), Phase::Describe { pbf }) } else { (url.to_string(), Phase::First { paging: None }) };
    Step::Fetch(Box::new(Pages {
        url: url.to_string(),
        doc: serde_json::Value::Null,
        features: Vec::new(),
        max,
        seen: std::collections::HashSet::new(),
        next,
        from: url.to_string(),
        phase,
        decoded: None,
        placed_as: None,
        decoded_bytes: 0,
        decoded_budget: max_decoded_bytes(),
        pbf_failed: None,
        paging_failed: None,
        sort_dropped: None,
        measures: false,
        vertical: None,
        decode_pbf: pbf,
        // A query asking for a window of its own skips the description that says how it is drawn.
        drawing_info: (arcgis && !paged).then(|| Err(WINDOW_DRAWING.to_string())),
    }))
}

/// Reads on from the first page (`first`, the answer to `url` as it is), as [`begin`] says;
/// `paging`, how the ArcGIS layer it queries is read in pages when it is cut off.
fn read_first(url: &str, first: Vec<u8>, max: usize, paging: Option<ArcgisPaging>) -> Step {
    let (head, tail) = edges(&first);
    let linked = head.contains("\"next\"") || tail.contains("\"next\"");
    let limited = paging.is_some() && (is_true(&head, "exceededTransferLimit") || is_true(&tail, "exceededTransferLimit"));
    let wfs = is_wfs_query(url);
    let legacy_wfs = is_legacy_wfs_query(url);
    if !(linked || limited || wfs || legacy_wfs) {
        return Step::Done(first, crate::loss::Notes::new());
    }
    let Ok(Some((doc, mut features))) = split_page(&first) else { return Step::Done(first, crate::loss::Notes::new()) };
    let (next, phase) = if linked && let Some(next) = next_page(url, &doc).map(|n| carry_wfs_sort(url, n)) {
        let received = features.len();
        let (ids, duplicates) = if is_get_feature(url) && wfs_sort_param(url).is_some() {
            let mut ids = std::collections::HashSet::new();
            features.retain(|f| feature_id(f).is_none_or(|id| ids.insert(id)));
            let duplicates = received.saturating_sub(features.len());
            (Some(ids), duplicates)
        } else {
            (None, 0)
        };
        let unordered = leaves_sort_out(url, &next);
        (
            next,
            Phase::Linked {
                total: doc.get("totalFeatures").and_then(serde_json::Value::as_u64),
                pages: 1,
                empty_streak: usize::from(features.is_empty()),
                received,
                duplicates,
                ids,
                unordered,
            },
        )
    } else if limited
        && exceeded(&doc)
        && let Some(paging) = paging
        && (paging.size.is_some() || !features.is_empty())
    {
        // Offsets count in one order: this page, asked for in none, may hold other features than
        // the paged order's first, so the layer is read again from the start.
        let size = paging.size.unwrap_or(features.len());
        features.clear();
        (
            arcgis_page_url(url, 0, size, paging.order.as_deref()),
            Phase::Offsets { size, order: paging.order, start: None, first: Some(first), pbf: false, smaller: 0, fallback_size: size },
        )
    } else if wfs {
        (wfs_page_url(url, None, 0, None), Phase::WfsHits { received: features.len(), duplicates: 0, ids: None, unordered: false })
    } else {
        let total = doc.get("totalFeatures").and_then(serde_json::Value::as_u64);
        let note = if legacy_wfs { wfs_short_note(url, total, features.len()).map(crate::loss::Note::plain) } else { None };
        return Step::Done(first, note.into_iter().collect());
    };
    let pages = Pages {
        url: url.to_string(),
        doc,
        features,
        max,
        seen: std::collections::HashSet::from([url.to_string()]),
        next,
        from: url.to_string(),
        phase,
        decoded: None,
        placed_as: None,
        decoded_bytes: 0,
        decoded_budget: max_decoded_bytes(),
        pbf_failed: None,
        paging_failed: None,
        sort_dropped: None,
        measures: false,
        vertical: None,
        decode_pbf: false,
        drawing_info: None,
    };
    pages.advance()
}

/// Longest a reader of [`Pages`] waits for a layer's description ([`Pages::describing`]).
/// On timeout, WFS stops and keeps the rows already read. Other services proceed without the schema.
pub const DESCRIPTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Most bytes a reader of [`Pages`] takes for a layer's description. This metadata has a separate
/// budget because feature pages can be much larger.
pub const DESCRIPTION_MAX: usize = 4 << 20;

impl Pages {
    /// Whether the next request is a bounded layer description rather than a feature page.
    pub fn describing(&self) -> bool {
        matches!(
            self.phase,
            Phase::Describe { .. } | Phase::WfsOffsets { order: WfsOrder::Describe { .. } | WfsOrder::OverlapDescribe, .. }
        )
    }

    /// Leaves time for smaller-page retries within a blocking reader's total deadline.
    /// A single-feature page cannot shrink, so it keeps the reader's remaining wait.
    pub fn page_timeout(&self) -> Option<std::time::Duration> {
        matches!(self.phase, Phase::Offsets { size, .. } if size > 1).then_some(std::time::Duration::from_secs(10))
    }

    /// How the ArcGIS layer being read says it is drawn: its description's `drawingInfo` (an
    /// object), once the description is read, or a note saying why it couldn't be read (the
    /// description failed, wasn't JSON, was the service's error or held a `drawingInfo` that isn't
    /// an object; or the query asks for a window of its own, so none was asked for). Only the first
    /// time it is asked for; none when there is nothing to say (no description, or one without a
    /// `drawingInfo`). A reader takes it before fetching and after landing the description, before
    /// the features are read.
    pub fn take_drawing_info(&mut self) -> Option<Result<serde_json::Value, String>> {
        self.drawing_info.take()
    }

    /// The address to fetch now.
    pub fn next_url(&self) -> &str {
        &self.next
    }

    /// The address [`next_url`](Self::next_url) was found from (the page or query that leads to
    /// it), which it may only point where that one may.
    pub fn referrer(&self) -> &str {
        &self.from
    }

    /// How many features have been read so far.
    pub fn read(&self) -> usize {
        self.features.len() + self.decoded.as_ref().map_or(0, |(ds, ..)| ds.features.len())
    }

    /// Takes the answer to [`next_url`](Self::next_url) (or why it couldn't be fetched): the next
    /// address to fetch, or the collection as read. A layer read in GeoJSON because its protocol
    /// buffer pages couldn't be read says so in its note.
    pub fn land(mut self, answer: Result<Vec<u8>, String>) -> Step {
        let measures = self.measures;
        let vertical = self.vertical.take();
        let decode_pbf = self.decode_pbf;
        match self.land_noted(answer) {
            // Carried to the next page, whichever reading goes on with it.
            Step::Fetch(mut pages) => {
                pages.measures |= measures;
                pages.vertical = pages.vertical.or(vertical);
                pages.decode_pbf |= decode_pbf;
                Step::Fetch(pages)
            }
            Step::Decoded(mut ds, mut report, note) => {
                apply_arcgis_vertical(&mut ds, &mut report, vertical);
                Step::Decoded(ds, report, note)
            }
            // Protocol buffers asked for by the query itself hold the measures.
            Step::Done(bytes, mut notes) if bytes.trim_ascii_start().starts_with(b"{") => {
                if measures {
                    notes.push(measures_left_out());
                }
                // GeoJSON has no place for the vertical system.
                if let Some(vertical) = vertical.filter(|v| v.has_z || geojson_has_height(&bytes)) {
                    let named = vertical.block.name().map(crate::raster::wkt::vertical_dropped);
                    notes.extend(vertical.dropped.or(named));
                }
                Step::Done(bytes, notes)
            }
            // A single PBF answer (e.g. a layer with no page size) keeps its description's vertical system.
            Step::Done(bytes, notes) if decode_pbf && vertical.is_some() && crate::esripbf::is_esripbf(&bytes) => {
                match crate::esripbf::read(&bytes, "query") {
                    Ok((mut ds, mut report)) => {
                        apply_arcgis_vertical(&mut ds, &mut report, vertical);
                        let mut iter = notes.into_iter();
                        let note = iter.next();
                        report.messages.extend(iter);
                        Step::Decoded(Box::new(ds), Box::new(report), note)
                    }
                    Err(_) => Step::Done(bytes, notes),
                }
            }
            step => step,
        }
    }

    /// [`Pages::land`], but for the measures.
    fn land_noted(mut self, answer: Result<Vec<u8>, String>) -> Step {
        let paging = self.paging_failed.take();
        let sort_dropped = self.sort_dropped.take();
        let step = match self.pbf_failed.take() {
            None => self.land_page(answer),
            Some(why) => match self.land_page(answer) {
                // Carried to the next page, whichever reading goes on with it.
                Step::Fetch(mut pages) => {
                    pages.pbf_failed = Some(why);
                    Step::Fetch(pages)
                }
                Step::Done(bytes, notes) => Step::Done(bytes, with_first_note(notes, |n| read_in_geojson(&why, n))),
                Step::Decoded(ds, report, note) => Step::Decoded(ds, report, Some(read_in_geojson(&why, note))),
                step => step,
            },
        };
        let step = if let Some(why) = sort_dropped {
            match step {
                Step::Fetch(mut pages) => {
                    pages.sort_dropped.get_or_insert(why);
                    Step::Fetch(pages)
                }
                Step::Done(bytes, notes) => Step::Done(
                    bytes,
                    with_first_note(notes, |note| match note {
                        Some(note) => note.map_text(|t| format!("{why}; {t}")),
                        None => crate::loss::Note::plain(why),
                    }),
                ),
                Step::Decoded(ds, report, note) => Step::Decoded(
                    ds,
                    report,
                    Some(match note {
                        Some(note) => note.map_text(|t| format!("{why}; {t}")),
                        None => crate::loss::Note::plain(why),
                    }),
                ),
                Step::Failed(e) => Step::Failed(format!("{e} ({why})")),
            }
        } else {
            step
        };
        let Some(why) = paging else { return step };
        // Preserve any loss code from the fallback read's terminal outcome, while keeping a
        // fallback-only diagnostic plain (its unstripped answer's own `answer_cut` codes a cut).
        let join = |note: Option<crate::loss::Note>| match note {
            Some(note) => note.map_text(|t| format!("{why}; {t}")),
            None => crate::loss::Note::plain(why.clone()),
        };
        match step {
            // Carried on until the read ends (the query as it is may lead to more pages).
            Step::Fetch(mut pages) => {
                pages.paging_failed = Some(match pages.paging_failed.take() {
                    Some(later) => format!("{why}; {later}"),
                    None => why,
                });
                Step::Fetch(pages)
            }
            Step::Done(bytes, notes) => Step::Done(bytes, with_first_note(notes, join)),
            Step::Decoded(ds, report, note) => Step::Decoded(ds, report, Some(join(note))),
            Step::Failed(e) => Step::Failed(format!("{e} ({why})")),
        }
    }

    /// Identifies a failed query without exposing its token or unbounded server text.
    fn page_failure(&self, error: &str) -> String {
        let layer = crate::diagnostics::address_in_message(&arcgis_layer_url(&self.url));
        let offset = query_value(&self.next, "resultOffset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(self.read());
        let mut error = crate::diagnostics::redact(error);
        crate::diagnostics::cut_with_ellipsis(&mut error, MAX_REASON);
        format!("the page after feature {} couldn't be read ({error}); layer {layer}, offset {offset}; the rest aren't read", self.read())
    }

    /// Applies one answer, retrying only failures a smaller query can plausibly fix.
    fn land_page(mut self, answer: Result<Vec<u8>, String>) -> Step {
        // When the server refuses a WFS request carrying the address's `sortBy` (e.g., this
        // feature type lacks the property), drop that sort before any rows are held and start
        // over cleanly, noting once that the address's sort wasn't applied. Once rows are
        // already held, keep them and stop with a loss notice rather than holding a second copy.
        // A refused count (`RESULTTYPE=hits`) doesn't show a row is missing: it is left to the
        // unreadable-total path below, which says so only where a page gave a larger total.
        if !matches!(self.phase, Phase::WfsHits { .. })
            && is_get_feature(&self.url)
            && let Some(sort_by) = query_value(&self.url, "SORTBY")
            && query_value(&self.next, "SORTBY").is_some()
            && wfs_sort_refused(&answer, sort_by)
        {
            let read = self.read();
            if read > 0 {
                let detail = match &answer {
                    Err(e) => page_error_detail(e),
                    Ok(_) => " (service exception)".to_string(),
                };
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("the address's sortBy was refused after feature {read}{detail}; the rest aren't read"),
                ));
            }
            self.url = without_query_param(&self.url, "SORTBY");
            self.seen.clear();
            self.sort_dropped = Some("the address's sortBy wasn't applied to this layer".to_string());
            return self.ask_as_it_is(None);
        }
        if matches!(self.phase, Phase::WfsHits { .. }) {
            let matched = match answer {
                Ok(b) => wfs_matched(&b).ok_or_else(String::new),
                Err(e) => Err(page_error_detail(&e)),
            };
            let matched = match matched {
                Ok(matched) => matched,
                Err(why) => {
                    // A page that gave the total itself (`numberMatched`) shows rows are missing
                    // whether or not the count can be read.
                    let matched = self.doc.get("numberMatched").and_then(serde_json::Value::as_u64);
                    let short = matched.filter(|m| usize::try_from(*m).map_or(true, |m| m > self.read()));
                    return self.stop(match short {
                        Some(m) => crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the WFS total couldn't be read{why}; the first page said {m} match, so the rest aren't read"),
                        ),
                        None => crate::loss::Note::plain(format!(
                            "the WFS total couldn't be read{why}; the features received may be incomplete"
                        )),
                    });
                }
            };
            let Phase::WfsHits { received, duplicates, ids, unordered } = &mut self.phase else { return self.finish(None) };
            let unordered = *unordered;
            let offset = (*received).max(self.features.len());
            if self.features.len() > self.max {
                return self.finish_at_max();
            }
            let (ids, dup_count) = match ids.take() {
                Some(ids) => (ids, *duplicates),
                None => {
                    let before = self.features.len();
                    let mut ids = std::collections::HashSet::new();
                    self.features.retain(|f| feature_id(f).is_none_or(|id| ids.insert(id)));
                    let dups = (*duplicates).saturating_add(before.saturating_sub(self.features.len()));
                    *duplicates = dups;
                    (ids, dups)
                }
            };
            if matched == self.features.len() as u64 {
                if (dup_count > 0 || unordered) && self.features.iter().any(|f| feature_id(f).is_none()) {
                    return self.stop(crate::loss::Note::plain(IDLESS_OVERLAP));
                }
                return self.finish(None);
            }
            if matched < self.features.len() as u64 {
                return self.stop(crate::loss::Note::plain("the WFS total changed; the features read may be incomplete"));
            }
            if self.features.is_empty() {
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("the WFS sent no features of its {matched}; the rest aren't read"),
                ));
            }
            let unidentified: std::collections::HashSet<u64> = self.features.iter().filter_map(|f| unidentified_hash(f)).collect();
            let overlap = (dup_count > 0 || unordered) && !unidentified.is_empty();
            let size = offset.min(self.max).max(1);
            if (offset as u64) >= matched {
                self.phase = Phase::WfsOffsets {
                    matched,
                    offset,
                    size,
                    ids,
                    unidentified,
                    overlap,
                    duplicates: dup_count,
                    order: WfsOrder::Original,
                };
                if dup_count > 0 && self.features.len() < self.max && query_value(&self.url, "SORTBY").is_none() {
                    if let Some(next) = wfs_schema_url(&self.url) {
                        if let Phase::WfsOffsets { order, .. } = &mut self.phase {
                            *order = WfsOrder::OverlapDescribe;
                        }
                        self.from = std::mem::replace(&mut self.next, next);
                        return self.advance();
                    }
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the WFS pages overlap; a second ordered read couldn't be made (the address names no single feature type); the rest aren't read",
                    ));
                }
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    "the WFS pages overlap or its total changed; the rest aren't read",
                ));
            }
            self.next = wfs_page_url(&self.url, Some(offset), size, None);
            self.phase = Phase::WfsOffsets {
                matched,
                offset,
                size,
                ids,
                unidentified,
                overlap,
                duplicates: dup_count,
                order: WfsOrder::FirstOffset,
            };
            return self.advance();
        }
        if let Phase::WfsOffsets { offset, size, order, .. } = &mut self.phase {
            if let WfsOrder::Describe { refusal } = order {
                let bytes = match answer {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        let why = page_error_detail(&e);
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the feature description couldn't be read{why}; the rest aren't read"),
                        ));
                    }
                };
                // Bound the XML tree while the original feature rows are still held.
                let Some(schema) = parse_wfs_schema(&bytes) else {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the feature description couldn't be parsed or is too large; the rest aren't read",
                    ));
                };
                let Some(key) = wfs_schema_order(&self.url, schema.root_element()) else {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the feature description gave no usable sort key; the rest aren't read",
                    ));
                };
                // A server can send more than requested. Keep the sorted requests within our
                // usual page size even if the original response was larger.
                *size = (*size).min(FEATURE_LIMIT);
                let next = wfs_page_url(&self.url, Some(0), *size, Some(&key));
                *order = WfsOrder::Sorted { key, last: None, refusal: std::mem::take(refusal) };
                self.from = std::mem::replace(&mut self.next, next);
                return self.advance();
            }
            if matches!(order, WfsOrder::OverlapDescribe) {
                let bytes = match answer {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        let why = page_error_detail(&e);
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!(
                                "the WFS pages overlap; a second ordered read couldn't be made because the feature description couldn't be read{why}; the rest aren't read"
                            ),
                        ));
                    }
                };
                let Some(schema) = parse_wfs_schema(&bytes) else {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the WFS pages overlap; a second ordered read couldn't be made because the feature description couldn't be parsed or is too large; the rest aren't read",
                    ));
                };
                let Some(key) = wfs_second_pass_order(&self.url, schema.root_element()) else {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the WFS pages overlap; a second ordered read couldn't be made because the feature description gave no usable sort key; the rest aren't read",
                    ));
                };
                let page_size = (*size).clamp(1, FEATURE_LIMIT);
                *size = page_size;
                *offset = 0;
                let next = wfs_page_url(&self.url, Some(0), page_size, Some(&key));
                *order = WfsOrder::OverlapSecondPass { key, prev_page: std::collections::HashSet::new(), pages: 0 };
                self.from = std::mem::replace(&mut self.next, next);
                return self.advance();
            }
            // A rejected first offset can mean there is no natural order. Explicit sorting
            // and every offset after the first are handled without a restart.
            if matches!(order, WfsOrder::FirstOffset) {
                *order = WfsOrder::Original;
                if query_value(&self.url, "SORTBY").is_none()
                    && let Err(error) = &answer
                    && page_error_status(error) == Some(400)
                    && let Some(next) = wfs_schema_url(&self.url)
                {
                    *order = WfsOrder::Describe { refusal: page_error_detail(error) };
                    self.from = std::mem::replace(&mut self.next, next);
                    return self.advance();
                }
            }
        }
        if let Phase::Describe { pbf } = self.phase {
            // Read once, whatever its size: the service's error may be as long as a description.
            let read: Result<serde_json::Value, String> = answer.and_then(|b| {
                let v: serde_json::Value = serde_json::from_slice(&b).map_err(|_| "not JSON".to_string())?;
                match arcgis_error_text(&v) {
                    Some(error) => Err(error),
                    None if !v.is_object() => Err("not an object".to_string()),
                    None => Ok(v),
                }
            });
            let (mut layer, unread) = match read {
                Ok(layer) => (Some(layer), None),
                Err(why) => (None, Some(why)),
            };
            self.drawing_info = match (layer.as_mut().and_then(|l| l.as_object_mut()?.remove("drawingInfo")), unread) {
                (_, Some(why)) => Some(Err(drawing_unread(&why))),
                (Some(d), None) if d.is_object() => Some(Ok(d)),
                (None | Some(serde_json::Value::Null), None) => None,
                (Some(_), None) => Some(Err(drawing_unread("not an object"))),
            };
            let pbf = pbf && layer.as_ref().is_some_and(supports_pbf);
            // Asked for unless the layer says it has none: a map service's layers may not say, and
            // a layer without them answers as it would unasked.
            let has = |key: &str| layer.as_ref().and_then(|l| l.get(key)).and_then(serde_json::Value::as_bool);
            let (z, m) = (has("hasZ"), has("hasM"));
            self.url = with_heights(&self.url, z != Some(false), m != Some(false));
            self.vertical = layer.as_ref().and_then(|l| arcgis_vertical(l, &self.url));
            // A query that turned them down, or gives none of the geometry, loses none.
            let off = |key: &str| given(&self.url, key).is_some_and(|v| v.eq_ignore_ascii_case("false"));
            self.measures = m == Some(true)
                && !off("returnM")
                && !off("returnGeometry")
                && given(&self.url, "f").is_some_and(|f| ["geojson", "pbf"].iter().any(|k| f.eq_ignore_ascii_case(k)));
            return match layer.as_ref().and_then(arcgis_paging) {
                Some(ArcgisPaging { size: Some(size), order }) => {
                    let page = arcgis_page_url(&self.url, 0, size, order.as_deref());
                    self.next = if pbf { with_format(&page, "pbf") } else { page };
                    self.phase = Phase::Offsets { size, order, start: None, first: None, pbf, smaller: 0, fallback_size: size };
                    self.advance()
                }
                paging => self.ask_as_it_is(paging),
            };
        }
        let arcgis = is_arcgis_query(&self.url);
        let answer = if arcgis {
            answer.and_then(|bytes| match arcgis_page_error(&bytes) {
                Some(error) => Err(error),
                None => Ok(bytes),
            })
        } else {
            answer
        };
        let read = self.read();
        if let Err(error) = &answer {
            if smaller_page_may_help(error)
                && let Phase::Offsets { size, order, pbf, smaller, .. } = &mut self.phase
                && *size > 1
            {
                *size = (*size / 2).max(1);
                let page = arcgis_page_url(&self.url, read, *size, order.as_deref());
                self.from = self.next.clone();
                self.next = if *pbf { with_format(&page, "pbf") } else { page };
                *smaller += 1;
                return self.advance();
            }
            // A PBF refusal can be format-specific; try GeoJSON with the same clause first. Once
            // features were read with that clause it isn't the cause, and they are kept below.
            if arcgis
                && read == 0
                && page_error_status(error) == Some(400)
                && !matches!(self.phase, Phase::Offsets { pbf: true, .. })
                && query_value(&self.url, "where").is_some_and(|w| !w.eq_ignore_ascii_case("1%3D1") && w != "1=1")
            {
                return Step::Failed(
                    self.page_failure(&format!("the server rejected the query (its where clause or area may be the cause): {error}")),
                );
            }
        }
        if matches!(self.phase, Phase::Offsets { pbf: true, .. }) {
            return self.land_pbf(answer);
        }
        if let Phase::First { paging } = &mut self.phase {
            let paging = paging.take();
            return match answer {
                Ok(first) => read_first(&self.url, first, self.max, paging),
                Err(e) => Step::Failed(if arcgis { self.page_failure(&e) } else { e }),
            };
        }
        let read = self.features.len();
        let restart = matches!(self.phase, Phase::WfsOffsets { order: WfsOrder::Sorted { last: None, .. }, .. });
        let second_pass_key = match &self.phase {
            Phase::WfsOffsets { order: WfsOrder::OverlapSecondPass { key, .. }, .. } => Some(key.clone()),
            _ => None,
        };
        let (mut page, mut more) = match answer.and_then(|b| split_page(&b)) {
            Ok(Some(page)) => page,
            Ok(None) if let Some(key) = second_pass_key => {
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!(
                        "the WFS pages overlap; a second read ordered by {key} couldn't finish (page isn't a feature collection); the rest aren't read"
                    ),
                ));
            }
            Ok(None) if restart => {
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    "the first sorted page isn't a feature collection; the rest aren't read",
                ));
            }
            Ok(None) => {
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("the page after feature {read} isn't a feature collection; the rest aren't read"),
                ));
            }
            Err(e) if let Some(key) = second_pass_key => {
                let why = page_error_detail(&e);
                return self.stop(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("the WFS pages overlap; a second read ordered by {key} couldn't finish{why}; the rest aren't read"),
                ));
            }
            Err(e) => {
                let why = if arcgis {
                    self.page_failure(&e)
                } else if restart {
                    format!("the first sorted page couldn't be read{}; the rest aren't read", page_error_detail(&e))
                } else {
                    format!("the page after feature {read} couldn't be read{}; the rest aren't read", page_error_detail(&e))
                };
                return self.stop(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, why));
            }
        };
        let mut linked_stop: Option<crate::loss::Note> = None;
        let mut unfollowable_next = false;
        let following = match &mut self.phase {
            Phase::WfsOffsets { matched, offset, size, ids, unidentified, overlap, duplicates, order } => {
                if let WfsOrder::OverlapSecondPass { key, prev_page, pages } = order {
                    let returned = more.len();
                    if returned == 0 {
                        let key = key.clone();
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the WFS pages overlap; a second read ordered by {key} didn't find the rest (empty page)"),
                        ));
                    }
                    let mut current_page = std::collections::HashSet::with_capacity(returned);
                    for f in &more {
                        if let Some(id) = feature_id(f) {
                            current_page.insert(WfsPageMark::Id(id));
                        } else if let Some(hash) = unidentified_hash(f) {
                            current_page.insert(WfsPageMark::Hash(hash));
                        }
                    }
                    if !prev_page.is_empty() && !current_page.is_empty() && current_page.iter().all(|m| prev_page.contains(m)) {
                        let key = key.clone();
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!(
                                "the WFS pages overlap; a second read ordered by {key} didn't find the rest (the server repeated the previous page)"
                            ),
                        ));
                    }
                    // Only add rows whose service id is not held yet; rows without an id are skipped.
                    for f in more {
                        if let Some(id) = feature_id(&f)
                            && ids.insert(id)
                        {
                            self.features.push(f);
                        }
                    }
                    if self.features.len() > self.max {
                        return self.finish_at_max();
                    }
                    if self.features.len() as u64 == *matched {
                        if *overlap {
                            return self.stop(crate::loss::Note::plain(IDLESS_OVERLAP));
                        }
                        return self.finish(None);
                    }
                    if (self.features.len() as u64) > *matched {
                        return self.stop(crate::loss::Note::plain(
                            "the WFS pages overlap or its total changed; the features read may be incomplete",
                        ));
                    }
                    if self.features.len() == self.max {
                        return self.finish_at_max();
                    }
                    *offset = offset.saturating_add(returned);
                    *pages += 1;
                    *prev_page = current_page;
                    // Counted by the rows the server gave, those already held too, so one that repeats them
                    // can't go on forever: the rows held can be fewer than the limit when this stops.
                    if (*offset as u64) < *matched && (*offset >= self.max || *pages >= MAX_LINKED_PAGES) {
                        let (key, offset, pages) = (key.clone(), *offset, *pages);
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedOverLimit,
                            format!(
                                "the WFS pages overlap; a second read ordered by {key} stopped at its limit, after {offset} rows in {pages} pages; the rest aren't read"
                            ),
                        ));
                    }
                    if (*offset as u64) >= *matched {
                        let key = key.clone();
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the WFS pages overlap; a second read ordered by {key} didn't find the rest"),
                        ));
                    }
                    let next = wfs_page_url(&self.url, Some(*offset), *size, Some(key));
                    self.from = std::mem::replace(&mut self.next, next);
                    return self.advance();
                }
                let returned = more.len();
                if returned == 0 {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the WFS sent an empty page before its reported total; the rest aren't read",
                    ));
                }
                let sorted = if let WfsOrder::Sorted { key, last, .. } = order {
                    let Some(end) = wfs_page_last_key(&more, key, last.as_ref()) else {
                        let why = if restart {
                            "the first sorted page had a missing or unusable sort value"
                        } else {
                            "a sorted page boundary had a missing, unusable or repeated sort value"
                        };
                        return self
                            .stop(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!("{why}; the rest aren't read")));
                    };
                    Some((key.as_str(), last, end))
                } else {
                    None
                };
                if restart {
                    // Offsets count one order from the start. A replacement must preserve the
                    // number of rows already kept, even if every later sorted request fails.
                    // Count ids within the sorted page independently of the unsorted prefix.
                    let mut replacement_ids = std::collections::HashSet::new();
                    more.retain(|f| feature_id(f).is_none_or(|id| replacement_ids.insert(id)));
                    if more.len() < read {
                        let distinct = more.len();
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the first sorted page returned only {distinct} distinct feature(s); the original rows are kept"),
                        ));
                    }
                    self.features.clear();
                    self.doc = std::mem::take(&mut page);
                    *ids = replacement_ids;
                    unidentified.clear();
                    *overlap = false;
                    *offset = 0;
                    *duplicates = 0;
                } else {
                    more.retain(|f| feature_id(f).is_none_or(|id| ids.insert(id)));
                }
                let key = sorted.map(|(key, last, end)| {
                    *last = Some(end);
                    key
                });
                let hashes: Vec<_> = more.iter().filter_map(|f| unidentified_hash(f)).collect();
                *overlap |= hashes.iter().any(|h| unidentified.contains(h));
                unidentified.extend(hashes);
                *duplicates = duplicates.saturating_add(returned.saturating_sub(more.len()));
                if more.is_empty() {
                    if (self.features.len() as u64) < *matched
                        && *duplicates > 0
                        && self.features.len() < self.max
                        && query_value(&self.url, "SORTBY").is_none()
                        && matches!(order, WfsOrder::FirstOffset | WfsOrder::Original)
                    {
                        if let Some(next) = wfs_schema_url(&self.url) {
                            *order = WfsOrder::OverlapDescribe;
                            self.from = std::mem::replace(&mut self.next, next);
                            return self.advance();
                        }
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            "the WFS pages overlap; a second ordered read couldn't be made (the address names no single feature type); the rest aren't read",
                        ));
                    }
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the WFS repeated an earlier page instead of advancing; the rest aren't read",
                    ));
                }
                *offset = offset.saturating_add(returned);
                // Bound fetched rows too: overlapping pages cannot keep the browser downloading forever.
                if *offset >= self.max && (*offset as u64) < *matched {
                    self.features.extend(more);
                    self.features.truncate(self.max);
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedOverLimit,
                        "the WFS paging row limit was reached; the rest aren't read",
                    ));
                }
                if (*offset as u64) >= *matched {
                    let matched = *matched;
                    let overlap = *overlap;
                    self.features.extend(more);
                    if self.features.len() > self.max {
                        return self.finish_at_max();
                    }
                    // Overlapping unsorted pages missed rows: try one ordered second pass from the start.
                    if (self.features.len() as u64) < matched
                        && *duplicates > 0
                        && self.features.len() < self.max
                        && query_value(&self.url, "SORTBY").is_none()
                        && matches!(order, WfsOrder::FirstOffset | WfsOrder::Original)
                    {
                        if let Some(next) = wfs_schema_url(&self.url) {
                            *order = WfsOrder::OverlapDescribe;
                            self.from = std::mem::replace(&mut self.next, next);
                            return self.advance();
                        }
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            "the WFS pages overlap; a second ordered read couldn't be made (the address names no single feature type); the rest aren't read",
                        ));
                    }
                    if (self.features.len() as u64) < matched {
                        return self.stop(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            "the WFS pages overlap or its total changed; the rest aren't read",
                        ));
                    }
                    if (self.features.len() as u64) > matched {
                        return self.stop(crate::loss::Note::plain(
                            "the WFS pages overlap or its total changed; the features read may be incomplete",
                        ));
                    }
                    if overlap {
                        return self.stop(crate::loss::Note::plain(IDLESS_OVERLAP));
                    }
                    return self.finish(None);
                }
                Some(wfs_page_url(&self.url, Some(*offset), *size, key))
            }
            Phase::Offsets { size, order, start, first, .. } => {
                // A server that doesn't honour `resultOffset` sends its first page again.
                if start.is_some() && first_value(&more) == *start {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        "the server sent its first features again instead of the next ones; the rest aren't read",
                    ));
                }
                if start.is_none() && !more.is_empty() {
                    *start = first_value(&more);
                    *first = None;
                }
                exceeded(&page).then(|| arcgis_page_url(&self.url, read + more.len(), *size, order.as_deref()))
            }
            Phase::Linked { total, pages, empty_streak, received, duplicates, ids, unordered } => {
                *total = (*total).max(page.get("totalFeatures").and_then(serde_json::Value::as_u64));
                *pages += 1;
                let returned = more.len();
                *received = received.saturating_add(returned);
                if let Some(seen_ids) = ids {
                    more.retain(|f| feature_id(f).is_none_or(|id| seen_ids.insert(id)));
                    *duplicates = duplicates.saturating_add(returned.saturating_sub(more.len()));
                }
                if more.is_empty() {
                    *empty_streak += 1;
                } else {
                    *empty_streak = 0;
                }
                let next = next_page(&self.next, &page).map(|n| carry_wfs_sort(&self.url, n));
                *unordered |= next.as_deref().is_some_and(|n| leaves_sort_out(&self.url, n));
                if next.is_some() {
                    if *empty_streak >= MAX_EMPTY_LINKED_PAGES {
                        let what = if ids.is_some() { "pages in a row without a new feature" } else { "empty pages in a row" };
                        linked_stop = Some(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedFeature,
                            format!("the server sent {MAX_EMPTY_LINKED_PAGES} {what} while still giving a next link; the rest aren't read"),
                        ));
                    } else if *pages >= MAX_LINKED_PAGES {
                        linked_stop = Some(crate::loss::Note::loss(
                            crate::loss::LossCode::DroppedOverLimit,
                            format!("the server's next links ran past {MAX_LINKED_PAGES} pages; the rest aren't read"),
                        ));
                    }
                } else {
                    unfollowable_next = page
                        .get("links")
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|links| links.iter().any(|link| link.get("rel").and_then(serde_json::Value::as_str) == Some("next")));
                }
                next
            }
            _ => next_page(&self.next, &page).map(|n| carry_wfs_sort(&self.url, n)),
        };
        // An ArcGIS layer read in pages from its description: the first page read gives the
        // collection's other members.
        if self.doc.is_null() {
            self.doc = page;
        }
        self.features.extend(more);
        if self.features.len() > self.max {
            return self.finish_at_max();
        }
        if let Some(why) = linked_stop {
            return self.stop(why);
        }
        let unfollowable_next_note = |read| {
            crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                format!("the next link after feature {read} couldn't be followed; the rest aren't read"),
            )
        };
        match following {
            Some(n) => {
                self.from = std::mem::replace(&mut self.next, n);
                self.advance()
            }
            None if matches!(self.phase, Phase::Linked { .. }) && is_wfs_query(&self.url) => {
                let Phase::Linked { received, duplicates, ids, unordered, .. } =
                    std::mem::replace(&mut self.phase, Phase::WfsHits { received: 0, duplicates: 0, ids: None, unordered: false })
                else {
                    return self.finish(None);
                };
                // A next-link chain can end at a server cap too; verify the accumulated total.
                self.from = self.url.clone();
                self.next = wfs_page_url(&self.url, None, 0, None);
                self.phase = Phase::WfsHits { received, duplicates, ids, unordered };
                self.advance()
            }
            None if let Phase::Linked { total, duplicates, unordered, .. } = self.phase
                && is_legacy_wfs_query(&self.url) =>
            {
                let read = self.features.len();
                let note = total
                    .filter(|n| *n > read as u64)
                    .map(|total| {
                        if duplicates > 0 {
                            crate::loss::Note::loss(
                                crate::loss::LossCode::DroppedFeature,
                                format!("{read} of {total} WFS features read: the WFS pages overlap; the rest aren't read"),
                            )
                        } else {
                            crate::loss::Note::plain(format!(
                                "{read} of {total} WFS features read: the server reported more features than it returned; the read may be incomplete"
                            ))
                        }
                    })
                    .or_else(|| (unfollowable_next && total != Some(read as u64)).then(|| unfollowable_next_note(read)))
                    .or_else(|| {
                        (duplicates > 0 && total != Some(read as u64)).then(|| {
                            crate::loss::Note::plain("the WFS pages overlap; the features read may be incomplete")
                        })
                    })
                    .or_else(|| {
                        ((duplicates > 0 || unordered) && self.features.iter().any(|f| feature_id(f).is_none()))
                            .then(|| crate::loss::Note::plain(IDLESS_OVERLAP))
                    });
                self.finish(note)
            }
            None if unfollowable_next => {
                let note = unfollowable_next_note(self.features.len());
                self.finish(Some(note))
            }
            None if let Phase::Linked { duplicates, .. } = self.phase
                && duplicates > 0 =>
            {
                self.finish(Some(crate::loss::Note::plain("the WFS pages overlap; the features read may be incomplete")))
            }
            // A set `COUNT` asks for no total to check against, but what isn't known is still said.
            None if matches!(self.phase, Phase::Linked { unordered: true, .. })
                && self.features.iter().any(|f| feature_id(f).is_none()) =>
            {
                self.finish(Some(crate::loss::Note::plain(IDLESS_OVERLAP)))
            }
            None => self.finish(None),
        }
    }

    /// Takes a protocol buffer page of an ArcGIS layer: its features joined to those read. A first
    /// page that can't be fetched, or comes but can't be read as one, has the layer read in GeoJSON
    /// pages instead (a server may list protocol buffers and fail them); a later one ends the read
    /// with the pages read.
    fn land_pbf(mut self, answer: Result<Vec<u8>, String>) -> Step {
        let read = self.read();
        // The features past the limit aren't read, so what they lost isn't counted.
        let room = self.max.saturating_sub(read);
        let Phase::Offsets { size, order, pbf, fallback_size, .. } = &mut self.phase else { return self.finish(None) };
        let page = answer.and_then(|bytes| crate::esripbf::read_page_within(&bytes, "query", room).map_err(|e| e.to_string()));
        let page = match page {
            Ok(page) => page,
            Err(e) if self.decoded.is_none() => {
                *pbf = false;
                // A format-specific failure needn't force GeoJSON into single-feature pages.
                *size = *fallback_size;
                // Said in a notice: without the credentials an address or a service's own error
                // message may hold, and not all of a long one.
                let mut why = crate::diagnostics::redact(&e);
                crate::diagnostics::cut_with_ellipsis(&mut why, MAX_REASON);
                self.pbf_failed = Some(why);
                // A query that asked for protocol buffers itself is read in GeoJSON too.
                if query_value(&self.url, "f").is_some_and(|f| f.eq_ignore_ascii_case("pbf")) {
                    self.url = with_format(&self.url, "geojson");
                }
                self.next = arcgis_page_url(&self.url, 0, *size, order.as_deref());
                return self.advance();
            }
            Err(e) => {
                let why = self.page_failure(&e);
                return self.stop(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, why));
            }
        };
        self.join_page(page)
    }

    /// Joins a protocol buffer page to those read, and asks for the next one.
    fn join_page(mut self, page: crate::esripbf::Page) -> Step {
        let read = self.read();
        let Phase::Offsets { size, order, start, .. } = &mut self.phase else { return self.finish(None) };
        // A server that doesn't honour `resultOffset` sends its first page again.
        let mark = first_mark(&page);
        if start.is_some() && mark == *start {
            return self.stop(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                "the server sent its first features again instead of the next ones; the rest aren't read",
            ));
        }
        if start.is_none() {
            *start = mark;
        }
        // The first page is kept whatever it takes (the reader bounds a page); a later one that
        // would take the layer past its memory budget isn't joined.
        let bytes = self.decoded_bytes.saturating_add(page.memory);
        if self.decoded.is_some() && bytes > self.decoded_budget {
            let mb = self.decoded_budget >> 20;
            return self.stop(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!("the page after feature {read} would take the layer past {mb} MB of memory; the rest aren't read"),
            ));
        }
        self.decoded_bytes = bytes;
        let cut = page.left_out > 0;
        let returned = page.dataset.features.len();
        let following =
            page.exceeded_transfer_limit.then(|| with_format(&arcgis_page_url(&self.url, read + returned, *size, order.as_deref()), "pbf"));
        // What the features lost is summed over the pages, and said once (in `finish`); the
        // page's other messages, about its fields and system, once each.
        let report = page.report;
        match &mut self.decoded {
            None => {
                self.placed_as = placed_as(&page.dataset, &page.losses, asked_system(&self.url));
                self.decoded = Some((page.dataset, report, page.losses));
            }
            Some((ds, joined, losses)) => {
                // By name and type: the first page's aliases are kept.
                let same = |a: &crate::Field, b: &crate::Field| a.name == b.name && a.ty == b.ty;
                if ds.fields.len() != page.dataset.fields.len() || !ds.fields.iter().zip(&page.dataset.fields).all(|(a, b)| same(a, b)) {
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        format!("the page after feature {read} has other fields than the first; the rest aren't read"),
                    ));
                }
                // Each page's positions are read as it says: the pages joined say the same of their
                // system (`placed_as`), or their positions would be taken for another's. A page
                // without positions says nothing, and until a page has some, the joined pages take
                // the system of the next.
                let page_as = placed_as(&page.dataset, &page.losses, asked_system(&self.url));
                let other_crs = matches!((&self.placed_as, &page_as), (Some(joined), Some(this)) if joined != this);
                let none = crate::GeometryType::None;
                let other_type =
                    ds.geometry_type != none && page.dataset.geometry_type != none && ds.geometry_type != page.dataset.geometry_type;
                if other_crs || other_type {
                    let what = if other_crs { "coordinate system" } else { "geometry type" };
                    return self.stop(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedFeature,
                        format!("the page after feature {read} has another {what} than the first; the rest aren't read"),
                    ));
                }
                // Joined: the first page with positions gives the system.
                if self.placed_as.is_none() && page_as.is_some() {
                    ds.crs = page.dataset.crs;
                    ds.held_in = page.dataset.held_in;
                    self.placed_as = page_as;
                }
                // A page without features may not say its geometry type.
                if ds.geometry_type == none {
                    ds.geometry_type = page.dataset.geometry_type;
                }
                ds.crs_incomplete |= page.dataset.crs_incomplete;
                for f in page.dataset.features.into_vec() {
                    let (_, shape, attrs) = f.into_shape_parts();
                    ds.push_next_shape(shape, attrs);
                }
                joined.skipped = joined.skipped.saturating_add(report.skipped);
                for m in report.messages {
                    if !joined.messages.contains(&m) {
                        joined.messages.push(m);
                    }
                }
                losses.add(&page.losses);
            }
        }
        if cut || self.read() > self.max {
            return self.finish_at_max();
        }
        match following {
            Some(n) => {
                self.from = std::mem::replace(&mut self.next, n);
                self.advance()
            }
            None => self.finish(None),
        }
    }

    /// Done early, with a note; or, when an ArcGIS layer's paged reading stops before any of its
    /// features are read, with the first page as it came (which says it was cut off), or the
    /// query fetched as it is when none was.
    fn stop(mut self, note: crate::loss::Note) -> Step {
        let note = match self.phase {
            Phase::WfsOffsets { matched, ref order, .. } => {
                let read = self.features.len();
                match order {
                    WfsOrder::Describe { refusal } | WfsOrder::Sorted { last: None, refusal, .. } => note.map_text(|t| {
                        format!("{read} of {matched} WFS features read: the page after feature {read} couldn't be read{refusal}; {t}")
                    }),
                    _ => note.map_text(|t| format!("{read} of {matched} WFS features read: {t}")),
                }
            }
            Phase::WfsHits { .. } => note.map_text(|t| format!("{} WFS features read: {t}", self.features.len())),
            _ => note,
        };
        if let Phase::Offsets { first, start: None, smaller, .. } = &mut self.phase {
            // Why the pages failed, and the retries made, said with whatever is read instead.
            // Both fallbacks return the unstripped server answer (`first` or the query as-is),
            // whose own cut (`answer_cut` / `unread_pages`) codes `dropped.over-limit` if cut off.
            let retried =
                if *smaller > 0 { format!("; {smaller} failed page request(s) retried with smaller pages") } else { String::new() };
            let said = |what: &str| format!("the layer couldn't be read in pages from its start, so {what}: {}{retried}", note.text);
            return match first.take() {
                Some(first) => Step::Done(first, vec![crate::loss::Note::plain(said("only its first page is read"))].into()),
                None => {
                    self.paging_failed = Some(said("it is read as its query answers"));
                    self.ask_as_it_is(None)
                }
            };
        }
        self.finish(Some(note))
    }

    /// The query fetched as it is, from nothing read: an ArcGIS layer that can't be read in pages
    /// from its description (`paging`: in pages as long as its answer, when it is cut off).
    fn ask_as_it_is(mut self, paging: Option<ArcgisPaging>) -> Step {
        self.features.clear();
        self.decoded = None;
        self.doc = serde_json::Value::Null;
        self.next = self.url.clone();
        self.from = self.url.clone();
        self.phase = Phase::First { paging };
        Step::Fetch(Box::new(self))
    }

    /// The next page fetched, unless the features are all read that may be or the pages lead
    /// back to one already read.
    fn advance(mut self) -> Step {
        if self.read() > self.max || (self.read() == self.max && !matches!(self.phase, Phase::WfsHits { .. })) {
            return self.finish_at_max();
        }
        if !self.seen.insert(self.next.clone()) {
            return self.stop(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                "the service's pages lead back to an earlier page; the rest aren't read",
            ));
        }
        Step::Fetch(Box::new(self))
    }

    /// Done with the first `max` features.
    fn finish_at_max(mut self) -> Step {
        let max = self.max;
        self.features.truncate(max);
        if let Some((ds, ..)) = &mut self.decoded {
            ds.features.truncate_rows(max);
        }
        // Not through `stop`, whose "N WFS features read:" would say the count twice.
        let text = match self.phase {
            Phase::WfsOffsets { matched, .. } => format!("the first {max} of {matched} WFS features are read; the rest aren't"),
            _ => format!("the first {max} features are read; the rest aren't"),
        };
        self.finish(Some(crate::loss::Note::loss(crate::loss::LossCode::DroppedOverLimit, text)))
    }

    /// The pages' features in the first page's collection, without its paging members.
    fn finish(mut self, note: Option<crate::loss::Note>) -> Step {
        let append = |note: Option<crate::loss::Note>, extra: String| {
            Some(match note {
                Some(note) => note.map_text(|t| format!("{t}; {extra}")),
                None => crate::loss::Note::plain(extra),
            })
        };
        let note = if let Phase::Offsets { smaller, .. } = &self.phase
            && *smaller > 0
        {
            append(note, format!("{smaller} failed page request(s) retried with smaller pages"))
        } else {
            note
        };
        let note = match &self.phase {
            Phase::WfsOffsets { duplicates, .. } | Phase::Linked { duplicates, .. } | Phase::WfsHits { duplicates, .. }
                if *duplicates > 0 =>
            {
                append(note, format!("{duplicates} repeated service-id rows ignored"))
            }
            _ => note,
        };
        if let Some((mut ds, mut report, mut losses)) = self.decoded.take() {
            // Pages naming no system, asked for in a projected one: held in it as they came (as
            // a GeoJSON answer naming none is), and said so, not read as longitude/latitude;
            // unless their positions are in degrees (a server that didn't convert), read so.
            // In degrees as each page joined was judged (`placed_as`), not by the pages' extent
            // together: pages in degrees in different axis orders stay in degrees.
            let degrees = self.placed_as.is_some_and(|p| p.degrees);
            // Only when no page named one, or those that did named the system asked for: a
            // system a page named is kept.
            if (losses.no_crs || losses.unread_code)
                && let Some(asked) = asked_system(&self.url)
                && ds.crs.is_none_or(|c| c == asked)
                && !degrees
            {
                ds.held_in = asked;
                ds.crs = Some(asked);
                let asked = asked.label();
                if std::mem::take(&mut losses.no_crs) {
                    report.messages.push(crate::loss::Note::loss(
                        crate::loss::LossCode::AssumedCrs,
                        format!("the answer names no coordinate system; coordinates are read in {asked}, the system asked for"),
                    ));
                }
                if let Some(code) = losses.unusable_code.take() {
                    report.messages.push(crate::loss::Note::loss(
                        crate::loss::LossCode::AssumedCrs,
                        format!(
                            "coordinate system {code} can't be used{}; coordinates are read in {asked}, the system asked for",
                            losses.others_said()
                        ),
                    ));
                }
                // One it names that RustGIS can't use (a code, a WKT): read as asked too (as a
                // GeoJSON answer's is), and its message says so.
                for mut note in std::mem::replace(&mut report.messages, crate::loss::Notes::new()) {
                    if let Some(said) = note.text.strip_suffix("; coordinates are read as longitude/latitude") {
                        note.text = format!("{said}; coordinates are read in {asked}, the system asked for");
                    }
                    report.messages.push(note);
                }
            }
            report.messages.extend(losses.messages());
            return Step::Decoded(Box::new(ds), Box::new(report), note);
        }
        // Done before a page was read (a limit of none).
        if self.doc.is_null() {
            self.doc = serde_json::json!({"type": "FeatureCollection"});
        }
        if let Some(members) = self.doc.as_object_mut() {
            for paging in ["links", "numberMatched", "numberReturned", "exceededTransferLimit"] {
                members.remove(paging);
            }
            if let Some(p) = members.get_mut("properties").and_then(|p| p.as_object_mut()) {
                p.remove("exceededTransferLimit");
            }
        }
        // The other members written (an object, which always writes), then the features' text
        // spliced in as it came.
        let head = serde_json::to_vec(&self.doc).unwrap_or_default();
        let Some(open) = head.strip_suffix(b"}") else { return Step::Done(Vec::new(), note.into_iter().collect()) };
        // `{` alone when the collection has no other members.
        let key: &[u8] = if open.len() > 1 { b",\"features\":[" } else { b"\"features\":[" };
        let size = self.features.iter().map(|f| f.get().len() + 1).sum::<usize>();
        let mut out = Vec::with_capacity(open.len() + key.len() + size + 2);
        out.extend_from_slice(open);
        out.extend_from_slice(key);
        for (i, f) in self.features.into_iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(f.get().as_bytes());
        }
        out.extend_from_slice(b"]}");
        Step::Done(out, note.into_iter().collect())
    }
}

/// How far past a layer's bounds an answer's positions may reach and still fit them: a tenth of
/// the bounds' size along that axis, or half a degree when that is more.
fn margin(lo: f64, hi: f64) -> f64 {
    ((hi - lo) / 10.0).max(0.5)
}

/// Whether the extent `[west, south, east, north]` lies within `bounds`, give or take [`margin`].
fn fits(extent: [f64; 4], bounds: [f64; 4]) -> bool {
    let [w, s, e, n] = bounds;
    let (mx, my) = (margin(w, e), margin(s, n));
    extent[0] >= w - mx && extent[2] <= e + mx && extent[1] >= s - my && extent[3] <= n + my
}

/// The extent of the positions in a GeoJSON answer (a collection, a feature or a geometry), read
/// without keeping them: `[min x, min y, max x, max y]`, or `None` for an answer that isn't JSON
/// or has no position.
fn positions_extent(bytes: &[u8]) -> Option<[f64; 4]> {
    scan_answer(bytes)?.0
}

/// What [`scan_answer`] keeps of an answer's outermost object: its `crs` member and its `type`.
#[derive(Default)]
struct Top {
    crs: Option<serde_json::Value>,
    kind: Option<String>,
}

/// A GeoJSON answer read through once without keeping its features: the extent of its positions
/// (as [`positions_extent`] gives it), and its own `crs` member and `type`, when it has them;
/// `None` for an answer that isn't JSON.
fn scan_answer(bytes: &[u8]) -> Option<(Option<[f64; 4]>, Top)> {
    use serde::de::DeserializeSeed;
    let mut extent = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut top = Top::default();
    let mut de = serde_json::Deserializer::from_slice(bytes);
    Members { extent: &mut extent, top: &mut top, depth: 0 }.deserialize(&mut de).ok()?;
    // Text after the value: not JSON, left for the reader to refuse.
    de.end().ok()?;
    Some(((extent[0] <= extent[2] && extent[1] <= extent[3]).then_some(extent), top))
}

/// A GeoJSON object (or an array of them) whose `features`, `geometry`, `geometries` and
/// `coordinates` are walked for [`scan_answer`], and the outermost object's `crs` and `type` kept;
/// its other members are skipped.
struct Members<'a> {
    extent: &'a mut [f64; 4],
    top: &'a mut Top,
    depth: usize,
}

impl<'de> serde::de::DeserializeSeed<'de> for Members<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Members<'_> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a GeoJSON value")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "features" | "geometry" | "geometries" if self.depth < 16 => {
                    map.next_value_seed(Members { extent: &mut *self.extent, top: &mut *self.top, depth: self.depth + 1 })?;
                }
                "crs" if self.depth == 0 => {
                    self.top.crs = Some(map.next_value()?);
                }
                "type" if self.depth == 0 => {
                    let kind: serde_json::Value = map.next_value()?;
                    self.top.kind = kind.as_str().map(str::to_string);
                }
                "coordinates" => {
                    map.next_value_seed(Positions { extent: &mut *self.extent, depth: 0 })?;
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        if self.depth >= 16 {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            return Ok(());
        }
        while seq.next_element_seed(Members { extent: &mut *self.extent, top: &mut *self.top, depth: self.depth + 1 })?.is_some() {}
        Ok(())
    }

    // A null geometry, or a member of an unexpected kind: nothing to read.
    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
}

/// A geometry's `coordinates`, nested arrays whose innermost hold positions: an array whose first
/// two elements are numbers, as [`swap_positions`] takes one (and as deep as it goes). Gives the
/// number it is, or `None` for an array or anything else.
struct Positions<'a> {
    extent: &'a mut [f64; 4],
    depth: usize,
}

impl<'de> serde::de::DeserializeSeed<'de> for Positions<'_> {
    type Value = Option<f64>;

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Option<f64>, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Positions<'_> {
    type Value = Option<f64>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("GeoJSON coordinates")
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Option<f64>, A::Error> {
        if self.depth > 8 {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            return Ok(None);
        }
        let mut first = [None, None];
        let mut i = 0;
        while let Some(v) = seq.next_element_seed(Positions { extent: &mut *self.extent, depth: self.depth + 1 })? {
            if let Some(slot) = first.get_mut(i) {
                *slot = v;
            }
            i += 1;
        }
        if let [Some(x), Some(y)] = first
            && x.is_finite()
            && y.is_finite()
        {
            let e = &mut *self.extent;
            *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
        }
        Ok(None)
    }

    fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Option<f64>, E> {
        Ok(Some(v))
    }

    fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Option<f64>, E> {
        Ok(Some(v as f64))
    }

    fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Option<f64>, E> {
        Ok(Some(v as f64))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Option<f64>, E> {
        Ok(None)
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Option<f64>, E> {
        Ok(None)
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Option<f64>, E> {
        Ok(None)
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Option<f64>, A::Error> {
        while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
        Ok(None)
    }
}

fn swap_positions(v: &mut serde_json::Value, depth: usize) {
    if depth > 8 {
        return;
    }
    let Some(a) = v.as_array_mut() else { return };
    if a.len() >= 2 && a.iter().take(2).all(serde_json::Value::is_number) {
        a.swap(0, 1);
        return;
    }
    for c in a {
        swap_positions(c, depth + 1);
    }
}

fn swap_geometry(g: &mut serde_json::Value, depth: usize) {
    if depth > 8 {
        return;
    }
    // A box written in the old order would be wrong after the turn; it is optional, so it goes.
    if let Some(o) = g.as_object_mut() {
        o.remove("bbox");
    }
    if let Some(c) = g.get_mut("coordinates") {
        swap_positions(c, 0);
    }
    if let Some(gs) = g.get_mut("geometries").and_then(|g| g.as_array_mut()) {
        for g in gs {
            swap_geometry(g, depth + 1);
        }
    }
}

/// A service's GeoJSON answer with latitude-first coordinates turned round to longitude first, and
/// its `crs` and boxes (`bbox`, on the answer, its features and geometries) dropped; `None` when it
/// is left as it came.
///
/// The data decide, not the `crs` name: GeoServer names longitude-first answers
/// `urn:ogc:def:crs:EPSG::4326`, and deegree's one latitude-first answer has no `crs` at all
/// (#1053). The positions are turned round only when their extent misses the layer's
/// longitude/latitude `bounds` from the capabilities (west, south, east, north) and the turned
/// extent fits them, give or take a tenth of their size or half a degree. With no bounds, or an
/// answer that fits both ways (or neither), it can't tell, and nothing is turned.
pub fn fix_axes(bytes: &[u8], bounds: Option<[f64; 4]>) -> Option<Vec<u8>> {
    let bounds = bounds?;
    if !latitude_first(positions_extent(bytes), Some(bounds)) {
        return None;
    }
    // A GeoJSON answer is one object; anything else (a list of features) is left as it came.
    rewritten(bytes, None, true)
}

/// Whether positions whose extent is `extent` are latitude first, as [`fix_axes`] judges them
/// against the layer's longitude/latitude `bounds`: they miss them, and fit them turned round.
fn latitude_first(extent: Option<[f64; 4]>, bounds: Option<[f64; 4]>) -> bool {
    let (Some(bounds), Some([x0, y0, x1, y1])) = (bounds, extent) else { return false };
    !fits([x0, y0, x1, y1], bounds) && fits([y0, x0, y1, x1], bounds)
}

/// A GeoJSON answer `v` (one object) with its positions turned round and its boxes dropped;
/// `None` for anything else, left as it is.
fn turn_axes(v: &mut serde_json::Value) -> Option<()> {
    v.as_object_mut()?.remove("bbox");
    match v.get("type").and_then(|t| t.as_str()) {
        Some("FeatureCollection") => {
            for f in v.get_mut("features").and_then(|f| f.as_array_mut()).into_iter().flatten() {
                if let Some(obj) = f.as_object_mut() {
                    obj.remove("bbox");
                }
                if let Some(g) = f.get_mut("geometry") {
                    swap_geometry(g, 0);
                }
            }
        }
        Some("Feature") => {
            if let Some(g) = v.get_mut("geometry") {
                swap_geometry(g, 0);
            }
        }
        _ => swap_geometry(v, 0),
    }
    Some(())
}

/// A projected system a service's features may be asked for in: one RustGIS reads, not in
/// degrees, with an EPSG code to name it by (Web Mercator's is 3857).
fn own_system(crs: crate::raster::Crs) -> Option<crate::raster::Crs> {
    (crs != crate::raster::Crs::LonLat && !crs.is_geographic() && crs.epsg() != 0).then_some(crs)
}

/// The projected system a service names by `code` (`EPSG:2056`, `urn:ogc:def:crs:EPSG::2056`,
/// `http://www.opengis.net/def/crs/EPSG/0/2056`, or GeoServer's WFS 1.1
/// `urn:x-ogc:def:crs:EPSG:2056`), with the EPSG number as written, when [`own_system`] takes it.
fn projected_system(code: &str) -> Option<(u32, crate::raster::Crs)> {
    let code = code.trim();
    let x_ogc = code
        .get(..23)
        .filter(|p| p.eq_ignore_ascii_case("urn:x-ogc:def:crs:EPSG:"))
        .and_then(|_| code.get(23..))
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .map(|n| format!("EPSG:{n}"));
    let code = x_ogc.as_deref().unwrap_or(code);
    if is_crs84(code) || !crate::io::is_epsg_or_crs84_name(code) {
        return None;
    }
    let n = code.rsplit([':', '/']).next()?.parse().ok()?;
    Some((n, own_system(crate::raster::Crs::parse(code).ok()?)?))
}

/// The projected system an [`Offer::Features`] address asks its answer in: a WFS GetFeature's
/// `SRSNAME`, or an ArcGIS layer query's `outSR` (a number). `None` for longitude/latitude, a
/// system RustGIS doesn't read and any other address: the answer is then read in the system its
/// own `crs` member names (longitude/latitude without one), latitude-first positions turned round
/// as [`fix_axes`] judges them.
pub fn asked_system(url: &str) -> Option<crate::raster::Crs> {
    let is = |key: &str, value: &str| query_value(url, key).is_some_and(|v| v.eq_ignore_ascii_case(value));
    if is("service", "wfs") && is("request", "getfeature") {
        let srs = query_value(url, "srsname")?.replace("%3A", ":").replace("%3a", ":").replace("%2F", "/").replace("%2f", "/");
        projected_system(&srs).map(|(_, crs)| crs)
    } else if is_arcgis_query(url) {
        own_system(crate::filegdb::crs_of_code(query_value(url, "outSR")?.trim().parse().ok()?)?)
    } else {
        None
    }
}

/// Where a service's positions are, judged against its layer's bounds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Placed {
    /// In the system asked for, east first.
    Asked,
    /// In the system asked for, north first.
    Turned,
    /// In longitude/latitude: the server didn't answer in the system asked for.
    LonLat,
    /// It can't tell (no bounds, no positions, or they fit neither): in the system the answer
    /// names when RustGIS reads it, else as asked (and said, see [`place_answer`]).
    Unknown,
}

/// The longitude/latitude `bounds` (west, south, east, north), widened by [`margin`], as a box in
/// `crs`: its edges' places there, sixteen along each; `None` when one has no place in it.
fn bounds_in(bounds: [f64; 4], crs: crate::raster::Crs) -> Option<[f64; 4]> {
    let [w, s, e, n] = bounds;
    let (mx, my) = (margin(w, e), margin(s, n));
    // Web Mercator has no place for the poles: a world layer's box is taken to its edge.
    let pole = if crs == crate::raster::Crs::WebMercator { MERCATOR_EDGE } else { 90.0 };
    let (w, e, s, n) = ((w - mx).max(-180.0), (e + mx).min(180.0), (s - my).max(-pole), (n + my).min(pole));
    let t = crs.transformer().ok()?.unnoted();
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    const STEPS: usize = 16;
    for i in 0..=STEPS {
        let f = i as f64 / STEPS as f64;
        let (x, y) = (w + (e - w) * f, s + (n - s) * f);
        for (lon, lat) in [(x, s), (x, n), (w, y), (e, y)] {
            let c = t.from_lonlat(rustgis_geom::Coord::new(lon, lat)).filter(|c| c.x.is_finite() && c.y.is_finite())?;
            out = [out[0].min(c.x), out[1].min(c.y), out[2].max(c.x), out[3].max(c.y)];
        }
    }
    Some(out)
}

/// The latitude Web Mercator ends at, north and south (its square's edge).
const MERCATOR_EDGE: f64 = 85.051_128_779_806_59;

/// Whether the extent lies within the box.
fn inside(extent: [f64; 4], b: [f64; 4]) -> bool {
    extent[0] >= b[0] && extent[1] >= b[1] && extent[2] <= b[2] && extent[3] <= b[3]
}

/// What a page with positions says of its system: the one it names (`None`: none, one by a code
/// RustGIS can't use, or the projected system asked for itself, all read in the system asked for,
/// which is why such pages join), and, naming
/// none, whether its positions are in degrees (when a projected system was asked for). `None` for
/// a page without positions.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PlacedAs {
    named: Option<crate::raster::Crs>,
    degrees: bool,
    /// In degrees only north first: pages joined must agree, as they aren't turned round.
    turned: bool,
}

fn placed_as(ds: &crate::Dataset, losses: &crate::esripbf::Losses, asked: Option<crate::raster::Crs>) -> Option<PlacedAs> {
    if !ds.features.rows().any(|f| f.has_geometry()) {
        return None;
    }
    let projected_asked = asked.is_some();
    // Only where a projected system was asked for does it matter whether positions naming none
    // are in degrees: otherwise they are read as longitude/latitude, as one naming WGS 84 is, so
    // those pages join, as on main; one naming another system doesn't.
    if !projected_asked {
        let named = if losses.no_crs || losses.unread_code { None } else { ds.crs.filter(|c| *c != crate::raster::Crs::LonLat) };
        return Some(PlacedAs { named, degrees: true, turned: false });
    }
    if losses.no_crs || losses.unread_code {
        let e = ds.extent();
        let as_is = !e.is_empty() && in_degrees([e.min_x, e.min_y, e.max_x, e.max_y]);
        let turned = !e.is_empty() && !as_is && in_degrees([e.min_y, e.min_x, e.max_y, e.max_x]);
        return Some(PlacedAs { named: None, degrees: as_is || turned, turned });
    }
    // Naming the system asked for: read in it, as a page naming none and not in degrees is, so
    // the two join.
    if ds.crs.is_some() && ds.crs == asked {
        return Some(PlacedAs { named: None, degrees: false, turned: false });
    }
    Some(PlacedAs { named: Some(ds.crs.unwrap_or(crate::raster::Crs::LonLat)), degrees: false, turned: false })
}

/// Whether a feature type's default system `d` (trimmed, not CRS84), not asked for in its own
/// system, is to be said: a projected one RustGIS can't ask a server for (a code it doesn't read,
/// an `ESRI:` code, PROJ or WKT text). A geographic one is asked as longitude/latitude anyway, and
/// a blank one says nothing. Only a name by code is parsed: a WKT or PROJ text from the server
/// would be kept in the process's table of systems defined by files.
fn unread_default(d: &str) -> bool {
    if crate::io::is_epsg_or_crs84_name(d) {
        return crate::raster::Crs::parse(d).map_or(true, |c| c != crate::raster::Crs::LonLat && !c.is_geographic());
    }
    if let Some(n) = d.get(..5).filter(|p| p.eq_ignore_ascii_case("ESRI:")).and_then(|_| d[5..].trim().parse::<u32>().ok()) {
        // As an ArcGIS service's code.
        return crate::filegdb::crs_of_code(n).is_none_or(|c| c != crate::raster::Crs::LonLat && !c.is_geographic());
    }
    !d.is_empty() && !geographic_text(d)
}

/// A WFS GetFeature address asking for its features in a projected system ([`asked_system`]),
/// asked in `EPSG:4326` instead, as before RustGIS asked a type in its own system: for a server
/// that refuses the system it lists. `None` for any other address.
pub fn wfs_lonlat_fallback(url: &str) -> Option<String> {
    let is = |key: &str, value: &str| query_value(url, key).is_some_and(|v| v.eq_ignore_ascii_case(value));
    (is("service", "wfs") && is("request", "getfeature") && asked_system(url).is_some())
        .then(|| with_query_value(url, "SRSNAME", "EPSG:4326"))
}

/// Whether a system given as text (WKT, or a PROJ string) is a geographic one, told by its
/// keyword without parsing it: a server's text isn't kept in the process's table of systems
/// defined by files.
fn geographic_text(text: &str) -> bool {
    let t = text.trim_start().to_ascii_uppercase();
    ["GEOGCS", "GEOGCRS", "GEODCRS", "GEOGRAPHICCRS"].iter().any(|k| t.starts_with(k) && t[k.len()..].trim_start().starts_with('['))
        || ["+PROJ=LONGLAT", "+PROJ=LATLONG", "+PROJ=LONLAT", "+PROJ=LATLON"].iter().any(|k| t.split_whitespace().any(|w| w == *k))
}

/// Whether an extent lies within degrees' range, longitude first.
fn in_degrees(e: [f64; 4]) -> bool {
    e[0] >= -180.0 && e[2] <= 180.0 && e[1] >= -90.0 && e[3] <= 90.0
}

/// Where an answer's positions (their `extent`) are. Positions within degrees' range are in
/// longitude/latitude, with or without bounds: a server that didn't answer in the system asked
/// for (a world layer's box in Web Mercator would hold them too). Projected data whose x lies
/// within ±180 and y within ±90 is taken for longitude/latitude too.
fn placed(extent: Option<[f64; 4]>, bounds: Option<[f64; 4]>, crs: crate::raster::Crs) -> Placed {
    let Some([x0, y0, x1, y1]) = extent else { return Placed::Unknown };
    let turned = [y0, x0, y1, x1];
    if in_degrees([x0, y0, x1, y1]) || in_degrees(turned) {
        return Placed::LonLat;
    }
    let Some(bounds) = bounds else { return Placed::Unknown };
    match bounds_in(bounds, crs) {
        Some(b) if inside([x0, y0, x1, y1], b) => return Placed::Asked,
        Some(b) if inside(turned, b) => return Placed::Turned,
        _ => {}
    }
    if fits([x0, y0, x1, y1], bounds) || fits(turned, bounds) { Placed::LonLat } else { Placed::Unknown }
}

/// What an answer's own `crs` member says, against the system asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Named {
    /// No member.
    Absent,
    /// The system asked for.
    Asked,
    /// Longitude/latitude.
    LonLat,
    /// Another system RustGIS reads: the answer is read in it.
    Other,
    /// One RustGIS doesn't read (as `EPSG:999999`, or an `ESRI:` code).
    Unread,
}

fn named(member: Option<&serde_json::Value>, crs: crate::raster::Crs) -> Named {
    // (A `null` member is replaced, not put after: the reader would take the last one.)
    let Some(member) = member else { return Named::Absent };
    let Some(name) =
        member.pointer("/properties/name").and_then(|n| n.as_str()).filter(|_| member.get("type").and_then(|t| t.as_str()) == Some("name"))
    else {
        return Named::Unread;
    };
    if is_crs84(name) {
        return Named::LonLat;
    }
    if !crate::io::is_epsg_or_crs84_name(name) {
        return Named::Unread;
    }
    match crate::raster::Crs::parse(name) {
        Ok(crate::raster::Crs::LonLat) => Named::LonLat,
        Ok(c) if c == crs => Named::Asked,
        Ok(_) => Named::Other,
        Err(_) => Named::Unread,
    }
}

/// The `crs` member naming `crs` as the GeoJSON reader takes it.
fn crs_member(crs: crate::raster::Crs) -> serde_json::Value {
    serde_json::json!({"type": "name", "properties": {"name": format!("urn:ogc:def:crs:EPSG::{}", crs.epsg())}})
}

/// What [`place_answer`] assumed of an answer, to be said, once per kind with a count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assumed {
    /// It named no system, and its positions couldn't be checked against the layer's bounds: read
    /// in the system asked for.
    Unnamed,
    /// It named a system RustGIS doesn't read (or `null`): read in the system asked for.
    Unread,
    /// It named a system other than longitude/latitude over positions in degrees: read in
    /// longitude/latitude.
    InDegrees,
    /// It named longitude/latitude over positions in the system asked for: read in it.
    InAsked,
    /// It named longitude/latitude over positions out of degrees' range: read as named.
    NotDegrees,
    /// It named no system, and its positions are in degrees though a projected system was asked
    /// for (a server that didn't convert): read in longitude/latitude.
    DegreesUnnamed,
    /// Its positions are north first, but turning them round would take more memory than a read
    /// may ([`turn_limit`]): read as they came.
    TooLargeToTurn,
}

impl Assumed {
    /// Its loss code: `assumed.crs` when the answer is read in a system it didn't name or named
    /// otherwise. An answer that named none, read in the one asked for, and one read as it named,
    /// assume nothing past the request.
    pub fn loss(self) -> Option<crate::loss::LossCode> {
        match self {
            Assumed::Unnamed | Assumed::NotDegrees => None,
            Assumed::Unread | Assumed::InDegrees | Assumed::InAsked | Assumed::DegreesUnnamed | Assumed::TooLargeToTurn => {
                Some(crate::loss::LossCode::AssumedCrs)
            }
        }
    }

    /// Its notice, `{n}` the number of answers.
    pub fn template(self) -> &'static str {
        match self {
            Assumed::Unnamed => {
                "{n} service answer(s) named no coordinate system and couldn't be checked against their layer's bounds: read in the system they were asked for"
            }
            Assumed::Unread => {
                "{n} service answer(s) named a coordinate system RustGIS doesn't read: read in the system they were asked for"
            }
            Assumed::InDegrees => {
                "{n} service answer(s) named a coordinate system other than longitude/latitude, but their positions are in degrees: read in longitude/latitude"
            }
            Assumed::InAsked => {
                "{n} service answer(s) named longitude/latitude, but their positions lie in the system they were asked for: read in it"
            }
            Assumed::NotDegrees => {
                "{n} service answer(s) named longitude/latitude, but their positions aren't in degrees' range: read as named"
            }
            Assumed::DegreesUnnamed => {
                "{n} service answer(s) named no coordinate system, and their positions are in degrees though another system was asked for: read in longitude/latitude"
            }
            Assumed::TooLargeToTurn => {
                "{n} service answer(s) were too large to turn their positions round (north first), so they are read as they came and may draw out of place: filter the layer or ask a smaller area"
            }
        }
    }
}

/// The least memory [`turn_limit`] allows, and its limit in the browser.
const TURN_FLOOR: usize = 512 << 20;
/// The most memory [`turn_limit`] allows, however much the computer has.
const TURN_CEILING: usize = 3 << 30;
/// What turning an answer's positions round takes, a multiple of its bytes ([`rewritten`]).
const TURN_COST: usize = 16;

/// Most memory, in bytes, turning an answer's positions round may take: on the desktop a quarter
/// of the computer's memory, from [`TURN_FLOOR`] up to [`TURN_CEILING`]; less once RustGIS holds
/// more than half of it ([`crate::memory::planned`], #2431).
fn turn_limit() -> usize {
    crate::memory::planned(TURN_FLOOR, TURN_CEILING, 1)
}

/// A service's GeoJSON answer to `url` made ready to read: in the projected system `url` asks it
/// in ([`asked_system`]), with a `crs` member naming that system (as a server may leave it out,
/// or name it by a code RustGIS doesn't read) and its positions east first; else as
/// [`fix_axes`] turns it; as it came when there is nothing to change.
///
/// The data decide. Positions within degrees' range are longitude/latitude (a server that didn't
/// answer in the system asked for), read as such. Others are judged against the layer's
/// longitude/latitude `bounds` from the capabilities in the asked system: positions north first
/// are turned round (as a server may write them for a system EPSG defines north first). An answer
/// naming another system RustGIS reads is read in it; with no bounds, or positions that fit none
/// of them, it is read as it names itself, else as asked.
///
/// What it assumed is given back to be said (second), and positions it left unturned for their
/// size (third, [`Assumed::TooLargeToTurn`]): a system named that RustGIS doesn't read, or none
/// where the positions can't be checked, read as asked; a system named against what the positions
/// show. Positions turned round because the layer's bounds show them north first aren't said:
/// the bounds decide it, as they do for [`fix_axes`].
///
/// It runs to its end once called, with no Cancel check or progress count: one pass over the
/// downloaded answer, two when it is written again ([`rewritten`]).
///
/// The common case, an answer in the system asked for that names it or none, takes no copy: a
/// member is added at its end, in place. Turning positions round, or replacing a member, reads
/// the whole answer, as [`fix_axes`] does.
pub fn place_answer(bytes: Vec<u8>, url: &str, bounds: Option<[f64; 4]>) -> (Vec<u8>, Option<Assumed>, Option<Assumed>) {
    place_answer_within(bytes, url, bounds, turn_limit())
}

/// [`place_answer`] turning positions round only within `limit` bytes of memory ([`TURN_COST`]
/// times the answer): past it they are read as they came, and [`Assumed::TooLargeToTurn`] comes
/// back third, beside anything else it assumed, both to be said.
fn place_answer_within(bytes: Vec<u8>, url: &str, bounds: Option<[f64; 4]>, limit: usize) -> (Vec<u8>, Option<Assumed>, Option<Assumed>) {
    let too_large = bytes.len().saturating_mul(TURN_COST) > limit;
    let Some(crs) = asked_system(url) else {
        if too_large && latitude_first(positions_extent(&bytes), bounds) {
            return (bytes, None, Some(Assumed::TooLargeToTurn));
        }
        return (fix_axes(&bytes, bounds).unwrap_or(bytes), None, None);
    };
    place_within(bytes, crs, bounds, too_large)
}

/// [`place_answer`] for an answer asked in `crs`; `too_large` to turn its positions round.
fn place_within(
    bytes: Vec<u8>,
    crs: crate::raster::Crs,
    bounds: Option<[f64; 4]>,
    too_large: bool,
) -> (Vec<u8>, Option<Assumed>, Option<Assumed>) {
    // Set when positions that should be turned round are left as they came.
    let unturned = std::cell::Cell::new(false);
    let turned = |turn: bool| {
        if turn && too_large {
            unturned.set(true);
            false
        } else {
            turn
        }
    };
    let (bytes, assumed) = place_turned(bytes, crs, bounds, &turned);
    (bytes, assumed, unturned.get().then_some(Assumed::TooLargeToTurn))
}

/// [`place_within`]: `turned` says whether positions that should be turned round are.
fn place_turned(
    bytes: Vec<u8>,
    crs: crate::raster::Crs,
    bounds: Option<[f64; 4]>,
    turned: &dyn Fn(bool) -> bool,
) -> (Vec<u8>, Option<Assumed>) {
    let Some((extent, top)) = scan_answer(&bytes) else { return (bytes, None) };
    let named = named(top.crs.as_ref(), crs);
    // Named in another system RustGIS reads: read in it, unless its positions are in degrees
    // (judged without the bounds, which are for the system asked for).
    let at = placed(extent, if named == Named::Other { None } else { bounds }, crs);
    // The reader takes a `crs` member from a collection only: a lone feature or geometry in the
    // system asked for is put in one (`rewritten`).
    // (An object with no `type` isn't GeoJSON: named in place as before, for the reader to refuse.)
    let collection = top.kind.as_deref().is_none_or(|k| k == "FeatureCollection");
    let as_asked = |bytes: Vec<u8>, turn: bool| rewritten(&bytes, Some(crs_member(crs)), turned(turn)).unwrap_or(bytes);
    // Turned round when latitude first: as `fix_axes` judges it, from the extent read already, or
    // when only that order lies within degrees' range.
    let lonlat = |bytes: Vec<u8>, drop_member: bool| {
        let only_turned = extent.is_some_and(|[x0, y0, x1, y1]| !in_degrees([x0, y0, x1, y1]) && in_degrees([y0, x0, y1, x1]));
        // Turned by the bounds only into degrees' range.
        let turn =
            turned(only_turned || (latitude_first(extent, bounds) && extent.is_some_and(|[x0, y0, x1, y1]| in_degrees([y0, x0, y1, x1]))));
        if turn || drop_member { rewritten(&bytes, None, turn).unwrap_or(bytes) } else { bytes }
    };
    match (at, named) {
        (Placed::LonLat, Named::LonLat) => (lonlat(bytes, false), None),
        // Asked in a projected system, answered in degrees naming none: read so, and said.
        (Placed::LonLat, Named::Absent) => (lonlat(bytes, false), Some(Assumed::DegreesUnnamed)),
        // Read as it names itself; positions out of degrees' range are said (none: nothing to say).
        (Placed::Unknown, Named::LonLat) => (lonlat(bytes, false), extent.map(|_| Assumed::NotDegrees)),
        // Named as asked, by a code RustGIS doesn't read, or as another system, but in degrees:
        // read as such, without the member.
        (Placed::LonLat, _) => (lonlat(bytes, true), Some(Assumed::InDegrees)),
        // Read in the system it names: a lone feature or geometry is put in a collection keeping
        // its member, which the reader takes it from.
        (_, Named::Other) => (if collection { bytes } else { rewritten(&bytes, top.crs.clone(), false).unwrap_or(bytes) }, None),
        (Placed::Asked | Placed::Unknown, Named::Asked) => (if collection { bytes } else { as_asked(bytes, false) }, None),
        (Placed::Asked | Placed::Unknown, Named::Absent) => {
            let bytes = if collection { with_member(bytes, &crs_member(crs)) } else { as_asked(bytes, false) };
            // An answer with no positions (an empty page) has nothing to place, nor to say.
            (bytes, (at == Placed::Unknown && extent.is_some()).then_some(Assumed::Unnamed))
        }
        // (An empty page has nothing to place, nor to say.)
        (_, Named::Unread) => (as_asked(bytes, at == Placed::Turned), extent.map(|_| Assumed::Unread)),
        (_, Named::LonLat) => (as_asked(bytes, at == Placed::Turned), extent.map(|_| Assumed::InAsked)),
        (Placed::Turned, Named::Asked | Named::Absent) => (as_asked(bytes, true), None),
    }
}

/// A GeoJSON answer written again with its `crs` member set to `member` (or removed), its
/// positions turned round when `turn`; `None` when it isn't one object. Given a member, a lone
/// feature or geometry is put in a collection, which the reader takes a `crs` from.
///
/// Without turning, only the outermost object's members are read, each kept as its text, so the
/// peak is about twice the answer (it and the text written). Turning reads it whole, as
/// [`fix_axes`] does: some sixteen times the answer, measured on a 94 MB collection of polygons.
/// Either way it runs to its end with no Cancel check, as the answer's reading after it does.
fn rewritten(bytes: &[u8], member: Option<serde_json::Value>, turn: bool) -> Option<Vec<u8>> {
    if turn {
        let mut v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        v.as_object_mut()?.remove("crs");
        turn_axes(&mut v)?;
        let v = match member {
            None => v,
            Some(m) => match v.get("type").and_then(|t| t.as_str()) {
                Some("FeatureCollection") => {
                    v.as_object_mut()?.insert("crs".into(), m);
                    v
                }
                Some("Feature") => serde_json::json!({"type": "FeatureCollection", "crs": m, "features": [v]}),
                Some(_) => {
                    serde_json::json!({"type": "FeatureCollection", "crs": m, "features": [{"type": "Feature", "geometry": v, "properties": {}}]})
                }
                None => return None,
            },
        };
        return serde_json::to_vec(&v).ok();
    }
    use serde_json::value::RawValue;
    let top: std::collections::BTreeMap<String, &RawValue> = serde_json::from_slice(bytes).ok()?;
    let kind: Option<String> = top.get("type").and_then(|t| serde_json::from_str(t.get()).ok());
    // The object's members as written, but its `crs`.
    let object = |out: &mut Vec<u8>| -> Option<()> {
        out.push(b'{');
        for (i, (k, v)) in top.iter().filter(|(k, _)| k.as_str() != "crs").enumerate() {
            if i > 0 {
                out.push(b',');
            }
            serde_json::to_writer(&mut *out, k).ok()?;
            out.push(b':');
            out.extend_from_slice(v.get().as_bytes());
        }
        out.push(b'}');
        Some(())
    };
    let mut out = Vec::with_capacity(bytes.len() + 160);
    match member {
        None => object(&mut out)?,
        Some(m) => {
            let m = serde_json::to_string(&m).ok()?;
            match kind.as_deref() {
                Some("FeatureCollection") => {
                    object(&mut out)?;
                    out.pop();
                    if top.keys().any(|k| k != "crs") {
                        out.push(b',');
                    }
                    out.extend_from_slice(b"\"crs\":");
                    out.extend_from_slice(m.as_bytes());
                    out.push(b'}');
                }
                Some(k) => {
                    out.extend_from_slice(b"{\"type\":\"FeatureCollection\",\"crs\":");
                    out.extend_from_slice(m.as_bytes());
                    out.extend_from_slice(b",\"features\":[");
                    if k == "Feature" {
                        object(&mut out)?;
                    } else {
                        out.extend_from_slice(b"{\"type\":\"Feature\",\"geometry\":");
                        object(&mut out)?;
                        out.extend_from_slice(b",\"properties\":{}}");
                    }
                    out.extend_from_slice(b"]}");
                }
                None => return None,
            }
        }
    }
    Some(out)
}

/// A GeoJSON object's text with the member `crs` added at its end, in place, without reading
/// the rest (it may be large); text that isn't one object (or has a member of that name, which
/// [`place_answer`] has looked for) comes back unchanged.
fn with_member(mut bytes: Vec<u8>, crs: &serde_json::Value) -> Vec<u8> {
    let Some(first) = bytes.iter().position(|b| !b.is_ascii_whitespace()) else { return bytes };
    let Some(last) = bytes.iter().rposition(|b| !b.is_ascii_whitespace()) else { return bytes };
    if last <= first || bytes.get(first) != Some(&b'{') || bytes.get(last) != Some(&b'}') {
        return bytes;
    }
    let Ok(member) = serde_json::to_string(crs) else { return bytes };
    let empty = bytes.get(first + 1..last).is_some_and(|inner| inner.iter().all(u8::is_ascii_whitespace));
    bytes.truncate(last);
    bytes.reserve_exact(member.len() + 8);
    if !empty {
        bytes.push(b',');
    }
    bytes.extend_from_slice(b"\"crs\":");
    bytes.extend_from_slice(member.as_bytes());
    bytes.push(b'}');
    bytes
}

#[cfg(test)]
#[path = "../../../tests/support/ogc.rs"]
mod fixtures;

#[cfg(test)]
#[path = "ogc_document_tests.rs"]
mod document_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Paged-read producers attach their loss codes directly to `Note`, so limits give
    /// `dropped.over-limit`, failed/unfollowable pages give `dropped.feature`, "may be incomplete"
    /// and fallback-only diagnostics stay plain, remote error text cannot alter the code, and a
    /// query fallback whose later linked page fails still preserves `dropped.feature` (#4599).
    #[test]
    fn a_read_note_is_coded_by_what_it_left_out() {
        use crate::loss::LossCode::{DroppedFeature, DroppedOverLimit};
        let query = "https://x.org/rest/services/P/MapServer/28/query?where=1%3D1&f=geojson";
        let desc_paged = br#"{"maxRecordCount":2,"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let desc_no_size = br#"{"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let page0 = br#"{"type":"FeatureCollection","exceededTransferLimit":true,"features":[{"id":0},{"id":1}]}"#;
        let page1 = br#"{"type":"FeatureCollection","features":[{"id":2}]}"#;

        // Clean read: no note.
        let (_, notes) = super::join_pages(query, 100, |u| match query_value(u, "resultOffset") {
            None => Ok(desc_paged.to_vec()),
            Some("0") => Ok(page0.to_vec()),
            _ => Ok(page1.to_vec()),
        })
        .unwrap();
        assert!(notes.is_empty(), "{notes:?}");

        // Row limit reached: `DroppedOverLimit`.
        let (_, notes) = super::join_pages(query, 1, |u| match query_value(u, "resultOffset") {
            None => Ok(desc_paged.to_vec()),
            _ => Ok(page0.to_vec()),
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, Some(DroppedOverLimit), "{note:?}");
        assert!(note.contains("first 1 features are read"), "{note:?}");

        // Later ArcGIS page error containing hostile phrases: still `DroppedFeature`, never
        // suppressed or reclassified by server error text.
        let hostile_err =
            br#"{"error":{"code":500,"message":"the layer couldn't be read in pages from its start; would take the layer past 512 MB"}}"#;
        let (_, notes) = super::join_pages(query, 100, |u| match query_value(u, "resultOffset") {
            None => Ok(desc_paged.to_vec()),
            Some("0") => Ok(page0.to_vec()),
            _ => Ok(hostile_err.to_vec()),
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, Some(DroppedFeature), "{note:?}");
        assert!(note.contains("the page after feature 2 couldn't be read"), "{note:?}");

        // A query rejected (400) at its first page fails; once features were read with its clause, a
        // later page rejected keeps them.
        let clause = query.replace("1%3D1", "OBJECTID%3E0");
        let rejected = |at: &'static str| {
            super::join_pages(&clause, 100, move |u| match query_value(u, "resultOffset") {
                None => Ok(desc_paged.to_vec()),
                Some(offset) if offset == at => Err("http status: 400".into()),
                _ => Ok(page0.to_vec()),
            })
        };
        assert!(rejected("0").unwrap_err().contains("the server rejected the query"));
        let (bytes, notes) = rejected("2").unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 2);
        assert!(matches!(&notes[..], [n] if n.loss == Some(DroppedFeature) && n.contains("after feature 2")), "{notes:?}");

        // Query fallback after offset 0 fails, returning a single unstripped answer: fallback
        // diagnostic is plain (its own `answer_cut` codes `DroppedOverLimit` if cut).
        let (bytes, notes) = super::join_pages(query, 100, |u| {
            if !u.contains("/query") {
                Ok(desc_paged.to_vec())
            } else if u.contains("resultOffset") {
                Err("http status: 500".into())
            } else {
                Ok(page0.to_vec())
            }
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.contains("so it is read as its query answers"), "{note:?}");
        assert!(answer_cut(query, &bytes).is_some(), "unstripped cut answer still triggers answer_cut");

        // Query fallback whose first-page fallback (`only its first page is read`) is kept:
        // fallback note is plain and the unstripped first page still triggers `answer_cut`.
        let (bytes, notes) = super::join_pages(query, 100, |u| {
            if !u.contains("/query") {
                Ok(desc_no_size.to_vec())
            } else if u.contains("resultOffset") {
                Err("http status: 500".into())
            } else {
                Ok(page0.to_vec())
            }
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.contains("so only its first page is read"), "{note:?}");
        assert!(answer_cut(query, &bytes).is_some(), "unstripped first page still triggers answer_cut");

        // Query fallback returning a linked page whose later next link fails: fallback text is
        // kept AND the terminal failure's `DroppedFeature` code is preserved.
        let linked_first =
            br#"{"type":"FeatureCollection","features":[{"id":0}],"links":[{"rel":"next","href":"https://x.org/rest/services/P/MapServer/28/query?page=2"}]}"#;
        let (bytes, notes) = super::join_pages(query, 100, |u| {
            if !u.contains("/query") {
                Ok(desc_paged.to_vec())
            } else if u.contains("resultOffset") {
                Err("http status: 500".into())
            } else if u.contains("page=2") {
                Err("http status: 502".into())
            } else {
                Ok(linked_first.to_vec())
            }
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, Some(DroppedFeature), "{note:?}");
        assert!(note.contains("so it is read as its query answers"), "{note:?}");
        assert!(note.contains("the page after feature 1 couldn't be read"), "{note:?}");
        assert!(answer_cut(query, &bytes).is_none(), "joined fallback strips links, so note must carry the code");

        // WFS "may be incomplete" stays plain; WFS paging row limit gives `DroppedOverLimit`.
        let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=json";
        let (_, notes) = super::join_pages(wfs, 100, |u| {
            if query_value(u, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="1"/>"#.to_vec())
            } else {
                Ok(br#"{"type":"FeatureCollection","features":[{"id":"a.1"},{"id":"a.2"}]}"#.to_vec())
            }
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.contains("may be incomplete"), "{note:?}");

        let (_, notes) = super::join_pages(wfs, 2, |u| {
            if query_value(u, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="5"/>"#.to_vec())
            } else if query_value(u, "STARTINDEX") == Some("1") {
                Ok(br#"{"type":"FeatureCollection","features":[{"id":"a.2"}]}"#.to_vec())
            } else {
                Ok(br#"{"type":"FeatureCollection","features":[{"id":"a.1"}]}"#.to_vec())
            }
        })
        .unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, Some(DroppedOverLimit), "{note:?}");
        assert!(note.contains("WFS paging row limit"), "{note:?}");
    }

    /// A tile cache's code is the first of latestWkid and wkid that RustGIS reads: one it can't
    /// read falls back to Web Mercator's wkid, and one it reads that isn't Web Mercator stays not.
    #[test]
    fn a_mercator_cache_falls_back_to_its_wkid() {
        let cache = |sr: serde_json::Value| serde_json::json!({"tileInfo": {"rows": 256, "spatialReference": sr, "lods": [{"level": 0, "resolution": 156_543.033_928_041}]}});
        assert!(arcgis_mercator_cache(&cache(serde_json::json!({"wkid": 102100, "latestWkid": 3857}))));
        assert!(arcgis_mercator_cache(&cache(serde_json::json!({"wkid": 102100, "latestWkid": 999_999}))));
        assert!(!arcgis_mercator_cache(&cache(serde_json::json!({"wkid": 102100, "latestWkid": 4326}))));
        // An extent its first readable code can't hold has no box, rather than one read in the other.
        let extent =
            serde_json::json!({"xmin": 200, "ymin": 40, "xmax": 201, "ymax": 41, "spatialReference": {"latestWkid": 4326, "wkid": 3857}});
        assert_eq!(arcgis_extent(&extent), None);
    }

    #[test]
    fn capabilities_and_collections_preserve_only_the_explicit_login() {
        let binding = "0123456789abcdef";
        let origin = "https://maps.example.org";
        for (url, kind) in [
            ("https://MAPS.example.org:443/wms?map=x", None),
            ("https://maps.example.org/ogc/features?f=html&key=a%2Fb", Some("ogcapi")),
            ("https://maps.example.org/rest/services/P/FeatureServer", Some("arcgis")),
            ("https://maps.example.org/capabilities.xml", None),
        ] {
            let address = crate::login_address::bind(binding, origin, url).unwrap();
            let requested = capabilities_url(&address, kind);
            let bound = crate::login_address::parse(&requested).unwrap().unwrap();
            assert_eq!((bound.binding, bound.origin), (binding, origin));
            assert_eq!(bound.url, capabilities_url(url, kind));
            assert_eq!(capabilities_url(&requested, kind), requested);
            assert!(crate::login_address::parse(&capabilities_url(url, kind)).unwrap().is_none());
        }
        let address = crate::login_address::bind(binding, origin, "https://maps.example.org/api?key=a%2Fb").unwrap();
        for href in ["/collections", "https://MAPS.example.org:443/collections"] {
            let links = serde_json::json!([{"rel":"data","type":"application/json","href":href}]);
            let (next, withheld) = collections_link(&address, links.as_array().unwrap()).unwrap();
            assert_eq!(crate::login_address::parse(&next).unwrap().unwrap().binding, binding);
            assert!(withheld, "the advertised destination omits the original key");
        }
        let links = serde_json::json!([{"rel":"data","type":"application/json","href":"https://other.example.org/collections"}]);
        assert_eq!(collections_link(&address, links.as_array().unwrap()).unwrap(), ("https://other.example.org/collections".into(), true));
    }

    #[test]
    fn linked_pages_drop_the_login_after_leaving_its_origin() {
        let first_url =
            crate::login_address::bind("0123456789abcdef", "https://maps.example.org", "https://maps.example.org/api/items").unwrap();
        let page = |id, href| {
            serde_json::to_vec(&serde_json::json!({
                "type":"FeatureCollection", "features":[{"id":id}],
                "links":[{"rel":"next","type":"application/geo+json","href":href}]
            }))
            .unwrap()
        };
        let Step::Fetch(start) = begin(&first_url, 100) else {
            panic!("the first page must be fetched");
        };
        let Step::Fetch(pages) = start.land(Ok(page(1, "https://MAPS.example.org:443/api/items?page=2"))) else {
            panic!("the second page must be fetched");
        };
        assert_eq!(pages.referrer(), first_url);
        let second_url = pages.next_url().to_string();
        let bound = crate::login_address::parse(&second_url).unwrap().unwrap();
        assert_eq!(bound.binding, "0123456789abcdef");
        assert_eq!(bound.url, "https://MAPS.example.org:443/api/items?page=2");
        let Step::Fetch(pages) = pages.land(Ok(page(2, "https://other.example.org/items?page=3"))) else {
            panic!("the foreign page must be fetched anonymously");
        };
        assert_eq!(pages.referrer(), second_url);
        assert_eq!(pages.next_url(), "https://other.example.org/items?page=3");
        let Step::Fetch(pages) = pages.land(Ok(page(3, "https://maps.example.org/api/items?page=4"))) else {
            panic!("the returning page must remain anonymous");
        };
        assert_eq!(pages.next_url(), "https://maps.example.org/api/items?page=4");
        assert!(crate::login_address::parse(pages.next_url()).unwrap().is_none());
        assert_eq!(
            resolve(&first_url, "/api/items?page=2").unwrap(),
            crate::login_address::bind("0123456789abcdef", "https://maps.example.org", "https://maps.example.org/api/items?page=2")
                .unwrap()
        );
        assert_eq!(resolve("https://maps.example.org/api", &first_url).unwrap(), "https://maps.example.org/api/items");
    }

    /// Reads as [`super::join_pages`] does, the address asked for (with its heights, when nothing
    /// says the layer has none) answered with `first` (once) and every other with `get`, keeping a
    /// lone note whole, its loss code included.
    fn join_pages_note(
        url: &str,
        first: Vec<u8>,
        max: usize,
        mut get: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> (Vec<u8>, Option<crate::loss::Note>) {
        let mut first = Some(first);
        let with_heights = with_heights(url, true, true);
        let (bytes, notes) = super::join_pages(url, max, |u| match first.take_if(|_| u == url || u == with_heights) {
            Some(first) => Ok(first),
            None => get(u),
        })
        .unwrap();
        let mut notes = notes.into_vec();
        let note = match notes.len() {
            0 | 1 => notes.pop(),
            _ => Some(crate::loss::Note::plain(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("; "))),
        };
        (bytes, note)
    }

    /// [`join_pages_note`], but for the note's words alone.
    fn join_pages(url: &str, first: Vec<u8>, max: usize, get: impl FnMut(&str) -> Result<Vec<u8>, String>) -> (Vec<u8>, Option<String>) {
        let (bytes, note) = join_pages_note(url, first, max, get);
        (bytes, note.map(|n| n.text))
    }

    /// A layer's box names its system otherwise than its list (`EPSG:3035` for the URN): found by
    /// code, it still says the service writes LAEA Europe north first.
    #[test]
    fn a_box_is_found_by_its_systems_code() {
        let xml = r#"<Layer><CRS>urn:ogc:def:crs:EPSG::3035</CRS><BoundingBox CRS="EPSG:3035" minx="2700000" miny="4000000" maxx="3600000" maxy="4700000"/></Layer>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let listed = wms_candidates(&["urn:ogc:def:crs:EPSG::3035".to_string()]);
        let (_, w) = wms_native(&doc.root_element(), &listed, true, Some([6.0, 47.0, 15.0, 55.0]), false, &mut LayerBoxes::new()).unwrap();
        assert_eq!((w.epsg, w.grid), (3035, warp::Grid::Map { lat_first: true }));
    }

    /// A WMS 1.3.0 layer is asked in the order EPSG gives its system's axes, with no box to read
    /// it from (Gauss-Krüger zone 4, north first) and over a box written the other way (LV95,
    /// east first); WMS 1.1.1 is always east first.
    #[test]
    fn a_wms_layer_follows_epsg_axis_order() {
        let order = |xml: &str, crs: &str, v13: bool| {
            let doc = roxmltree::Document::parse(xml).unwrap();
            let listed = wms_candidates(&[crs.to_string()]);
            let (_, w) =
                wms_native(&doc.root_element(), &listed, v13, Some([10.0, 47.5, 13.0, 50.5]), false, &mut LayerBoxes::new()).unwrap();
            w.grid
        };
        let gk4 = "<Layer><CRS>EPSG:31468</CRS></Layer>";
        assert_eq!(order(gk4, "EPSG:31468", true), warp::Grid::Map { lat_first: true });
        assert_eq!(order(gk4, "EPSG:31468", false), warp::Grid::Map { lat_first: false });
        let lv95 = r#"<Layer><CRS>EPSG:2056</CRS><BoundingBox CRS="EPSG:2056" minx="1070000" miny="2480000" maxx="1300000" maxy="2840000"/></Layer>"#;
        assert_eq!(order(lv95, "EPSG:2056", true), warp::Grid::Map { lat_first: false });
    }

    /// A tile matrix set keeps the matrices it can read when one can't be (no identifier), and
    /// past `MAX_MATRICES` its 20 coarsest and 20 finest.
    #[test]
    fn a_tile_matrix_set_keeps_what_it_can_read() {
        let matrix = |id: &str, scale: f64| {
            format!(
                "<TileMatrix>{id}<ScaleDenominator>{scale}</ScaleDenominator><TopLeftCorner>2420000 1350000</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>4</MatrixWidth><MatrixHeight>3</MatrixHeight></TileMatrix>"
            )
        };
        let set = |ms: &str| format!("<TileMatrixSet><SupportedCRS>EPSG:2056</SupportedCRS>{ms}</TileMatrixSet>");
        let xml = set(&(matrix("<Identifier>a</Identifier>", 2_000_000.0) + &matrix("", 1_000_000.0)));
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let (code, _, ms) = native_matrices(&doc.root_element()).unwrap();
        assert_eq!((code, ms.iter().map(|m| m.id.as_str()).collect::<Vec<_>>()), (2056, vec!["a"]));
        let many: String = (0..50).map(|i| matrix(&format!("<Identifier>{i}</Identifier>"), 1e7 / f64::from(i + 1))).collect();
        let xml = set(&many);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let mut ms = native_matrices(&doc.root_element()).unwrap().2;
        keep_matrices(&mut ms);
        let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        assert_eq!((ids.len(), ids[0], ids[19], ids[20], ids[39]), (40, "0", "19", "30", "49"));
    }

    /// #167: World_Street_Map's map is named "Layers" and titled "Map", and its description is
    /// HTML: the service is named from its address, never from the description.
    #[test]
    fn arcgis_title_is_a_name_not_the_description() {
        let street = r#"{"currentVersion": 11.5, "mapName": "Layers",
            "serviceDescription": "<div style='text-align:Left'><p><span>This worldwide street map presents highway-level data.</span></p></div>",
            "documentInfo": {"Title": "Map", "Comments": "<DIV>This worldwide street map</DIV>"},
            "layers": [{"id": 0, "name": "World Street Map"}]}"#;
        let s = parse("https://services.arcgisonline.com/arcgis/rest/services/World_Street_Map/MapServer", street.as_bytes()).unwrap();
        assert_eq!(s.title, "World_Street_Map");
        assert_eq!(s.layers[0].title, "World_Street_Map (map)");
        assert_eq!(s.layers[1].title, "World Street Map");
        // Its capabilities are "Map,Tilemap": no queries, so only the map (and its layer drawn
        // alone) is offered.
        let cached = street.replace(r#""mapName""#, r#""capabilities": "Map,Tilemap", "mapName""#);
        let s = parse("https://services.arcgisonline.com/arcgis/rest/services/World_Street_Map/MapServer", cached.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 2);
        assert!(s.layers.iter().all(|l| matches!(&l.offer, Offer::Tiles { .. })));
        assert!(s.notes.iter().any(|n| n.contains("doesn't allow queries")), "{:?}", s.notes);
        let queried = street.replace(r#""mapName""#, r#""capabilities": "Map,Query,Data", "mapName""#);
        assert_eq!(parse("https://x.org/arcgis/rest/services/S/MapServer", queried.as_bytes()).unwrap().layers.len(), 3);
        let data = street.replace(r#""mapName""#, r#""capabilities": "Map,Data", "mapName""#);
        assert_eq!(parse("https://x.org/arcgis/rest/services/S/MapServer", data.as_bytes()).unwrap().layers.len(), 3);
        // A title of its own is kept; one that is HTML is not.
        let titled = r#"{"mapName": "Layers", "documentInfo": {"Title": "Street Map"}, "layers": []}"#;
        assert_eq!(parse("https://x.org/arcgis/rest/services/S/MapServer", titled.as_bytes()).unwrap().title, "Street Map");
        let html = r#"{"name": "<b>Parcels</b>", "serviceDescription": "Parcels", "layers": []}"#;
        assert_eq!(parse("https://x.org/arcgis/rest/services/Folder/P/FeatureServer", html.as_bytes()).unwrap().title, "P");
    }

    #[test]
    fn arcgis_services() {
        assert_eq!(
            capabilities_url("https://x.org/arcgis/rest/services/A/FeatureServer", None),
            "https://x.org/arcgis/rest/services/A/FeatureServer?f=json"
        );
        let fs = r#"{"currentVersion": 11.1, "serviceDescription": "Parcels", "maxRecordCount": 2000,
            "fullExtent": {"xmin": -1000000, "ymin": 0, "xmax": 1000000, "ymax": 1000000, "spatialReference": {"wkid": 102100, "latestWkid": 3857}},
            "layers": [{"id": 0, "name": "Parcels"}, {"id": 1, "name": "Group", "subLayerIds": [2]}, {"id": 2, "name": "Roads"}]}"#;
        let s = parse("https://x.org/arcgis/rest/services/A/FeatureServer", fs.as_bytes()).unwrap();
        assert_eq!(s.kind, "ArcGIS FeatureServer");
        assert_eq!(s.layers.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(), ["Parcels", "Roads"]);
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url == "https://x.org/arcgis/rest/services/A/FeatureServer/0/query?where=1%3D1&outFields=*&returnGeometry=true&outSR=3857&f=geojson")
        );
        assert!(!s.notes.iter().any(|n| n.contains("coordinate system")), "{:?}", s.notes);
        // A full extent in another system RustGIS reads is its bounds, converted (Bern in LV95).
        let lv95 = fs.replace(
            r#""fullExtent": {"xmin": -1000000, "ymin": 0, "xmax": 1000000, "ymax": 1000000, "spatialReference": {"wkid": 102100, "latestWkid": 3857}}"#,
            r#""fullExtent": {"xmin": 2550000, "ymin": 1150000, "xmax": 2650000, "ymax": 1250000, "spatialReference": {"wkid": 2056}}"#,
        );
        assert_ne!(lv95, fs);
        let bern = parse("https://x.org/arcgis/rest/services/A/FeatureServer", lv95.as_bytes()).unwrap();
        let [w, so, e, n] = bern.layers[0].bbox.unwrap();
        assert!(w < 7.44 && e > 7.44 && so < 46.95 && n > 46.95 && e - w < 2.0 && n - so < 1.5, "{:?}", bern.layers[0].bbox);
        // A latestWkid RustGIS doesn't read falls back to the wkid, as a layer's own system does.
        let newer = lv95.replace(r#"{"wkid": 2056}"#, r#"{"wkid": 2056, "latestWkid": 999999}"#);
        assert_ne!(newer, lv95);
        let newer = parse("https://x.org/arcgis/rest/services/A/FeatureServer", newer.as_bytes()).unwrap();
        assert_eq!(newer.layers[0].bbox, bern.layers[0].bbox);
        // Web Mercator's old and new codes stay Web Mercator.
        let [w, so, e, n] = s.layers[0].bbox.unwrap();
        assert!((w + 8.98).abs() < 0.01 && so.abs() < 1e-9 && (e - 8.98).abs() < 0.01 && (n - 8.94).abs() < 0.01, "{:?}", s.layers[0].bbox);
        // In longitude/latitude, or a system RustGIS doesn't read (said): asked in EPSG:4326.
        // A system given only as WKT has no code to ask for it by: said too.
        for (sr, note) in [
            (r#"{"wkid": 4326}"#, None),
            (r#"{"wkid": 999999}"#, Some("999999")),
            // An ESRI code RustGIS reads, with no EPSG code to ask a server by.
            (r#"{"wkid": 102033}"#, Some("102033")),
            (r#"{"wkt": "PROJCS[\"Local\"]"}"#, Some("WKT only")),
            (r#"{"wkid": 0, "wkt": "PROJCS[\"Local\"]"}"#, Some("WKT only")),
            (
                r#"{"wkt": "GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]]"}"#,
                None,
            ),
        ] {
            let other = fs.replace(r#"{"wkid": 102100, "latestWkid": 3857}"#, sr);
            let s = parse("https://x.org/arcgis/rest/services/A/FeatureServer", other.as_bytes()).unwrap();
            assert!(matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("&outSR=4326&")), "{sr}: {:?}", s.layers[0].offer);
            let said: Vec<&String> = s.notes.iter().filter(|n| n.contains("RustGIS can't ask for its coordinate system")).collect();
            match note {
                Some(code) => assert!(said.len() == 1 && said[0].ends_with(&format!("({code})")), "{sr}: {:?}", s.notes),
                None => assert!(said.is_empty(), "{sr}: {:?}", s.notes),
            }
        }
        let b = s.layers[0].bbox.unwrap();
        assert!((b[0] + 8.983).abs() < 0.01 && b[1].abs() < 1e-9, "{b:?}");
        let tiled = r#"{"currentVersion": 10.9, "mapName": "World", "singleFusedMapCache": true,
            "tileInfo": {"rows": 256, "spatialReference": {"wkid": 102100}, "lods": [{"level": 0, "resolution": 156543.03392800014}]}, "layers": []}"#;
        let s = parse("https://x.org/arcgis/rest/services/World/MapServer?f=json", tiled.as_bytes()).unwrap();
        assert_eq!(s.title, "World");
        assert!(
            matches!(&s.layers[0].offer, Offer::Tiles { template } if template == "https://x.org/arcgis/rest/services/World/MapServer/tile/{z}/{y}/{x}")
        );
        let dynamic = r#"{"currentVersion": 10.9, "mapName": "Dyn", "layers": [{"id": 3, "name": "Wells"}]}"#;
        let s = parse("https://x.org/arcgis/rest/services/Dyn/MapServer", dynamic.as_bytes()).unwrap();
        assert!(matches!(&s.layers[0].offer, Offer::Tiles { template } if template.contains("/export?bbox={bbox-epsg-3857}")));
        assert!(matches!(&s.layers[1].offer, Offer::Features { url } if url.contains("/MapServer/3/query?")));
        // Each layer of a dynamic map is also drawn alone.
        assert_eq!(s.layers[2].name, "map:3");
        assert!(matches!(&s.layers[2].offer, Offer::Tiles { template } if template.ends_with("&layers=show:3")));
        // A cached map draws no layer alone.
        let tiled_layers = tiled.replace(r#""layers": []"#, r#""layers": [{"id": 0, "name": "Roads"}]"#);
        let s = parse("https://x.org/arcgis/rest/services/World/MapServer", tiled_layers.as_bytes()).unwrap();
        assert!(!s.layers.iter().any(|l| l.name.starts_with("map:")));
        let vts = r#"{"currentVersion": 11, "name": "Basemap", "defaultStyles": "resources/styles"}"#;
        let s = parse("https://x.org/arcgis/rest/services/B/VectorTileServer", vts.as_bytes()).unwrap();
        assert!(
            matches!(&s.layers[0].offer, Offer::Style { url } if url == "https://x.org/arcgis/rest/services/B/VectorTileServer/resources/styles/root.json")
        );
        let img = r#"{"currentVersion": 11, "name": "Elev"}"#;
        let s = parse("https://x.org/arcgis/rest/services/E/ImageServer", img.as_bytes()).unwrap();
        assert!(matches!(&s.layers[0].offer, Offer::Tiles { template } if template.contains("/exportImage?")));
        let dir = r#"{"currentVersion": 11, "folders": ["Hydro", "Utilities", "../x", "a b"], "services": [{"name": "A", "type": "FeatureServer"},
            {"name": "Geo", "type": "GPServer"}, {"name": "B?f=x", "type": "MapServer"}]}"#;
        let s = parse("https://x.org/arcgis/rest/services", dir.as_bytes()).unwrap();
        assert_eq!(s.kind, "ArcGIS Services Directory");
        let offers: Vec<_> = s.layers.iter().map(|l| (l.name.as_str(), &l.offer)).collect();
        assert_eq!(
            offers,
            [
                ("Hydro/", &Offer::Service { url: "https://x.org/arcgis/rest/services/Hydro".into() }),
                ("A/FeatureServer", &Offer::Service { url: "https://x.org/arcgis/rest/services/A/FeatureServer".into() })
            ]
        );
        assert!(s.notes.iter().any(|n| n.contains("1 services")));
        assert!(s.notes.iter().any(|n| n.starts_with("3 folders or services")), "{:?}", s.notes);
        // A folder lists its services by their full names, which start at the root.
        let folder = r#"{"folders": [], "services": [{"name": "Hydro/Rivers", "type": "MapServer"}]}"#;
        let s = parse("https://x.org/arcgis/rest/services/Hydro?f=json", folder.as_bytes()).unwrap();
        assert_eq!(s.title, "Hydro");
        assert_eq!(s.layers[0].title, "Rivers (MapServer)");
        assert_eq!(s.layers[0].offer, Offer::Service { url: "https://x.org/arcgis/rest/services/Hydro/Rivers/MapServer".into() });
        // A proxy's path without `/rest/services`: the folder's services go under the address.
        let proxied = folder.replace(r#"{"folders""#, r#"{"currentVersion": 11, "folders""#);
        let s = parse("https://proxy.example.org/gis/Hydro?f=json", proxied.as_bytes()).unwrap();
        assert_eq!(s.layers[0].offer, Offer::Service { url: "https://proxy.example.org/gis/Hydro/Rivers/MapServer".into() });
        assert!(
            parse("https://x.org/arcgis/rest/services/A/FeatureServer", br#"{"error": {"code": 499, "message": "Token Required"}}"#)
                .unwrap_err()
                .contains("Token Required")
        );
        // A secured service's refusal says how to sign in.
        let e = parse("https://x.org/arcgis/rest/services/A/FeatureServer", br#"{"error": {"code": 499, "message": "Token Required"}}"#)
            .unwrap_err();
        assert!(e.contains("arcgis.signIn"), "{e}");
    }

    #[test]
    fn capabilities_addresses() {
        assert_eq!(capabilities_url("https://x.org/wms", None), "https://x.org/wms?SERVICE=WMS&REQUEST=GetCapabilities");
        assert_eq!(
            capabilities_url("https://x.org/geoserver/ows?", Some("wfs")),
            "https://x.org/geoserver/ows?SERVICE=WFS&REQUEST=GetCapabilities"
        );
        assert_eq!(
            capabilities_url("https://x.org/a?map=b&request=GetCapabilities&service=WMS", None),
            "https://x.org/a?map=b&request=GetCapabilities&service=WMS"
        );
        assert_eq!(capabilities_url("https://x.org/ogc/features/collections", None), "https://x.org/ogc/features/collections?f=json");
        assert_eq!(
            capabilities_url("https://ows.example.org/osm/service", None),
            "https://ows.example.org/osm/service?SERVICE=WMS&REQUEST=GetCapabilities"
        );
        // The host doesn't decide the type: only the path and query do.
        assert_eq!(
            capabilities_url("https://rapid.example.org/geoserver/ows", None),
            "https://rapid.example.org/geoserver/ows?SERVICE=WMS&REQUEST=GetCapabilities"
        );
        assert_eq!(
            capabilities_url("https://wfs.example.org/maps", None),
            "https://wfs.example.org/maps?SERVICE=WMS&REQUEST=GetCapabilities"
        );
        assert_eq!(capabilities_url("https://x.org/geo/api/v1", None), "https://x.org/geo/api/v1?f=json");
        assert_eq!(capabilities_url("https://x.org/rapids/v1", None), "https://x.org/rapids/v1?SERVICE=WMS&REQUEST=GetCapabilities");
        // Whole query keys: `prof=` isn't `f=`.
        assert_eq!(
            capabilities_url("https://x.org/arcgis/rest/services/A/MapServer?prof=json", None),
            "https://x.org/arcgis/rest/services/A/MapServer?prof=json&f=json"
        );
        // ArcGIS's own OGC endpoints are read as WMS and WMTS.
        assert_eq!(
            capabilities_url("https://x.org/arcgis/rest/services/A/MapServer/WMSServer", None),
            "https://x.org/arcgis/rest/services/A/MapServer/WMSServer?SERVICE=WMS&REQUEST=GetCapabilities"
        );
        assert_eq!(query_value("https://x.org/a?F=json&limit=5#x", "f"), Some("json"));
        assert_eq!(query_value("https://x.org/a?shelf=1", "f"), None);
    }

    #[test]
    fn links_resolved_and_schemes_checked() {
        assert_eq!(
            resolve("https://x.org/api/collections?f=json", "collections/a/items").as_deref(),
            Some("https://x.org/api/collections/a/items")
        );
        assert_eq!(resolve("https://x.org/api/collections", "/ogc/a/items").as_deref(), Some("https://x.org/ogc/a/items"));
        assert_eq!(resolve("https://x.org", "a/items").as_deref(), Some("https://x.org/a/items"));
        assert_eq!(resolve("http://x.org/c", "//y.org/a").as_deref(), Some("http://y.org/a"));
        assert_eq!(resolve("https://x.org/c", "https://y.org/a").as_deref(), Some("https://y.org/a"));
        assert_eq!(
            resolve("https://x.org/cgi-bin/mapserv?SERVICE=WMS&REQUEST=GetCapabilities#old", "?map=advertised").as_deref(),
            Some("https://x.org/cgi-bin/mapserv?map=advertised")
        );
        assert_eq!(resolve("https://x.org/folder/c", "path/part:detail").as_deref(), Some("https://x.org/folder/path/part:detail"));
        assert_eq!(resolve("https://x.org/folder/c", "?key=value:detail").as_deref(), Some("https://x.org/folder/c?key=value:detail"));
        for (from, href, expected) in [
            ("https://x.org/cgi-bin/mapserv#old", "#frag", "https://x.org/cgi-bin/mapserv#frag"),
            ("https://x.org/cgi-bin/mapserv?map=kept#old", "#frag", "https://x.org/cgi-bin/mapserv?map=kept#frag"),
            ("https://x.org/cgi-bin/mapserv?map=kept#old", "#", "https://x.org/cgi-bin/mapserv?map=kept#"),
            (
                "https://x.org/cgi-bin/mapserv?old=discard#old",
                "?upstream=https://data.example/tiles",
                "https://x.org/cgi-bin/mapserv?upstream=https://data.example/tiles",
            ),
        ] {
            assert_eq!(resolve(from, href).as_deref(), Some(expected), "{href}");
        }
        for bad in ["file:///etc/passwd", "file:/etc/passwd", "mailto:x", "CuStOm+v1.0:payload", "httpfoo://x/a", "javascript:alert(1)", ""]
        {
            assert_eq!(resolve("https://x.org/c", bad), None, "{bad}");
        }
        assert!(is_web("HTTPS://x.org") && !is_web("httpfoo:x") && !is_web("http:/x"));
        // A capabilities document's endpoints in other schemes are not used.
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns:xlink="http://www.w3.org/1999/xlink"><Capability><Request><GetMap><DCPType><HTTP><Get><OnlineResource xlink:href="httpfoo://evil/wms"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Name>a</Name><CRS>EPSG:3857</CRS></Layer></Capability></WMS_Capabilities>"#;
        let s = parse("https://maps.example.org/wms", xml.as_bytes()).unwrap();
        assert!(matches!(&s.layers[0].offer, Offer::Tiles { template } if template.starts_with("https://maps.example.org/wms?")));
        // OGC API items links that are relative, or not web addresses.
        let json = r#"{"collections": [{"id": "a", "links": [{"rel": "items", "href": "collections/a/items"}]}, {"id": "b", "links": [{"rel": "items", "href": "file:///x"}]}]}"#;
        let s = parse("https://api.example.org/collections", json.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 1);
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url == "https://api.example.org/collections/a/items?limit=10000&f=json"),
            "{:?}",
            s.layers[0].offer
        );
        assert!(s.notes.iter().any(|n| n.contains("1 collections")));
    }

    /// OGC API collections whose items are 3D Tiles or quantized mesh terrain, for 3D viewers, as
    /// PDOK's 3D Basisvoorziening links them (#1267): left out, by name in the notes, and a
    /// collection that also links GeoJSON items is offered those.
    #[test]
    fn collections_of_3d_items_are_left_out() {
        let json = r#"{"collections": [
            {"id": "gebouwen", "itemType": "feature", "links": [{"rel": "items", "type": "application/json+3dtiles", "href": "https://x.org/collections/gebouwen/3dtiles?f=json"}]},
            {"id": "terreinen", "itemType": "feature", "links": [{"rel": "items", "type": "application/json+3dtiles", "href": "https://x.org/collections/terreinen/3dtiles?f=json"}]},
            {"id": "relative", "links": [{"rel": "items", "href": "3dtiles"}]},
            {"id": "tiled", "links": [{"rel": "items", "type": "application/json+3dtiles", "href": "https://x.org/collections/tiled/3dtiles"}, {"rel": "http://www.opengis.net/def/rel/ogc/1.0/tilesets-map", "href": "https://x.org/collections/tiled/map/tiles"}]},
            {"id": "bin", "links": [{"rel": "items", "type": "application/octet-stream", "href": "https://x.org/collections/bin/3dtiles"}]},
            {"id": "dtm", "itemType": "feature", "links": [{"rel": "items", "type": "application/json", "href": "https://x.org/collections/dtm/quantized-mesh?f=json"}]},
            {"id": "both", "links": [{"rel": "items", "href": "https://x.org/collections/both/3dtiles/"}, {"rel": "items", "type": "application/geo+JSON", "href": "https://x.org/collections/both/items?f=json"}]},
            {"id": "plain", "links": [{"rel": "items", "type": "application/geo+json", "href": "https://x.org/collections/plain/items?f=json"}]}
        ]}"#;
        let s = parse("https://x.org/collections", json.as_bytes()).unwrap();
        let offered: Vec<_> =
            s.layers.iter().filter(|l| matches!(l.offer, Offer::Features { .. })).map(|l| (l.name.as_str(), &l.offer)).collect();
        assert_eq!(offered.len(), 2, "{offered:?}");
        assert!(
            matches!(offered[0], ("both", Offer::Features { url }) if url == "https://x.org/collections/both/items?f=json&limit=10000"),
            "{offered:?}"
        );
        assert_eq!(offered[1].0, "plain");
        assert!(
            s.notes.contains(
                &"collections 'gebouwen', 'terreinen', 'relative', 'bin' offer 3D Tiles, which RustGIS doesn't draw, so they are left out"
                    .to_string()
            ),
            "{:?}",
            s.notes
        );
        assert!(
            s.notes.contains(&"collection 'dtm' offers quantized mesh terrain, which RustGIS doesn't draw, so it is left out".to_string()),
            "{:?}",
            s.notes
        );
        // A collection with tiles too is listed by them, and the note says its 3D items aren't.
        assert!(s.layers.iter().any(|l| l.name == "tiled (map tiles)"));
        assert!(
            s.notes.contains(&"collection 'tiled' also offers 3D Tiles, which RustGIS doesn't draw; its tiles are listed".to_string()),
            "{:?}",
            s.notes
        );
        assert!(!s.incomplete);
        // Past 20 names, the note says how many more.
        let many: Vec<String> =
            (0..23).map(|i| format!(r#"{{"id": "c{i}", "links": [{{"rel": "items", "href": "https://x.org/c{i}/3dtiles"}}]}}"#)).collect();
        let s = parse("https://x.org/collections", format!(r#"{{"collections": [{}]}}"#, many.join(",")).as_bytes()).unwrap();
        assert!(s.notes.iter().any(|n| n.contains("'c19', and 3 more offer 3D Tiles")), "{:?}", s.notes);
        // Without them, no note on 3D content.
        let plain = r#"{"collections": [{"id": "plain", "links": [{"rel": "items", "type": "application/geo+json", "href": "https://x.org/collections/plain/items?f=json"}]}]}"#;
        let s = parse("https://x.org/collections", plain.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 1);
        assert!(!s.notes.iter().any(|n| n.contains(LEFT_OUT_3D)), "{:?}", s.notes);
    }

    #[test]
    fn features_asked_for_over_an_area() {
        let piaui = [-45.99, -10.93, -40.37, -2.74];
        let offered = |caps: &str, body: &str| {
            let s = parse(caps, body.as_bytes()).unwrap();
            let Offer::Features { url } = &s.layers[0].offer else { panic!("{:?}", s.layers[0].offer) };
            url.clone()
        };
        // WFS 2.0 offering CRS84: the box in CRS84, longitude first.
        let v20 = r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList><FeatureType><Name>CGMAT:munic</Name><DefaultCRS>urn:ogc:def:crs:EPSG::4674</DefaultCRS><OtherCRS>urn:ogc:def:crs:OGC:1.3:CRS84</OtherCRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let url = offered("https://x.org/geoserver/wfs", v20);
        assert_eq!(features_in_area(&url, piaui).unwrap(), format!("{url}&BBOX=-45.99,-10.93,-40.37,-2.74,urn:ogc:def:crs:OGC:1.3:CRS84"));
        // WFS 1.1 without CRS84: latitude first, as urn:ogc:def:crs:EPSG::4326 fixes.
        let v11 = r#"<WFS_Capabilities version="1.1.0"><FeatureTypeList><FeatureType><Name>a</Name><DefaultSRS>urn:ogc:def:crs:EPSG::4326</DefaultSRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let url = offered("https://x.org/wfs", v11);
        assert_eq!(features_in_area(&url, piaui).unwrap(), format!("{url}&BBOX=-10.93,-45.99,-2.74,-40.37,urn:ogc:def:crs:EPSG::4326"));
        // WFS 1.0 reads its box in the type's own coordinate system: not asked.
        let v10 = r#"<WFS_Capabilities version="1.0.0"><FeatureTypeList><FeatureType><Name>roads</Name><SRS>EPSG:4326</SRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        assert_eq!(features_in_area(&offered("https://old.example.org/wfs", v10), piaui), None);
        // ArcGIS: an envelope in EPSG:4326, kept by the pages that follow (they add to the query).
        let arcgis = r#"{"currentVersion": 11.1, "layers": [{"id": 0, "name": "Parcels"}]}"#;
        let url = offered("https://x.org/arcgis/rest/services/A/FeatureServer", arcgis);
        let asked = features_in_area(&url, piaui).unwrap();
        assert_eq!(
            asked,
            format!(
                "{url}&geometry=-45.99,-10.93,-40.37,-2.74&geometryType=esriGeometryEnvelope&inSR=4326&spatialRel=esriSpatialRelIntersects"
            )
        );
        assert!(arcgis_page_url(&asked, 2, 2, Some("FID")).contains("&geometry=-45.99,-10.93,-40.37,-2.74&"));
        // OGC API Features: bbox, longitude first, before a fragment.
        assert_eq!(
            features_in_area("https://api.example.org/collections/a/items?limit=10000&f=json#x", piaui).unwrap(),
            "https://api.example.org/collections/a/items?limit=10000&f=json&bbox=-45.99,-10.93,-40.37,-2.74#x"
        );
        assert_eq!(
            features_in_area("https://api.example.org/collections/a/items", [-1.5, 0.0, 2.0, 1e-7]).unwrap(),
            "https://api.example.org/collections/a/items?bbox=-1.5,0,2,0.0000001"
        );
        // An items path in any case, and with a trailing slash.
        assert_eq!(
            features_in_area("https://api.example.org/Collections/A/Items/", piaui).unwrap(),
            "https://api.example.org/Collections/A/Items/?bbox=-45.99,-10.93,-40.37,-2.74"
        );
        assert!(!ends_with_items("/items-old") && !ends_with_items("tems") && ends_with_items("/x/ITEMS"));
        // Across the antimeridian, off the globe, already filtered, or not a feature request.
        assert_eq!(features_in_area("https://api.example.org/collections/a/items", [170.0, -20.0, -170.0, -10.0]), None);
        assert_eq!(features_in_area("https://api.example.org/collections/a/items", [-200.0, -20.0, 10.0, 95.0]), None);
        assert_eq!(features_in_area("https://api.example.org/collections/a/items?bbox=1,2,3,4", piaui), None);
        let other_crs = "https://api.example.org/collections/a/items?bbox-crs=http://www.opengis.net/def/crs/EPSG/0/31983";
        assert_eq!(features_in_area(other_crs, piaui), None);
        assert_eq!(features_in_area(&format!("{}&CQL_FILTER=uf%3D'PI'", offered("https://x.org/wfs", v11)), piaui), None);
        assert_eq!(features_in_area("https://x.org/data.geojson", piaui), None);
    }

    #[test]
    fn wfs_versions_and_axes() {
        // WFS 1.0: onlineResource, TYPENAME and MAXFEATURES.
        let v10 = r#"<WFS_Capabilities version="1.0.0"><Capability><Request><GetFeature><DCPType><HTTP><Get onlineResource="https://old.example.org/wfs?"/></HTTP></DCPType></GetFeature></Request></Capability>
<FeatureTypeList><FeatureType><Name>roads</Name><SRS>EPSG:4326</SRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let s = parse("https://old.example.org/wfs", v10.as_bytes()).unwrap();
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url.starts_with("https://old.example.org/wfs?SERVICE=WFS&VERSION=1.0.0&REQUEST=GetFeature&TYPENAME=roads&") && url.contains("SRSNAME=EPSG:4326&MAXFEATURES=")),
            "{:?}",
            s.layers[0].offer
        );
        // WFS 2.0 whose type is in a projected system RustGIS reads: asked in it (#2032).
        let v20 = r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList><FeatureType><Name>a</Name><DefaultCRS>urn:ogc:def:crs:EPSG::25832</DefaultCRS><OtherCRS>urn:ogc:def:crs:OGC:1.3:CRS84</OtherCRS></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let s = parse("https://x.org/wfs", v20.as_bytes()).unwrap();
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("VERSION=2.0.0") && url.contains("TYPENAMES=a") && url.contains("SRSNAME=EPSG:25832&COUNT=")),
            "{:?}",
            s.layers[0].offer
        );
        assert!(s.notes.is_empty(), "{:?}", s.notes);
        // Offering CRS84, in a geographic system or one RustGIS doesn't read: asked in CRS84,
        // longitude first by definition, as before; the one it doesn't read is said.
        for (default, note) in
            // An ESRI code RustGIS reads, but no server is asked by: said too.
            [
                ("urn:ogc:def:crs:EPSG::4258", false),
                ("urn:ogc:def:crs:EPSG::999999", true),
                ("urn:ogc:def:crs:OGC:1.3:CRS84", false),
                ("ESRI:102033", true),
                // A geographic ESRI code, and a blank default: nothing to say.
                ("ESRI:4269", false),
                ("", false),
            ]
        {
            let caps = v20.replace("urn:ogc:def:crs:EPSG::25832", default);
            let s = parse("https://x.org/wfs", caps.as_bytes()).unwrap();
            assert!(
                matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("SRSNAME=urn:ogc:def:crs:OGC:1.3:CRS84&COUNT=")),
                "{default}: {:?}",
                s.layers[0].offer
            );
            assert_eq!(s.notes.len(), usize::from(note), "{default}: {:?}", s.notes);
        }
        let caps = v20.replace("urn:ogc:def:crs:EPSG::25832", "urn:ogc:def:crs:EPSG::999999");
        let s = parse("https://x.org/wfs", caps.as_bytes()).unwrap();
        assert_eq!(
            s.notes,
            [
                "1 feature type is asked for in longitude/latitude, converted by the server: RustGIS can't ask for its own system (urn:ogc:def:crs:EPSG::999999)"
            ]
        );
        // An alias of Web Mercator: asked by its own code, as ArcGIS's `outSR` is.
        let caps = v20.replace("urn:ogc:def:crs:EPSG::25832", "urn:ogc:def:crs:EPSG::102100");
        let s = parse("https://x.org/wfs", caps.as_bytes()).unwrap();
        assert!(matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("SRSNAME=EPSG:3857&")), "{:?}", s.layers[0].offer);
        // A default given as PROJ text isn't parsed (a server's text isn't kept as a system): a
        // projected one is said, a geographic one, told by its keyword, isn't.
        let caps = v20.replace("urn:ogc:def:crs:EPSG::25832", "+proj=utm +zone=32 +datum=WGS84 +no_defs");
        let s = parse("https://x.org/wfs", caps.as_bytes()).unwrap();
        assert!(s.notes.iter().any(|n| n.contains("can't ask for its own system (+proj=utm")), "{:?}", s.notes);
        let caps = v20.replace("urn:ogc:def:crs:EPSG::25832", "+proj=longlat +datum=WGS84 +no_defs");
        let s = parse("https://x.org/wfs", caps.as_bytes()).unwrap();
        assert!(s.notes.is_empty(), "{:?}", s.notes);
        assert!(
            geographic_text(" GEOGCS [\"x\"]")
                && geographic_text("geogcrs[\"x\"]")
                && !geographic_text("PROJCS[\"x\"]")
                && !geographic_text("G")
        );
        // The fallback for a server that refuses the system it lists: asked in EPSG:4326, the rest
        // of the address kept; none for an address already in longitude/latitude.
        let own = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=t&SRSNAME=EPSG:2056&COUNT=10";
        assert_eq!(
            wfs_lonlat_fallback(own).as_deref(),
            Some("https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=t&COUNT=10&SRSNAME=EPSG:4326")
        );
        assert_eq!(wfs_lonlat_fallback(&own.replace("EPSG:2056", "EPSG:4326")), None);
        // WFS 1.0 in a projected system: asked in it too.
        let s = parse("https://old.example.org/wfs", v10.replace("<SRS>EPSG:4326", "<SRS>EPSG:2056").as_bytes()).unwrap();
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("SRSNAME=EPSG:2056&MAXFEATURES=")),
            "{:?}",
            s.layers[0].offer
        );
    }

    /// #1053: an answer's axes are judged from its positions against the layer's bounds, never
    /// from the `crs` it names.
    #[test]
    fn axes_judged_against_the_layer_bounds() {
        // IBGE (GeoServer): longitude first, named urn:ogc:def:crs:EPSG::4326. Left alone.
        let ibge = br#"{"type":"FeatureCollection","features":[{"type":"Feature","id":"v.1","geometry":{"type":"MultiPolygon","coordinates":[[[[-61.9307472,-11.9734947],[-62.8940789,-13.1189419],[-61.886511,-11.827457],[-61.9307472,-11.9734947]]]]},"properties":{"nome":"Rondonia"}},{"type":"Feature","id":"v.2","geometry":{"type":"Point","coordinates":[-35.2,-5.8]},"properties":{}}],"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::4326"}},"bbox":[-62.8940789,-13.1189419,-35.2,-5.8]}"#;
        let brazil = Some([-71.99, -30.51, -34.12, 1.10]);
        assert!(fix_axes(ibge, brazil).is_none());

        // Latitude first with no crs, as deegree answers when asked in the URN form (RustGIS asks
        // EPSG:4326). Turned round, a GeometryCollection too; a null geometry and a property
        // holding numbers are no positions.
        let hamburg = Some([8.41, 53.40, 10.33, 53.96]);
        let deegree = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"at":[0,0]},"geometry":{"type":"LineString","coordinates":[[53.55,9.99],[53.6,10.1]]}},{"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[53.45,8.5]}]}},{"type":"Feature","properties":{},"geometry":null}]}"#;
        let fixed: serde_json::Value = serde_json::from_slice(&fix_axes(deegree, hamburg).unwrap()).unwrap();
        assert_eq!(fixed.pointer("/features/0/geometry/coordinates/0").unwrap(), &serde_json::json!([9.99, 53.55]));
        assert_eq!(fixed.pointer("/features/1/geometry/geometries/0/coordinates").unwrap(), &serde_json::json!([8.5, 53.45]));
        assert_eq!(fixed.pointer("/features/0/properties/at").unwrap(), &serde_json::json!([0, 0]));
        // A crs naming the latitude-first order is dropped with the turn.
        let named = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[53.55,9.99]}}],"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::4326"}}}"#;
        let fixed: serde_json::Value = serde_json::from_slice(&fix_axes(named, hamburg).unwrap()).unwrap();
        assert!(fixed.get("crs").is_none());
        // Boxes in the latitude-first order are dropped with it: the answer's, a feature's and a
        // geometry's, within a collection too.
        let boxed = br#"{"type":"FeatureCollection","bbox":[53.55,9.99,53.6,10.1],"features":[{"type":"Feature","bbox":[53.55,9.99,53.6,10.1],"properties":{"bbox":"kept"},"geometry":{"type":"GeometryCollection","bbox":[53.55,9.99,53.6,10.1],"geometries":[{"type":"LineString","bbox":[53.55,9.99,53.6,10.1],"coordinates":[[53.55,9.99],[53.6,10.1]]}]}}]}"#;
        let fixed: serde_json::Value = serde_json::from_slice(&fix_axes(boxed, hamburg).unwrap()).unwrap();
        for at in ["", "/features/0", "/features/0/geometry", "/features/0/geometry/geometries/0"] {
            assert!(fixed.pointer(at).unwrap().get("bbox").is_none(), "{at}");
        }
        assert_eq!(fixed.pointer("/features/0/properties/bbox").unwrap(), "kept");
        assert_eq!(
            fixed.pointer("/features/0/geometry/geometries/0/coordinates").unwrap(),
            &serde_json::json!([[9.99, 53.55], [10.1, 53.6]])
        );
        // A lone feature and a bare geometry.
        let feature =
            br#"{"type":"Feature","bbox":[53.55,9.99,53.55,9.99],"properties":{},"geometry":{"type":"Point","coordinates":[53.55,9.99]}}"#;
        let fixed: serde_json::Value = serde_json::from_slice(&fix_axes(feature, hamburg).unwrap()).unwrap();
        assert_eq!(fixed.pointer("/geometry/coordinates").unwrap(), &serde_json::json!([9.99, 53.55]));
        assert!(fixed.get("bbox").is_none());
        let geometry = br#"{"type":"Point","coordinates":[53.55,9.99,12.5]}"#;
        let fixed: serde_json::Value = serde_json::from_slice(&fix_axes(geometry, hamburg).unwrap()).unwrap();
        assert_eq!(fixed.pointer("/coordinates").unwrap(), &serde_json::json!([9.99, 53.55, 12.5]));

        // No bounds: it can't tell, and nothing is turned.
        assert!(fix_axes(deegree, None).is_none());

        // Fits both ways (near 10°E 10°N, or a layer covering the world): left alone.
        let both = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[9.8,10.1],[10.2,9.9]]}}]}"#;
        assert!(fix_axes(both, Some([9.5, 9.5, 10.5, 10.5])).is_none());
        assert!(fix_axes(deegree, Some([-180.0, -90.0, 180.0, 90.0])).is_none());
        // Fits neither way: left alone.
        assert!(fix_axes(deegree, brazil).is_none());

        // Slightly past the bounds, within the margin (a tenth of their size, or half a degree):
        // it fits as it comes, though only the turned point lies strictly inside.
        let past = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[12.3,11.0]}}]}"#;
        assert!(fix_axes(past, Some([10.0, 10.0, 12.0, 14.0])).is_none());

        // Nothing to judge from: no features, not JSON.
        assert!(fix_axes(br#"{"type":"FeatureCollection","features":[]}"#, hamburg).is_none());
        assert!(fix_axes(b"urn:ogc:def:crs:EPSG::4326 not json", hamburg).is_none());
        // A list of features isn't a GeoJSON answer: judged, but left as it came.
        let listed = br#"[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[53.55,9.99]}}]"#;
        assert!(fix_axes(listed, hamburg).is_none());
        // Positions under arrays nested deeper than a GeoJSON answer goes aren't read.
        let deep = format!("{}{{\"type\":\"Point\",\"coordinates\":[53.55,9.99]}}{}", "[".repeat(20), "]".repeat(20));
        assert!(fix_axes(deep.as_bytes(), hamburg).is_none());
    }

    /// Positions north first are turned round only within the memory a read may take: past it,
    /// the answer is read as it came and that is said; under it, turned and nothing said.
    #[test]
    fn an_answer_too_large_to_turn_is_read_as_it_came_and_said() {
        let wfs = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=a&OUTPUTFORMAT=application%2Fjson&SRSNAME=EPSG:2056&COUNT=50000";
        let bern = Some([7.3, 46.9, 7.5, 47.0]);
        let north_first = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1200000,2600000]}}]}"#;
        let first = |bytes: &[u8]| {
            let v: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            v["features"][0]["geometry"]["coordinates"][0].as_f64().unwrap()
        };
        let (turned, _, said) = place_answer_within(north_first.as_bytes().to_vec(), wfs, bern, usize::MAX);
        assert_eq!((first(&turned), said), (2_600_000.0, None));
        let (kept, _, said) = place_answer_within(north_first.as_bytes().to_vec(), wfs, bern, 1);
        assert_eq!((first(&kept), said), (1_200_000.0, Some(Assumed::TooLargeToTurn)));
        // Another assumption is kept beside it: a system named that RustGIS doesn't read.
        let unread = north_first.replace(
            r#""type":"FeatureCollection","#,
            r#""type":"FeatureCollection","crs":{"type":"name","properties":{"name":"EPSG:999999"}},"#,
        );
        let (_, other, said) = place_answer_within(unread.into_bytes(), wfs, bern, 1);
        assert_eq!((other, said), (Some(Assumed::Unread), Some(Assumed::TooLargeToTurn)));
        assert_eq!(Assumed::TooLargeToTurn.loss(), Some(crate::loss::LossCode::AssumedCrs));
        // Not asked in a projected system: latitude first by the bounds, as `fix_axes` judges it.
        let lonlat = wfs.replace("EPSG:2056", "EPSG:4326");
        let hamburg = Some([9.7, 53.4, 10.3, 53.7]);
        let lat_first = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[53.55,9.99]}}]}"#;
        let (turned, _, said) = place_answer_within(lat_first.as_bytes().to_vec(), &lonlat, hamburg, usize::MAX);
        assert_eq!((first(&turned), said), (9.99, None));
        let (kept, _, said) = place_answer_within(lat_first.as_bytes().to_vec(), &lonlat, hamburg, 1);
        assert_eq!((kept.as_slice(), said), (lat_first.as_bytes(), Some(Assumed::TooLargeToTurn)));
    }

    /// A WFS or ArcGIS answer asked in a projected system is read in it (#2032): named when it
    /// isn't, turned round when written north first, and read as longitude/latitude when the
    /// server answered in it anyway; an answer naming another system is left to it. Judged
    /// against the type's longitude/latitude bounds.
    #[test]
    fn answers_asked_in_their_own_system_are_read_in_it() {
        let wfs = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=a&OUTPUTFORMAT=application%2Fjson&SRSNAME=EPSG:2056&COUNT=50000";
        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        assert_eq!(asked_system(wfs), Some(lv95));
        assert_eq!(asked_system(&wfs.replace("EPSG:2056", "urn%3Aogc%3Adef%3Acrs%3AEPSG%3A%3A2056")), Some(lv95));
        assert_eq!(asked_system(&wfs.replace("EPSG:2056", "urn:x-ogc:def:crs:EPSG:2056")), Some(lv95));
        assert_eq!(projected_system("urn:x-ogc:def:crs:EPSG:2056"), Some((2056, lv95)));
        let arcgis =
            "https://x.org/arcgis/rest/services/A/FeatureServer/0/query?where=1%3D1&outFields=*&returnGeometry=true&outSR=2056&f=geojson";
        assert_eq!(asked_system(arcgis), Some(lv95));
        let mercator = arcgis.replace("outSR=2056", "outSR=3857");
        assert_eq!(asked_system(&arcgis.replace("outSR=2056", "outSR=102100")), Some(crate::raster::Crs::WebMercator));
        for lonlat in [
            wfs.replace("EPSG:2056", "EPSG:4326"),
            wfs.replace("EPSG:2056", "urn:ogc:def:crs:OGC:1.3:CRS84"),
            wfs.replace("EPSG:2056", "EPSG:4258"),
            arcgis.replace("outSR=2056", "outSR=4326"),
        ] {
            assert_eq!(asked_system(&lonlat), None, "{lonlat}");
        }
        let bern = Some([7.0, 46.5, 8.0, 47.2]);
        let collection = |member: &str, x: f64, y: f64| {
            format!(
                r#"{{"type":"FeatureCollection",{member}"features":[{{"type":"Feature","properties":{{"n":1}},"geometry":{{"type":"Point","coordinates":[{x},{y}]}}}}]}}"#
            )
        };
        let place = |text: &str, url: &str, bounds| place_answer(text.as_bytes().to_vec(), url, bounds).0;
        let note = |text: &str, url: &str, bounds| place_answer(text.as_bytes().to_vec(), url, bounds).1;
        let read = |bytes: &[u8]| {
            let (ds, _) = crate::io::read_geojson(std::str::from_utf8(bytes).unwrap(), "a").unwrap();
            let Some(crate::Geometry::Point(c)) = ds.features.iter().next().unwrap().geometry.clone() else { panic!() };
            (ds.coord_crs(), c.x, c.y)
        };
        let member = |name: &str| format!(r#""crs":{{"type":"name","properties":{{"name":"{name}"}}}},"#);
        // No member: named, positions as they are, with or without bounds; without bounds to
        // check them against, that is said.
        let plain = collection("", 2_600_000.0, 1_200_000.0);
        for bounds in [bern, None] {
            let placed = place(&plain, wfs, bounds);
            assert_eq!(read(&placed), (lv95, 2_600_000.0, 1_200_000.0));
            assert_eq!(place(&plain, arcgis, bounds), placed);
        }
        assert_eq!(note(&plain, wfs, bern), None);
        // An empty page has nothing to say.
        let empty_page = r#"{"type":"FeatureCollection","features":[]}"#;
        assert_eq!(note(empty_page, wfs, None), None);
        assert_eq!(note(empty_page, wfs, bern), None);
        assert_eq!(note(&plain, wfs, None), Some(Assumed::Unnamed));
        // A lone feature, or a bare geometry, in the system asked for: put in a collection, which
        // the reader takes the system from.
        let feature = r#"{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[2600000,1200000]}}"#;
        let point = r#"{"type":"Point","coordinates":[2600000,1200000]}"#;
        for (lone, member) in
            [(feature, ""), (point, ""), (feature, r#","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::2056"}}"#)]
        {
            let text = format!("{}{member}}}", &lone[..lone.len() - 1]);
            assert_eq!(read(&place(&text, wfs, bern)), (lv95, 2_600_000.0, 1_200_000.0), "{text}");
        }
        // Named as asked: as it came.
        let named = collection(&member("urn:ogc:def:crs:EPSG::2056"), 2_600_000.0, 1_200_000.0);
        assert_eq!(place(&named, wfs, bern), named.as_bytes());
        // North first: turned round and named.
        let turned = collection(&member("urn:ogc:def:crs:EPSG::2056"), 1_200_000.0, 2_600_000.0);
        assert_eq!(read(&place(&turned, wfs, bern)), (lv95, 2_600_000.0, 1_200_000.0));
        // Named by a code RustGIS doesn't read, or `null`: named as asked.
        for odd in [member("EPSG:999999"), r#""crs":null,"#.to_string()] {
            let text = collection(&odd, 2_600_000.0, 1_200_000.0);
            assert_eq!(read(&place(&text, wfs, bern)), (lv95, 2_600_000.0, 1_200_000.0), "{odd}");
            assert_eq!(read(&place(&text, wfs, None)), (lv95, 2_600_000.0, 1_200_000.0), "{odd}");
            // Said.
            for bounds in [bern, None] {
                assert_eq!(note(&text, wfs, bounds), Some(Assumed::Unread), "{odd}");
            }
        }
        // Named as asked, in its bounds: nothing to say.
        assert_eq!(note(&named, wfs, bern), None);
        // Named longitude/latitude, but in the bounds in the system asked for: read in it, and said.
        let lonlat_named = collection(&member("urn:ogc:def:crs:OGC:1.3:CRS84"), 2_600_000.0, 1_200_000.0);
        assert_eq!(read(&place(&lonlat_named, wfs, bern)), (lv95, 2_600_000.0, 1_200_000.0));
        assert_eq!(note(&lonlat_named, wfs, bern), Some(Assumed::InAsked));
        // North first too: turned round, and said.
        let lonlat_turned = collection(&member("urn:ogc:def:crs:OGC:1.3:CRS84"), 1_200_000.0, 2_600_000.0);
        assert_eq!(read(&place(&lonlat_turned, wfs, bern)), (lv95, 2_600_000.0, 1_200_000.0));
        assert_eq!(note(&lonlat_turned, wfs, bern), Some(Assumed::InAsked));
        // In longitude/latitude after all, with or without bounds: read so, without a member
        // saying otherwise, and turned round when latitude first.
        let lonlat = crate::raster::Crs::LonLat;
        for bounds in [bern, None] {
            let answer = collection("", 7.44, 46.95);
            assert_eq!(place(&answer, wfs, bounds), answer.as_bytes());
            // Naming none, though a projected system was asked for: said.
            assert_eq!(note(&answer, wfs, bounds), Some(Assumed::DegreesUnnamed));
            for name in ["EPSG:2056", "EPSG:4326", "urn:ogc:def:crs:OGC:1.3:CRS84"] {
                let named = collection(&member(name), 7.44, 46.95);
                assert_eq!(read(&place(&named, wfs, bounds)), (lonlat, 7.44, 46.95), "{name} {bounds:?}");
                // A member naming the asked system over degrees is said; one naming degrees isn't.
                assert_eq!(note(&named, wfs, bounds).is_some(), name == "EPSG:2056", "{name} {bounds:?}");
            }
        }
        let misnamed = collection(&member("EPSG:2056"), 46.95, 7.44);
        assert_eq!(read(&place(&misnamed, wfs, bern)), (lonlat, 7.44, 46.95));
        assert_eq!(read(&place(&collection("", 46.95, 7.44), wfs, bern)), (lonlat, 7.44, 46.95));
        // A world layer in Web Mercator answered in longitude/latitude: its box there holds the
        // degrees too, which are still read as such.
        let world = Some([-180.0, -60.0, 180.0, 75.0]);
        assert_eq!(read(&place(&collection("", 7.44, 46.95), &mercator, world)), (lonlat, 7.44, 46.95));
        let bern_3857 = collection("", 828_000.0, 5_934_000.0);
        assert_eq!(read(&place(&bern_3857, &mercator, world)), (crate::raster::Crs::WebMercator, 828_000.0, 5_934_000.0));
        // A layer reaching the North Pole: its box is taken to Web Mercator's edge, so north-first
        // positions are still turned round. (A whole world's box in Web Mercator holds positions
        // either way round, and can't tell.)
        let poles = Some([5.0, 45.0, 11.0, 90.0]);
        assert_eq!(read(&place(&bern_3857, &mercator, poles)), (crate::raster::Crs::WebMercator, 828_000.0, 5_934_000.0));
        let north_first = collection("", 5_934_000.0, 828_000.0);
        assert_eq!(read(&place(&north_first, &mercator, poles)), (crate::raster::Crs::WebMercator, 828_000.0, 5_934_000.0));
        // Named in another system RustGIS reads: read in it.
        let other = collection(&member("EPSG:21781"), 600_000.0, 200_000.0);
        assert_eq!(place(&other, wfs, bern), other.as_bytes());
        assert_eq!(note(&other, wfs, bern), None);
        // A lone feature naming it: put in a collection keeping its member.
        let lone_other = r#"{"type":"Feature","crs":{"type":"name","properties":{"name":"EPSG:21781"}},"properties":{},"geometry":{"type":"Point","coordinates":[600000,200000]}}"#;
        assert_eq!(read(&place(lone_other, wfs, bern)), (crate::raster::Crs::from_epsg(21781).unwrap(), 600_000.0, 200_000.0));
        // Latitude first in degrees, with no bounds to judge by: only that order is in range, so
        // it is turned round.
        assert_eq!(read(&place(&collection("", 46.95, 120.0), wfs, None)), (lonlat, 120.0, 46.95));
        // Bounds don't turn positions out of degrees' range (stale bounds a margin away).
        assert_eq!(read(&place(&collection("", 100.0, 45.0), wfs, Some([40.0, -90.0, 50.0, 90.0]))), (lonlat, 100.0, 45.0));
        // Unless its positions are in degrees: read so, and said.
        let other_degrees = collection(&member("EPSG:21781"), 7.44, 46.95);
        assert_eq!(read(&place(&other_degrees, wfs, bern)), (lonlat, 7.44, 46.95));
        assert_eq!(note(&other_degrees, wfs, bern), Some(Assumed::InDegrees));
        // Asked in longitude/latitude: as `fix_axes` has it.
        let asked_lonlat = wfs.replace("EPSG:2056", "EPSG:4326");
        let lat_first = collection("", 46.95, 7.44);
        assert_eq!(Some(place(&lat_first, &asked_lonlat, bern)), fix_axes(lat_first.as_bytes(), bern));
        // An empty object, surrounding whitespace, and text that isn't an object.
        let empty = place(" {} \n", wfs, None);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&empty).unwrap()["crs"]["properties"]["name"], "urn:ogc:def:crs:EPSG::2056");
        let spaced = place(&format!("\n {plain} \n"), wfs, None);
        assert_eq!(read(&spaced), (lv95, 2_600_000.0, 1_200_000.0));
        assert_eq!(place("[]", wfs, None), b"[]");
        assert_eq!(place("not json", wfs, bern), b"not json");
        // Text after the object: left as it came, for the reader to refuse.
        let trailing = format!("{plain} x");
        assert_eq!(place(&trailing, wfs, None), trailing.as_bytes());
        // An area asked over a type asked in its own system: the box stays in longitude/latitude,
        // latitude first as its name fixes.
        let wfs11 = wfs.replace("VERSION=2.0.0", "VERSION=1.1.0");
        assert_eq!(
            features_in_area(&wfs11, [7.0, 46.5, 8.0, 47.2]).unwrap(),
            format!("{wfs11}&BBOX=46.5,7,47.2,8,urn:ogc:def:crs:EPSG::4326")
        );
    }

    /// Protocol-buffer pages naming no system, asked for in a projected one (`outSR`), are held in
    /// it as they came, and that is said, not read as longitude/latitude.
    #[test]
    fn pbf_pages_naming_no_system_are_held_in_the_system_asked_for() {
        use crate::esripbf::tests::encode::{answer, feature, geometry, transform};
        let query =
            "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&returnGeometry=true&outSR=2056&f=geojson";
        let layer = br#"{"objectIdField": "OBJECTID", "maxRecordCount": 1000, "supportedQueryFormats": "JSON, geoJSON, PBF",
            "advancedQueryCapabilities": {"supportsPagination": true}}"#;
        let page = answer(&[transform(false, 1.0, 0.0, 0.0), feature(&[geometry(&[], &[2_600_000, 1_200_000])])]);
        let mut step = begin_with_pbf(query, 100);
        let (ds, report) = loop {
            match step {
                Step::Fetch(pages) => {
                    let a = if pages.next_url().contains("/query") { page.clone() } else { layer.to_vec() };
                    step = (*pages).land(Ok(a));
                }
                Step::Decoded(ds, report, _) => break (*ds, *report),
                other => panic!("{other:?}"),
            }
        };
        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        assert_eq!((ds.coord_crs(), ds.crs), (lv95, Some(lv95)));
        let Some(crate::Geometry::Point(c)) = ds.features.iter().next().unwrap().geometry.clone() else { panic!() };
        assert_eq!((c.x, c.y), (2_600_000.0, 1_200_000.0));
        assert!(report.messages.iter().any(|m| m.contains("read in EPSG:2056, the system asked for")), "{:?}", report.messages);
        assert!(!report.messages.iter().any(|m| m.contains("as longitude/latitude")), "{:?}", report.messages);
        // Pages of which some name a system and others none: the join stops at the first that
        // differs, either way round, so no page's positions are taken for another system's.
        use crate::esripbf::tests::encode::{field, message, number, uint};
        let paged = br#"{"objectIdField": "OBJECTID", "maxRecordCount": 1, "supportedQueryFormats": "JSON, geoJSON, PBF",
            "advancedQueryCapabilities": {"supportsPagination": true}}"#;
        let one = |id: u64, named: bool, more: bool| {
            let mut parts = vec![number(7, 0)];
            if named {
                parts.push(message(8, &number(1, 21781)));
            }
            parts.extend([transform(false, 1.0, 0.0, 0.0), field("OBJECTID", 6)]);
            if more {
                parts.push(number(9, 1));
            }
            parts.push(feature(&[uint(id), geometry(&[], &[600_000, 200_000])]));
            answer(&parts)
        };
        for first_named in [false, true] {
            let mut step = begin_with_pbf(query, 100);
            let (ds, note) = loop {
                match step {
                    Step::Fetch(pages) => {
                        let url = pages.next_url().to_string();
                        let a = if !url.contains("/query") {
                            paged.to_vec()
                        } else if url.contains("resultOffset=1") {
                            one(2, !first_named, false)
                        } else {
                            one(1, first_named, true)
                        };
                        step = (*pages).land(Ok(a));
                    }
                    Step::Decoded(ds, _, note) => break (*ds, note),
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!(ds.features.len(), 1, "first named: {first_named}");
            assert!(note.as_ref().is_some_and(|n| n.contains("another coordinate system")), "{note:?}");
            let expected = if first_named { crate::raster::Crs::from_epsg(21781).unwrap() } else { lv95 };
            assert_eq!(ds.coord_crs(), expected, "first named: {first_named}");
        }
        // A first page whose feature has no geometry, naming a system: the next, with positions
        // and naming none, isn't read in it (it is held in the system asked for, as a page naming
        // none is).
        let empty_named = || {
            answer(&[
                number(7, 0),
                message(8, &number(1, 21781)),
                transform(false, 1.0, 0.0, 0.0),
                field("OBJECTID", 6),
                number(9, 1),
                feature(&[uint(1)]),
            ])
        };
        let mut step = begin_with_pbf(query, 100);
        let ds = loop {
            match step {
                Step::Fetch(pages) => {
                    let url = pages.next_url().to_string();
                    let a = if !url.contains("/query") {
                        paged.to_vec()
                    } else if !url.contains("resultOffset=1") {
                        empty_named()
                    } else {
                        one(2, false, false)
                    };
                    step = (*pages).land(Ok(a));
                }
                Step::Decoded(ds, _, _) => break *ds,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((ds.features.len(), ds.coord_crs()), (2, lv95));
        // A page naming the system asked for and one naming none, both in it, either way round:
        // joined in it, and the one naming none isn't said to be read as longitude/latitude.
        let asked_or_none = |id: u64, named: bool, more: bool| {
            let mut parts = vec![number(7, 0)];
            if named {
                parts.push(message(8, &number(1, 2056)));
            }
            parts.extend([transform(false, 1.0, 0.0, 0.0), field("OBJECTID", 6)]);
            if more {
                parts.push(number(9, 1));
            }
            parts.push(feature(&[uint(id), geometry(&[], &[2_600_000, 1_200_000])]));
            answer(&parts)
        };
        for first_named in [false, true] {
            let mut step = begin_with_pbf(query, 100);
            let (ds, report, note) = loop {
                match step {
                    Step::Fetch(pages) => {
                        let url = pages.next_url().to_string();
                        let a = if !url.contains("/query") {
                            paged.to_vec()
                        } else if url.contains("resultOffset=1") {
                            asked_or_none(2, !first_named, false)
                        } else {
                            asked_or_none(1, first_named, true)
                        };
                        step = (*pages).land(Ok(a));
                    }
                    Step::Decoded(ds, report, note) => break (*ds, *report, note),
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!((ds.features.len(), ds.coord_crs(), ds.crs), (2, lv95, Some(lv95)), "first named: {first_named}: {note:?}");
            assert!(note.as_ref().is_none_or(|n| !n.contains("another coordinate system")), "{note:?}");
            assert!(!report.messages.iter().any(|m| m.contains("longitude/latitude")), "{:?}", report.messages);
            for f in ds.features.iter() {
                assert_eq!(f.geometry, Some(crate::Geometry::Point(crate::Coord::new(2_600_000.0, 1_200_000.0))));
            }
        }
        // Two pages with positions: one naming WGS 84, one LV03; and two naming none, one in
        // degrees, one not. Each pair stops after its first page, as read alone.
        let page_at = |id: u64, code: Option<u64>, x: i64, y: i64, more: bool| {
            let mut parts = vec![number(7, 0)];
            if let Some(code) = code {
                parts.push(message(8, &number(1, code)));
            }
            parts.extend([transform(false, 0.01, 0.0, 0.0), field("OBJECTID", 6)]);
            if more {
                parts.push(number(9, 1));
            }
            parts.push(feature(&[uint(id), geometry(&[], &[x, y])]));
            answer(&parts)
        };
        let lonlat = crate::raster::Crs::LonLat;
        for (first, second, expected) in [
            ((Some(4326), 744, 4695), (Some(21781), 60_000_000, 20_000_000), lonlat),
            ((None, 744, 4695), (None, 260_000_000, 120_000_000), lonlat),
            ((None, 260_000_000, 120_000_000), (None, 744, 4695), lv95),
        ] {
            let mut step = begin_with_pbf(query, 100);
            let (ds, note) = loop {
                match step {
                    Step::Fetch(pages) => {
                        let url = pages.next_url().to_string();
                        let a = if !url.contains("/query") {
                            paged.to_vec()
                        } else if url.contains("resultOffset=1") {
                            page_at(2, second.0, second.1, second.2, false)
                        } else {
                            page_at(1, first.0, first.1, first.2, true)
                        };
                        step = (*pages).land(Ok(a));
                    }
                    Step::Decoded(ds, _, note) => break (*ds, note),
                    other => panic!("{other:?}"),
                }
            };
            assert_eq!((ds.features.len(), ds.coord_crs()), (1, expected), "{first:?} {second:?}");
            assert!(note.as_ref().is_some_and(|n| n.contains("another coordinate system")), "{note:?}");
        }
        // Pages read as each would be alone: two in degrees in different axis orders, asked in
        // LV95, don't join; and, asked in WGS 84, a page naming WGS 84 and one naming none join,
        // as on main.
        let read_two = |q: &str, first: (Option<u64>, i64, i64), second: (Option<u64>, i64, i64)| {
            let mut step = begin_with_pbf(q, 100);
            loop {
                match step {
                    Step::Fetch(pages) => {
                        let url = pages.next_url().to_string();
                        let a = if !url.contains("/query") {
                            paged.to_vec()
                        } else if url.contains("resultOffset=1") {
                            page_at(2, second.0, second.1, second.2, false)
                        } else {
                            page_at(1, first.0, first.1, first.2, true)
                        };
                        step = (*pages).land(Ok(a));
                    }
                    Step::Decoded(ds, _, note) => break (*ds, note),
                    other => panic!("{other:?}"),
                }
            }
        };
        // In degrees in different axis orders: stopped at the second, as pages aren't turned
        // round, the first kept as it came.
        let (ds, note) = read_two(query, (None, 12_000, 4_500), (None, 4_500, 12_000));
        assert_eq!((ds.features.len(), ds.coord_crs()), (1, lonlat), "{note:?}");
        assert!(note.as_ref().is_some_and(|n| n.contains("another coordinate system")), "{note:?}");
        let Some(crate::Geometry::Point(c)) = ds.features.iter().next().unwrap().geometry.clone() else { panic!() };
        assert_eq!((c.x, c.y), (120.0, 45.0));
        let wgs84 = query.replace("outSR=2056", "outSR=4326");
        let (ds, note) = read_two(&wgs84, (Some(4326), 744, 4695), (None, 750, 4700));
        assert_eq!((ds.features.len(), ds.coord_crs()), (2, lonlat), "{note:?}");
        // A page naming a code RustGIS can't use, asked in LV95: held in it, and said so.
        let mut step = begin_with_pbf(query, 100);
        let (ds, report) = loop {
            match step {
                Step::Fetch(pages) => {
                    let a = if pages.next_url().contains("/query") {
                        page_at(1, Some(999_999), 260_000_000, 120_000_000, false)
                    } else {
                        layer.to_vec()
                    };
                    step = (*pages).land(Ok(a));
                }
                Step::Decoded(ds, report, _) => break (*ds, *report),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(ds.coord_crs(), lv95);
        assert!(
            report
                .messages
                .iter()
                .any(|m| m.as_str() == "coordinate system 999999 can't be used; coordinates are read in EPSG:2056, the system asked for"
                    && m.loss == Some(crate::loss::LossCode::AssumedCrs)),
            "{:?}",
            report.messages
        );
        // Likewise one whose WKT can't be read.
        let bad_wkt = answer(&[
            number(7, 0),
            message(8, &message(5, b"PROJCS[\"broken\"")),
            transform(false, 0.01, 0.0, 0.0),
            field("OBJECTID", 6),
            feature(&[uint(1), geometry(&[], &[260_000_000, 120_000_000])]),
        ]);
        let mut step = begin_with_pbf(query, 100);
        let (ds, report) = loop {
            match step {
                Step::Fetch(pages) => {
                    let a = if pages.next_url().contains("/query") { bad_wkt.clone() } else { layer.to_vec() };
                    step = (*pages).land(Ok(a));
                }
                Step::Decoded(ds, report, _) => break (*ds, *report),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(ds.coord_crs(), lv95, "{:?}", report.messages);
        assert!(
            report.messages.iter().any(|m| m.ends_with("; coordinates are read in EPSG:2056, the system asked for")),
            "{:?}",
            report.messages
        );
        // Positions in degrees all the same (a server that didn't convert): read so, as before.
        let degrees = answer(&[transform(false, 0.01, 0.0, 0.0), feature(&[geometry(&[], &[744, 4695])])]);
        let mut step = begin_with_pbf(query, 100);
        let (ds, report) = loop {
            match step {
                Step::Fetch(pages) => {
                    let a = if pages.next_url().contains("/query") { degrees.clone() } else { layer.to_vec() };
                    step = (*pages).land(Ok(a));
                }
                Step::Decoded(ds, report, _) => break (*ds, *report),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((ds.coord_crs(), ds.crs), (crate::raster::Crs::LonLat, None));
        assert!(report.messages.iter().any(|m| m.contains("read as longitude/latitude")), "{:?}", report.messages);
    }

    /// An OGC API collection's extent is its longitude/latitude bounds only in CRS84 (named, or
    /// by default), with or without heights: a box in EPSG:4326's latitude-first order would turn
    /// longitude-first features round (#1053).
    #[test]
    fn ogc_api_extent_read_only_in_crs84() {
        let doc = br#"{"collections": [
            {"id": "a", "extent": {"spatial": {"bbox": [[8.41, 53.39, 10.34, 53.97]]}}, "links": [{"rel": "items", "href": "https://x.org/collections/a/items"}]},
            {"id": "b", "extent": {"spatial": {"bbox": [[8.41, 53.39, 10.34, 53.97]], "crs": "http://www.opengis.net/def/crs/OGC/1.3/CRS84"}}, "links": [{"rel": "items", "href": "https://x.org/collections/b/items"}]},
            {"id": "c", "extent": {"spatial": {"bbox": [[8.41, 53.39, -5, 10.34, 53.97, 120]], "crs": "http://www.opengis.net/def/crs/OGC/0/CRS84h"}}, "links": [{"rel": "items", "href": "https://x.org/collections/c/items"}]},
            {"id": "d", "extent": {"spatial": {"bbox": [[53.39, 8.41, 53.97, 10.34]], "crs": "http://www.opengis.net/def/crs/EPSG/0/4326"}}, "links": [{"rel": "items", "href": "https://x.org/collections/d/items"}]},
            {"id": "e", "extent": {"spatial": {"bbox": [[8.41, 9.0, 53.39, 10.34, 53.97]]}}, "links": [{"rel": "items", "href": "https://x.org/collections/e/items"}]}]}"#;
        let s = parse("https://x.org/collections", doc).unwrap();
        let bbox = |id: &str| s.layers.iter().find(|l| l.name == id).map(|l| l.bbox);
        let hamburg = Some(Some([8.41, 53.39, 10.34, 53.97]));
        assert_eq!((bbox("a"), bbox("b"), bbox("c")), (hamburg, hamburg, hamburg));
        // A box in another system, or of neither four nor six numbers: no bounds.
        assert_eq!((bbox("d"), bbox("e")), (Some(None), Some(None)));
    }

    #[test]
    fn addresses_read_page_by_page_say_when_an_answer_added_as_it_came_is_cut() {
        let arcgis = "https://x.org/arcgis/rest/services/A/FeatureServer/2/query?where=1%3D1&f=geojson";
        let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=application%2Fjson";
        // Its default format, GML, isn't read in pages.
        let gml = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a";
        let legacy = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=1.1.0&TYPENAME=a";
        let items = "https://x.org/collections/a/items?f=json";
        for url in [arcgis, wfs, items, "https://x.org/collections/a/items", "https://x.org/collections/a/items?f=application%2Fgeo%2Bjson"]
        {
            assert!(pageable(url), "{url}");
        }
        // Neither a query asking for a window of its own, which is read as asked, nor WFS 1.x,
        // which has no offset pages, is offered more than it would read.
        let windowed = format!("{arcgis}&resultRecordCount=2");
        for url in [
            "https://x.org/a.geojson",
            "https://x.org/a.csv",
            "",
            "not an address",
            "https://x.org/query?f=geojson",
            // Items asked for in another format aren't read in pages.
            "https://x.org/collections/a/items?f=csv",
            &windowed,
            legacy,
            gml,
        ] {
            assert!(!pageable(url), "{url}");
        }
        // A blank parameter, as the ArcGIS query form leaves them, asks for nothing.
        for blank in ["&resultOffset=", "&resultRecordCount=&resultOffset=", "&orderByFields=", "&resultOffset"] {
            assert!(pageable(&format!("{arcgis}{blank}")), "{blank}");
        }
        assert!(!pageable(&format!("{arcgis}&resultOffset=5&resultRecordCount=")));
        let cut = br#"{"type":"FeatureCollection","features":[],"properties":{"exceededTransferLimit":true}}"#;
        let whole = br#"{"type":"FeatureCollection","features":[]}"#;
        let said = unread_pages(arcgis, cut).unwrap();
        assert!(said.contains("record limit") && said.contains("layer.addUrl with \"allPages\": true"), "{said}");
        assert_eq!(unread_pages(arcgis, whole), None);
        // An address that can't be paged says nothing, as before.
        assert_eq!(unread_pages("https://x.org/a.geojson", cut), None);
        // A query with a window of its own is read as asked: the cut is said, with no way to
        // read more that it wouldn't follow.
        let counted = format!("{wfs}&COUNT=2");
        let startindex = format!("{wfs}&STARTINDEX=2");
        for url in [windowed.as_str(), legacy, &counted, &startindex] {
            assert!(!pageable(url), "{url}");
            let said = unread_pages(url, cut).unwrap();
            assert!(said.contains("record limit") && !said.contains("allPages"), "{url}: {said}");
        }
    }

    #[test]
    fn a_wfs_answer_added_as_it_came_says_a_shortfall_only_its_total_shows() {
        let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=json";
        let counted = format!("{wfs}&COUNT=2");
        let legacy = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=1.1.0&TYPENAME=a&MAXFEATURES=2";
        let of = |total: &str| format!(r#"{{"type":"FeatureCollection",{total}"features":[{{"id":1}},{{"id":2}}]}}"#).into_bytes();
        for total in [r#""totalFeatures":3,"#, r#""numberMatched":3,"#] {
            for url in [wfs, &counted, legacy] {
                let said = unread_pages(url, &of(total)).unwrap_or_else(|| panic!("{url} {total}"));
                assert!(said.contains("2 of 3 WFS features read"), "{url}: {said}");
                assert_eq!(said.contains("allPages"), url == wfs, "{url}: {said}");
            }
        }
        // As many as the total, or a total that isn't a number, is whole.
        for total in [r#""totalFeatures":2,"#, r#""totalFeatures":"unknown","#, ""] {
            assert_eq!(unread_pages(&counted, &of(total)), None, "{total}");
        }
        // WFS 1.x with no total, as many as it asked for at most: it may be cut, as the paged
        // reader says.
        let said = unread_pages(legacy, &of("")).unwrap();
        assert!(said.contains("requested limit of 2 was reached"), "{said}");
        // Another service's total isn't judged by this rule.
        assert_eq!(unread_pages("https://x.org/collections/a/items", &of(r#""totalFeatures":3,"#)), None);
    }

    #[test]
    fn a_cut_answer_is_judged_by_its_top_level_members() {
        let arcgis = "https://x.org/arcgis/rest/services/A/FeatureServer/2/query?where=1%3D1&f=json";
        let counted = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=json&COUNT=2";
        let items = "https://x.org/collections/a/items";
        let pad = "x".repeat(70 * 1024);
        let rows = r#""features":[{"id":1},{"id":2}]"#;
        let said = |url: &str, members: String| unread_pages(url, format!("{{{members}}}").as_bytes());
        // Totals count wherever they sit, between large members too.
        for total in [r#""totalFeatures":3"#, r#""numberMatched":3"#] {
            let note = said(counted, format!(r#""a":"{pad}",{total},"b":"{pad}",{rows}"#)).unwrap_or_else(|| panic!("{total}"));
            assert!(note.contains("2 of 3 WFS features read"), "{note}");
        }
        assert_eq!(said(counted, format!(r#""a":"{pad}","totalFeatures":2,"b":"{pad}",{rows}"#)), None);
        // An ArcGIS flag after a large member, and a next link however it is spaced.
        let note = said(arcgis, format!(r#""fields":"{pad}","exceededTransferLimit":true,"features":["{pad}"]"#)).unwrap();
        assert!(note.contains("record limit") && note.contains("allPages"), "{note}");
        let note =
            said(items, format!(r#""links" : [ {{ "rel" : "next", "href" : "https://x.org/collections/a/items?offset=2" }} ], {rows}"#))
                .unwrap();
        assert!(note.contains("one page") && note.contains("allPages"), "{note}");
        // A feature's own attributes of those names say nothing of the answer.
        for attributes in [
            r#""exceededTransferLimit":true"#,
            r#""numberMatched":9,"numberReturned":1,"totalFeatures":9"#,
            r#""links":[{"rel":"next","href":"https://x.org/n"}]"#,
        ] {
            for url in [arcgis, counted, items] {
                let one = format!(r#""features":[{{"type":"Feature","properties":{{{attributes}}}}}]"#);
                assert_eq!(said(url, one), None, "{url} {attributes}");
            }
        }
        // An ArcGIS query is offered pages only in a format they can be read in.
        let query = "https://x.org/arcgis/rest/services/A/FeatureServer/2/query?where=1%3D1";
        for f in ["json", "pjson", "geojson", "pbf", "GeoJSON"] {
            assert!(pageable(&format!("{query}&f={f}")), "{f}");
        }
        for url in [query.to_string(), format!("{query}&f=html"), format!("{query}&f=kmz")] {
            assert!(!pageable(&url), "{url}");
            let note = unread_pages(&url, br#"{"exceededTransferLimit":true,"features":[]}"#).unwrap();
            assert!(!note.contains("allPages"), "{note}");
        }
    }

    #[test]
    fn any_next_link_says_a_cut_and_the_wfs_1_reader_counts_as_it_did() {
        // A next link paging wouldn't follow (another format, no address) still says more is there,
        // with no way to read it advised.
        for link in [r#"{"rel":"next","type":"text/html","href":"https://x.org/n"}"#, r#"{"rel":"next"}"#] {
            let answer = format!(r#"{{"links":[{link}],"features":[]}}"#);
            let said = unread_pages("https://x.org/collections/a/items", answer.as_bytes()).unwrap_or_else(|| panic!("{link}"));
            assert!(said.contains("one page") && !said.contains("allPages"), "{said}");
        }
        // The service path's WFS 1.x reader judges by `totalFeatures` and `MAXFEATURES` only.
        let url = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=1.1.0&TYPENAME=a&MAXFEATURES=1";
        let answer = br#"{"type":"FeatureCollection","numberMatched":1,"features":[{"id":1}]}"#.to_vec();
        let Step::Done(_, notes) = read_first(url, answer, 100, None) else { panic!("a WFS 1.x answer without a next link is done") };
        assert!(notes.iter().any(|n| n.contains("requested limit of 1 was reached")));
    }

    #[test]
    fn an_items_answer_short_of_its_matched_count_says_so_without_number_returned() {
        let items = "https://x.org/collections/a/items?f=json";
        // With no next link, paging reads no more than this answer: none is advised.
        let said = unread_pages(items, br#"{"numberMatched":3,"features":[{"id":1},{"id":2}]}"#).unwrap();
        assert!(said.contains("2 of its 3 features") && !said.contains("allPages"), "{said}");
        let linked = br#"{"numberMatched":3,"links":[{"rel":"next","href":"https://x.org/collections/a/items?offset=2"}],"features":[{"id":1},{"id":2}]}"#;
        assert!(unread_pages(items, linked).unwrap().contains("allPages"));
        // A WFS count asked for is no cut.
        let hits = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a&outputFormat=json&RESULTTYPE=hits";
        assert_eq!(unread_pages(hits, br#"{"numberMatched":5,"numberReturned":0,"features":[]}"#), None);
        assert_eq!(unread_pages(items, br#"{"numberMatched":2,"features":[{"id":1},{"id":2}]}"#), None);
        // With no features to count, nothing is claimed.
        assert_eq!(unread_pages(items, br#"{"numberMatched":3}"#), None);
    }

    #[test]
    fn partial_answers_pointed_out() {
        let url = "https://x.org/collections/a/items";
        let said = |bytes: &[u8]| answer_cut(url, bytes);
        assert!(
            said(br#"{"type":"FeatureCollection","features":[],"properties":{"exceededTransferLimit":true}}"#)
                .is_some_and(|n| n.contains("record limit"))
        );
        assert!(
            said(br#"{"type":"FeatureCollection","numberMatched": 25000, "numberReturned":10000,"features":[]}"#)
                .is_some_and(|n| n.contains("10000 of its 25000"))
        );
        assert!(said(br#"{"type":"FeatureCollection","features":[],"links":[{"rel":"next","href":"x"}]}"#).is_some());
        assert_eq!(
            said(br#"{"type":"FeatureCollection","numberMatched":3,"numberReturned":3,"features":[],"exceededTransferLimit":false}"#),
            None
        );
        assert_eq!(said(b""), None);
        // A repeated member counts by its last value, as the reader that adds the features keeps it.
        let repeated = br#"{"numberMatched":1,"features":[],"numberMatched":25,"numberReturned":1,"features":[{"id":1}]}"#;
        assert!(said(repeated).is_some_and(|n| n.contains("1 of its 25")), "{:?}", said(repeated));
        // So does a repeated flag in `properties`, in either order; an array there holds none.
        let flag = |props: &str| said(format!(r#"{{"type":"FeatureCollection","features":[],"properties":{props}}}"#).as_bytes());
        assert!(flag(r#"{"exceededTransferLimit":false,"exceededTransferLimit":true}"#).is_some_and(|n| n.contains("record limit")));
        assert_eq!(flag(r#"{"exceededTransferLimit":true,"exceededTransferLimit":false}"#), None);
        assert_eq!(flag("[true]"), None);
        // Joined pages keep the first page's `totalFeatures`: their reader says a shortfall itself.
        let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=1.1.0&TYPENAME=a&MAXFEATURES=1";
        assert_eq!(answer_cut(wfs, br#"{"totalFeatures":3,"features":[{"id":1}]}"#), None);
    }

    #[test]
    fn a_cut_gml_answer_is_judged_by_its_root() {
        let wfs = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=2.0.0&TYPENAMES=a";
        let legacy = "https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&VERSION=1.1.0&TYPENAME=a&MAXFEATURES=10";
        let root = |attributes: &str| format!(r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" {attributes}/>"#);
        let next = r#"next="https://x.org/n""#;
        let cases = [
            (wfs, r#"numberMatched="25" numberReturned="2""#.to_string(), Some("2 of its 25 features")),
            (wfs, format!(r#"numberMatched="25" numberReturned="2" {next}"#), Some("2 of its 25 features")),
            // A count written with character references is the same count.
            (wfs, r#"numberMatched="&#50;5" numberReturned="2""#.to_string(), Some("2 of its 25 features")),
            (legacy, r#"numberOfFeatures="&#x31;0""#.to_string(), Some("requested limit of 10 was reached")),
            (wfs, r#"numberMatched="2" numberReturned="2""#.to_string(), None),
            (wfs, r#"numberMatched="0" numberReturned="0""#.to_string(), None),
            (wfs, format!(r#"numberMatched="unknown" numberReturned="2" {next}"#), Some("one page")),
            (wfs, r#"numberMatched="unknown" numberReturned="2""#.to_string(), None),
            (legacy, r#"numberOfFeatures="10""#.to_string(), Some("requested limit of 10 was reached")),
            (legacy, r#"numberOfFeatures="5""#.to_string(), None),
        ];
        for (url, attributes, expected) in cases {
            let plain = root(&attributes);
            for answer in [
                plain.clone(),
                format!("<?xml version=\"1.0\"?>\n<!-- a server -->\n{plain}"),
                format!("\u{feff}<?xml version=\"1.0\"?>{plain}"),
            ] {
                for said in [unread_pages(url, answer.as_bytes()), answer_cut(url, answer.as_bytes())] {
                    match expected {
                        Some(part) => {
                            assert!(said.as_ref().is_some_and(|n| n.contains(part) && !n.contains("allPages")), "{answer}: {said:?}")
                        }
                        None => assert_eq!(said, None, "{answer}"),
                    }
                }
            }
        }
        // A root past the answer's first 64 KiB is read all the same.
        let late = format!("<?xml version=\"1.0\"?><!--{}-->{}", "x".repeat(200 * 1024), root(r#"numberMatched="25" numberReturned="2""#));
        assert!(unread_pages(wfs, late.as_bytes()).is_some_and(|n| n.contains("2 of its 25 features")));
        assert!(answer_cut(wfs, late.as_bytes()).is_some());
        // Another root, broken XML and an address that asks no service say nothing.
        for answer in [r#"<other numberMatched="25" numberReturned="2"/>"#, "<wfs:FeatureCollection numberMatched=", "<", "<!--"] {
            assert_eq!(unread_pages(wfs, answer.as_bytes()), None, "{answer}");
        }
        let cut = root(r#"numberMatched="25" numberReturned="2""#);
        assert_eq!(unread_pages("https://x.org/a.gml", cut.as_bytes()), None);
        assert_eq!(unread_pages(&format!("{wfs}&RESULTTYPE=hits"), cut.as_bytes()), None);
        assert_eq!(answer_cut(&format!("{wfs}&RESULTTYPE=hits"), cut.as_bytes()), None);
    }

    /// A WFS server can cap a page without linking to the next one (#1262).
    #[test]
    fn wfs_pages_without_next_links_are_read_completely() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"type":"FeatureCollection","features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;
        let (joined, note) = join_pages(url, first.to_vec(), 100, |next| {
            if query_value(next, "RESULTTYPE").is_some_and(|v| v.eq_ignore_ascii_case("hits")) {
                Ok(br#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" numberMatched="3" numberReturned="0"/>"#.to_vec())
            } else {
                assert_eq!(query_value(next, "STARTINDEX"), Some("2"));
                Ok(br#"{"type":"FeatureCollection","features":[{"id":"roads.3"}]}"#.to_vec())
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 3);
        assert_eq!(note, None);
    }

    const WFS_SORT_SCHEMA: &[u8] = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
        <xsd:complexType name="roadsType"><xsd:sequence>
           <xsd:element name="record_number" type="xsd:string" nillable="false"/>
           <xsd:element name="label" type="xsd:string" minOccurs="0"/>
        </xsd:sequence></xsd:complexType>
        <xsd:element name="roads" type="roadsType"/>
    </xsd:schema>"#;

    /// A feature description with space or a byte order mark before its root is read as one
    /// without: the retry in sort order still runs.
    #[test]
    fn a_wfs_schema_with_leading_space_still_sorts_the_retry() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.tmp-9","properties":{"record_number":"9"}},{"id":"roads.tmp-2","properties":{"record_number":"2"}}]}"#;
        for lead in ["\n  ", "\u{feff}", "\u{feff}\n "] {
            let spaced = [lead.as_bytes(), WFS_SORT_SCHEMA].concat();
            let sorted_first = br#"{"features":[{"id":"roads.tmp-1","properties":{"record_number":1}},{"id":"roads.tmp-2","properties":{"record_number":2}}]}"#;
            let sorted_next = br#"{"features":[{"id":"roads.tmp-9","properties":{"record_number":3}}]}"#;
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
                match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                    (Some("DescribeFeatureType"), None, None) => Ok(spaced.clone()),
                    (_, None, None) => Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec()),
                    (_, Some("2"), None) => Err("http status: 400".into()),
                    (_, Some("0"), Some("record_number")) => Ok(sorted_first.to_vec()),
                    (_, Some("2"), Some("record_number")) => Ok(sorted_next.to_vec()),
                    _ => panic!("unexpected request: {next}"),
                }
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["roads.tmp-1", "roads.tmp-2", "roads.tmp-9"], "{lead:?}: {note:?}");
            assert_eq!(note, None);
        }
    }

    /// A server without a natural order needs the same explicit sort from offset zero onward.
    #[test]
    fn wfs_restarts_rejected_offset_pages_in_schema_order() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.tmp-9","properties":{"record_number":"9"}},{"id":"roads.tmp-2","properties":{"record_number":"2"}}]}"#;
        enum Outcome {
            Complete,
            StopAtBoundary,
            KeepOriginal,
        }
        use Outcome::*;
        for (end, next_key, outcome) in [
            ("2", "3", Complete),
            ("2", "2.0", StopAtBoundary),
            ("2", r#""2""#, StopAtBoundary),
            (r#""2""#, "2.0", StopAtBoundary),
            (r#""É""#, r#""é""#, KeepOriginal),
            (r#""e""#, r#""é""#, StopAtBoundary),
            (r#""é""#, r#""e\u0301""#, KeepOriginal),
            (r#""ss""#, r#""ß""#, StopAtBoundary),
            (r#""i""#, r#""İ""#, StopAtBoundary),
            (r#""a""#, r#""ａ""#, StopAtBoundary),
            (r#""a""#, r#""a\u0000""#, StopAtBoundary),
            (r#""a""#, r#"" a""#, StopAtBoundary),
            (r#""ab""#, r#""a-b""#, StopAtBoundary),
            (r#""a010b""#, r#""A10B""#, StopAtBoundary),
            (r#""a00b""#, r#""a0b""#, StopAtBoundary),
            (r#""a""#, r#""A ""#, StopAtBoundary),
            ("9007199254740992", "9007199254740993.0", Complete),
            ("9007199254740993", "9.007199254740993E15", StopAtBoundary),
        ] {
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
                let offset = query_value(next, "STARTINDEX");
                let order = query_value(next, "SORTBY");
                match (query_value(next, "REQUEST"), offset, order) {
                    (Some("DescribeFeatureType"), None, None) => Ok(WFS_SORT_SCHEMA.to_vec()),
                    (_, None, None) => Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec()),
                    (_, Some("2"), None) => Err("http status: 400".into()),
                    (_, Some("0"), Some("record_number")) => Ok(format!(
                        r#"{{"features":[{{"id":"roads.tmp-1","properties":{{"record_number":1}}}},{{"id":"roads.tmp-2","properties":{{"record_number":{end}}}}}]}}"#
                    ).into_bytes()),
                    (_, Some("2"), Some("record_number")) => Ok(format!(
                        r#"{{"features":[{{"id":"roads.tmp-9","properties":{{"record_number":{next_key}}}}}]}}"#
                    ).into_bytes()),
                    _ => panic!("unexpected request: {next}"),
                }
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            match outcome {
                Complete => {
                    assert_eq!(ids, ["roads.tmp-1", "roads.tmp-2", "roads.tmp-9"], "{end} / {next_key}");
                    assert_eq!(note, None);
                }
                StopAtBoundary => {
                    assert_eq!(ids, ["roads.tmp-1", "roads.tmp-2"], "{end} / {next_key}");
                    let note = note.unwrap();
                    assert!(note.contains("2 of 3 WFS features read") && note.contains("repeated sort value"), "{note}");
                }
                KeepOriginal => {
                    assert_eq!(ids, ["roads.tmp-9", "roads.tmp-2"], "{end} / {next_key}");
                    let note = note.unwrap();
                    assert!(
                        note.contains("2 of 3 WFS features read")
                            && note.contains("first sorted page had a missing or unusable sort value"),
                        "{note}"
                    );
                }
            }
        }
    }

    /// A failed description or unusable replacement leaves the original rows and explains the short read.
    #[test]
    fn wfs_failed_sorted_restart_keeps_original_features() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.9"},{"id":"roads.2"},{"id":"roads.2"}]}"#;
        for (description_error, sorted_page, why) in [
            (Some("the request timed out"), Ok(""), "the feature description couldn't be read (the request timed out)"),
            (None, Err("http status: 500"), "the first sorted page couldn't be read (http status: 500)"),
            (None, Ok("[]"), "the first sorted page isn't a feature collection"),
            (None, Ok(r#"{"features":[{"id":"roads.1","properties":{}}]}"#), "the first sorted page had a missing or unusable sort value"),
            (
                None,
                Ok(
                    r#"{"features":[{"id":"roads.1","properties":{"record_number":"a"}},{"id":"roads.2","properties":{"record_number":"É"}}]}"#,
                ),
                "the first sorted page had a missing or unusable sort value",
            ),
            (
                None,
                Err("cannot read https://wfs.example.org/private-path"),
                "the first sorted page couldn't be read (its cause isn't shown, as it holds the address);",
            ),
        ] {
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
                match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                    (Some("DescribeFeatureType"), None, None) => {
                        description_error.map_or_else(|| Ok(WFS_SORT_SCHEMA.to_vec()), |e| Err(e.into()))
                    }
                    (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                    (_, Some("3"), None) => Err("http status: 400: no natural order".into()),
                    (_, Some("0"), Some("record_number")) if description_error.is_none() => {
                        sorted_page.map(|body| body.as_bytes().to_vec()).map_err(str::to_owned)
                    }
                    _ => panic!("unexpected request: {next}"),
                }
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["roads.9", "roads.2"], "{why}");
            let note = note.unwrap();
            assert!(note.contains("2 of 4 WFS features read"), "{note}");
            assert!(note.contains(why), "{note}");
            assert!(note.contains("the page after feature 2 couldn't be read (http status: 400: no natural order)"), "{note}");
            assert!(!note.contains("private-path"), "{note}");
        }
    }

    /// A sorted restart cannot trade an accumulated prefix for a shorter partial read.
    #[test]
    fn wfs_sorted_restart_preserves_the_original_row_count() {
        const URL: &str = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        for (pages, count, sorted_count, later_error) in [
            (8, 1_000, 1_000, None),
            (8, 1_000, 1_000, Some("HTTP 400")),
            (1, 60_000, 50_000, None),
            (1, 1_000, 10, Some("HTTP 500")),
            (1, 1_000, 1_000, Some("cancelled while it was read")),
        ] {
            let original = pages * count;
            let mut asked = Vec::new();
            let (bytes, notes) = super::join_pages(URL, 100_000, |url| {
                let param = |key| query_value(url, key);
                if param("REQUEST") == Some("DescribeFeatureType") {
                    return Ok(WFS_SORT_SCHEMA.to_vec());
                }
                if param("RESULTTYPE") == Some("hits") {
                    return Ok(br#"<FeatureCollection numberMatched="90000"/>"#.to_vec());
                }
                let (start, size, source) = if let Some(offset) = param("STARTINDEX") {
                    if param("SORTBY").is_none() {
                        assert_eq!(offset.parse::<usize>().unwrap(), original);
                        return Err("HTTP 400".into());
                    }
                    asked.push((offset.parse::<usize>().unwrap(), param("COUNT").unwrap().parse::<usize>().unwrap()));
                    if offset != "0"
                        && let Some(error) = later_error
                    {
                        return Err(error.into());
                    }
                    (offset.parse::<usize>().unwrap(), sorted_count, "sorted")
                } else {
                    (param("cursor").map_or(0, |v| v.parse().unwrap()), count, "original")
                };
                let features: Vec<_> = (start..start + size)
                    .map(|id| serde_json::json!({"id": format!("{source}.{id}"), "properties":{"record_number":"same"}}))
                    .collect();
                let mut body = serde_json::json!({"features":features});
                if source == "original" && start + size < original {
                    body["links"] = serde_json::json!([{"rel":"next","href":format!("{URL}&cursor={}",start + size)}]);
                }
                Ok(body.to_string().into_bytes())
            })
            .unwrap();
            let replaced = sorted_count == original;
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let features = doc["features"].as_array().unwrap();
            assert_eq!(features.len(), original, "{pages} x {count}, sorted {sorted_count}, {later_error:?}");
            assert_eq!(features[0]["id"], if replaced { "sorted.0" } else { "original.0" });
            assert_eq!(asked[0], (0, original.min(50_000)));
            assert_eq!(notes.len(), 1, "{notes:?}");
            let note = &notes[0];
            assert!(note.contains(&format!("{original} of 90000 WFS features read")), "{note:?}");
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            if replaced {
                assert_eq!(asked.len(), 2);
                assert!(note.contains("cancelled while it was read"), "{note:?}");
            } else {
                assert_eq!(asked.len(), 1);
                assert!(note.contains("the first sorted page returned only"), "{note:?}");
            }
        }
    }

    /// Compare the rows after deduplication on both sides of the replacement.
    #[test]
    fn wfs_sorted_restart_counts_distinct_service_ids() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        let first = br#"{"features":[{"id":"old.1"},{"id":"old.1"}]}"#.to_vec();
        for new in [["new.1", "new.1"], ["new.1", "new.2"]] {
            let (bytes, notes) = super::join_pages(url, 4, |next| {
                match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "cursor")) {
                    (Some("DescribeFeatureType"), None, _) => Ok(WFS_SORT_SCHEMA.to_vec()),
                    (_, None, Some("2")) => Ok(br#"{"features":[{"id":"old.2"}]}"#.to_vec()),
                    (_, None, _) if query_value(next, "RESULTTYPE") == Some("hits") => {
                        Ok(br#"<FeatureCollection numberMatched="5"/>"#.to_vec())
                    }
                    (_, None, _) => {
                        let mut body: serde_json::Value = serde_json::from_slice(&first).unwrap();
                        body["links"] = serde_json::json!([{"rel":"next","href":format!("{url}&cursor=2")}]);
                        Ok(body.to_string().into_bytes())
                    }
                    (_, Some("3"), _) => Err("HTTP 400".into()),
                    (_, Some("0"), _) => Ok(serde_json::json!({"features":[
                        {"id":new[0],"properties":{"record_number":"a"}},
                        {"id":new[1],"properties":{"record_number":"b"}}
                    ]})
                    .to_string()
                    .into_bytes()),
                    (_, Some("2"), _) if new[0] != new[1] => Ok(br#"{"features":[
                    {"id":"new.2","properties":{"record_number":"c"}},
                    {"id":"new.3","properties":{"record_number":"d"}}
                ]}"#
                    .to_vec()),
                    (_, Some("2"), _) => Err("HTTP 400".into()),
                    _ => panic!("unexpected request: {next}"),
                }
            })
            .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            assert_eq!(notes.len(), 1, "{notes:?}");
            let note = &notes[0];
            if new[0] == new[1] {
                assert_eq!(ids, ["old.1", "old.2"]);
                assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
                assert!(note.contains("the first sorted page returned only 1 distinct feature"), "{note:?}");
            } else {
                assert_eq!(ids, ["new.1", "new.2", "new.3"]);
                assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit), "{note:?}");
                assert!(note.contains("paging row limit"), "{note:?}");
            }
            assert!(note.contains("1 repeated service-id rows ignored"), "{note:?}");
        }
    }

    #[test]
    fn wfs_unreadable_schema_has_its_own_notice() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        let first = br#"{"features":[{"id":"roads.1"}]}"#;
        let too_many_nodes = format!("<schema>{}</schema>", "<element/>".repeat(4096));
        for schema in ["<schema", &too_many_nodes] {
            let (bytes, note) =
                join_pages(url, first.to_vec(), 100, |next| match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX")) {
                    (Some("DescribeFeatureType"), None) => Ok(schema.as_bytes().to_vec()),
                    (_, None) => Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec()),
                    (_, Some("1")) => Err("HTTP 400".into()),
                    _ => panic!("unexpected request: {next}"),
                });
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"], serde_json::json!([{"id":"roads.1"}]));
            let note = note.unwrap();
            assert!(
                note.contains("1 of 2 WFS features read") && note.contains("the feature description couldn't be parsed or is too large"),
                "{note}"
            );
        }
    }

    /// Authentication and transport failures on the first offset end the read without asking for the schema.
    #[test]
    fn wfs_does_not_retry_unrelated_offset_failures() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.1"}]}"#;
        for (error, why) in [
            ("http status: 401", " (http status: 401)"),
            ("http status: 500", " (http status: 500)"),
            ("http status: 500: https://wfs.example.org/private-path", " (HTTP 500)"),
            ("the request timed out", " (the request timed out)"),
            ("cannot read https://wfs.example.org/private-path", HIDDEN_CAUSE),
            ("https://wfs.example.org/private-path: that address is never fetched", " (that address is never fetched)"),
        ] {
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
                if query_value(next, "RESULTTYPE") == Some("hits") {
                    return Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec());
                }
                assert_eq!(query_value(next, "REQUEST"), Some("GetFeature"));
                assert_eq!(query_value(next, "STARTINDEX"), Some("1"));
                assert_eq!(query_value(next, "SORTBY"), None);
                Err(error.into())
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(doc["features"], serde_json::json!([{"id":"roads.1"}]));
            let note = note.unwrap();
            assert!(note.contains(&format!("1 of 2 WFS features read: the page after feature 1 couldn't be read{why};")), "{note}");
        }
    }

    #[test]
    fn wfs_address_bearing_page_errors_keep_only_fixed_reasons() {
        for (text, reason) in [
            (
                "the browser couldn't reach it (offline, blocked by a browser extension or the network, or the server doesn't accept requests from web pages): the authenticated request failed",
                "the browser couldn't reach it",
            ),
            ("nothing came in 15 seconds", "nothing came in"),
            ("larger than 6000 bytes", "larger than"),
            ("the pages timed out", "the pages timed out"),
            ("the address has spaces in it", "the address has spaces in it"),
            ("only http:// and https:// addresses are fetched", "only http:// and https:// addresses are fetched"),
            ("a redirect from https to http", "a redirect from https to http"),
            ("that address is never fetched", "that address is never fetched"),
            ("a document on the web can't point into the local network", "a document on the web can't point into the local network"),
        ] {
            let error = crate::diagnostics::message_with_address("https://example.invalid/private-path?token=synthetic", text);
            assert_eq!(page_error_detail(&error), format!(" ({reason})"), "{text}");
            assert_eq!(page_error_detail(&format!("untrusted prefix {error}")), format!(" ({reason})"));
        }
        // A browser fetch's timer leads with the network code (#4972): the reason is said without it.
        let coded = crate::error::ErrorCode::NetworkTimeout
            .message(crate::diagnostics::message_with_address("https://example.invalid/private-path", "nothing came in 30 seconds"));
        assert_eq!(page_error_detail(&coded), " (nothing came in)");
        let coded = crate::error::ErrorCode::NetworkTimeout.message("nothing came in 30 seconds");
        assert_eq!(page_error_detail(&coded), " (nothing came in 30 seconds)");
        // A cause that holds the address: that there is one is said, never the address.
        let hidden = page_error_detail("https://example.invalid/private-path: other text");
        assert_eq!(hidden, HIDDEN_CAUSE);
        assert!(!hidden.contains("example.invalid") && !hidden.contains("private-path"), "{hidden}");
    }

    /// The caller's sort stays in the feature requests, and hits never add an inferred sort.
    #[test]
    fn wfs_page_url_preserves_the_callers_sort_and_selection() {
        let url = "https://x.org/wfs?REQUEST=GetFeature&soRtBy=NAME%20D&COUNT=50000&OUTPUTFORMAT=json&BBOX=1,2,3,4&token=t";
        let page = wfs_page_url(url, Some(42), 3, Some("record_number"));
        assert_eq!(
            page,
            "https://x.org/wfs?REQUEST=GetFeature&soRtBy=NAME%20D&OUTPUTFORMAT=json&BBOX=1,2,3,4&token=t&STARTINDEX=42&COUNT=3"
        );
        let hit = wfs_page_url(url, None, 0, Some("record_number"));
        assert_eq!(hit, "https://x.org/wfs?REQUEST=GetFeature&soRtBy=NAME%20D&BBOX=1,2,3,4&token=t&RESULTTYPE=hits");
    }

    /// A rejected offset with no unambiguous sort field returns the original first page.
    #[test]
    fn wfs_offset_sort_without_a_key_keeps_the_original_read() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=ns:roads&COUNT=50000&OUTPUTFORMAT=json&BBOX=1,2,3,4&map=roads";
        let first = br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
            if query_value(next, "REQUEST") == Some("DescribeFeatureType") {
                assert_eq!(query_value(next, "TYPENAMES"), Some("ns:roads"));
                assert_eq!(query_value(next, "map"), Some("roads"));
                assert!(query_value(next, "BBOX").is_none());
                assert!(query_value(next, "OUTPUTFORMAT").is_none());
                return Ok(br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
                    <xsd:element name="roads"><xsd:complexType><xsd:sequence>
                        <xsd:element name="road_name" type="xsd:string"/>
                        <xsd:element name="road_type" type="xsd:string"/>
                    </xsd:sequence></xsd:complexType></xsd:element>
                </xsd:schema>"#
                    .to_vec());
            }
            assert_eq!(query_value(next, "BBOX"), Some("1,2,3,4"));
            assert!(query_value(next, "SORTBY").is_none());
            if query_value(next, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec())
            } else {
                assert_eq!(query_value(next, "STARTINDEX"), Some("2"));
                Err("HTTP 400".into())
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"], serde_json::from_slice::<serde_json::Value>(first).unwrap()["features"]);
        let note = note.unwrap();
        assert!(note.contains("2 of 3 WFS features read") && note.contains("HTTP 400") && note.contains("no usable sort key"), "{note}");
    }

    /// Explicit count windows, below and above the generated request size, do not fetch more.
    #[test]
    fn wfs_explicit_count_windows_do_not_page() {
        let first = br#"{"features":[{"id":1},{"id":2}]}"#;
        let mut requests = Vec::new();
        for count in [2, FEATURE_LIMIT + 1] {
            let url = format!("https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&COUNT={count}");
            let mut calls = 0;
            let _ = join_pages(&url, first.to_vec(), 100, |_| {
                calls += 1;
                Err("no extra request expected".into())
            });
            requests.push(calls);
        }
        assert_eq!(requests, [0, 0]);
    }

    /// A total reported only by an intermediate linked page remains evidence of a short read.
    #[test]
    fn wfs_legacy_intermediate_total_is_not_forgotten() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=50000";
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |u| {
            if query_value(u, "page") == Some("2") {
                Ok(br#"{"features":[{"id":2}],"totalFeatures":4,"links":[{"rel":"next","href":"?page=3"}]}"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":3}]}"#.to_vec())
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        assert!(note.unwrap().contains("3 of 4 WFS features read"));
    }

    /// Exhausted legacy links report a known shortfall, while a matching total stays clean.
    #[test]
    fn wfs_legacy_linked_total_is_not_silent() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=50000";
        for total in [3, 2] {
            let first = serde_json::to_vec(&serde_json::json!({
                "features": [{"id": 1}], "totalFeatures": total,
                "links": [{"rel": "next", "href": "?page=2"}]
            }))
            .unwrap();
            let (bytes, note) = join_pages(url, first, 100, |_| Ok(br#"{"features":[{"id":2}]}"#.to_vec()));
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 2);
            if total == 3 {
                assert!(note.unwrap().contains("2 of 3 WFS features read"));
            } else {
                assert_eq!(note, None);
            }
        }
    }

    /// A matching legacy WFS total confirms completeness even at the requested cap.
    #[test]
    fn wfs_legacy_matching_total_at_cap_is_complete() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=2";
        let first = br#"{"features":[{"id":1},{"id":2}],"totalFeatures":2}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |_| panic!("legacy WFS has no offset paging"));
        assert_eq!(bytes, first);
        assert_eq!(note, None);
    }

    /// A reported legacy WFS total exposes truncation below the requested cap.
    #[test]
    fn wfs_legacy_reported_total_is_not_silent() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=50000";
        let first = br#"{"features":[{"id":1},{"id":2}],"totalFeatures":3}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |_| panic!("legacy WFS has no offset paging"));
        assert_eq!(bytes, first);
        let note = note.unwrap();
        assert!(note.contains("2 of 3 WFS features read"));
        assert!(note.contains("incomplete"));
        let complete = br#"{"features":[{"id":1},{"id":2}],"totalFeatures":2}"#;
        let (bytes, note) = join_pages(url, complete.to_vec(), 100, |_| panic!("legacy WFS has no offset paging"));
        assert_eq!(bytes, complete);
        assert_eq!(note, None);
    }

    /// Legacy WFS at its requested cap warns, while a shorter response stays clean.
    #[test]
    fn wfs_legacy_requested_cap_is_not_silent() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=2";
        let first = br#"{"features":[{"id":1,"properties":{"next":null}},{"id":2}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |_| panic!("legacy WFS has no offset paging"));
        assert_eq!(bytes, first);
        assert!(note.unwrap().contains("2"));
        let short = br#"{"features":[{"id":1}]}"#;
        let (bytes, note) = join_pages(url, short.to_vec(), 100, |_| panic!("legacy WFS has no offset paging"));
        assert_eq!(bytes, short);
        assert_eq!(note, None);
    }

    /// A WFS next-link chain still checks its total when the final link disappears.
    #[test]
    fn wfs_linked_pages_check_the_final_total() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let first = br#"{"features":[{"id":1}],"numberMatched":3,"links":[{"rel":"next","href":"?page=2"}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |u| {
            if query_value(u, "RESULTTYPE").is_some() {
                Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec())
            } else if query_value(u, "STARTINDEX") == Some("2") {
                Ok(br#"{"features":[{"id":3}]}"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":2}],"numberMatched":3}"#.to_vec())
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 3);
        assert_eq!(note, None);
    }

    /// Numeric service IDs beyond u64 stay distinct across pages.
    #[test]
    fn wfs_large_numeric_ids_remain_distinct() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let first = br#"{"features":[{"id":12345678901234567890123}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |u| {
            if query_value(u, "RESULTTYPE").is_some() {
                Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":12345678901234567890124}]}"#.to_vec())
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 2);
        assert_eq!(note, None);
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("12345678901234567890123") && text.contains("12345678901234567890124"));
    }

    /// Identical ID-less page starts do not imply that the entire page was repeated.
    #[test]
    fn wfs_idless_pages_with_matching_starts_continue() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let first = br#"{"features":[{"properties":{"n":0}},{"properties":{"n":1}}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |u| match query_value(u, "STARTINDEX") {
            Some("2") => Ok(br#"{"features":[{"properties":{"n":0}},{"properties":{"n":2}}]}"#.to_vec()),
            Some("4") => Ok(br#"{"features":[{"properties":{"n":0}},{"properties":{"n":3}}]}"#.to_vec()),
            _ => Ok(br#"<FeatureCollection numberMatched="6"/>"#.to_vec()),
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 6);
        let note = note.unwrap();
        assert!(note.contains("possible overlap"));
        assert!(!note.contains("rest aren't read"));
    }

    /// Removing a repeated service id remains visible even when the unique total matches.
    #[test]
    fn wfs_duplicate_ids_are_counted_when_the_total_matches() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let first = br#"{"features":[{"id":1},{"id":2}]}"#;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |u| {
            if query_value(u, "RESULTTYPE").is_some() {
                Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":2},{"id":3},{"id":4}]}"#.to_vec())
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 4);
        assert!(note.unwrap().contains("1 repeated service-id row"));
    }

    #[test]
    fn wfs_review_exact_limit_can_be_complete() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let page = |rows: serde_json::Value| serde_json::to_vec(&serde_json::json!({"features": rows})).unwrap();
        let first = page(serde_json::json!([{"id": 1}, {"id": 2}]));
        let (bytes, note) = join_pages(url, first.clone(), 2, |_| Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec()));
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 2);
        assert_eq!(note, None);
    }

    #[test]
    fn wfs_review_padded_total_continues_paging() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let page = |rows: serde_json::Value| serde_json::to_vec(&serde_json::json!({"features": rows})).unwrap();
        let first = page(serde_json::json!([{"id": 1}, {"id": 2}]));
        let (bytes, note) = join_pages(url, first, 100, |u| {
            if query_value(u, "RESULTTYPE").is_some() {
                Ok(br#"<FeatureCollection numberMatched=" 3 "/>"#.to_vec())
            } else {
                Ok(page(serde_json::json!([{"id": 3}])))
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        assert_eq!(note, None);
    }

    #[test]
    fn wfs_review_idless_overlap_reports_uncertainty() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let page = |rows: serde_json::Value| serde_json::to_vec(&serde_json::json!({"features": rows})).unwrap();
        let first = page(serde_json::json!([{"properties": {"n": 1}}, {"id": 2}]));
        let (bytes, note) = join_pages(url, first, 100, |u| match query_value(u, "STARTINDEX") {
            Some("2") => Ok(page(serde_json::json!([{"id": 3}, {"id": 4}]))),
            Some("4") => Ok(page(serde_json::json!([{"id": 5}, {"properties": {"n": 1}}]))),
            _ => Ok(br#"<FeatureCollection numberMatched="6"/>"#.to_vec()),
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 6);
        assert!(note.unwrap().contains("possible overlap"));
    }

    #[test]
    fn wfs_review_mixed_repeat_keeps_new_identified_rows() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let page = |rows: serde_json::Value| serde_json::to_vec(&serde_json::json!({"features": rows})).unwrap();
        let first = page(serde_json::json!([{"id": 1}, {"properties": {"n": 2}}]));
        let (bytes, note) = join_pages(url, first, 100, |u| {
            if query_value(u, "RESULTTYPE").is_some() {
                Ok(br#"<FeatureCollection numberMatched="5"/>"#.to_vec())
            } else {
                Ok(page(serde_json::json!([{"id": 1}, {"properties": {"n": 2}}, {"id": 3}])))
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(doc["features"].as_array().unwrap().iter().any(|f| f["id"] == 3));
        assert_eq!(doc["features"].as_array().unwrap().len(), 4);
        assert!(note.is_some());
    }

    /// Paging preserves the selection query and reports each way a service can stop short.
    #[test]
    fn wfs_paging_keeps_filters_and_reports_incomplete_reads() {
        let url = "https://wfs.example.org/wfs?service=wfs&version=2.0.0&request=GetFeature&typeNames=roads&outputFormat=json&count=50000&BBOX=1,2,3,4&token=t";
        let first = br#"{"type":"FeatureCollection","features":[{"id":1},{"id":2}]}"#;
        let hits = br#"<FeatureCollection numberMatched="4"/>"#;
        let count = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["features"].as_array().unwrap().len();
        let mut calls = 0;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
            calls += 1;
            assert_eq!(query_value(next, "BBOX"), Some("1,2,3,4"));
            assert_eq!(query_value(next, "token"), Some("t"));
            if calls == 1 {
                assert_eq!(query_value(next, "RESULTTYPE"), Some("hits"));
                assert!(query_value(next, "OUTPUTFORMAT").is_none());
                Ok(hits.to_vec())
            } else {
                assert_eq!(query_value(next, "STARTINDEX"), Some("2"));
                assert_eq!(query_value(next, "COUNT"), Some("2"));
                assert_eq!(query_value(next, "OUTPUTFORMAT"), Some("json"));
                Ok(br#"{"features":[{"id":3},{"id":4}]}"#.to_vec())
            }
        });
        assert_eq!((count(&bytes), note, calls), (4, None, 2));
        for answer in
            [Err("timeout".into()), Ok(b"<ExceptionReport/>".to_vec()), Ok(br#"<FeatureCollection numberMatched="unknown"/>"#.to_vec())]
        {
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |_| answer.clone());
            assert_eq!(count(&bytes), 2);
            let note = note.unwrap();
            assert!(note.contains("incomplete"));
            // The failed request's reason is kept.
            assert_eq!(note.contains("(timeout)"), answer.is_err(), "{note}");
        }
        // A credential in the failed request's address isn't repeated in the notice.
        {
            let failed = Err::<Vec<u8>, String>("error sending request for url (https://x.test/wfs?token=abc123)".to_string());
            let (_, note) = join_pages(url, first.to_vec(), 100, |_| failed.clone());
            let note = note.unwrap();
            assert!(note.contains("incomplete") && !note.contains("abc123"), "{note}");
        }
        for (last, expected_calls) in [
            (Err("timeout".into()), 2),
            (Ok(br#"{"features":[]}"#.to_vec()), 2),
            // Duplicate-only and partially overlapping unsorted pages short of matched trigger DescribeFeatureType.
            (Ok(first.to_vec()), 3),
            (Ok(br#"{"features":[{"id":2},{"id":3}]}"#.to_vec()), 3),
        ] {
            let mut calls = 0;
            let (bytes, note) = join_pages(url, first.to_vec(), 100, |_| {
                calls += 1;
                if calls == 1 { Ok(hits.to_vec()) } else { last.clone() }
            });
            let n = count(&bytes);
            assert!((2..=3).contains(&n));
            assert!(note.unwrap().contains("of 4 WFS features read"));
            assert_eq!(calls, expected_calls);
        }
        let mut calls = 0;
        let (bytes, note) = join_pages(url, first.to_vec(), 3, |_| {
            calls += 1;
            if calls == 1 { Ok(hits.to_vec()) } else { Ok(br#"{"features":[{"id":3},{"id":4}]}"#.to_vec()) }
        });
        assert_eq!(count(&bytes), 3);
        let note = note.unwrap();
        assert!(note.contains("the first 3 of 4 WFS features are read"), "{note}");
        assert!(!note.contains("WFS features read:"), "{note}");
        let (bytes, note) = join_pages(url, first.to_vec(), 1, |_| panic!("limit checked before hits"));
        assert_eq!(count(&bytes), 1);
        let note = note.unwrap();
        assert!(note.contains("first 1"), "{note}");
        assert!(!note.contains("WFS features read:"), "{note}");
        for suffix in ["&STARTINDEX=0", "&RESULTTYPE=hits"] {
            let (bytes, note) =
                join_pages(&format!("{url}{suffix}"), first.to_vec(), 100, |_| panic!("explicit request must stay unchanged"));
            assert_eq!((bytes, note), (first.to_vec(), None));
        }
    }

    /// Overlapping unsorted WFS pages trigger one ordered second pass using an optional schema
    /// property when no unique required candidate exists, completing cleanly without duplicates.
    #[test]
    fn wfs_overlap_second_pass_completes_with_optional_schema_key() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let schema = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:gml="http://www.opengis.net/gml/3.2">
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="geom" type="gml:MultiSurfacePropertyType" minOccurs="1" maxOccurs="1"/>
                <xsd:element name="tags" type="xsd:string" maxOccurs="unbounded"/>
                <xsd:element name="label" type="xsd:string" minOccurs="0" maxOccurs="1" nillable="true"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;
        let first = br#"{"features":[{"id":"roads.1","properties":{"label":"same"}},{"id":"roads.2","properties":{"label":"same"}}]}"#;
        let mut saw_describe = false;
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => {
                    saw_describe = true;
                    Ok(schema.to_vec())
                }
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => {
                    Ok(br#"{"features":[{"id":"roads.2","properties":{"label":"same"}},{"id":"roads.3","properties":{"label":"same"}}]}"#
                        .to_vec())
                }
                // Second pass: no boundary-value check (all keys equal / null), id-less rows skipped.
                (_, Some("0"), Some("label")) => {
                    Ok(br#"{"features":[{"id":"roads.1","properties":{"label":"same"}},{"properties":{"label":"same"}}]}"#.to_vec())
                }
                (_, Some("2"), Some("label")) => {
                    Ok(br#"{"features":[{"id":"roads.3","properties":{"label":null}},{"id":"roads.4","properties":{}}]}"#.to_vec())
                }
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert!(saw_describe);
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2", "roads.3", "roads.4"]);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert_eq!(note.text, "1 repeated service-id rows ignored");

        // Ends immediately as soon as held rows reach matched (doesn't fetch later pages).
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.4"},{"id":"roads.1"}]}"#.to_vec()),
                _ => panic!("unexpected request after reaching matched: {next}"),
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2", "roads.3", "roads.4"]);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert_eq!(note.text, "1 repeated service-id rows ignored");

        // Respects max during the second pass.
        let (bytes, note) = join_pages(url, first.to_vec(), 4, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="5"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.4"},{"id":"roads.5"}]}"#.to_vec()),
                _ => panic!("unexpected request past max: {next}"),
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 4);
        assert!(note.unwrap().contains("the first 4 of 5 WFS features are read"));

        // Duplicate-only unsorted offset page ([1, 2] repeated at offset 2) triggers ordered recovery too.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(first.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#.to_vec()),
                (_, Some("2"), Some("label")) => Ok(br#"{"features":[{"id":"roads.3"},{"id":"roads.4"}]}"#.to_vec()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2", "roads.3", "roads.4"]);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert_eq!(note.text, "2 repeated service-id rows ignored");
    }

    /// A failed or incomplete second pass keeps every first-pass row, reports the final count,
    /// loss code and reason without leaking addresses, bounds its requests, and never runs a third pass.
    #[test]
    fn wfs_overlap_second_pass_failures_keep_first_pass_rows_and_report_why() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let schema = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="label" type="xsd:string" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;
        let first = br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;

        // HTTP 500 on the second page of the second pass; first sorted page's new row is kept.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="6"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("4"), None) => Ok(br#"{"features":[{"id":"roads.3"},{"id":"roads.4"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.1"},{"id":"roads.5"}]}"#.to_vec()),
                (_, Some("2"), Some("label")) => Err("http status: 500: https://wfs.example.org/secret-path?token=xyz".into()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2", "roads.3", "roads.4", "roads.5"]);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.text.contains("5 of 6 WFS features read"), "{note:?}");
        assert!(note.text.contains("ordered by label") && note.text.contains("HTTP 500"), "{note:?}");
        assert!(!note.text.contains("secret-path") && !note.text.contains("xyz") && !note.text.contains("may be incomplete"), "{note:?}");

        // Non-feature-collection page on the second pass.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(b"[]".to_vec()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("3 of 4 WFS features read")
                && note.text.contains("ordered by label")
                && !note.text.contains("may be incomplete"),
            "{note:?}"
        );

        // Schema unreadable (fetch error with address, and broken XML).
        for (schema_res, expected) in [
            (Err("cannot read https://wfs.example.org/private-schema".into()), HIDDEN_CAUSE),
            (Ok(b"<schema".to_vec()), "couldn't be parsed"),
        ] {
            let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
                match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                    (Some("DescribeFeatureType"), None, None) => schema_res.clone(),
                    (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                    (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                    _ => panic!("unexpected request: {next}"),
                }
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["roads.1", "roads.2", "roads.3"]);
            let note = note.unwrap();
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            assert!(note.text.contains("3 of 4 WFS features read") && note.text.contains(expected), "{note:?}");
            assert!(!note.text.contains("private-schema") && !note.text.contains("may be incomplete"), "{note:?}");
        }

        // Sort refused with HTTP 400 on the second pass.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Err("http status: 400".into()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(doc["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("3 of 4 WFS features read")
                && note.text.contains("ordered by label")
                && note.text.contains("400")
                && !note.text.contains("may be incomplete"),
            "{note:?}"
        );

        // Still missing rows after reading all offsets, an empty page, or a repeated previous page.
        for (page0, page1, expected) in [
            (
                r#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#,
                r#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#,
                "didn't find the rest",
            ),
            (r#"{"features":[]}"#, "", "empty"),
            (r#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#, r#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#, "repeated"),
        ] {
            let mut second_pass_calls = 0usize;
            let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
                match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                    (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                    (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                    (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                    (_, Some("0"), Some("label")) => {
                        second_pass_calls += 1;
                        Ok(page0.as_bytes().to_vec())
                    }
                    (_, Some("2"), Some("label")) => {
                        second_pass_calls += 1;
                        Ok(page1.as_bytes().to_vec())
                    }
                    _ => panic!("unexpected request: {next}"),
                }
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            assert_eq!(ids, ["roads.1", "roads.2", "roads.3"]);
            let note = note.unwrap();
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            assert!(
                note.text.contains("3 of 4 WFS features read")
                    && note.text.contains("ordered by label")
                    && note.text.contains(expected)
                    && !note.text.contains("may be incomplete"),
                "{note:?}"
            );
            assert!(second_pass_calls <= 2);
        }

        // A server that sends one sorted row a page is read to the total, and no further.
        let mut sorted_pages = 0usize;
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some(idx), Some("label")) => {
                    sorted_pages += 1;
                    // An id already held, other than the page before's, so repeat detection doesn't trip first.
                    let id = match idx {
                        "0" => "roads.1",
                        "1" => "roads.2",
                        "2" => "roads.3",
                        _ => "roads.1",
                    };
                    Ok(format!(r#"{{"features":[{{"id":"{id}"}}]}}"#).into_bytes())
                }
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert_eq!(sorted_pages, 4);
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("3 of 4 WFS features read")
                && note.text.contains("ordered by label")
                && !note.text.contains("may be incomplete"),
            "{note:?}"
        );
    }

    /// An address that already asks for SORTBY keeps it on every page and never runs a second pass.
    #[test]
    fn wfs_overlap_with_sortby_in_address_does_not_run_second_pass() {
        for param in ["sortBy=name", "SORTBY=name%20D"] {
            let url =
                format!("https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000&{param}");
            let first = br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;
            let (bytes, note) = join_pages_note(&url, first.to_vec(), 100, |next| {
                assert!(next.contains(param), "page must keep caller's sort: {next}");
                assert_ne!(query_value(next, "REQUEST"), Some("DescribeFeatureType"));
                if query_value(next, "RESULTTYPE") == Some("hits") {
                    Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec())
                } else {
                    assert_eq!(query_value(next, "STARTINDEX"), Some("2"));
                    Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec())
                }
            });
            assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
            let note = note.unwrap();
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            assert!(
                note.text.contains("3 of 4 WFS features read")
                    && note.text.contains("overlap")
                    && note.text.contains("1 repeated service-id")
                    && !note.text.contains("may be incomplete"),
                "{note:?}"
            );
            assert!(!note.text.contains("second read"), "{note:?}");
        }
    }

    /// Clean unsorted reads, excess held rows, id-less overlaps and reads at max never ask for a schema.
    #[test]
    fn wfs_clean_unsorted_read_and_non_trigger_cases_skip_second_pass() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;
        // Clean unsorted read: no DescribeFeatureType.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            assert_ne!(query_value(next, "REQUEST"), Some("DescribeFeatureType"));
            if query_value(next, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":"roads.3"},{"id":"roads.4"}]}"#.to_vec())
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 4);
        assert_eq!(note, None);

        // Held rows exceed matched: no DescribeFeatureType, plain note (total changed; loss unknown).
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            assert_ne!(query_value(next, "REQUEST"), Some("DescribeFeatureType"));
            if query_value(next, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"},{"id":"roads.4"}]}"#.to_vec())
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 4);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.text.contains("4 of 3 WFS features read"), "{note:?}");

        // Max already reached at end of first pass: no DescribeFeatureType.
        let (bytes, note) = join_pages_note(url, first.to_vec(), 3, |next| {
            assert_ne!(query_value(next, "REQUEST"), Some("DescribeFeatureType"));
            if query_value(next, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec())
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
    }

    /// A WFS address carrying sortBy keeps it once on every layer's GetFeature address (WFS 1.x and 2.0).
    #[test]
    fn wfs_parse_preserves_sortby_from_service_address() {
        let v20 = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:ows="http://www.opengis.net/ows/1.1" xmlns:xlink="http://www.w3.org/1999/xlink">
            <ows:OperationsMetadata><ows:Operation name="GetFeature"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://x.org/wfs?"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
            <wfs:FeatureTypeList>
                <wfs:FeatureType><wfs:Name>roads</wfs:Name></wfs:FeatureType>
                <wfs:FeatureType><wfs:Name>rivers</wfs:Name></wfs:FeatureType>
            </wfs:FeatureTypeList>
        </wfs:WFS_Capabilities>"#;
        let v11 = r#"<wfs:WFS_Capabilities version="1.1.0" xmlns:wfs="http://www.opengis.net/wfs" xmlns:ows="http://www.opengis.net/ows" xmlns:xlink="http://www.w3.org/1999/xlink">
            <ows:OperationsMetadata><ows:Operation name="GetFeature"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://x.org/wfs?"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
            <wfs:FeatureTypeList>
                <wfs:FeatureType><wfs:Name>roads</wfs:Name></wfs:FeatureType>
                <wfs:FeatureType><wfs:Name>rivers</wfs:Name></wfs:FeatureType>
            </wfs:FeatureTypeList>
        </wfs:WFS_Capabilities>"#;
        let count_sortby = |u: &str| {
            crate::login_address::inner(u).split_once('?').map_or(0, |(_, q)| {
                q.split('&').filter(|kv| kv.split('=').next().is_some_and(|k| k.eq_ignore_ascii_case("sortby"))).count()
            })
        };
        for caps in [v20, v11] {
            let with_sort = capabilities_url("https://x.org/wfs?sortBy=name", Some("wfs"));
            assert_eq!(query_value(&with_sort, "sortBy"), Some("name"));
            let svc = parse(&with_sort, caps.as_bytes()).unwrap();
            assert_eq!(svc.layers.len(), 2);
            for layer in &svc.layers {
                let Offer::Features { url } = &layer.offer else { panic!("{:?}", layer.offer) };
                assert_eq!(count_sortby(url), 1, "{url}");
                assert!(url.contains("sortBy=name"), "{url}");
            }
            // Without sortBy (or empty sortBy=), none has it.
            for plain in ["https://x.org/wfs", "https://x.org/wfs?sortBy="] {
                let svc = parse(&capabilities_url(plain, Some("wfs")), caps.as_bytes()).unwrap();
                for layer in &svc.layers {
                    let Offer::Features { url } = &layer.offer else { panic!("{:?}", layer.offer) };
                    assert_eq!(count_sortby(url), 0, "{url}");
                }
            }
        }
        // Fallback without advertised GetFeature endpoint, and login-wrapped address: still once.
        let no_ops = r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList><FeatureType><Name>roads</Name></FeatureType></FeatureTypeList></WFS_Capabilities>"#;
        let bound = crate::login_address::bind("0123456789abcdef", "https://x.org", "https://x.org/wfs?SortBy=name%20D").unwrap();
        let caps_bound = capabilities_url(&bound, Some("wfs"));
        for doc in [v20, no_ops] {
            let svc = parse(&caps_bound, doc.as_bytes()).unwrap();
            let Offer::Features { url } = &svc.layers[0].offer else { panic!("{:?}", svc.layers[0].offer) };
            assert_eq!(count_sortby(url), 1, "{url}");
            assert!(url.contains("SortBy=name%20D"), "{url}");
        }
        // Advertised GetFeature already carrying SORTBY is not duplicated.
        let already = v20.replace("https://x.org/wfs?", "https://x.org/wfs?SORTBY=id");
        let svc = parse("https://x.org/wfs?sortBy=name", already.as_bytes()).unwrap();
        let Offer::Features { url } = &svc.layers[0].offer else { panic!("{:?}", svc.layers[0].offer) };
        assert_eq!(count_sortby(url), 1, "{url}");
        assert_eq!(query_value(url, "SORTBY"), Some("id"));
        // Semicolon-separated query options never ride along with `sortBy` onto advertised endpoints or links.
        let other_origin = v20.replace("https://x.org/wfs?", "https://data.other.org/wfs?");
        let svc = parse("https://x.org/wfs?sortBy=name;token=secret", other_origin.as_bytes()).unwrap();
        let Offer::Features { url } = &svc.layers[0].offer else { panic!("{:?}", svc.layers[0].offer) };
        assert_eq!(query_value(url, "SORTBY"), Some("name"), "{url}");
        assert!(!url.contains("secret") && !url.contains("token"), "{url}");
        let carried = carry_wfs_sort(
            "https://x.org/wfs?sortBy=name;token=secret",
            "https://data.other.org/wfs?SERVICE=WFS&REQUEST=GetFeature&STARTINDEX=2".to_string(),
        );
        assert_eq!(query_value(&carried, "SORTBY"), Some("name"), "{carried}");
        assert!(!carried.contains("secret") && !carried.contains("token"), "{carried}");
    }

    /// Geometry properties are never chosen as a sort key for the overlap second pass.
    #[test]
    fn wfs_overlap_schema_never_chooses_geometry_property() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let first = br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#;
        let geom_only = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:gml="http://www.opengis.net/gml/3.2">
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="geom" type="gml:GeometryPropertyType" minOccurs="1" maxOccurs="1"/>
                <xsd:element name="the_geom" type="gml:MultiSurfacePropertyType" minOccurs="0" maxOccurs="1"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;
        let (bytes, note) = join_pages_note(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(geom_only.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                _ => panic!("geometry must never be chosen as sort key: {next}"),
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.text.contains("3 of 4 WFS features read") && note.text.contains("no usable sort key"), "{note:?}");

        // Geometry first, then optional dateTime: chooses dateTime, never geom.
        let geom_then_date = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:gml="http://www.opengis.net/gml/3.2">
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="geom" type="gml:PointPropertyType"/>
                <xsd:element name="updated" type="xsd:dateTime" minOccurs="0" nillable="true"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;
        let mut chosen = None;
        let (bytes, note) = join_pages(url, first.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(geom_then_date.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("2"), None) => Ok(br#"{"features":[{"id":"roads.2"},{"id":"roads.3"}]}"#.to_vec()),
                (_, Some("0"), Some(k)) => {
                    chosen = Some(k.to_string());
                    Ok(br#"{"features":[{"id":"roads.4"},{"id":"roads.1"}]}"#.to_vec())
                }
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert_eq!(chosen.as_deref(), Some("updated"));
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 4);
        assert_eq!(note.as_deref(), Some("1 repeated service-id rows ignored"));
    }

    /// Two feature types behind one service address with `sortBy`, one lacking the property:
    /// both load in full (including schema-key retry and exception-report refusal), only the
    /// second carries a note, and a refusal after page 1 restarts without mixing orders.
    #[test]
    fn wfs_address_sortby_refused_for_layer_without_property_drops_sort_and_notes() {
        let caps = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:ows="http://www.opengis.net/ows/1.1" xmlns:xlink="http://www.w3.org/1999/xlink">
            <ows:OperationsMetadata><ows:Operation name="GetFeature"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://x.org/wfs?"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
            <wfs:FeatureTypeList>
                <wfs:FeatureType><wfs:Name>roads</wfs:Name></wfs:FeatureType>
                <wfs:FeatureType><wfs:Name>rivers</wfs:Name></wfs:FeatureType>
            </wfs:FeatureTypeList>
        </wfs:WFS_Capabilities>"#;
        let svc = parse(&capabilities_url("https://x.org/wfs?sortBy=road_id", Some("wfs")), caps.as_bytes()).unwrap();
        let Offer::Features { url: roads_url } = &svc.layers[0].offer else { panic!() };
        let Offer::Features { url: rivers_url } = &svc.layers[1].offer else { panic!() };

        // Layer 1 (`roads`) has `road_id`: loads in full with no note.
        let (bytes, note) = super::join_pages(roads_url, 100, |u| {
            assert_eq!(query_value(u, "sortBy"), Some("road_id"), "{u}");
            match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX")) {
                (Some("hits"), _) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, None) => Ok(br#"{"features":[{"id":"roads.1"},{"id":"roads.2"}]}"#.to_vec()),
                (_, Some("2")) => Ok(br#"{"features":[{"id":"roads.3"},{"id":"roads.4"}]}"#.to_vec()),
                _ => panic!("unexpected request: {u}"),
            }
        })
        .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2", "roads.3", "roads.4"]);
        assert!(note.is_empty(), "{note:?}");

        // Layer 2 (`rivers`) lacks `road_id` and also has no natural order for unsorted offsets:
        // HTTP 400 on the first sorted request drops `sortBy`, then the existing schema-key retry loads all rows.
        let river_schema = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
            <xsd:complexType name="riversType"><xsd:sequence>
                <xsd:element name="river_id" type="xsd:integer" nillable="false"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="rivers" type="riversType"/>
        </xsd:schema>"#;
        let (bytes, note) = super::join_pages(rivers_url, 100, |u| {
            match (query_value(u, "REQUEST"), query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX"), query_value(u, "SORTBY")) {
                (_, _, _, Some("road_id")) => Err("http status: 400".into()),
                (Some("DescribeFeatureType"), _, _, None) => Ok(river_schema.to_vec()),
                (_, Some("hits"), _, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, None, None, None) => {
                    Ok(br#"{"features":[{"id":"rivers.1","properties":{"river_id":1}},{"id":"rivers.2","properties":{"river_id":2}}]}"#
                        .to_vec())
                }
                (_, None, Some("2"), None) => Err("http status: 400".into()),
                (_, None, Some("0"), Some("river_id")) => {
                    Ok(br#"{"features":[{"id":"rivers.1","properties":{"river_id":1}},{"id":"rivers.2","properties":{"river_id":2}}]}"#
                        .to_vec())
                }
                (_, None, Some("2"), Some("river_id")) => {
                    Ok(br#"{"features":[{"id":"rivers.3","properties":{"river_id":3}},{"id":"rivers.4","properties":{"river_id":4}}]}"#
                        .to_vec())
                }
                _ => panic!("unexpected request: {u}"),
            }
        })
        .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["rivers.1", "rivers.2", "rivers.3", "rivers.4"]);
        let [note] = &note[..] else { panic!("{note:?}") };
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.text.contains("sort") && note.text.contains("wasn't applied"), "{note:?}");

        // Exception report naming `sortBy` / the sorted property drops the sort too.
        let exception = br#"<ows:ExceptionReport version="2.0.0" xmlns:ows="http://www.opengis.net/ows/1.1">
            <ows:Exception exceptionCode="InvalidParameterValue" locator="sortBy">
                <ows:ExceptionText>Illegal property name: road_id</ows:ExceptionText>
            </ows:Exception>
        </ows:ExceptionReport>"#;
        let (bytes, note) = super::join_pages(rivers_url, 100, |u| {
            match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX"), query_value(u, "SORTBY")) {
                (_, _, Some("road_id")) => Ok(exception.to_vec()),
                (Some("hits"), _, None) => Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec()),
                (None, None, None) => Ok(br#"{"features":[{"id":"rivers.1"},{"id":"rivers.2"}]}"#.to_vec()),
                _ => panic!("unexpected request: {u}"),
            }
        })
        .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["rivers.1", "rivers.2"]);
        let [note] = &note[..] else { panic!("{note:?}") };
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.text.contains("sort") && note.text.contains("wasn't applied"), "{note:?}");
    }

    /// A refused `RESULTTYPE=hits` request after a sorted page leaves no rows known to be missing:
    /// the rows are kept with a plain notice, not a loss (#6005).
    #[test]
    fn wfs_refused_hits_request_of_a_sorted_read_is_not_a_loss() {
        let url = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000&sortBy=road_id";
        let exception = br#"<ows:ExceptionReport version="2.0.0" xmlns:ows="http://www.opengis.net/ows/1.1">
            <ows:Exception exceptionCode="InvalidParameterValue" locator="sortBy"/></ows:ExceptionReport>"#;
        for refusal in [Err("http status: 400".to_string()), Ok(exception.to_vec())] {
            let (bytes, note) = super::join_pages(url, 100, |u| match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX")) {
                (None, None) => Ok(br#"{"features":[{"id":"roads.9"},{"id":"roads.8"}]}"#.to_vec()),
                (Some("hits"), _) => refusal.clone(),
                _ => panic!("unexpected request: {u}"),
            })
            .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(doc["features"].as_array().unwrap().len(), 2);
            let [note] = &note[..] else { panic!("{note:?}") };
            assert_eq!(note.loss, None, "{note:?}");
            assert!(note.text.contains("total couldn't be read"), "{note:?}");

            // A first page that gave a larger total itself shows the read is short.
            let (_, note) = super::join_pages(url, 100, |u| match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX")) {
                (None, None) => Ok(br#"{"numberMatched":5,"numberReturned":2,"features":[{"id":"roads.9"},{"id":"roads.8"}]}"#.to_vec()),
                (Some("hits"), _) => refusal.clone(),
                _ => panic!("unexpected request: {u}"),
            })
            .unwrap();
            let [note] = &note[..] else { panic!("{note:?}") };
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            assert!(note.text.contains("5 match"), "{note:?}");
        }
    }

    /// When a WFS address's `sortBy` is refused after earlier sorted rows were collected, the
    /// collected rows are kept and the read stops with a loss notice instead of restarting with a
    /// second copy.
    #[test]
    fn wfs_late_sortby_refusal_keeps_collected_rows_and_stops() {
        let url = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000&sortBy=road_id";

        // Page 1 ok, page 2 refuses the sort with HTTP 400 (with secret path) -> page 1's rows and loss notice.
        let (bytes, note) =
            super::join_pages(url, 100, |u| match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX"), query_value(u, "SORTBY")) {
                (None, None, Some("road_id")) => Ok(br#"{"features":[{"id":"roads.9"},{"id":"roads.8"}]}"#.to_vec()),
                (Some("hits"), _, Some("road_id")) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (None, Some("2"), Some("road_id")) => Err("http status: 400: https://x.org/secret-path?token=xyz".into()),
                _ => panic!("unexpected request: {u}"),
            })
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.9", "roads.8"]);
        let [note] = &note[..] else { panic!("{note:?}") };
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("2 of 4 WFS features read")
                && note.text.contains("sortBy was refused after feature 2")
                && note.text.contains("HTTP 400")
                && !note.text.contains("secret-path")
                && !note.text.contains("xyz"),
            "{note:?}"
        );

        // Page 1 ok, page 2 refuses the sort with an XML exception -> page 1's rows and loss notice.
        let exception = br#"<ows:ExceptionReport version="2.0.0" xmlns:ows="http://www.opengis.net/ows/1.1">
            <ows:Exception exceptionCode="InvalidParameterValue" locator="sortBy">
                <ows:ExceptionText>Illegal property name: road_id</ows:ExceptionText>
            </ows:Exception>
        </ows:ExceptionReport>"#;
        let (bytes, note) =
            super::join_pages(url, 100, |u| match (query_value(u, "RESULTTYPE"), query_value(u, "STARTINDEX"), query_value(u, "SORTBY")) {
                (None, None, Some("road_id")) => Ok(br#"{"features":[{"id":"roads.9"},{"id":"roads.8"}]}"#.to_vec()),
                (Some("hits"), _, Some("road_id")) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (None, Some("2"), Some("road_id")) => Ok(exception.to_vec()),
                _ => panic!("unexpected request: {u}"),
            })
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.9", "roads.8"]);
        let [note] = &note[..] else { panic!("{note:?}") };
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("2 of 4 WFS features read")
                && note.text.contains("sortBy was refused after feature 2")
                && note.text.contains("service exception"),
            "{note:?}"
        );

        // Refusal on page 1 (nothing collected yet) + failed unsorted page 1 still returns Err.
        let err = super::join_pages(url, 100, |u| match query_value(u, "SORTBY") {
            Some("road_id") => Err("http status: 400".into()),
            None => Err("http status: 500".into()),
            other => panic!("unexpected sortBy: {other:?}"),
        })
        .unwrap_err();
        assert!(err.contains("500") && err.contains("sortBy wasn't applied"), "{err}");
    }

    /// Repeated service ids on the hits path while id-less rows are held carry id-less overlap
    /// uncertainty into the ordered pass, whether the second pass starts immediately or after offsets.
    #[test]
    fn wfs_hits_overlap_carries_idless_uncertainty_into_ordered_pass() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let schema = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="label" type="xsd:string" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;

        // Hits path with offset >= matched: dup_count > 0 and an id-less row held -> second pass
        // starts immediately and completion keeps the possible-overlap note plus the repeat count.
        let first_at_matched = br#"{"features":[{"id":"roads.1"},{"id":"roads.1"},{"id":"roads.2"},{"properties":{"label":"a"}}]}"#;
        let (bytes, note) = join_pages_note(url, first_at_matched.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.3","properties":{"label":"b"}}]}"#.to_vec()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 4);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert!(
            note.text.contains("possible overlap in rows without ids") && note.text.contains("1 repeated service-id rows ignored"),
            "{note:?}"
        );

        // Hits path with offset < matched (the second WfsOffsets start): dup_count > 0 and an
        // id-less row held before offset paging starts, then second pass completes.
        let first_below_matched = br#"{"features":[{"id":"roads.1"},{"id":"roads.1"},{"properties":{"label":"a"}}]}"#;
        let (bytes, note) = join_pages_note(url, first_below_matched.to_vec(), 100, |next| {
            match (query_value(next, "REQUEST"), query_value(next, "STARTINDEX"), query_value(next, "SORTBY")) {
                (Some("DescribeFeatureType"), None, None) => Ok(schema.to_vec()),
                (_, None, None) => Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec()),
                (_, Some("3"), None) => Ok(br#"{"features":[{"id":"roads.2"}]}"#.to_vec()),
                (_, Some("0"), Some("label")) => Ok(br#"{"features":[{"id":"roads.3","properties":{"label":"b"}}]}"#.to_vec()),
                _ => panic!("unexpected request: {next}"),
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 4);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert!(
            note.text.contains("possible overlap in rows without ids") && note.text.contains("1 repeated service-id rows ignored"),
            "{note:?}"
        );

        // Hits path where deduplicated count already matches total while id-less rows are held:
        // still reports possible id-less overlap and keeps all returned rows.
        let first_exact_with_dup_and_idless =
            br#"{"features":[{"id":"roads.1"},{"id":"roads.1"},{"id":"roads.2"},{"properties":{"label":"a"}}]}"#;
        let (bytes, note) = join_pages_note(url, first_exact_with_dup_and_idless.to_vec(), 100, |next| {
            assert_eq!(query_value(next, "RESULTTYPE"), Some("hits"), "unexpected request: {next}");
            Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec())
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert!(
            note.text.contains("possible overlap in rows without ids") && note.text.contains("1 repeated service-id rows ignored"),
            "{note:?}"
        );

        // Clean case: id-less rows without any repeated ids produce no overlap note.
        let first_clean = br#"{"features":[{"id":"roads.1"},{"properties":{"label":"a"}}]}"#;
        let (bytes, note) = join_pages_note(url, first_clean.to_vec(), 100, |next| {
            if query_value(next, "RESULTTYPE") == Some("hits") {
                Ok(br#"<FeatureCollection numberMatched="3"/>"#.to_vec())
            } else {
                Ok(br#"{"features":[{"id":"roads.2"}]}"#.to_vec())
            }
        });
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["features"].as_array().unwrap().len(), 3);
        assert_eq!(note, None);
    }

    /// Rows without ids can't be told apart, so a sorted read that followed a link without its sort,
    /// or saw ids repeated, says they may overlap though the total matches; a clean one says nothing.
    #[test]
    fn wfs_linked_rows_without_ids_say_a_possible_overlap() {
        let v2 = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let v1 = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&TYPENAME=roads";
        let counted = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=1000";
        let opaque = "https://wfs.example.org/wfs?cursor=page2";
        let kvp = "?service=wfs&request=getfeature&typenames=roads&startindex=2&count=2";
        let (idless, ids) = (r#"{"id":"r.1"},{"properties":{"a":1}}"#, r#"{"id":"r.1"},{"id":"r.2"}"#);
        // The address, its sort, the link, the first page, the second, and whether the note is due.
        let cases = [
            (v2, "&sortBy=a", opaque, idless, r#"{"id":"r.3"}"#, true),
            (v2, "&sortBy=a", opaque, ids, r#"{"id":"r.3"}"#, false),
            (v2, "&sortBy=a", kvp, idless, r#"{"id":"r.3"}"#, false),
            (v2, "", opaque, idless, r#"{"id":"r.3"}"#, false),
            (v1, "&sortBy=a", kvp, idless, r#"{"id":"r.1"},{"id":"r.3"}"#, true),
            (v1, "&sortBy=a", kvp, ids, r#"{"id":"r.1"},{"id":"r.3"}"#, false),
            (v1, "&sortBy=a", kvp, idless, r#"{"id":"r.3"}"#, false),
            // A count of the user's own asks for no total.
            (counted, "&sortBy=a", opaque, idless, r#"{"id":"r.3"}"#, true),
            (counted, "&sortBy=a", opaque, ids, r#"{"id":"r.3"}"#, false),
            (counted, "&sortBy=a", kvp, idless, r#"{"id":"r.3"}"#, false),
        ];
        for (url, sort, next, first, second, said) in cases {
            let url = format!("{url}{sort}");
            let (bytes, note) = super::join_pages(&url, 100, |u| {
                Ok(if query_value(u, "RESULTTYPE") == Some("hits") {
                    r#"<FeatureCollection numberMatched="3"/>"#.to_string()
                } else if u == url {
                    format!(r#"{{"totalFeatures":3,"features":[{first}],"links":[{{"rel":"next","href":"{next}"}}]}}"#)
                } else {
                    format!(r#"{{"totalFeatures":3,"features":[{second}]}}"#)
                }
                .into_bytes())
            })
            .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(doc["features"].as_array().unwrap().len(), 3, "{url} {next}");
            let overlap = note.iter().any(|n| n.loss.is_none() && n.text.contains("possible overlap in rows without ids"));
            assert_eq!(overlap, said, "{url} {next} {first}: {note:?}");
        }
    }

    /// A `;` in a filter's quoted text is the text's, plain or encoded, so such a read is still paged
    /// and its filter sent whole.
    #[test]
    fn a_wfs_filters_quoted_semicolon_stays_in_it() {
        let base = "https://x.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        for filter in [
            "name='a;COUNT=1'",
            "name='a%3BCOUNT=1'",
            "name=%27a;COUNT=1%27",
            "name='it''s;COUNT=1' AND b='c;d=2'",
            "\"a;COUNT=1\"='it'",
            "%22it's;COUNT=1%22=2",
        ] {
            for count in ["", "&COUNT=50000"] {
                let url = format!("{base}{count}&CQL_FILTER={filter}");
                assert_eq!(query_value(&url, "CQL_FILTER"), Some(filter));
                assert!(is_wfs_query(&url), "{url}");
                let page = wfs_page_url(&url, Some(5), 5, None);
                assert_eq!(query_value(&page, "CQL_FILTER"), Some(filter), "{page}");
                assert_eq!(query_value(&page, "COUNT"), Some("5"), "{page}");
            }
        }
        // So it is for a filter that is itself after a `;`.
        let after = "https://x.org/wfs?SERVICE=WFS;CQL_FILTER=name='a;COUNT=1'&REQUEST=GetFeature&TYPENAMES=roads";
        assert_eq!(query_value(after, "CQL_FILTER"), Some("name='a;COUNT=1'"));
        // However many quotes and separators it has.
        let long = format!("{base}&CQL_FILTER={}", "'a;b=\"'".repeat(200_000));
        assert!(query_value(&long, "CQL_FILTER").is_some_and(|f| f.len() == 1_400_000));
        let many = format!("{base};{}sortBy=b", "a=1;".repeat(200_000));
        assert_eq!(query_value(&many, "sortBy"), Some("b"));
        // After the text, and by an apostrophe that opens none, it separates as before.
        assert_eq!(query_value(&format!("{base}&CQL_FILTER=name='a';sortBy=b"), "sortBy"), Some("b"));
        assert_eq!(query_value(&format!("{base}&map=O'Brien;sortBy=b"), "sortBy"), Some("b"));
        // Nor does one in another parameter hide what follows it from its count or its sort.
        let counted = format!("{base}&map=O'Brien;COUNT=1000;CQL_FILTER=name='a'");
        assert_eq!(query_value(&counted, "COUNT"), Some("1000"));
        assert_eq!(query_value(&counted, "CQL_FILTER"), Some("name='a'"));
        let sorted = format!("{base}&sortBy=owner's;token=T;CQL_FILTER=name='a'");
        assert_eq!(super::wfs_sort_param(&sorted), Some("sortBy=owner's"));
    }

    /// A service's own operation is left off its address beside `;` options too, and a sort ends at any
    /// `;`.
    #[test]
    fn a_wfs_endpoint_and_sort_leave_what_a_semicolon_sets_apart() {
        assert_eq!(super::endpoint("https://x.org/wfs?map=m;REQUEST=GetCapabilities&SERVICE=WFS"), "https://x.org/wfs?map=m");
        assert_eq!(
            super::endpoint("https://x.org/wfs?REQUEST=GetCapabilities;map=m&SERVICE=WFS&token=t"),
            "https://x.org/wfs?map=m&token=t"
        );
        assert_eq!(super::endpoint("https://x.org/ows?map=a;b=c&SERVICE=WMS&f=json"), "https://x.org/ows?map=a;b=c");
        assert_eq!(super::wfs_sort_param("https://x.org/wfs?SERVICE=WFS&sortBy=name;junk"), Some("sortBy=name"));
    }

    /// Options after a `;` are read, kept and removed on their own in a WFS address, and only there.
    #[test]
    fn wfs_semicolon_options_are_parameters_of_their_own() {
        let wfs = "https://x.org/wfs?map=m;sortBy=name;bbox=1,2&SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        assert_eq!(query_value(wfs, "map"), Some("m"));
        assert_eq!(query_value(wfs, "SORTBY"), Some("name"));
        assert_eq!(query_value(wfs, "bbox"), Some("1,2"));
        let rest = "SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        assert_eq!(without_query_param(wfs, "sortby"), format!("https://x.org/wfs?map=m;bbox=1,2&{rest}"));
        assert_eq!(without_query_param(wfs, "map"), format!("https://x.org/wfs?sortBy=name;bbox=1,2&{rest}"));
        // What follows the removed one isn't joined to the parameter before it.
        let after = "https://x.org/wfs?REQUEST=GetFeature&sortBy=name;bbox=1,2";
        assert_eq!(without_query_param(after, "sortBy"), "https://x.org/wfs?REQUEST=GetFeature&bbox=1,2");
        // Sorted already: neither the schema's key nor the first request's sort is added.
        let page = wfs_page_url(wfs, Some(2), 2, Some("gid"));
        assert!(page.contains("map=m;sortBy=name;bbox=1,2&") && !page.contains("gid"), "{page}");
        assert_eq!(super::carry_wfs_sort("https://x.org/wfs?SERVICE=WFS&REQUEST=GetFeature&sortBy=a", wfs.to_string()), wfs);
        let schema = wfs_schema_url(wfs).unwrap();
        assert!(schema.contains("map=m") && !schema.contains("sortBy") && !schema.contains("bbox"), "{schema}");
        // A `;` that no name follows is the value's, and so is any in another service's address.
        assert_eq!(query_value("https://x.org/wfs?SERVICE=WFS&map=a;b&c=1", "map"), Some("a;b"));
        let arcgis = "https://x.org/rest/services/a/FeatureServer/0/query?where=n='a;b=1'&f=json";
        assert_eq!(query_value(arcgis, "where"), Some("n='a;b=1'"));
        assert_eq!(without_query_param(arcgis, "f"), arcgis.replace("&f=json", ""));
    }

    /// A sort after a `;` that the server refuses is dropped, and the options beside it stay.
    #[test]
    fn wfs_refused_semicolon_sort_keeps_the_options_beside_it() {
        let url = "https://x.org/wfs?map=m;sortBy=nope;bbox=1,2&SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        let (bytes, note) = super::join_pages(url, 100, |u| {
            assert!(query_value(u, "map") == Some("m") && query_value(u, "bbox") == Some("1,2"), "{u}");
            if query_value(u, "SORTBY").is_some() {
                return Err("HTTP 400".into());
            }
            Ok(match query_value(u, "RESULTTYPE") {
                Some("hits") => br#"<FeatureCollection numberMatched="1"/>"#.to_vec(),
                _ => br#"{"features":[{"id":"r.1"}]}"#.to_vec(),
            })
        })
        .unwrap();
        assert!(String::from_utf8(bytes).unwrap().contains("r.1"));
        assert!(note.iter().any(|n| n.text.contains("sortBy wasn't applied")), "{note:?}");
    }

    /// The second pass goes on past a server's smaller cap on sorted pages, and ends at its own
    /// limits, not at a total the server made up.
    #[test]
    fn wfs_second_pass_is_bounded_by_its_rows_not_the_servers_total() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";
        let schema = br#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="roads" type="t"/><xs:complexType name="t"><xs:sequence><xs:element name="gid" type="xs:int"/></xs:sequence></xs:complexType></xs:schema>"#;
        let rows = |ids: &[usize]| {
            let f: Vec<_> = ids.iter().map(|i| serde_json::json!({"id": format!("r.{i}"), "properties": {"gid": i}})).collect();
            serde_json::json!({"features": f}).to_string().into_bytes()
        };
        // `sorted`: the ids of the second pass's page at an offset.
        let read = |matched: u64, max: usize, sorted: &dyn Fn(usize) -> Vec<usize>| {
            let mut asked = 0;
            let (bytes, note) = join_pages_note(url, rows(&[1, 2, 3, 4]), max, |u| {
                if query_value(u, "REQUEST") == Some("DescribeFeatureType") {
                    return Ok(schema.to_vec());
                }
                if query_value(u, "RESULTTYPE") == Some("hits") {
                    return Ok(format!(r#"<FeatureCollection numberMatched="{matched}"/>"#).into_bytes());
                }
                let at: usize = query_value(u, "STARTINDEX").unwrap().parse().unwrap();
                if query_value(u, "SORTBY").is_none() {
                    return Ok(rows(&[1, 2, 3, 4]));
                }
                asked += 1;
                Ok(rows(&sorted(at)))
            });
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            (doc["features"].as_array().unwrap().len(), note, asked)
        };
        // One row a page, where the first pass's came four at a time.
        let (n, note, asked) = read(8, 100, &|at| vec![at + 1]);
        assert_eq!((n, asked), (8, 8), "{note:?}");
        assert!(note.is_none_or(|n| n.loss.is_none()));
        // Two pages sent in turn for ever, of a total no server holds.
        let (n, note, asked) = read(u64::MAX, 100, &|at| if at % 4 == 0 { vec![1, 2] } else { vec![3, 4] });
        let note = note.unwrap();
        assert_eq!((n, asked, note.loss), (4, 50, Some(crate::loss::LossCode::DroppedOverLimit)), "{note:?}");
        assert!(note.text.contains("after 100 rows in 50 pages"), "{note:?}");
        // The same where the row limit is far off: the pages are bounded too.
        let (_, note, asked) = read(u64::MAX, 1_000_000, &|at| vec![1 + at % 2]);
        assert_eq!(asked, super::MAX_LINKED_PAGES);
        assert_eq!(note.unwrap().loss, Some(crate::loss::LossCode::DroppedOverLimit));
    }

    /// KVP GetFeature `next` links keep the first request's `sortBy`; opaque links stay unchanged
    /// and repeated service ids across linked pages are reported instead of treated as complete.
    #[test]
    fn wfs_linked_pages_keep_sortby_on_kvp_links_and_detect_opaque_overlap() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000&sortBy=id";
        let default_order = [3, 4, 1, 2];
        let sorted_order = [1, 2, 3, 4];
        let page_json = |rows: &[i32], next: Option<&str>| {
            let features: Vec<_> = rows.iter().map(|id| serde_json::json!({"id": id})).collect();
            let mut body = serde_json::json!({"features": features});
            if let Some(href) = next {
                body["links"] = serde_json::json!([{"rel": "next", "href": href}]);
            }
            body.to_string().into_bytes()
        };

        // KVP GetFeature next link without sortBy gets the address's sortBy added -> 4 distinct rows.
        let kvp_next = "?service=wfs&version=2.0.0&request=getfeature&typenames=roads&startindex=2&count=2";
        let (bytes, note) = super::join_pages(url, 100, |u| {
            if query_value(u, "RESULTTYPE") == Some("hits") {
                return Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec());
            }
            let rows = if query_value(u, "SORTBY").is_some() { &sorted_order } else { &default_order };
            let start: usize = query_value(u, "STARTINDEX").and_then(|s| s.parse().ok()).unwrap_or(0);
            let next = (start == 0).then_some(kvp_next);
            Ok(page_json(&rows[start..start + 2], next))
        })
        .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
        assert!(note.is_empty(), "{note:?}");

        // Opaque cursor link without REQUEST is followed unchanged; repeated rows are noticed, not silent.
        let opaque_next = "https://wfs.example.org/wfs?cursor=page2";
        let mut saw_opaque = false;
        let (bytes, note) = super::join_pages(url, 100, |u| {
            if query_value(u, "RESULTTYPE") == Some("hits") {
                return Ok(br#"<FeatureCollection numberMatched="4"/>"#.to_vec());
            }
            if u == opaque_next {
                saw_opaque = true;
                assert!(query_value(u, "SORTBY").is_none(), "opaque link must stay unchanged: {u}");
                return Ok(page_json(&default_order[2..4], None));
            }
            assert_eq!(query_value(u, "SORTBY"), Some("id"));
            Ok(page_json(&sorted_order[0..2], Some(opaque_next)))
        })
        .unwrap();
        assert!(saw_opaque);
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_i64().unwrap()).collect();
        assert_eq!(ids, [1, 2]);
        let [note] = &note[..] else { panic!("{note:?}") };
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(
            note.text.contains("2 of 4 WFS features read") && note.text.contains("overlap") && note.text.contains("2 repeated service-id"),
            "{note:?}"
        );
    }

    /// Second-pass sort key resolution follows named simpleTypes in the schema's targetNamespace,
    /// ignores foreign-namespace types of the same local name, and terminates on cyclic types.
    #[test]
    fn wfs_second_pass_resolves_named_simple_types_in_target_namespace() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&COUNT=50000";

        // Prefixed named simpleType in targetNamespace (chained through another named simpleType).
        let prefixed = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
            targetNamespace="http://example.org/app" xmlns:app="http://example.org/app" xmlns:gml="http://www.opengis.net/gml/3.2">
            <xsd:simpleType name="BaseCode"><xsd:restriction base="xsd:string"/></xsd:simpleType>
            <xsd:simpleType name="RoadCode"><xsd:restriction base="app:BaseCode"/></xsd:simpleType>
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="geom" type="gml:PointPropertyType"/>
                <xsd:element name="code" type="app:RoadCode" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="app:roadsType"/>
        </xsd:schema>"#;
        let doc = parse_wfs_schema(prefixed).unwrap();
        assert_eq!(wfs_second_pass_order(url, doc.root_element()).as_deref(), Some("code"));

        // Unprefixed named simpleType when the default namespace is targetNamespace.
        let default_ns = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
            targetNamespace="http://example.org/app" xmlns="http://example.org/app">
            <xsd:simpleType name="RoadCode"><xsd:restriction base="xsd:integer"/></xsd:simpleType>
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="code" type="RoadCode" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="roadsType"/>
        </xsd:schema>"#;
        let doc = parse_wfs_schema(default_ns).unwrap();
        assert_eq!(wfs_second_pass_order(url, doc.root_element()).as_deref(), Some("code"));

        // Foreign-namespace type with the same local name is NOT resolved against targetNamespace.
        let foreign = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
            targetNamespace="http://example.org/app" xmlns:app="http://example.org/app" xmlns:ext="http://example.org/ext">
            <xsd:simpleType name="RoadCode"><xsd:restriction base="xsd:string"/></xsd:simpleType>
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="foreign_code" type="ext:RoadCode" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="app:roadsType"/>
        </xsd:schema>"#;
        let doc = parse_wfs_schema(foreign).unwrap();
        assert_eq!(wfs_second_pass_order(url, doc.root_element()), None);

        // Cyclic named simpleTypes terminate cleanly without hanging.
        let cyclic = br#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
            targetNamespace="http://example.org/app" xmlns:app="http://example.org/app">
            <xsd:simpleType name="CycleA"><xsd:restriction base="app:CycleB"/></xsd:simpleType>
            <xsd:simpleType name="CycleB"><xsd:restriction base="app:CycleA"/></xsd:simpleType>
            <xsd:complexType name="roadsType"><xsd:sequence>
                <xsd:element name="bad" type="app:CycleA" minOccurs="0"/>
                <xsd:element name="fallback" type="xsd:string" minOccurs="0"/>
            </xsd:sequence></xsd:complexType>
            <xsd:element name="roads" type="app:roadsType"/>
        </xsd:schema>"#;
        let doc = parse_wfs_schema(cyclic).unwrap();
        assert_eq!(wfs_second_pass_order(url, doc.root_element()).as_deref(), Some("fallback"));
    }

    #[test]
    fn pages_joined_up_to_a_limit() {
        // Page n holds features 2n and 2n + 1; its JSON `next` link is relative.
        let page = |n: u64, next: Option<&str>| {
            let mut p = serde_json::json!({"type": "FeatureCollection", "numberMatched": 6, "numberReturned": 2,
                "features": [{"id": 2 * n}, {"id": 2 * n + 1}]});
            if let Some(h) = next {
                p["links"] = serde_json::json!([{"rel": "next", "type": "text/html", "href": "x.html"},
                    {"rel": "next", "type": "application/geo+json", "href": h}]);
            }
            serde_json::to_vec(&p).unwrap()
        };
        let url = "https://api.example.org/collections/a/items?limit=2";
        let mut get = |u: &str| match u {
            "https://api.example.org/collections/a/items?page=1" => Ok(page(1, Some("items?page=2"))),
            "https://api.example.org/collections/a/items?page=2" => Ok(page(2, None)),
            "https://api.example.org/collections/a/items?page=9" => Ok(page(9, Some(url))),
            _ => Err("http status: 404".to_string()),
        };
        let ids = |b: &[u8]| -> Vec<u64> {
            let v: serde_json::Value = serde_json::from_slice(b).unwrap();
            v["features"].as_array().unwrap().iter().map(|f| f["id"].as_u64().unwrap()).collect()
        };
        let (joined, note) = join_pages(url, page(0, Some("items?page=1")), 100, &mut get);
        assert_eq!((ids(&joined), note), (vec![0, 1, 2, 3, 4, 5], None));
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert!(v["type"] == "FeatureCollection" && v.get("links").is_none() && v.get("numberMatched").is_none());
        assert!(answer_cut(url, &joined).is_none());
        let (joined, note) = join_pages(url, page(0, Some("items?page=1")), 3, &mut get);
        assert_eq!(ids(&joined), [0, 1, 2]);
        assert!(note.is_some_and(|n| n.contains("first 3 features")));
        let (joined, note) = join_pages(url, page(0, Some("items?page=9")), 100, &mut get);
        assert_eq!(ids(&joined), [0, 1, 18, 19]);
        assert!(note.is_some_and(|n| n.contains("lead back")));
        let (joined, note) = join_pages(url, page(0, Some("items?page=4")), 100, &mut get);
        assert_eq!(ids(&joined), [0, 1]);
        assert!(note.is_some_and(|n| n.contains("after feature 2 couldn't be read (http status: 404)")));
        let unasked = |_: &str| -> Result<Vec<u8>, String> { panic!("no page is asked for") };
        let (joined, note) = join_pages(url, page(0, Some("items?page=1")), 1, unasked);
        assert_eq!(ids(&joined), [0]);
        assert!(note.is_some_and(|n| n.contains("first 1 features")));
        // One page, or a `next` link that isn't JSON: the answer as it came.
        let single = page(0, None);
        assert_eq!(join_pages(url, single.clone(), 100, unasked), (single, None));
        let html_only = br#"{"type":"FeatureCollection","features":[],"links":[{"rel":"next","type":"text/html","href":"p2"}]}"#;
        assert_eq!(join_pages(url, html_only.to_vec(), 100, unasked), (html_only.to_vec(), None));
    }

    #[test]
    fn linked_page_with_html_next_link_reports_dropped_features() {
        let url = "https://api.example.org/collections/a/items";
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let later = br#"{"features":[{"id":2}],"links":[{"rel":"next","type":"text/html","href":"?page=3"}]}"#;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(url, 100, |_| {
            calls += 1;
            Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(joined["features"].as_array().unwrap().len(), 2);
        assert_eq!(calls, 2);
        assert_eq!(
            notes.iter().map(|note| (note.loss, note.as_str())).collect::<Vec<_>>(),
            [(Some(crate::loss::LossCode::DroppedFeature), "the next link after feature 2 couldn't be followed; the rest aren't read")]
        );
    }

    #[test]
    fn linked_page_with_non_http_next_link_reports_dropped_features() {
        let url = "https://api.example.org/collections/a/items";
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let later = br#"{"features":[{"id":2}],"links":[{"rel":"next","type":"application/geo+json","href":"ftp://x/p3"}]}"#;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(url, 100, |_| {
            calls += 1;
            Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(joined["features"].as_array().unwrap().len(), 2);
        assert_eq!(calls, 2);
        assert_eq!(
            notes.iter().map(|note| (note.loss, note.as_str())).collect::<Vec<_>>(),
            [(Some(crate::loss::LossCode::DroppedFeature), "the next link after feature 2 couldn't be followed; the rest aren't read")]
        );
    }

    #[test]
    fn linked_page_uses_later_usable_json_next_link() {
        let url = "https://api.example.org/collections/a/items";
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let second = br#"{"features":[{"id":2}],"links":[{"rel":"next","type":"application/geo+json","href":"ftp://x/p3"},{"rel":"next","type":"application/geo+json","href":"?page=3"}]}"#;
        let third = br#"{"features":[{"id":3}]}"#;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(url, 100, |next| {
            calls += 1;
            Ok(match next {
                "https://api.example.org/collections/a/items" => first.to_vec(),
                "https://api.example.org/collections/a/items?page=2" => second.to_vec(),
                "https://api.example.org/collections/a/items?page=3" => third.to_vec(),
                _ => return Err(format!("unexpected page: {next}")),
            })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        let ids: Vec<_> = joined["features"].as_array().unwrap().iter().map(|feature| feature["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(calls, 3);
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn linked_page_without_next_relation_finishes_cleanly() {
        let url = "https://api.example.org/collections/a/items";
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let later = br#"{"features":[{"id":2}],"links":[{"rel":"self","href":"?page=2"}]}"#;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(url, 100, |_| {
            calls += 1;
            Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(joined["features"].as_array().unwrap().len(), 2);
        assert_eq!(calls, 2);
        assert!(notes.is_empty(), "{notes:?}");
    }

    #[test]
    fn legacy_wfs_linked_page_with_html_next_keeps_short_read_note() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=50000";
        let first = br#"{"features":[{"id":1}],"totalFeatures":3,"links":[{"rel":"next","href":"?page=2"}]}"#;
        let later = br#"{"features":[{"id":2}],"links":[{"rel":"next","type":"text/html","href":"?page=3"}]}"#;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(url, 100, |_| {
            calls += 1;
            Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(joined["features"].as_array().unwrap().len(), 2);
        assert_eq!(calls, 2);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert_eq!(
            note.as_str(),
            "2 of 3 WFS features read: the server reported more features than it returned; the read may be incomplete"
        );
    }

    #[test]
    fn unverified_wfs_linked_page_with_html_next_reports_dropped_features() {
        let first = br#"{"features":[{"id":1}],"links":[{"rel":"next","href":"?page=2"}]}"#;
        let later = br#"{"features":[{"id":2}],"links":[{"rel":"next","type":"text/html","href":"?page=3"}]}"#;
        for url in [
            "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&COUNT=1000",
            "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=1.1.0&REQUEST=GetFeature&MAXFEATURES=50000",
        ] {
            let mut calls = 0;
            let (joined, notes) = super::join_pages(url, 100, |_| {
                calls += 1;
                Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
            })
            .unwrap();
            let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
            assert_eq!(joined["features"].as_array().unwrap().len(), 2, "{url}");
            assert_eq!(calls, 2, "{url}");
            assert_eq!(
                notes.iter().map(|note| (note.loss, note.as_str())).collect::<Vec<_>>(),
                [(Some(crate::loss::LossCode::DroppedFeature), "the next link after feature 2 couldn't be followed; the rest aren't read")],
                "{url}"
            );
        }

        // Default WFS 2.0 still falls through to hits verification rather than stopping early.
        let wfs2 = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature";
        let mut hits_asked = false;
        let mut calls = 0;
        let (joined, notes) = super::join_pages(wfs2, 100, |u| {
            calls += 1;
            if query_value(u, "RESULTTYPE") == Some("hits") {
                hits_asked = true;
                return Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec());
            }
            Ok(if calls == 1 { first.to_vec() } else { later.to_vec() })
        })
        .unwrap();
        let joined: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(joined["features"].as_array().unwrap().len(), 2);
        assert!(hits_asked);
        assert!(notes.is_empty(), "{notes:?}");
    }

    /// The pages' features are joined as the server wrote them, not read into values and written
    /// again (#830): a feature costs its text while the pages are read. Spacing, member order, a
    /// trailing zero, an escaped letter and an integer past `u64` all come through; the first
    /// page's other members stay, and a server's first page sent again, spaced differently, is
    /// still recognised.
    #[test]
    fn pages_joined_as_written() {
        let url = "https://api.example.org/collections/a/items";
        let features = [
            r#"{ "type": "Feature", "id": 1, "properties": { "area": 1.50, "parcel": 12345678901234567890123 }, "geometry": null }"#,
            r#"{"properties":{"name":"Caf\u00e9 \"Z\""},"type":"Feature","id":2,"geometry":{"type":"Point","coordinates":[1.0,2e1]}}"#,
            r#"{"type":"Feature","id":3,"properties":{},"geometry":null}"#,
        ];
        let first = format!(
            r#"{{"type":"FeatureCollection","name":"Parcels","numberMatched":3,"features":[{},{}],"links":[{{"rel":"next","href":"items?page=1"}}]}}"#,
            features[0], features[1]
        );
        let second = format!(r#"{{"type":"FeatureCollection","features":[ {} ]}}"#, features[2]);
        let (joined, note) = join_pages(url, first.into_bytes(), 100, |_| Ok(second.clone().into_bytes()));
        assert_eq!(note, None);
        let text = String::from_utf8(joined).unwrap();
        assert!(text.contains(&format!("[{}]", features.join(","))), "{text}");
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(v["type"] == "FeatureCollection" && v["name"] == "Parcels" && v.get("links").is_none() && v.get("numberMatched").is_none());

        // An ArcGIS server ignoring `resultOffset`, its first page sent again with other spacing.
        let query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&f=geojson";
        let page = |sep: &str| {
            format!(r#"{{"type":"FeatureCollection","features":[{{"id":0,{sep}"x":1}}],"properties":{{"exceededTransferLimit":true}}}}"#)
        };
        let layer = br#"{"objectIdField":"OBJECTID","maxRecordCount":1,"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let mut sent = 0;
        let (joined, note) = join_pages(query, page("").into_bytes(), 100, |u| {
            if !u.contains("resultOffset") {
                return Ok(layer.to_vec());
            }
            sent += 1;
            Ok(page(if sent == 1 { "" } else { " " }).into_bytes())
        });
        assert!(note.is_some_and(|n| n.contains("first features again")));
        assert_eq!(String::from_utf8(joined).unwrap().matches(r#""id":0"#).count(), 1);

        // A page nested deeper than values may be stops the reading, as it did read into values;
        // brackets in a string don't count.
        let nested = |n: usize| format!(r#"{{"features":[{{"id":9,"g":{}1{}}}]}}"#, "[".repeat(n), "]".repeat(n));
        let first = format!(r#"{{"features":[{{"id":1,"s":"{}"}}],"links":[{{"rel":"next","href":"p"}}]}}"#, "[".repeat(200));
        for (n, read) in [(120, true), (130, false)] {
            let (joined, note) = join_pages(url, first.clone().into_bytes(), 100, |_| Ok(nested(n).into_bytes()));
            assert_eq!(String::from_utf8(joined).unwrap().contains(r#""id":9"#), read, "{n}");
            assert_eq!(note.is_some_and(|n| n.contains("recursion limit")), !read, "{n}");
        }
    }

    /// An ArcGIS server leaves heights and measures out unless asked for them, without a word
    /// (#5867): every page asks, but for what the layer says it has none of or the query turned
    /// down. GeoJSON comes without the measures even so, which is said.
    #[test]
    fn arcgis_layers_are_asked_for_their_heights_and_measures() {
        use crate::esripbf::tests::page_with_z as pbf_z;
        let base = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson";
        let page = br#"{"type":"FeatureCollection","features":[{"type":"Feature","id":1,"properties":{},"geometry":{"type":"Point","coordinates":[1,2,3]}}]}"#;
        // The query's pages, with what the layer says of itself, and how the reading ends.
        let read = |query: &str, says: &str, paged: bool, pbf: bool| {
            let layer = format!(
                r#"{{"objectIdField":"OBJECTID","maxRecordCount":2,"supportedQueryFormats":"JSON, geoJSON, PBF"{says},"advancedQueryCapabilities":{{"supportsPagination":{paged}}}}}"#
            );
            let mut asked = Vec::new();
            let mut step = if pbf { begin_with_pbf(query, 100) } else { begin(query, 100) };
            while let Step::Fetch(pages) = step {
                let u = pages.next_url().to_string();
                let answer = if !u.contains("/query") {
                    layer.clone().into_bytes()
                } else if query_value(&u, "f") == Some("pbf") {
                    pbf_z(&[1], false, "OBJECTID")
                } else {
                    page.to_vec()
                };
                if u.contains("/query") {
                    asked.push((query_value(&u, "returnZ").map(str::to_string), query_value(&u, "returnM").map(str::to_string)));
                }
                step = (*pages).land(Ok(answer));
            }
            let notes = match step {
                Step::Done(_, notes) => notes,
                Step::Decoded(_, _, note) => note.into_iter().collect(),
                other => panic!("{other:?}"),
            };
            (asked, notes)
        };
        let want = |z: Option<&str>, m: Option<&str>| vec![(z.map(str::to_string), m.map(str::to_string))];
        let empty = crate::loss::Notes::new();
        let yes = Some("true");
        for paged in [true, false] {
            let (asked, notes) = read(base, r#","hasZ":true,"hasM":false"#, paged, false);
            assert_eq!((asked, notes), (want(yes, None), empty.clone()));
            // A map service's layer may say nothing of either.
            assert_eq!(read(base, "", paged, false), (want(yes, yes), empty.clone()));
            assert_eq!(read(base, r#","hasZ":false,"hasM":false"#, paged, false), (want(None, None), empty.clone()));
            // Measures: kept in protocol buffers, left out of GeoJSON by the server.
            let (asked, notes) = read(base, r#","hasZ":true,"hasM":true"#, paged, false);
            assert_eq!(asked, want(yes, yes));
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert!(notes[0].loss == Some(crate::loss::LossCode::DroppedZm) && notes[0].contains("measures"), "{notes:?}");
            let itself = base.replace("f=geojson", "f=pbf");
            assert_eq!(read(&itself, r#","hasZ":true,"hasM":true"#, paged, true), (want(yes, yes), empty.clone()));
        }
        assert_eq!(read(base, r#","hasZ":true,"hasM":true"#, true, true), (want(yes, yes), empty.clone()));
        // Turned down by the query itself.
        let turned = format!("{base}&returnZ=false&returnM=false");
        assert_eq!(read(&turned, r#","hasZ":true,"hasM":true"#, true, false), (want(Some("false"), Some("false")), empty.clone()));
        // A window of its own is read without the description.
        assert_eq!(read(&format!("{base}&resultOffset=0"), "", true, false), (want(yes, yes), empty));
    }

    /// A GeoJSON layer with measures that hits the feature limit or falls back from PBF emits
    /// `dropped.zm` as its own coded note alongside the reading's own note.
    #[test]
    fn measures_left_out_of_geojson_keep_their_own_loss_code() {
        use crate::loss::LossCode::{DroppedOverLimit, DroppedZm};
        let query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson";
        let desc = br#"{"objectIdField":"OBJECTID","maxRecordCount":2,"hasZ":false,"hasM":true,"supportedQueryFormats":"JSON, geoJSON, PBF","advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let page0 = br#"{"type":"FeatureCollection","exceededTransferLimit":true,"features":[{"type":"Feature","id":1,"properties":{}},{"type":"Feature","id":2,"properties":{}}]}"#;
        // Feature limit reached on a GeoJSON layer with measures: both `DroppedOverLimit` and `DroppedZm`.
        let (_, notes) =
            super::join_pages(query, 1, |u| if !u.contains("/query") { Ok(desc.to_vec()) } else { Ok(page0.to_vec()) }).unwrap();
        let codes: Vec<_> = notes.iter().map(|n| n.loss).collect();
        assert_eq!(codes, [Some(DroppedOverLimit), Some(DroppedZm)], "{notes:?}");
        assert!(notes[0].contains("first 1 features") && notes[1].contains("measures"), "{notes:?}");
        // PBF first-page fallback to GeoJSON on a layer with measures: plain fallback note plus `DroppedZm`.
        let mut step = begin_with_pbf(query, 100);
        while let Step::Fetch(pages) = step {
            let u = pages.next_url().to_string();
            let answer = if !u.contains("/query") {
                Ok(desc.to_vec())
            } else if query_value(&u, "f") == Some("pbf") {
                Ok(br#"{"error":{"code":400}}"#.to_vec())
            } else {
                Ok(br#"{"type":"FeatureCollection","features":[{"type":"Feature","id":1,"properties":{}}]}"#.to_vec())
            };
            step = (*pages).land(answer);
        }
        let Step::Done(_, notes) = step else { panic!("{step:?}") };
        let codes: Vec<_> = notes.iter().map(|n| n.loss).collect();
        assert_eq!(codes, [None, Some(DroppedZm)], "{notes:?}");
        assert!(notes[0].contains("so it is read in GeoJSON") && notes[1].contains("measures"), "{notes:?}");
    }

    /// The vertical system only a layer's description names is recorded with the heights its pages
    /// give (#726), and said where it can't be: one EPSG doesn't have, or a layer read in GeoJSON.
    #[test]
    fn an_arcgis_layer_records_the_vertical_system_its_description_names() {
        use crate::esripbf::tests::{page as flat, page_with_z as tall};
        use crate::loss::LossCode::DroppedVerticalCrs;
        let base = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson";
        // The vertical system recorded, and the losses of it said.
        let read = |query: &str, says: &str, pbf: Option<bool>| {
            let mut step = begin_with_pbf(query, 100);
            loop {
                let answer = match step {
                    Step::Fetch(ref pages) if !pages.next_url().contains("/query") => format!(
                        r#"{{"objectIdField":"OBJECTID","maxRecordCount":2,"supportedQueryFormats":"JSON{}","advancedQueryCapabilities":{{"supportsPagination":true}}{says}}}"#,
                        if pbf.is_some() { ", PBF" } else { "" }
                    )
                    .into_bytes(),
                    Step::Fetch(ref pages) => {
                        let first = query_value(pages.next_url(), "resultOffset") == Some("0");
                        let ids: &[u64] = if first { &[1, 2] } else { &[3] };
                        match pbf {
                            Some(true) => tall(ids, first, "OBJECTID"),
                            Some(false) => flat(ids, first, "OBJECTID"),
                            None => br#"{"type":"FeatureCollection","features":[{"type":"Feature","id":1,"properties":{},"geometry":{"type":"Point","coordinates":[1,2,3]}}]}"#.to_vec(),
                        }
                    }
                    Step::Decoded(ds, report, _) => {
                        assert_eq!(ds.features.len(), 3);
                        return (ds.crs_block, report.messages.iter().filter(|n| n.loss == Some(DroppedVerticalCrs)).count());
                    }
                    Step::Done(_, notes) => return (None, notes.iter().filter(|n| n.loss == Some(DroppedVerticalCrs)).count()),
                    Step::Failed(e) => panic!("{e}"),
                };
                let Step::Fetch(pages) = step else { panic!("answered") };
                step = (*pages).land(Ok(answer));
            }
        };
        use crate::crs_block::CrsBlock;
        let system = |vertical: &str| format!(r#","hasZ":true,"sourceSpatialReference":{{"wkid":4326{vertical}}}"#);
        let block = CrsBlock::of_epsg;
        let unknown = || Some(CrsBlock::unknown());
        // The newer code first, then the older one where the newer isn't known.
        assert_eq!(read(base, &system(r#","vcsWkid":5714,"latestVcsWkid":5714"#), Some(true)), (block(5714), 0));
        assert_eq!(read(base, &system(r#","vcsWkid":105703,"latestVcsWkid":6360"#), Some(true)), (block(6360), 0));
        assert_eq!(read(base, &system(r#","vcsWkid":5703,"latestVcsWkid":999999"#), Some(true)), (block(5703), 0));
        // A description that doesn't say it has heights, whose answers do.
        assert_eq!(read(base, r#","sourceSpatialReference":{"vcsWkid":5703}"#, Some(true)), (block(5703), 0));
        assert_eq!(read(base, r#","hasZ":true,"extent":{"spatialReference":{"vcsWkid":5703}}"#, Some(true)), (block(5703), 0));
        let wkt = r#","wkt":"GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]],VERTCS[\"NAVD_1988\",VDATUM[\"North_American_Vertical_Datum_1988\"],PARAMETER[\"Vertical_Shift\",0.0],PARAMETER[\"Direction\",1.0],UNIT[\"Meter\",1.0]]""#;
        let (named, said) = read(base, &format!(r#","hasZ":true,"sourceSpatialReference":{{{}}}"#, &wkt[1..]), Some(true));
        assert!(named.is_some_and(|b| b.same_system(&block(5703).unwrap())) && said == 0);
        // The ellipsoid's, which EPSG has no code for: unknown, and said.
        assert_eq!(read(base, &system(r#","vcsWkid":115700,"latestVcsWkid":115700"#), Some(true)), (unknown(), 1));
        // None named, or the query asked for another.
        assert_eq!(read(base, &system(""), Some(true)), (unknown(), 0));
        let asked = format!("{base}&outSR=%7B%22wkid%22%3A4326%2C%22vcsWkid%22%3A5773%7D");
        assert_eq!(read(&asked, &system(r#","vcsWkid":5703"#), Some(true)), (unknown(), 0));
        // Pages without heights have no vertical system to record or say.
        assert_eq!(read(base, &system(r#","vcsWkid":5703"#), Some(false)), (None, 0));
        assert_eq!(read(base, &system(r#","vcsWkid":115700"#), Some(false)), (None, 0));
        // GeoJSON has no place for one.
        assert_eq!(read(base, &system(r#","vcsWkid":5703"#), None), (None, 1));
        assert_eq!(read(base, &system(r#","vcsWkid":115700"#), None), (None, 1));
        assert_eq!(read(base, &system(""), None), (None, 0));
        assert_eq!(read(base, r#","hasZ":false,"sourceSpatialReference":{"vcsWkid":5703}"#, None), (None, 0));
        assert_eq!(read(&format!("{base}&returnZ=false"), &system(r#","vcsWkid":5703"#), None), (None, 0));
        // When `hasZ` is omitted from the description, GeoJSON notes the dropped vertical system only
        // when the returned geometry actually carries heights.
        assert_eq!(read(base, r#","sourceSpatialReference":{"vcsWkid":5703}"#, None), (None, 1));
        assert_eq!(read(base, r#","sourceSpatialReference":{"vcsWkid":115700}"#, None), (None, 1));
        let mut flat_geojson = begin_with_pbf(base, 100);
        let flat_desc = br#"{"objectIdField":"OBJECTID","maxRecordCount":2,"supportedQueryFormats":"JSON","advancedQueryCapabilities":{"supportsPagination":true},"sourceSpatialReference":{"vcsWkid":5703}}"#;
        let flat_body = br#"{"type":"FeatureCollection","features":[{"type":"Feature","id":1,"properties":{"z":[1,2,3]},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let Step::Fetch(p) = flat_geojson else { panic!("{flat_geojson:?}") };
        flat_geojson = (*p).land(Ok(flat_desc.to_vec()));
        let Step::Fetch(p) = flat_geojson else { panic!("{flat_geojson:?}") };
        let Step::Done(_, flat_notes) = (*p).land(Ok(flat_body.to_vec())) else { panic!("expected GeoJSON Done") };
        assert_eq!(flat_notes.iter().filter(|n| n.loss == Some(DroppedVerticalCrs)).count(), 0);
        // An explicit `f=pbf` query on a layer without a page size still records its description's
        // vertical system via `begin_with_pbf`, while `begin` keeps returning raw bytes.
        let pbf_query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=pbf";
        for (vcs, expected_block, expected_losses) in [(5714u32, block(5714), 0usize), (115700, unknown(), 1)] {
            let desc = format!(
                r#"{{"objectIdField":"OBJECTID","supportedQueryFormats":"JSON, PBF","hasZ":true,"sourceSpatialReference":{{"wkid":4326,"vcsWkid":{vcs}}}}}"#
            );
            let Step::Fetch(p) = begin_with_pbf(pbf_query, 100) else { panic!("describe") };
            let Step::Fetch(p) = (*p).land(Ok(desc.into_bytes())) else { panic!("fetch pbf") };
            let Step::Decoded(ds, report, _) = (*p).land(Ok(tall(&[1, 2], false, "OBJECTID"))) else {
                panic!("expected decoded PBF with vertical system");
            };
            assert_eq!(ds.crs_block, expected_block);
            assert_eq!(report.messages.iter().filter(|n| n.loss == Some(DroppedVerticalCrs)).count(), expected_losses);
        }
        let desc = br#"{"objectIdField":"OBJECTID","supportedQueryFormats":"JSON, PBF","hasZ":true,"sourceSpatialReference":{"wkid":4326,"vcsWkid":5714}}"#;
        let Step::Fetch(p) = begin(pbf_query, 100) else { panic!("describe") };
        let Step::Fetch(p) = (*p).land(Ok(desc.to_vec())) else { panic!("fetch pbf") };
        assert!(matches!((*p).land(Ok(tall(&[1, 2], false, "OBJECTID"))), Step::Done(_, _)));
    }

    /// An ArcGIS layer whose description lists protocol buffers is read in `f=pbf` pages, in the
    /// order of its object ids, into one layer (#1326); [`begin`] keeps reading it in GeoJSON. A
    /// first page that can't be fetched, or comes but can't be read as one, has the layer read in
    /// GeoJSON pages; a later one that fails, a server that
    /// sends its first page again, a page of other fields, coordinate system or geometry type and
    /// the limit end the read with the pages read so far, and a note. What the pages' features lost is said once, summed.
    #[test]
    fn arcgis_pbf_pages_joined_when_the_layer_lists_them() {
        use crate::esripbf::tests::{page as pbf, page_with_z as pbf_z};
        let query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson&token=t";
        let description = "https://x.org/arcgis/rest/services/P/FeatureServer/0?f=json&token=t";
        let layer = br#"{"objectIdField": "OBJECTID", "maxRecordCount": 2, "supportedQueryFormats": "JSON, geoJSON, PBF",
            "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true}}"#;
        let offset = |u: &str| query_value(u, "resultOffset").and_then(|v| v.parse::<u64>().ok());
        // Five features in pages of two, each cut off unless it reaches the last.
        let pbf_page = |u: &str| offset(u).map(|o| pbf(&(o..(o + 2).min(5)).collect::<Vec<_>>(), o + 2 < 5, "OBJECTID"));
        let json_page = |u: &str| {
            let o = offset(u)?;
            let features: Vec<_> = (o..(o + 2).min(5)).map(|i| serde_json::json!({"type": "Feature", "id": i, "properties": {}})).collect();
            let mut p = serde_json::json!({"type": "FeatureCollection", "features": features});
            if o + 2 < 5 {
                p["properties"] = serde_json::json!({"exceededTransferLimit": true});
            }
            serde_json::to_vec(&p).ok()
        };
        // Reads to the end, answering by address and keeping the addresses asked for.
        let run = |pbf_reads: bool, max: usize, answer: &dyn Fn(&str) -> Result<Vec<u8>, String>| {
            let mut asked = Vec::new();
            let mut step = if pbf_reads { begin_with_pbf(query, max) } else { begin(query, max) };
            loop {
                match step {
                    Step::Fetch(pages) => {
                        asked.push(pages.next_url().to_string());
                        let a = if pages.next_url() == description { Ok(layer.to_vec()) } else { answer(pages.next_url()) };
                        step = (*pages).land(a);
                    }
                    other => return (other, asked),
                }
            }
        };
        let ids = |ds: &crate::Dataset| -> Vec<f64> { ds.features.iter().filter_map(|f| f.attrs.first()?.as_f64()).collect() };
        let pbf_server = |u: &str| {
            if query_value(u, "f") == Some("pbf") { pbf_page(u).ok_or_else(|| "404".to_string()) } else { Err("not asked".into()) }
        };

        // The pages as protocol buffers, from offset 0, into one layer.
        let (step, asked) = run(true, 100, &pbf_server);
        let Step::Decoded(ds, report, note) = step else { panic!("{step:?}") };
        assert_eq!((ids(&ds), note, report.messages.len()), (vec![0.0, 1.0, 2.0, 3.0, 4.0], None, 0));
        assert_eq!(ds.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3, 4, 5], "numbered on");
        assert_eq!(
            asked[1],
            format!("{}&f=pbf", query.replace("&f=geojson", "") + "&resultOffset=0&resultRecordCount=2&orderByFields=OBJECTID")
        );
        assert!(asked[2].contains("resultOffset=2&") && asked[3].contains("resultOffset=4&") && asked.len() == 4, "{asked:?}");
        assert!(asked[1..].iter().all(|u| query_value(u, "f") == Some("pbf") && query_value(u, "token") == Some("t")), "{asked:?}");

        // `begin` reads the same layer in GeoJSON.
        let (step, asked) = run(false, 100, &|u: &str| json_page(u).ok_or_else(|| "404".to_string()));
        assert!(matches!(step, Step::Done(_, ref notes) if notes.is_empty()), "{step:?}");
        assert!(asked[1..].iter().all(|u| query_value(u, "f") == Some("geojson")), "{asked:?}");

        // A first page refused as a protocol buffer: GeoJSON pages from the start.
        let (step, asked) = run(true, 100, &|u: &str| {
            if query_value(u, "f") == Some("pbf") {
                Ok(br#"{"error": {"code": 400}}"#.to_vec())
            } else {
                json_page(u).ok_or_else(|| "404".to_string())
            }
        });
        let Step::Done(joined, notes) = step else { panic!("{step:?}") };
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.starts_with("its protocol buffer pages couldn't be read (") && note.ends_with("so it is read in GeoJSON"), "{note:?}");
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(v["features"].as_array().map(Vec::len), Some(5));
        assert_eq!(asked.len(), 5, "the description, the refused page, then three in GeoJSON: {asked:?}");
        assert!(asked[2].contains("resultOffset=0&") && query_value(&asked[2], "f") == Some("geojson"), "{asked:?}");

        // A query that asks for protocol buffers itself is read in GeoJSON pages, when its first
        // page can't be read as one.
        let pbf_query = query.replace("f=geojson", "f=pbf");
        let mut asked = Vec::new();
        let mut step = begin_with_pbf(&pbf_query, 100);
        while let Step::Fetch(pages) = step {
            let u = pages.next_url().to_string();
            let a = if u == description {
                Ok(layer.to_vec())
            } else if query_value(&u, "f") == Some("pbf") {
                Ok(br#"{"error": {"code": 400}}"#.to_vec())
            } else {
                json_page(&u).ok_or_else(|| "404".to_string())
            };
            asked.push(u);
            step = (*pages).land(a);
        }
        let Step::Done(joined, notes) = step else { panic!("{step:?}") };
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.starts_with("its protocol buffer pages couldn't be read (") && note.ends_with("so it is read in GeoJSON"), "{note:?}");
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(v["features"].as_array().map(Vec::len), Some(5));
        assert!(asked.len() == 5 && asked[2..].iter().all(|u| query_value(u, "f") == Some("geojson")), "{asked:?}");

        // A first page that can't be fetched: GeoJSON pages from the start too, the whole layer
        // (the query as it is would hold its first page only).
        let (step, asked) = run(true, 100, &|u: &str| {
            if query_value(u, "f") == Some("pbf") { Err("http status: 500".into()) } else { json_page(u).ok_or_else(|| "404".to_string()) }
        });
        let Step::Done(joined, notes) = step else { panic!("{step:?}") };
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(note.loss, None, "{note:?}");
        assert!(note.starts_with("its protocol buffer pages couldn't be read (") && note.contains("so it is read in GeoJSON"), "{note:?}");
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(v["features"].as_array().map(Vec::len), Some(5));
        assert!(asked.len() == 6 && asked[3..].iter().all(|u| query_value(u, "f") == Some("geojson")), "{asked:?}");
        assert!(asked[3..].iter().all(|u| query_value(u, "resultRecordCount") == Some("2")), "{asked:?}");
        assert!(!asked.iter().any(|u| u == query), "{asked:?}");
        assert!(note.contains("(http status: 500)"), "{note:?}");
        // A long reason is said cut.
        let (step, _) = run(true, 100, &|u: &str| {
            if query_value(u, "f") == Some("pbf") { Err("x".repeat(1000)) } else { json_page(u).ok_or_else(|| "404".to_string()) }
        });
        let Step::Done(_, notes) = step else { panic!("{step:?}") };
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert!(note.text.len() < 300 && note.contains("x…)"), "{note:?}");
        // A credential in the reason isn't said (an address's query isn't, nor what follows it).
        let (step, _) = run(true, 100, &|u: &str| {
            if query_value(u, "f") == Some("pbf") {
                Err("timed out: https://x.org/q?token=hidden".into())
            } else {
                json_page(u).ok_or_else(|| "404".to_string())
            }
        });
        let Step::Done(_, notes) = step else { panic!("{step:?}") };
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert!(!note.contains("hidden") && note.contains("(timed out: https://x.org/q"), "{note:?}");

        // A later page that fails: the pages read, said.
        let (step, _) = run(true, 100, &|u: &str| if offset(u) == Some(2) { Err("http status: 500".into()) } else { pbf_server(u) });
        let Step::Decoded(ds, _, Some(note)) = step else { panic!("{step:?}") };
        assert_eq!(ids(&ds), [0.0, 1.0]);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.contains("after feature 2 couldn't be read"), "{note:?}");

        // A server that ignores the offset: its first page isn't read twice.
        let (step, _) = run(true, 100, &|u: &str| pbf_server(&u.replace("resultOffset=2&", "resultOffset=0&")));
        let Step::Decoded(ds, _, Some(note)) = step else { panic!("{step:?}") };
        assert_eq!(ids(&ds), [0.0, 1.0]);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.contains("first features again"), "{note:?}");

        // A page of other fields isn't joined.
        let (step, _) = run(true, 100, &|u: &str| {
            if offset(u) == Some(2) { Ok(pbf(&[2, 3], true, "FID")) } else { pbf_server(u) }
        });
        let Step::Decoded(ds, _, Some(note)) = step else { panic!("{step:?}") };
        assert_eq!(ds.features.len(), 2);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.contains("other fields"), "{note:?}");

        // The limit cuts it short, with a note.
        let (step, _) = run(true, 3, &pbf_server);
        let Step::Decoded(ds, _, Some(note)) = step else { panic!("{step:?}") };
        assert_eq!(ids(&ds), [0.0, 1.0, 2.0]);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit), "{note:?}");
        assert!(note.contains("first 3 features"), "{note:?}");
        // A page cut at the limit: what the features left out lost isn't counted.
        let z_server = |u: &str| -> Result<Vec<u8>, String> {
            let o = offset(u).ok_or_else(|| "404".to_string())?;
            Ok(pbf_z(&(o..(o + 2).min(5)).collect::<Vec<_>>(), o + 2 < 5, "OBJECTID"))
        };
        let (step, _) = run(true, 3, &z_server);
        let Step::Decoded(ds, report, Some(note)) = step else { panic!("{step:?}") };
        assert_eq!(ids(&ds), [0.0, 1.0, 2.0]);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit), "{note:?}");
        assert!(note.contains("first 3 features"), "{note:?}");
        // The heights are kept across the pages joined.
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        assert!(ds.features.rows().all(|r| r.zm().as_deref().and_then(crate::Zm::z).is_some_and(|z| z.len() == 1)));

        let fresh = || Pages {
            url: query.into(),
            doc: serde_json::Value::Null,
            features: Vec::new(),
            max: 100,
            seen: std::collections::HashSet::new(),
            next: String::new(),
            from: String::new(),
            phase: Phase::Offsets { size: 2, order: None, start: None, first: None, pbf: true, smaller: 0, fallback_size: 2 },
            decoded: None,
            placed_as: None,
            decoded_bytes: 0,
            decoded_budget: max_decoded_bytes(),
            pbf_failed: None,
            paging_failed: None,
            sort_dropped: None,
            measures: false,
            vertical: None,
            decode_pbf: true,
            drawing_info: None,
        };
        // A page in another coordinate system, or of another geometry type, isn't joined; one
        // that doesn't say its system is.
        let page = |ids: &[u64], crs: Option<crate::raster::Crs>, geometry_type: crate::GeometryType| {
            let mut page = crate::esripbf::read_page(&pbf(ids, true, "OBJECTID"), "query").unwrap();
            page.dataset.crs = crs;
            page.dataset.geometry_type = geometry_type;
            page
        };
        let (lonlat, point) = (Some(crate::raster::Crs::LonLat), crate::GeometryType::Point);
        for (crs, geometry_type, stopped) in [
            (Some(crate::raster::Crs::WebMercator), point, Some("another coordinate system")),
            (lonlat, crate::GeometryType::Polyline, Some("another geometry type")),
            (None, point, None),
            (lonlat, crate::GeometryType::None, None),
        ] {
            let Step::Fetch(first) = fresh().join_page(page(&[0, 1], lonlat, point)) else { panic!("the first page") };
            match ((*first).join_page(page(&[2, 3], crs, geometry_type)), stopped) {
                (Step::Decoded(ds, _, Some(note)), Some(what)) => {
                    assert_eq!(ds.features.len(), 2);
                    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
                    assert!(note.contains(what), "{note:?}");
                }
                (Step::Fetch(p), None) => assert_eq!(p.read(), 4),
                (other, _) => panic!("{crs:?} {geometry_type:?}: {other:?}"),
            }
        }
        // An empty object id doesn't mark a page: two pages that start with one are both read.
        let blank = |ids: &[u64]| {
            let mut p = page(ids, lonlat, point);
            let i = p.object_id_field.unwrap();
            p.dataset.features.set_value(0, i, crate::Value::Null);
            p
        };
        let Step::Fetch(first) = fresh().join_page(blank(&[0, 1])) else { panic!("the first page") };
        let Step::Fetch(p) = (*first).join_page(blank(&[2, 3])) else { panic!("an empty object id taken for a page sent again") };
        assert_eq!(p.read(), 4);
        // A page without object ids sent again is told so, even cut shorter by the limit.
        let idless = |limit: usize| {
            let mut p = crate::esripbf::read_page_within(&pbf(&[0, 1], true, "OBJECTID"), "query", limit).unwrap();
            p.object_id_field = None;
            p
        };
        let Step::Fetch(first) = fresh().join_page(idless(usize::MAX)) else { panic!("the first page") };
        let Step::Decoded(ds, _, Some(note)) = (*first).join_page(idless(1)) else { panic!("a page sent again, cut, joined") };
        assert_eq!(ds.features.len(), 2);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.contains("first features again"), "{note:?}");
        // Pages are joined by their fields' names and types: another alias doesn't stop the read.
        let Step::Fetch(first) = fresh().join_page(page(&[0, 1], lonlat, point)) else { panic!("the first page") };
        let mut aliased = page(&[2, 3], lonlat, point);
        aliased.dataset.fields[0].alias = Some("Object id".into());
        let Step::Fetch(p) = (*first).join_page(aliased) else { panic!("another alias taken for other fields") };
        assert_eq!(p.read(), 4);
        // A page that would take the layer past its memory budget isn't joined, and says so; the
        // first page is kept whatever it takes, and one within the budget is joined.
        let first = page(&[0, 1], lonlat, point);
        assert!(first.memory > 0);
        let budget = first.memory * 3 / 2;
        let Step::Fetch(mut p) = fresh().join_page(first) else { panic!("the first page") };
        p.decoded_budget = budget;
        let Step::Decoded(ds, _, Some(note)) = (*p).join_page(page(&[2, 3], lonlat, point)) else { panic!("past the budget") };
        assert_eq!(ids(&ds), [0.0, 1.0]);
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedOverLimit), "{note:?}");
        assert!(note.contains("after feature 2 would take the layer past 0 MB of memory"), "{note:?}");
        let mut p = fresh();
        p.decoded_budget = 0;
        let Step::Fetch(mut p) = p.join_page(page(&[0, 1], lonlat, point)) else { panic!("the first page, over the budget") };
        p.decoded_budget = usize::MAX;
        let Step::Fetch(p) = (*p).join_page(page(&[2, 3], lonlat, point)) else { panic!("within the budget") };
        assert_eq!(p.read(), 4);
        assert!(p.decoded_bytes > 0);
        // What the features lost, summed over the pages and said once.
        let mut pages = fresh();
        for (ids, more, rings) in [(&[0, 1][..], true, 2), (&[2, 3][..], false, 3)] {
            let mut page = crate::esripbf::read_page(&pbf(ids, more, "OBJECTID"), "query").unwrap();
            page.losses.flat_rings = rings;
            pages = match pages.join_page(page) {
                Step::Fetch(p) => *p,
                Step::Decoded(_, report, None) => {
                    assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["5 polygon rings have no area and are left out"]);
                    break;
                }
                other => panic!("{other:?}"),
            };
        }
    }

    /// Protocol buffer pages only when the layer's description lists them and names its page
    /// size: a layer that names none, or doesn't list them, is read in GeoJSON as before.
    #[test]
    fn arcgis_pbf_pages_only_when_listed_with_a_page_size() {
        let query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson";
        let description = "https://x.org/arcgis/rest/services/P/FeatureServer/0?f=json";
        // One page that holds the whole layer.
        let page = br#"{"type": "FeatureCollection", "features": [{"type": "Feature", "id": 0, "properties": {}}]}"#;
        for (layer, first) in [
            // No page size: the query as it is first, in GeoJSON.
            (
                r#"{"hasZ": false, "hasM": false, "supportedQueryFormats": "JSON, geoJSON, PBF", "advancedQueryCapabilities": {"supportsPagination": true}}"#,
                Some(query),
            ),
            // Protocol buffers not listed: GeoJSON pages from the start.
            (
                r#"{"maxRecordCount": 1, "supportedQueryFormats": "JSON, geoJSON", "advancedQueryCapabilities": {"supportsPagination": true}}"#,
                None,
            ),
        ] {
            let mut asked = Vec::new();
            let mut step = begin_with_pbf(query, 100);
            while let Step::Fetch(pages) = step {
                let u = pages.next_url().to_string();
                let a = if u == description { Ok(layer.as_bytes().to_vec()) } else { Ok(page.to_vec()) };
                asked.push(u);
                step = (*pages).land(a);
            }
            assert!(matches!(step, Step::Done(_, ref notes) if notes.is_empty()), "{layer}: {step:?}");
            assert!(asked.len() == 2 && asked[0] == description, "{layer}: {asked:?}");
            assert!(query_value(&asked[1], "f") == Some("geojson"), "{layer}: {asked:?}");
            if let Some(first) = first {
                assert_eq!(asked[1], first);
            }
        }
    }

    #[test]
    fn with_format_replaces_the_format_in_any_case_and_keeps_the_fragment() {
        let q = "https://x.org/FeatureServer/0/query?F=geojson&where=1%3D1&f=json#part";
        assert_eq!(with_format(q, "pbf"), "https://x.org/FeatureServer/0/query?where=1%3D1&f=pbf#part");
        assert_eq!(with_format("https://x.org/FeatureServer/0/query", "pbf"), "https://x.org/FeatureServer/0/query?f=pbf");
        assert_eq!(with_format("https://x.org/q?f=pbf", "geojson"), "https://x.org/q?f=geojson");
    }

    /// An ArcGIS layer's description first: a layer that pages is read from the start in pages of
    /// its `maxRecordCount` ordered by its object ids (a page asked for in no order may hold other
    /// features than the ordered first: Hawaii's zoning did), each from where the last stopped,
    /// until a page no longer says it was cut off; its query as it is is never fetched. A layer
    /// naming no page size is fetched as it is, then read again in pages as long as its answer
    /// when it was cut off. A layer that can't be paged, or whose paging fails before a page is
    /// read, comes back as it was (with its note).
    #[test]
    fn arcgis_pages_joined_from_offsets() {
        let query = "https://x.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&outFields=*&f=geojson&token=t";
        // A page of the features `from..to` (of 5), cut off unless it reaches the last.
        let page = |from: u64, to: u64| {
            let features: Vec<_> = (from..to).map(|i| serde_json::json!({"type": "Feature", "id": i, "properties": {}})).collect();
            let mut p = serde_json::json!({"type": "FeatureCollection", "features": features});
            if to < 5 {
                p["properties"] = serde_json::json!({"exceededTransferLimit": true});
            }
            serde_json::to_vec(&p).unwrap()
        };
        let layer = |extra: &str| {
            format!(r#"{{"currentVersion": 11.1, "objectIdField": "OBJECTID", "hasZ": false, "hasM": false, "advancedQueryCapabilities": {{"supportsPagination": true}}{extra}}}"#)
                .into_bytes()
        };
        let ids = |b: &[u8]| -> Vec<u64> {
            let v: serde_json::Value = serde_json::from_slice(b).unwrap();
            v["features"].as_array().unwrap().iter().map(|f| f["id"].as_u64().unwrap()).collect()
        };
        // Answers by address, keeping the addresses asked for.
        let server = |info: Vec<u8>| {
            move |asked: &mut Vec<String>, u: &str| -> Result<Vec<u8>, String> {
                asked.push(u.to_string());
                if u == "https://x.org/arcgis/rest/services/P/FeatureServer/0?f=json&token=t" {
                    return Ok(info.clone());
                }
                let at = |k: &str| query_value(u, k).and_then(|v| v.parse::<u64>().ok());
                match (at("resultOffset"), at("resultRecordCount")) {
                    (Some(o), Some(n)) => Ok(page(o, (o + n).min(5))),
                    _ => Err("http status: 404".into()),
                }
            }
        };
        // The description, then the pages: the query as it is (whose first page, in the server's
        // own order, would be read and thrown away) isn't fetched.
        let mut asked = Vec::new();
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let (joined, notes) = super::join_pages(query, 100, |u| {
            assert_ne!(u, query, "the query isn't fetched as it is");
            answer(&mut asked, u)
        })
        .unwrap();
        assert_eq!((ids(&joined), notes.is_empty()), (vec![0, 1, 2, 3, 4], true));
        assert_eq!(asked[0], "https://x.org/arcgis/rest/services/P/FeatureServer/0?f=json&token=t");
        assert_eq!(asked[1], format!("{query}&resultOffset=0&resultRecordCount=2&orderByFields=OBJECTID"));
        assert!(asked[2].contains("resultOffset=2&resultRecordCount=2") && asked[3].contains("resultOffset=4&resultRecordCount=2"));
        assert_eq!(asked.len(), 4);
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!(v["type"], "FeatureCollection");
        assert!(v.pointer("/properties/exceededTransferLimit").is_none());
        assert!(answer_cut(query, &joined).is_none());
        // A layer under its record limit: its description and one page.
        let mut asked = Vec::new();
        let answer = server(layer(r#", "maxRecordCount": 5"#));
        let (joined, notes) = super::join_pages(query, 100, |u| answer(&mut asked, u)).unwrap();
        assert_eq!((ids(&joined), notes.is_empty(), asked.len()), (vec![0, 1, 2, 3, 4], true, 2));
        // Pages that fail before one is read: the query as it is, as it came, saying why; an error
        // when that can't be fetched either.
        let mut asked = Vec::new();
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let (joined, note) = join_pages(query, page(0, 2), 100, |u| {
            if u.contains("resultOffset") { Err("http status: 500".into()) } else { answer(&mut asked, u) }
        });
        assert_eq!((joined, asked.len()), (page(0, 2), 1));
        assert!(note.as_deref().is_some_and(|n| n.contains("from its start") && n.contains("http status: 500")), "{note:?}");
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let failed = super::join_pages(query, 100, |u| {
            if u.contains("resultOffset") || u == query { Err("http status: 500".into()) } else { answer(&mut Vec::new(), u) }
        });
        let error = failed.unwrap_err();
        assert!(error.contains("FeatureServer/0") && error.contains("offset 0") && error.contains("http status: 500"), "{error}");
        // The limit cuts it short, with a note.
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let (joined, note) = join_pages(query, page(0, 2), 3, |u| answer(&mut Vec::new(), u));
        assert_eq!(ids(&joined), [0, 1, 2]);
        assert!(note.is_some_and(|n| n.contains("first 3 features")));
        // A hostile `maxRecordCount` isn't asked for: the pages are as long as the first.
        for hostile in
            [r#", "maxRecordCount": 0"#, r#", "maxRecordCount": -5"#, r#", "maxRecordCount": 1e300"#, r#", "maxRecordCount": "x""#, ""]
        {
            let mut asked = Vec::new();
            let answer = server(layer(hostile));
            let (joined, note) = join_pages(query, page(0, 2), 100, |u| answer(&mut asked, u));
            assert_eq!((ids(&joined), note), (vec![0, 1, 2, 3, 4], None), "{hostile}");
            assert!(asked[1].contains("resultOffset=0&resultRecordCount=2&"), "{hostile}: {asked:?}");
        }
        let answer = server(layer(r#", "maxRecordCount": 18446744073709551615"#));
        assert_eq!(ids(&join_pages(query, page(0, 2), 100, |u| answer(&mut Vec::new(), u)).0), [0, 1, 2, 3, 4]);
        // A layer that doesn't page (or says nothing of it, before 10.3), or whose description
        // can't be read: the first page as it came, which says it was cut off.
        for info in [
            br#"{"currentVersion": 11, "advancedQueryCapabilities": {"supportsPagination": false}}"#.to_vec(),
            br#"{"currentVersion": 10.22, "maxRecordCount": 2}"#.to_vec(),
            b"<html>".to_vec(),
        ] {
            let mut asked = Vec::new();
            let answer = server(info);
            let (joined, note) = join_pages(query, page(0, 2), 100, |u| answer(&mut asked, u));
            assert_eq!((joined, note), (page(0, 2), None));
            assert_eq!(asked.len(), 1);
            assert!(answer_cut(query, &page(0, 2)).is_some_and(|n| n.contains("record limit")));
        }
        // A server that ignores `resultOffset` sends its first page again: not read twice.
        let (joined, note) =
            join_pages(query, page(0, 2), 100, |u| if u.contains("resultOffset") { Ok(page(0, 2)) } else { Ok(layer("")) });
        assert_eq!(ids(&joined), [0, 1]);
        assert!(note.is_some_and(|n| n.contains("first features again")));
        // Paging that fails before a page is read (a page that adds nothing would ask for itself
        // again; a page that can't be fetched): the first page as it came.
        let empty = br#"{"type":"FeatureCollection","features":[],"properties":{"exceededTransferLimit":true}}"#;
        // Why the pages failed is said with it (#2639).
        let (joined, note) =
            join_pages(query, page(0, 2), 100, |u| if u.contains("resultOffset") { Ok(empty.to_vec()) } else { Ok(layer("")) });
        assert_eq!(joined, page(0, 2));
        assert!(
            note.as_deref()
                .is_some_and(|n| n.starts_with("the layer couldn't be read in pages from its start, so only its first page is read")
                    && n.contains("earlier page")),
            "{note:?}"
        );
        let (joined, note) =
            join_pages(query, page(0, 2), 100, |u| if u.contains("resultOffset") { Err("http status: 500".into()) } else { Ok(layer("")) });
        assert_eq!(joined, page(0, 2));
        assert!(
            note.as_deref().is_some_and(|n| n.contains("from its start") && n.contains("(http status: 500)") && n.contains("offset 0")),
            "{note:?}"
        );
        // A page that fails later ends the reading with what was read, and says so.
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let (joined, note) = join_pages(query, page(0, 2), 100, |u| {
            if u.contains("resultOffset=2&") { Err("http status: 500".into()) } else { answer(&mut Vec::new(), u) }
        });
        assert_eq!(ids(&joined), [0, 1]);
        assert!(note.is_some_and(|n| n.contains("after feature 2 couldn't be read (http status: 500)")));
        // Only an ArcGIS query is described and paged, and not one that asks for a window of its
        // own; one whose layer names no page size, only when it was cut off.
        let unasked = |_: &str| -> Result<Vec<u8>, String> { panic!("no page is asked for") };
        let elsewhere = "https://x.org/collections/a/items?f=json";
        assert_eq!(join_pages(elsewhere, page(0, 2), 100, unasked), (page(0, 2), None));
        let window = format!("{query}&resultRecordCount=2");
        assert_eq!(join_pages(&window, page(0, 2), 100, unasked), (page(0, 2), None));
        let mut asked = Vec::new();
        let answer = server(layer(""));
        assert_eq!(join_pages(query, page(0, 5), 100, |u| answer(&mut asked, u)), (page(0, 5), None));
        assert_eq!(asked.len(), 1);
        // A limit of none: an empty collection, said.
        let answer = server(layer(r#", "maxRecordCount": 2"#));
        let (joined, notes) = super::join_pages(query, 0, |u| answer(&mut Vec::new(), u)).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&joined).unwrap(),
            serde_json::json!({"type": "FeatureCollection", "features": []})
        );
        assert!(notes.iter().any(|n| n.contains("first 0 features")));
    }

    /// Large polygon pages may fail even below the advertised record limit. Retry the same
    /// offset in either format, keep the smaller size, and report the reductions only when used.
    #[test]
    fn arcgis_pages_retry_at_smaller_sizes() {
        use crate::esripbf::tests::page as pbf;
        let query = "https://x.org/rest/services/P/MapServer/28/query?where=COUNTY%3D1&f=geojson&token=t";
        let description = br#"{"maxRecordCount":8,"objectIdField":"OBJECTID","supportedQueryFormats":"geoJSON,PBF",
            "advancedQueryCapabilities":{"supportsPagination":true}}"#;
        for binary in [false, true] {
            for fails_at in [None, Some(0), Some(8)] {
                let mut step = if binary { begin_with_pbf(query, 100) } else { begin(query, 100) };
                let mut asked = Vec::new();
                let (ids, note) = loop {
                    let Step::Fetch(pages) = step else {
                        break match step {
                            Step::Done(bytes, notes) => {
                                let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                                (
                                    v["features"].as_array().unwrap().iter().map(|f| f["id"].as_u64().unwrap()).collect::<Vec<_>>(),
                                    notes.into_iter().next(),
                                )
                            }
                            Step::Decoded(ds, _, note) => (ds.features.iter().map(|f| f.attrs[0].as_f64().unwrap() as u64).collect(), note),
                            other => panic!("{other:?}"),
                        };
                    };
                    if pages.describing() {
                        step = pages.land(Ok(description.to_vec()));
                        continue;
                    }
                    let url = pages.next_url();
                    assert_eq!(query_value(url, "where"), Some("COUNTY%3D1"));
                    assert_eq!(query_value(url, "token"), Some("t"));
                    assert_eq!(query_value(url, "orderByFields"), Some("OBJECTID"));
                    let offset = query_value(url, "resultOffset").unwrap().parse::<u64>().unwrap();
                    let size = query_value(url, "resultRecordCount").unwrap().parse::<u64>().unwrap();
                    asked.push((offset, size));
                    let answer = if fails_at.is_some_and(|at| offset >= at) && size > 2 {
                        Err(if size == 8 {
                            if fails_at == Some(8) { "timeout: global" } else { "http status: 500" }
                        } else {
                            "Connection reset by peer"
                        }
                        .into())
                    } else {
                        let end = (offset + size).min(13);
                        let ids = (offset..end).collect::<Vec<_>>();
                        Ok(if binary {
                            pbf(&ids, end < 13, "OBJECTID")
                        } else {
                            serde_json::to_vec(&serde_json::json!({"type":"FeatureCollection", "exceededTransferLimit": end < 13,
                                "features": ids.iter().map(|id| serde_json::json!({"type":"Feature","id":id,"properties":{}})).collect::<Vec<_>>() })).unwrap()
                        })
                    };
                    step = pages.land(answer);
                };
                assert_eq!(ids, (0..13).collect::<Vec<_>>(), "{binary}, {fails_at:?}: {asked:?}");
                if let Some(at) = fails_at {
                    assert!(asked.windows(3).any(|w| w == [(at, 8), (at, 4), (at, 2)]), "{asked:?}");
                    let note = note.unwrap();
                    assert_eq!(note.loss, None, "{note:?}");
                    assert!(note.contains("2") && note.contains("smaller pages"), "{note:?}");
                } else {
                    assert_eq!(note, None);
                }
            }
        }
    }

    /// Persistent failures stop at one feature, while authorization, cancellation and exhausted
    /// budgets never shrink a page. Kept features still report the failed layer and offset.
    #[test]
    fn arcgis_retries_are_bounded_and_do_not_retry_read_limits() {
        let query = "https://x.org/rest/services/P/MapServer/28/query?where=1%3D1&f=geojson";
        let description = br#"{"maxRecordCount":8,"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let first = br#"{"type":"FeatureCollection","exceededTransferLimit":true,"features":[{"id":0},{"id":1}]}"#;
        for (error, sizes) in [
            ("http status: 503", vec![8, 4, 2, 1]),
            ("envelope", vec![8, 4, 2, 1]),
            ("HTTP 403", vec![8]),
            ("http status: 503 (retry after 30 s)", vec![8]),
            ("cancelled while it was read", vec![8]),
            ("the pages timed out", vec![8]),
            ("the pages are larger than RustGIS downloads", vec![8]),
        ] {
            let mut asked = Vec::new();
            let (bytes, notes) = super::join_pages(query, 100, |url| {
                if !url.contains("/query") {
                    return Ok(description.to_vec());
                }
                let offset = query_value(url, "resultOffset").unwrap().parse::<usize>().unwrap();
                if offset == 0 {
                    return Ok(first.to_vec());
                }
                assert_eq!(offset, 2);
                asked.push(query_value(url, "resultRecordCount").unwrap().parse::<usize>().unwrap());
                if error == "envelope" { Ok(br#"{"error":{"code":500,"message":"query failed"}}"#.to_vec()) } else { Err(error.into()) }
            })
            .unwrap();
            assert_eq!(asked, sizes, "{error}");
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(doc["features"].as_array().unwrap().len(), 2);
            assert_eq!(notes.len(), 1, "{notes:?}");
            let note = &notes[0];
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
            assert!(note.contains("MapServer/28") && note.contains("offset 2"), "{note:?}");
            assert_eq!(note.contains("smaller pages"), sizes.len() > 1, "{note:?}");
        }
    }

    /// Pages from the start that fail at every size, down to one feature, have the query fetched
    /// as it is: its answer comes with why the pages failed and how many smaller pages were tried
    /// (#2639); a query that pages well says nothing.
    #[test]
    fn arcgis_paging_that_fails_from_the_start_says_why_with_the_query_as_it_is() {
        let query = "https://x.org/rest/services/P/MapServer/28/query?where=1%3D1&f=geojson";
        let description = br#"{"maxRecordCount":8,"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let first = br#"{"type":"FeatureCollection","exceededTransferLimit":true,"features":[{"id":0},{"id":1}]}"#;
        for fails in [true, false] {
            let mut sizes = Vec::new();
            let (bytes, notes) = super::join_pages(query, 100, |url| {
                if !url.contains("/query") {
                    return Ok(description.to_vec());
                }
                let Some(size) = query_value(url, "resultRecordCount") else { return Ok(first.to_vec()) };
                sizes.push(size.parse::<usize>().unwrap());
                if fails {
                    Err("http status: 503".into())
                } else {
                    Ok(br#"{"type":"FeatureCollection","features":[{"id":0},{"id":1},{"id":2}]}"#.to_vec())
                }
            })
            .unwrap();
            let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if fails {
                assert_eq!(sizes, [8, 4, 2, 1]);
                assert_eq!(bytes, first.to_vec());
                assert_eq!(notes.len(), 1, "{notes:?}");
                let note = &notes[0];
                assert_eq!(note.loss, None, "{note:?}");
                assert!(
                    note.starts_with("the layer couldn't be read in pages from its start, so it is read as its query answers"),
                    "{note:?}"
                );
                assert!(note.contains("MapServer/28") && note.contains("offset 0") && note.contains("http status: 503"), "{note:?}");
                assert!(note.contains("3 failed page request(s) retried with smaller pages"), "{note:?}");
            } else {
                assert_eq!(sizes, [8]);
                assert_eq!(doc["features"].as_array().unwrap().len(), 3);
                assert!(notes.is_empty(), "{notes:?}");
            }
        }
    }

    #[test]
    fn a_layer_address_says_which_service_to_list() {
        let root = "https://hazards.fema.gov/arcgis/rest/services/public/NFHL/MapServer";
        let error = parse(&format!("{root}/21?f=json"), br#"{"currentVersion":11,"id":21,"name":"Flood"}"#).unwrap_err();
        assert!(error.contains(root) && error.contains("service.layers") && error.contains("21"), "{error}");
    }

    /// An ArcGIS layer's description gives how it is drawn (its `drawingInfo`) once, to be taken
    /// before its features are read; one without it gives nothing to say, and one that couldn't be
    /// read, or with a `drawingInfo` that isn't an object, says why (#2080, #2152).
    #[test]
    fn an_arcgis_description_gives_its_drawing_info_once() {
        let q = "https://x.org/a/MapServer/3/query?where=1%3D1&f=geojson";
        let drawing = serde_json::json!({"renderer": {"type": "simple"}, "transparency": 20});
        let unread = |why: &str| {
            Some(Err(format!("its service's symbology, which RustGIS couldn't read ({why}), drawn with RustGIS's single symbol")))
        };
        let json = |v: serde_json::Value| Ok(v.to_string().into_bytes());
        for (description, expected) in [
            (json(serde_json::json!({"currentVersion": 11, "drawingInfo": drawing})), Some(Ok(drawing.clone()))),
            (json(serde_json::json!({"currentVersion": 11, "drawingInfo": "simple"})), unread("not an object")),
            (json(serde_json::json!({"currentVersion": 11, "drawingInfo": null})), None),
            (json(serde_json::json!({"currentVersion": 11})), None),
            (json(serde_json::json!({"error": {"code": 498, "message": "Invalid token."}})), unread("service error: 498: Invalid token.")),
            (Ok(b"<html>busy</html>".to_vec()), unread("not JSON")),
            (json(serde_json::json!([1])), unread("not an object")),
            // The service's error, however long, as a description may be.
            (
                json(serde_json::json!({"error": {"code": 500, "message": "Failed.", "details": ["x".repeat(EDGE)]}})),
                unread("service error: 500: Failed."),
            ),
            // An address in the error isn't repeated: its path may hold a key.
            (Err("https://x.org/key/s3cr3t/a/MapServer/3: http status: 502".to_string()), unread("its description couldn't be fetched")),
            (Err("timeout: service page".to_string()), unread("timeout: service page")),
        ] {
            let Step::Fetch(mut pages) = begin(q, 100) else { panic!("the description is fetched first") };
            assert!(pages.describing());
            assert_eq!(pages.take_drawing_info(), None, "nothing to say before it is read");
            // Whatever it holds, the features are read next, as they are when it couldn't be read.
            let Step::Fetch(mut pages) = pages.land(description) else { panic!("then the features") };
            assert!(!pages.describing());
            assert_eq!(pages.take_drawing_info(), expected);
            assert_eq!(pages.take_drawing_info(), None, "only once");
        }
        let Step::Fetch(pages) = begin(q, 100) else { panic!("the description is fetched first") };
        let Step::Fetch(pages) = pages.land(Err("timed out".into())) else { panic!("then the features") };
        // Whether it has heights or measures isn't known, so they are asked for.
        assert_eq!(pages.next_url(), format!("{q}&returnZ=true&returnM=true"));
        // A query asking for a window of its own skips the description, and says so from the start;
        // another service's address has nothing to say.
        for window in ["resultOffset=10", "resultRecordCount=5"] {
            let Step::Fetch(mut pages) = begin(&format!("{q}&{window}"), 100) else { panic!("its features are fetched") };
            assert!(!pages.describing());
            let said = pages.take_drawing_info().and_then(Result::err).unwrap_or_default();
            assert!(said.contains("resultOffset or resultRecordCount"), "{said}");
        }
        let Step::Fetch(mut pages) = begin("https://x.org/collections/a/items?f=json", 100) else { panic!("its features are fetched") };
        assert_eq!(pages.take_drawing_info(), None);
    }

    /// The address the ArcGIS query form builds, most of its parameters blank, is read in every
    /// page: a service obeys the first of a repeated parameter, so a blank one left in place
    /// would be asked for again (#4307).
    #[test]
    fn arcgis_form_address_with_blank_parameters_is_read_in_every_page() {
        let form = "https://x.org/arcgis/rest/services/P/MapServer/0/query?where=1%3D1&text=&orderByFields=&resultOffset=&resultRecordCount=&f=geojson";
        assert!(pageable(form));
        let features = |from: u64, to: u64| -> Vec<serde_json::Value> {
            (from..to).map(|i| serde_json::json!({"type": "Feature", "id": i, "properties": {}})).collect()
        };
        let (joined, notes) = super::join_pages(form, 100, |u| {
            if u == "https://x.org/arcgis/rest/services/P/MapServer/0?f=json" {
                return Ok(
                    br#"{"objectIdField": "OBJECTID", "maxRecordCount": 2, "advancedQueryCapabilities": {"supportsPagination": true}}"#
                        .to_vec(),
                );
            }
            // As the service does: the first of a repeated parameter, blank or not.
            let at = |k: &str| query_value(u, k).and_then(|v| v.parse::<u64>().ok());
            let (Some(o), Some(n)) = (at("resultOffset"), at("resultRecordCount")) else { return Err("http status: 404".into()) };
            let mut page = serde_json::json!({"type": "FeatureCollection", "features": features(o, (o + n).min(5))});
            if o + n < 5 {
                page["properties"] = serde_json::json!({"exceededTransferLimit": true});
            }
            serde_json::to_vec(&page).map_err(|e| e.to_string())
        })
        .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&joined).unwrap();
        assert_eq!((v["features"].as_array().map(Vec::len), notes.is_empty()), (Some(5), true));
    }

    /// The addresses an ArcGIS layer is paged with: its description's (with the token), each page's
    /// (keeping the query's own order), and the order from the layer's object id field.
    #[test]
    fn arcgis_page_addresses() {
        let q = "https://x.org/a/MapServer/3/query?where=1%3D1&f=geojson#top";
        assert!(is_arcgis_query(q) && !is_arcgis_query("https://x.org/a/MapServer/3") && !is_arcgis_query("https://x.org/query"));
        assert_eq!(arcgis_layer_url(q), "https://x.org/a/MapServer/3?f=json");
        assert_eq!(
            arcgis_page_url(q, 4, 2, Some("FID")),
            "https://x.org/a/MapServer/3/query?where=1%3D1&f=geojson&resultOffset=4&resultRecordCount=2&orderByFields=FID#top"
        );
        // An order the query already has is kept.
        let ordered = "https://x.org/a/FeatureServer/0/query?orderByFields=NAME";
        assert_eq!(arcgis_page_url(ordered, 1, 1, Some("FID")), format!("{ordered}&resultOffset=1&resultRecordCount=1"));
        // Blank parameters, as the query form leaves them, are replaced, not left first.
        let form = "https://x.org/a/MapServer/3/query?where=1%3D1&orderByFields=&resultOffset=&resultRecordCount=&f=pbf";
        assert_eq!(
            arcgis_page_url(form, 4, 2, Some("FID")),
            "https://x.org/a/MapServer/3/query?where=1%3D1&f=pbf&resultOffset=4&resultRecordCount=2&orderByFields=FID"
        );
        // The object id field from the fields when `objectIdField` is missing; never a name that
        // isn't plain.
        let paging = |v: serde_json::Value| arcgis_paging(&v);
        let pages = serde_json::json!({"supportsPagination": true});
        assert_eq!(
            paging(serde_json::json!({"advancedQueryCapabilities": pages, "fields": [{"name": "FID", "type": "esriFieldTypeOID"}]})),
            Some(ArcgisPaging { size: None, order: Some("FID".into()) })
        );
        assert_eq!(
            paging(serde_json::json!({"advancedQueryCapabilities": pages, "maxRecordCount": 1000, "objectIdField": "id&f=html"})),
            Some(ArcgisPaging { size: Some(1000), order: None })
        );
        assert_eq!(paging(serde_json::json!({"maxRecordCount": 1000})), None);
    }

    /// The zooms a layer's tiles are asked for at: a WMS layer down to its least scale (its own
    /// hint or its parent's; WMS 1.1.1's `ScaleHint` too), else zoom 22, and out to its greatest;
    /// a WMTS layer over its matrices, or those its `TileMatrixSetLimits` name.
    #[test]
    fn zooms_from_scale_hints_and_tile_matrices() {
        let wms = |version: &str, layers: &str| {
            format!(
                r#"<WMS_Capabilities version="{version}" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://m.example.org/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><CRS>EPSG:3857</CRS><SRS>EPSG:3857</SRS>{layers}</Layer></Capability></WMS_Capabilities>"#
            )
        };
        let zooms = |doc: &str, name: &str| {
            parse("https://m.example.org/wms", doc.as_bytes()).unwrap().layers.into_iter().find(|l| l.name == name).unwrap().zooms
        };
        let equator = r#"<EX_GeographicBoundingBox><westBoundLongitude>-1</westBoundLongitude><eastBoundLongitude>1</eastBoundLongitude><southBoundLatitude>-1</southBoundLatitude><northBoundLatitude>1</northBoundLatitude></EX_GeographicBoundingBox>"#;
        let doc = wms(
            "1.3.0",
            &format!(
                r#"<Layer><Name>any</Name></Layer>
<Layer><Name>hinted</Name>{equator}<MinScaleDenominator>2132</MinScaleDenominator><MaxScaleDenominator>4400000</MaxScaleDenominator>
  <Layer><Name>child</Name>{equator}</Layer></Layer>"#
            ),
        );
        // No hint: down to 22.
        assert_eq!(zooms(&doc, "any"), Some((0, WMS_MAX_ZOOM)));
        // 1:2132 is zoom 18; 1:4 400 000 is past zoom 6's scale, within zoom 7's.
        assert_eq!(zooms(&doc, "hinted"), Some((7, 18)));
        assert_eq!(zooms(&doc, "child"), Some((7, 18)), "inherited");
        // Drawn down to 1:1000: zoom 19 (1:1066), not 20 (1:533, which it doesn't draw). A child
        // giving only its least scale keeps its parent's greatest.
        let deep = wms(
            "1.3.0",
            r#"<Layer><Name>deep</Name><MinScaleDenominator>1000</MinScaleDenominator><MaxScaleDenominator>4400000</MaxScaleDenominator>
  <Layer><Name>own least</Name><MinScaleDenominator>500</MinScaleDenominator></Layer></Layer>"#,
        );
        assert_eq!(zooms(&deep, "deep"), Some((7, 19)));
        assert_eq!(zooms(&deep, "own least"), Some((7, 20)));
        // WMS 1.1.1: a pixel's diagonal on the ground, 0.85 m (0.6 m a side: 1:2142).
        let old = wms("1.1.1", r#"<Layer><Name>old</Name><ScaleHint min="0.85" max="0"/></Layer>"#);
        assert_eq!(zooms(&old, "old"), Some((0, 18)));
        // A WMTS layer: its matrices' zooms, or those its limits name.
        let wmts = |limits: &str| {
            let matrix = |z: u32| {
                format!(
                    "<TileMatrix><ows:Identifier>{z}</ows:Identifier><ScaleDenominator>{}</ScaleDenominator><TopLeftCorner>-20037508.34278925 20037508.34278925</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>{}</MatrixWidth><MatrixHeight>{}</MatrixHeight></TileMatrix>",
                    Z0_SCALE / f64::from(1u32 << z),
                    1u32 << z,
                    1u32 << z
                )
            };
            let ms: String = (0..=20).map(matrix).collect();
            format!(
                r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>
<Layer><ows:Title>Photo</ows:Title><ows:Identifier>photo</ows:Identifier><TileMatrixSetLink><TileMatrixSet>gm</TileMatrixSet>{limits}</TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/jpeg" template="https://t.example.org/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.jpeg"/></Layer>
<TileMatrixSet><ows:Identifier>gm</ows:Identifier><ows:SupportedCRS>EPSG:3857</ows:SupportedCRS>{ms}</TileMatrixSet></Contents></Capabilities>"#
            )
        };
        let photo = |doc: &str| parse("https://t.example.org/WMTSCapabilities.xml", doc.as_bytes()).unwrap().layers[0].zooms;
        assert_eq!(photo(&wmts("")), Some((0, 20)), "past the usual 19");
        let limits = "<TileMatrixSetLimits><TileMatrixLimits><TileMatrix>8</TileMatrix></TileMatrixLimits><TileMatrixLimits><TileMatrix>17</TileMatrix></TileMatrixLimits></TileMatrixSetLimits>";
        assert_eq!(photo(&wmts(limits)), Some((8, 17)));
    }

    /// WMTS layers whose tile matrix sets are in another system (#769): swisstopo's LV95, its
    /// corners east first, and one in longitude/latitude written latitude first (EPSG:4326): read
    /// as matrices in the system, the layer's address asking for them by `{nm}`, `{ncol}`, `{nrow}`.
    #[test]
    fn wmts_layers_in_other_systems() {
        let caps = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>
<Layer><ows:Title>Map</ows:Title><ows:Identifier>map</ows:Identifier>
 <ows:WGS84BoundingBox><ows:LowerCorner>5.1 45.4</ows:LowerCorner><ows:UpperCorner>11.5 48.2</ows:UpperCorner></ows:WGS84BoundingBox>
 <Style isDefault="true"><ows:Identifier>default</ows:Identifier></Style>
 <TileMatrixSetLink><TileMatrixSet>lv95</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/{Style}/{TileMatrixSet}/{TileMatrix}/{TileCol}/{TileRow}.png"/></Layer>
<Layer><ows:Title>World</ows:Title><ows:Identifier>world</ows:Identifier>
 <TileMatrixSetLink><TileMatrixSet>geo</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/w/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<Layer><ows:Title>Elsewhere</ows:Title><ows:Identifier>odd</ows:Identifier>
 <TileMatrixSetLink><TileMatrixSet>odd</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/o/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<TileMatrixSet><ows:Identifier>lv95</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG:2056</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>21</ows:Identifier><ScaleDenominator>17857.142857142857</ScaleDenominator><TopLeftCorner>2420000.0 1350000.0</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>375</MatrixWidth><MatrixHeight>250</MatrixHeight></TileMatrix>
 <TileMatrix><ows:Identifier>20</ows:Identifier><ScaleDenominator>35714.28571428571</ScaleDenominator><TopLeftCorner>2420000.0 1350000.0</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>188</MatrixWidth><MatrixHeight>125</MatrixHeight></TileMatrix>
</TileMatrixSet>
<TileMatrixSet><ows:Identifier>geo</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::4326</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>279541132.0143589</ScaleDenominator><TopLeftCorner>90 -180</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>2</MatrixWidth><MatrixHeight>1</MatrixHeight></TileMatrix>
</TileMatrixSet>
<TileMatrixSet><ows:Identifier>odd</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:IAU::49900</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>1000</ScaleDenominator><TopLeftCorner>0 0</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>1</MatrixWidth><MatrixHeight>1</MatrixHeight></TileMatrix>
</TileMatrixSet>
</Contents></Capabilities>"#;
        let s = parse("https://t.example.org/WMTSCapabilities.xml", caps.as_bytes()).unwrap();
        let names: Vec<&str> = s.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["map", "world"], "{:?}", s.notes);
        assert!(s.notes.iter().any(|n| n.starts_with("1 layers have no tile matrix set")));
        let read = |i: usize| {
            let Offer::Tiles { template } = &s.layers[i].offer else { panic!() };
            let filled = template.replace("{z}/{x}/{y}", "0/0/0");
            let (base, _, w) = warp::Warp::parse(&filled).unwrap();
            (base.to_string(), w)
        };
        let (base, w) = read(0);
        assert_eq!(base, "https://t.example.org/default/lv95/{nm}/{ncol}/{nrow}.png");
        assert_eq!((w.epsg, w.area), (2056, Some([5.1, 45.4, 11.5, 48.2])));
        let warp::Grid::Tiles(ms) = &w.grid else { panic!() };
        // Coarsest first; 10 m and 5 m pixels; east first.
        assert_eq!(ms.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["20", "21"]);
        assert!((ms[0].cell - 10.0).abs() < 1e-9 && (ms[1].cell - 5.0).abs() < 1e-9);
        assert_eq!((ms[1].left, ms[1].top, ms[1].cols, ms[1].rows), (2_420_000.0, 1_350_000.0, 375, 250));
        // Latitude first in the document: read as west, north; its cells in degrees.
        let (base, w) = read(1);
        assert_eq!(base, "https://t.example.org/w/{nm}/{nrow}/{ncol}.png");
        let warp::Grid::Tiles(ms) = &w.grid else { panic!() };
        assert_eq!((w.epsg, ms[0].left, ms[0].top), (4326, -180.0, 90.0));
        assert!((ms[0].cell - 0.703_125).abs() < 1e-6, "{}", ms[0].cell);
    }

    /// A WMTS corner is read in EPSG's order even where the layer's box tips the guess the other
    /// way (swisstopo's LV03 set: its box reaches a little west of the corner), and a
    /// longitude/latitude corner written longitude first is read so.
    #[test]
    fn a_wmts_corner_follows_epsg_axis_order() {
        let caps = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>
<Layer><ows:Title>Map</ows:Title><ows:Identifier>map</ows:Identifier>
 <ows:WGS84BoundingBox><ows:LowerCorner>5.140242 45.398181</ows:LowerCorner><ows:UpperCorner>11.47757 48.230651</ows:UpperCorner></ows:WGS84BoundingBox>
 <TileMatrixSetLink><TileMatrixSet>21781_27</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/{TileMatrix}/{TileCol}/{TileRow}.png"/></Layer>
<Layer><ows:Title>World</ows:Title><ows:Identifier>world</ows:Identifier>
 <TileMatrixSetLink><TileMatrixSet>geo</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/w/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<TileMatrixSet><ows:Identifier>21781_27</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG:21781</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>14285714.285714287</ScaleDenominator><TopLeftCorner>420000.0 350000.0</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>1</MatrixWidth><MatrixHeight>1</MatrixHeight></TileMatrix>
</TileMatrixSet>
<TileMatrixSet><ows:Identifier>geo</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::4326</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>279541132.0143589</ScaleDenominator><TopLeftCorner>-180 90</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>2</MatrixWidth><MatrixHeight>1</MatrixHeight></TileMatrix>
</TileMatrixSet>
</Contents></Capabilities>"#;
        let s = parse("https://t.example.org/WMTSCapabilities.xml", caps.as_bytes()).unwrap();
        let corner = |i: usize| {
            let Offer::Tiles { template } = &s.layers[i].offer else { panic!() };
            let (_, _, w) = warp::Warp::parse(&template.replace("{z}/{x}/{y}", "0/0/0")).unwrap();
            let warp::Grid::Tiles(ms) = &w.grid else { panic!() };
            (w.epsg, ms[0].left, ms[0].top)
        };
        assert_eq!(corner(0), (21781, 420_000.0, 350_000.0));
        assert_eq!(corner(1), (4326, -180.0, 90.0));
    }

    /// A regional longitude/latitude WMTS corner whose numbers could be either way round: written
    /// longitude first (`5 50`) as some services do, it misses the layer read latitude first and
    /// is read longitude first; written latitude first (`50 5`) as the standard has it, it is kept,
    /// both at 5° E, 50° N. A correct corner is kept even where the other reading would cover
    /// more of the layer (`50 40` over lon 50..150, lat -60..40: 40° E, 50° N).
    #[test]
    fn a_regional_geographic_corner_is_read_by_its_layer() {
        let caps = |corner: &str, lower: &str, upper: &str, scale: f64| {
            format!(
                r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>
<Layer><ows:Title>Europe</ows:Title><ows:Identifier>europe</ows:Identifier>
 <ows:WGS84BoundingBox><ows:LowerCorner>{lower}</ows:LowerCorner><ows:UpperCorner>{upper}</ows:UpperCorner></ows:WGS84BoundingBox>
 <TileMatrixSetLink><TileMatrixSet>geo</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://t.example.org/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.png"/></Layer>
<TileMatrixSet><ows:Identifier>geo</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::4326</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>{scale}</ScaleDenominator><TopLeftCorner>{corner}</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight><MatrixWidth>1</MatrixWidth><MatrixHeight>1</MatrixHeight></TileMatrix>
</TileMatrixSet>
</Contents></Capabilities>"#
            )
        };
        let europe = ("5 40", "15 50", 15_902_784.0);
        let wide = ("50 -60", "150 40", 155_300_628.896_866);
        for (written, (lower, upper, scale), at) in
            [("5 50", europe, (5.0, 50.0)), ("50 5", europe, (5.0, 50.0)), ("50 40", wide, (40.0, 50.0))]
        {
            let s = parse("https://t.example.org/WMTSCapabilities.xml", caps(written, lower, upper, scale).as_bytes()).unwrap();
            let Offer::Tiles { template } = &s.layers[0].offer else { panic!() };
            let (_, _, w) = warp::Warp::parse(&template.replace("{z}/{x}/{y}", "0/0/0")).unwrap();
            let warp::Grid::Tiles(ms) = &w.grid else { panic!() };
            assert_eq!((ms[0].left, ms[0].top), at, "{written}");
        }
    }

    /// A sublayer's systems, its own added to its parent's first ones, are those its whole list
    /// gives, so a root's many are worked out once (#1519).
    #[test]
    fn a_sublayers_systems_build_on_its_parents_first_ones() {
        let first = |names: &[String]| -> Vec<(String, u32)> {
            wms_candidates(names).into_iter().filter(|c| warp::usable(c.1).is_some()).take(warp::MAX_SYSTEMS).map(|c| (c.0, c.1)).collect()
        };
        let codes = |r: std::ops::Range<u32>| r.map(|c| format!("EPSG:{c}")).collect::<Vec<_>>();
        let many = [codes(32601..32671), vec!["EPSG:4326".into(), "EPSG:3857".into()], codes(2000..2100)].concat();
        let few = vec!["EPSG:4326".to_string(), "EPSG:3857".into()];
        let owns = [
            vec!["CRS:84".to_string()],
            vec!["EPSG:32633".into(), "EPSG:2056".into()],
            vec!["EPSG:4326 EPSG:31983".into()],
            codes(32701..32761),
        ];
        for root in [&many, &few] {
            let parent = Systems::with_own(&Systems::default(), root);
            for own in &owns {
                let child = Systems::with_own(&parent, own);
                let whole: Vec<String> = root.iter().chain(own).cloned().collect();
                assert_eq!(child.first.iter().map(|c| (c.0.clone(), c.1)).collect::<Vec<_>>(), first(&whole), "{own:?}");
                assert!(child.mercator && !Systems::with_own(&Systems::default(), own).mercator);
            }
        }
    }

    #[test]
    fn wms_layers_in_web_mercator() {
        let xml = r#"<?xml version="1.0"?><WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Demo WMS</Title></Service>
<Capability><Request><GetMap><Format>image/jpeg</Format><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.org/wms?map=demo"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:4326</CRS><CRS>EPSG:3857</CRS>
  <Layer><Name>roads</Name><Title>Roads</Title><EX_GeographicBoundingBox><westBoundLongitude>-10</westBoundLongitude><eastBoundLongitude>20</eastBoundLongitude><southBoundLatitude>35</southBoundLatitude><northBoundLatitude>60</northBoundLatitude></EX_GeographicBoundingBox></Layer>
  <Layer><Name>water bodies</Name></Layer>
</Layer>
<Layer><Name>utm only</Name><CRS>EPSG:32633</CRS><BoundingBox CRS="EPSG:32633" minx="500000" miny="5200000" maxx="700000" maxy="5400000"/></Layer>
<Layer><Name>automatic</Name><CRS>AUTO:42001</CRS></Layer></Capability></WMS_Capabilities>"#;
        let s = parse("https://maps.example.org/wms", xml.as_bytes()).unwrap();
        assert_eq!((s.kind.as_str(), s.title.as_str()), ("WMS", "Demo WMS"));
        let names: Vec<&str> = s.layers.iter().map(|l| l.name.as_str()).collect();
        assert!(names.contains(&"roads") && names.contains(&"water bodies") && !names.contains(&"automatic"), "{names:?}");
        let roads = s.layers.iter().find(|l| l.name == "roads").unwrap();
        assert_eq!(roads.bbox, Some([-10.0, 35.0, 20.0, 60.0]));
        let Offer::Tiles { template } = &roads.offer else { panic!() };
        assert_eq!(
            template,
            "https://maps.example.org/wms?map=demo&SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng&TRANSPARENT=TRUE\
             #rustgis-warp={z}/{x}/{y};crs=3857;in=-10,35,20,60;sys=4326|n|EPSG:4326;map=east"
        );
        // Drawn in Web Mercator as it comes; its other system (latitude first, WMS 1.3.0's
        // EPSG:4326) kept for a map drawn in it.
        let tile = |t: &str| t.replace("{z}/{x}/{y}", "0/0/0");
        let roads_tile = tile(template);
        let (base, _, w) = warp::Warp::parse(&roads_tile).unwrap();
        let base = base.to_string();
        assert!(w.epsg == 3857 && base.contains("CRS=EPSG:3857&BBOX={bbox-epsg-3857}&"));
        assert_eq!(w.systems, [warp::System { epsg: 4326, name: "EPSG:4326".into(), lat_first: true }]);
        assert!(warp::Warp::map_template(&base).contains("&CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}&"));
        let water = s.layers.iter().find(|l| l.name == "water bodies").unwrap();
        assert!(matches!(&water.offer, Offer::Tiles { template } if template.contains("LAYERS=water%20bodies")));
        // A layer offered only in UTM: in UTM, warped (east first, as its own box says).
        let utm = s.layers.iter().find(|l| l.name == "utm only").unwrap();
        let Offer::Tiles { template } = &utm.offer else { panic!() };
        let filled = tile(template);
        let (base, _, w) = warp::Warp::parse(&filled).unwrap();
        assert!(base.contains("&CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}&"), "{base}");
        assert_eq!((w.epsg, &w.grid), (32633, &warp::Grid::Map { lat_first: false }));
        // Its identify asks in UTM too.
        assert_eq!(utm.feature_info.as_ref().map(|f| f.crs.as_str()), Some("EPSG:32633"));
        // One in a system RustGIS can't draw is left out, and said so.
        assert!(s.notes.iter().any(|n| n.contains("1 layers")));
    }

    /// A WMS layer's legend: the one the service draws (GetLegendGraphic, when its capabilities
    /// offer it in PNG or JPEG), then its default style's `LegendURL` picture (the style named
    /// `default`, else the first, of its own and those it inherits; the first `LegendURL` in a
    /// format RustGIS shows); WMS 1.1.1's alike, without the SLD version.
    #[test]
    fn wms_legends_from_the_service_and_the_default_style() {
        let caps = |version: &str, request: &str| {
            format!(
                r#"<WMS_Capabilities version="{version}" xmlns="http://www.opengis.net/wms" xmlns:sld="http://www.opengis.net/sld" xmlns:xlink="http://www.w3.org/1999/xlink">
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.org/wms?"/></Get></HTTP></DCPType></GetMap>{request}</Request>
<Layer><CRS>EPSG:3857</CRS><SRS>EPSG:3857</SRS>
  <Style><Name>parent</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="https://maps.example.org/legend/parent.png"/></LegendURL></Style>
  <Layer><Name>inherits</Name></Layer>
  <Layer><Name>own</Name>
    <Style><Name>first</Name><LegendURL><Format>image/gif</Format><OnlineResource xlink:href="https://maps.example.org/legend/first.gif"/></LegendURL>
      <LegendURL><Format>image/png</Format><OnlineResource xlink:href="/legend/first.png"/></LegendURL></Style>
  </Layer>
  <Layer><Name>named default</Name>
    <Style><Name>other</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="https://maps.example.org/legend/other.png"/></LegendURL></Style>
    <Style><Name>default</Name><LegendURL><Format>image/png; mode=8bit</Format><OnlineResource xlink:href="https://maps.example.org/legend/default.png"/></LegendURL></Style>
  </Layer>
  <Layer><Name>only svg</Name><Style><Name>s</Name><LegendURL><Format>image/svg+xml</Format><OnlineResource xlink:href="https://maps.example.org/l.svg"/></LegendURL></Style></Layer>
  <Layer><Name>not on the web</Name><Style><Name>s</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="file:///etc/legend.png"/></LegendURL></Style></Layer>
</Layer></Capability></WMS_Capabilities>"#
            )
        };
        let urls = |s: &Service, name: &str| -> Vec<String> {
            s.layers.iter().find(|l| l.name == name).unwrap().legends.iter().map(|l| l.url.clone()).collect()
        };
        // Without GetLegendGraphic: the default style's pictures.
        let s = parse("https://maps.example.org/wms", caps("1.3.0", "").as_bytes()).unwrap();
        assert_eq!(urls(&s, "inherits"), ["https://maps.example.org/legend/parent.png"]);
        assert_eq!(urls(&s, "own"), ["https://maps.example.org/legend/first.png"], "its own style first; the GIF passed over; resolved");
        assert_eq!(urls(&s, "named default"), ["https://maps.example.org/legend/default.png"]);
        // A picture RustGIS doesn't show, or not on the web: the parent's, or none.
        assert_eq!(urls(&s, "only svg"), Vec::<String>::new());
        assert_eq!(urls(&s, "not on the web"), Vec::<String>::new());
        // Those two lose their legend; a GIF passed over for a PNG loses none.
        let lost = |s: &Service, name: &str| s.layers.iter().find(|l| l.name == name).unwrap().legends_left_out;
        assert_eq!(["inherits", "own", "named default", "only svg", "not on the web"].map(|n| lost(&s, n)), [0, 0, 0, 1, 1]);
        assert!(s.layers.iter().flat_map(|l| &l.legends).all(|l| l.min_scale.is_none() && l.max_scale.is_none()));
        // With it (swisstopo's, in its SLD namespace): the service's legend first, the style's after.
        let glg = r#"<sld:GetLegendGraphic><Format>image/gif</Format><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.org/de/?"/></Get></HTTP></DCPType></sld:GetLegendGraphic>"#;
        let s = parse("https://maps.example.org/wms", caps("1.3.0", glg).as_bytes()).unwrap();
        assert_eq!(
            urls(&s, "own"),
            [
                "https://maps.example.org/de/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetLegendGraphic&LAYER=own&FORMAT=image%2Fpng&SLD_VERSION=1.1.0",
                "https://maps.example.org/legend/first.png"
            ]
        );
        assert_eq!(
            urls(&s, "only svg"),
            [
                "https://maps.example.org/de/?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetLegendGraphic&LAYER=only%20svg&FORMAT=image%2Fpng&SLD_VERSION=1.1.0"
            ]
        );
        // The service draws its legend: none is lost.
        assert!(s.layers.iter().all(|l| l.legends_left_out == 0));
        // WMS 1.1.1 (SLD 1.0): no SLD version; its own address, else GetMap's.
        let glg = r#"<GetLegendGraphic><Format>image/jpeg</Format></GetLegendGraphic>"#;
        let s = parse("https://maps.example.org/wms", caps("1.1.1", glg).as_bytes()).unwrap();
        assert_eq!(
            urls(&s, "inherits").first().map(String::as_str),
            Some("https://maps.example.org/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetLegendGraphic&LAYER=inherits&FORMAT=image%2Fjpeg")
        );
        // Offered only in formats RustGIS doesn't show: not asked.
        let glg = r#"<GetLegendGraphic><Format>image/gif</Format></GetLegendGraphic>"#;
        let s = parse("https://maps.example.org/wms", caps("1.3.0", glg).as_bytes()).unwrap();
        assert_eq!(urls(&s, "own"), ["https://maps.example.org/legend/first.png"]);
    }

    /// A WMTS layer's legends: its default style's (`isDefault`, else the first), each with the
    /// scales it is for, in formats RustGIS shows.
    #[test]
    fn wmts_legends_for_their_scales() {
        let xml = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" xmlns:xlink="http://www.w3.org/1999/xlink" version="1.0.0"><Contents>
<Layer><ows:Title>Land</ows:Title><ows:Identifier>land</ows:Identifier>
 <Style><ows:Identifier>dark</ows:Identifier><LegendURL format="image/png" xlink:href="https://t.example.org/dark.png"/></Style>
 <Style isDefault="true"><ows:Identifier>light</ows:Identifier>
  <LegendURL format="image/png" xlink:href="https://t.example.org/near.png" maxScaleDenominator="50000"/>
  <LegendURL format="image/svg+xml" xlink:href="https://t.example.org/far.svg" minScaleDenominator="50000"/>
  <LegendURL format="image/jpeg" xlink:href="far.jpg" minScaleDenominator="50000" maxScaleDenominator="junk"/></Style>
 <TileMatrixSetLink><TileMatrixSet>gm</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL format="image/png" resourceType="tile" template="https://t.example.org/{Style}/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<TileMatrixSet><ows:Identifier>gm</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::3857</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>559082264.0287178</ScaleDenominator><TopLeftCorner>-20037508.34278925 20037508.34278925</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix></TileMatrixSet>
</Contents></Capabilities>"#;
        let s = parse("https://t.example.org/1.0.0/WMTSCapabilities.xml", xml.as_bytes()).unwrap();
        let legends = &s.layers[0].legends;
        assert_eq!(
            legends,
            &[
                Legend { url: "https://t.example.org/near.png".into(), min_scale: None, max_scale: Some(50_000.0) },
                Legend { url: "https://t.example.org/1.0.0/far.jpg".into(), min_scale: Some(50_000.0), max_scale: None },
            ]
        );
        // The SVG one can't be shown: lost.
        assert_eq!(s.layers[0].legends_left_out, 1);
        // Past the most it keeps, a picture it could show is lost too, and counted.
        let many: String =
            (0..=MAX_LEGENDS).map(|i| format!(r#"<LegendURL format="image/png" xlink:href="https://t.example.org/{i}.png"/>"#)).collect();
        let crowded = xml
            .replace(r#"<LegendURL format="image/png" xlink:href="https://t.example.org/near.png" maxScaleDenominator="50000"/>"#, &many);
        let c = parse("https://t.example.org/1.0.0/WMTSCapabilities.xml", crowded.as_bytes()).unwrap();
        assert_eq!((c.layers[0].legends.len(), c.layers[0].legends_left_out), (MAX_LEGENDS, 3));
        // The one for the map's scale: up to below the maximum, from the minimum.
        let at = |scale: f64| legends_at(legends, scale).map(|l| l.url.as_str()).collect::<Vec<_>>();
        assert_eq!(at(10_000.0), ["https://t.example.org/near.png"]);
        assert_eq!(at(50_000.0), ["https://t.example.org/1.0.0/far.jpg"]);
        assert_eq!(at(1e9), ["https://t.example.org/1.0.0/far.jpg"]);
        assert!(legends_at(&legends[..1], 50_000.0).next().is_none(), "none at a scale none is for");
    }

    #[test]
    fn wms_13_geographic_bounds_inherit_and_override() {
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability>
<Layer><CRS>EPSG:3857</CRS>
  <EX_GeographicBoundingBox><westBoundLongitude>-120</westBoundLongitude><southBoundLatitude>-40</southBoundLatitude><eastBoundLongitude>150</eastBoundLongitude><northBoundLatitude>70</northBoundLatitude></EX_GeographicBoundingBox>
  <Layer><Layer><Name>inherited</Name></Layer></Layer>
  <Layer>
    <EX_GeographicBoundingBox><westBoundLongitude>-20</westBoundLongitude><southBoundLatitude>10</southBoundLatitude><eastBoundLongitude>30</eastBoundLongitude><northBoundLatitude>50</northBoundLatitude></EX_GeographicBoundingBox>
    <Layer><Name>overridden</Name></Layer>
    <Layer>
      <EX_GeographicBoundingBox><westBoundLongitude>0</westBoundLongitude><southBoundLatitude>10</southBoundLatitude><eastBoundLongitude>20</eastBoundLongitude><northBoundLatitude>100</northBoundLatitude></EX_GeographicBoundingBox>
      <Layer><Name>invalid_keeps_nearest</Name></Layer>
    </Layer>
    <Layer><Name>direct</Name>
      <EX_GeographicBoundingBox><westBoundLongitude>1</westBoundLongitude><southBoundLatitude>2</southBoundLatitude><eastBoundLongitude>3</eastBoundLongitude><northBoundLatitude>4</northBoundLatitude></EX_GeographicBoundingBox>
      <Layer><Name>direct_descendant</Name></Layer>
    </Layer>
  </Layer>
  <Layer><Name>sibling</Name></Layer>
</Layer></Capability></WMS_Capabilities>"#;
        let s = parse("https://maps.example.org/wms", xml.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 6);
        for (name, bbox) in [
            ("inherited", [-120.0, -40.0, 150.0, 70.0]),
            ("overridden", [-20.0, 10.0, 30.0, 50.0]),
            ("invalid_keeps_nearest", [-20.0, 10.0, 30.0, 50.0]),
            ("direct", [1.0, 2.0, 3.0, 4.0]),
            ("direct_descendant", [1.0, 2.0, 3.0, 4.0]),
            ("sibling", [-120.0, -40.0, 150.0, 70.0]),
        ] {
            assert_eq!(s.layers.iter().find(|l| l.name == name).unwrap().bbox, Some(bbox), "{name}");
        }
    }

    #[test]
    fn wms_11_geographic_bounds_inherit_and_override() {
        let xml = r#"<WMT_MS_Capabilities version="1.1.1"><Capability>
<Layer><SRS>EPSG:3857</SRS>
  <LatLonBoundingBox minx="-120" miny="-40" maxx="150" maxy="70"/>
  <Layer><Layer><Name>inherited</Name></Layer></Layer>
  <Layer>
    <LatLonBoundingBox minx="-20" miny="10" maxx="30" maxy="50"/>
    <Layer><Name>overridden</Name></Layer>
    <Layer>
      <LatLonBoundingBox minx="0" miny="10" maxx="20" maxy="100"/>
      <Layer><Name>invalid_keeps_nearest</Name></Layer>
    </Layer>
    <Layer><Name>direct</Name>
      <LatLonBoundingBox minx="1" miny="2" maxx="3" maxy="4"/>
      <Layer><Name>direct_descendant</Name></Layer>
    </Layer>
  </Layer>
  <Layer><Name>sibling</Name></Layer>
</Layer></Capability></WMT_MS_Capabilities>"#;
        let s = parse("https://maps.example.org/wms", xml.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 6);
        for (name, bbox) in [
            ("inherited", [-120.0, -40.0, 150.0, 70.0]),
            ("overridden", [-20.0, 10.0, 30.0, 50.0]),
            ("invalid_keeps_nearest", [-20.0, 10.0, 30.0, 50.0]),
            ("direct", [1.0, 2.0, 3.0, 4.0]),
            ("direct_descendant", [1.0, 2.0, 3.0, 4.0]),
            ("sibling", [-120.0, -40.0, 150.0, 70.0]),
        ] {
            assert_eq!(s.layers.iter().find(|l| l.name == name).unwrap().bbox, Some(bbox), "{name}");
        }
    }

    #[test]
    fn wms_geographic_bounds_reject_invalid_without_ancestor() {
        for (root, version, crs) in [("WMS_Capabilities", "1.3.0", "CRS"), ("WMT_MS_Capabilities", "1.1.1", "SRS")] {
            for (w, s, e, n) in [
                ("NaN", "0", "20", "30"),
                ("0", "0", "inf", "30"),
                ("20", "0", "10", "30"),
                ("0", "30", "20", "10"),
                ("0", "0", "0", "30"),
                ("-181", "0", "20", "30"),
                ("0", "-91", "20", "30"),
                ("0", "0", "181", "30"),
                ("0", "0", "20", "91"),
                ("invalid", "0", "20", "30"),
                ("0", "0", "20", ""),
                ("", "", "", ""),
            ] {
                let bbox = if version == "1.3.0" {
                    format!(
                        "<EX_GeographicBoundingBox><westBoundLongitude>{w}</westBoundLongitude><southBoundLatitude>{s}</southBoundLatitude><eastBoundLongitude>{e}</eastBoundLongitude><northBoundLatitude>{n}</northBoundLatitude></EX_GeographicBoundingBox>"
                    )
                } else {
                    format!(r#"<LatLonBoundingBox minx="{w}" miny="{s}" maxx="{e}" maxy="{n}"/>"#)
                };
                for bbox in ["", bbox.as_str()] {
                    let xml = format!(
                        r#"<{root} version="{version}"><Capability><Layer><Name>parent</Name><{crs}>EPSG:3857</{crs}>{bbox}<Layer><Name>child</Name></Layer></Layer></Capability></{root}>"#
                    );
                    let service = parse("https://maps.example.org/wms", xml.as_bytes()).unwrap();
                    assert_eq!(service.layers.len(), 2);
                    assert!(service.layers.iter().all(|l| l.bbox.is_none()), "{version}: {bbox}");
                }
            }
        }
    }

    #[test]
    fn wmts_web_mercator_pyramids() {
        let mut matrices = String::new();
        for z in 0..=3 {
            let sd = Z0_SCALE / f64::from(1u32 << z);
            matrices.push_str(&format!("<TileMatrix><ows:Identifier>EPSG:3857:{z}</ows:Identifier><ScaleDenominator>{sd}</ScaleDenominator><TopLeftCorner>-20037508.3427892 20037508.3427892</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>"));
        }
        let xml = format!(
            r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0">
<ows:ServiceIdentification><ows:Title>Tiles</ows:Title></ows:ServiceIdentification>
<Contents>
<Layer><ows:Title>Ortho</ows:Title><ows:Identifier>ortho</ows:Identifier><ows:WGS84BoundingBox><ows:LowerCorner>5 45</ows:LowerCorner><ows:UpperCorner>11 48</ows:UpperCorner></ows:WGS84BoundingBox>
 <Style isDefault="true"><ows:Identifier>normal</ows:Identifier></Style><Format>image/jpeg</Format><TileMatrixSetLink><TileMatrixSet>gm</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL format="image/jpeg" resourceType="tile" template="https://tiles.example.org/{{Style}}/{{TileMatrixSet}}/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.jpg"/></Layer>
<Layer><ows:Title>Swiss grid</ows:Title><ows:Identifier>lv95</ows:Identifier><TileMatrixSetLink><TileMatrixSet>2056</TileMatrixSet></TileMatrixSetLink></Layer>
<TileMatrixSet><ows:Identifier>gm</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::3857</ows:SupportedCRS>{matrices}</TileMatrixSet>
<TileMatrixSet><ows:Identifier>2056</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG::2056</ows:SupportedCRS></TileMatrixSet>
</Contents></Capabilities>"#
        );
        let s = parse("https://tiles.example.org/WMTSCapabilities.xml", xml.as_bytes()).unwrap();
        assert_eq!(s.kind, "WMTS");
        assert_eq!(s.layers.len(), 1);
        let Offer::Tiles { template } = &s.layers[0].offer else { panic!() };
        assert_eq!(template, "https://tiles.example.org/normal/gm/EPSG:3857:{z}/{y}/{x}.jpg");
        assert_eq!(s.layers[0].bbox, Some([5.0, 45.0, 11.0, 48.0]));
        assert!(s.notes.iter().any(|n| n.contains("1 layers")));
    }

    /// A GIBS-like WMTS: a time-enabled layer takes its `{Time}` template, a timeless one its
    /// template without `{Time}`.
    const GIBS: &str = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0">
<ows:ServiceIdentification><ows:Title>GIBS</ows:Title></ows:ServiceIdentification><Contents>
<Layer><ows:Title>True Color</ows:Title><ows:Identifier>TC</ows:Identifier><Style isDefault="true"><ows:Identifier>default</ows:Identifier></Style>
 <Dimension><ows:Identifier>Time</ows:Identifier><Default>2024-06-02</Default><Value>2000-02-24/2024-06-02/P1D</Value></Dimension>
 <TileMatrixSetLink><TileMatrixSet>GoogleMapsCompatible_Level9</TileMatrixSet></TileMatrixSetLink><Format>image/jpeg</Format>
 <ResourceURL resourceType="tile" format="image/jpeg" template="https://gibs.example.org/TC/default/{Time}/{TileMatrixSet}/{TileMatrix}/{TileRow}/{TileCol}.jpeg"/>
 <ResourceURL resourceType="tile" format="image/jpeg" template="https://gibs.example.org/TC/default/{TileMatrixSet}/{TileMatrix}/{TileRow}/{TileCol}.jpeg"/></Layer>
<Layer><ows:Title>Coastlines</ows:Title><ows:Identifier>Coast</ows:Identifier>
 <TileMatrixSetLink><TileMatrixSet>GoogleMapsCompatible_Level9</TileMatrixSet></TileMatrixSetLink><Format>image/png</Format>
 <ResourceURL resourceType="tile" format="image/png" template="https://gibs.example.org/Coast/default/{Time}/{TileMatrixSet}/{TileMatrix}/{TileRow}/{TileCol}.png"/>
 <ResourceURL resourceType="tile" format="image/png" template="https://gibs.example.org/Coast/default/{TileMatrixSet}/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<Layer><ows:Title>Bad time</ows:Title><ows:Identifier>Bad</ows:Identifier>
 <Dimension><ows:Identifier>time</ows:Identifier><Default>../../x?y</Default></Dimension>
 <TileMatrixSetLink><TileMatrixSet>GoogleMapsCompatible_Level9</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL resourceType="tile" format="image/png" template="https://gibs.example.org/Bad/{Time}/{TileMatrix}/{TileRow}/{TileCol}.png"/></Layer>
<TileMatrixSet><ows:Identifier>GoogleMapsCompatible_Level9</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG:6.18:3:3857</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>559082264.0287178</ScaleDenominator><TopLeftCorner>-20037508.34278925 20037508.34278925</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>
 <TileMatrix><ows:Identifier>1</ows:Identifier><ScaleDenominator>279541132.0143589</ScaleDenominator><TopLeftCorner>-20037508.34278925 20037508.34278925</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>
</TileMatrixSet></Contents></Capabilities>"#;

    /// A WMTS whose only time is OGC's `current` and whose only template has `{Time}` (its
    /// server has no KVP GetTile).
    #[test]
    fn wmts_current_time() {
        let xml = r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0">
<ows:ServiceIdentification><ows:Title>Maps</ows:Title></ows:ServiceIdentification><Contents>
<Layer><ows:Title>Topo</ows:Title><ows:Identifier>topo</ows:Identifier>
 <Style><ows:Identifier>topo</ows:Identifier></Style><Format>image/jpeg</Format>
 <Dimension><ows:Identifier>Time</ows:Identifier><Default>current</Default><Value>current</Value></Dimension>
 <TileMatrixSetLink><TileMatrixSet>3857_19</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL format="image/jpeg" resourceType="tile" template="https://maps.example.org/1.0.0/topo/default/{Time}/3857/{TileMatrix}/{TileCol}/{TileRow}.jpeg"/></Layer>
<TileMatrixSet><ows:Identifier>3857_19</ows:Identifier><ows:SupportedCRS>urn:ogc:def:crs:EPSG:3857</ows:SupportedCRS>
 <TileMatrix><ows:Identifier>0</ows:Identifier><ScaleDenominator>559082264.0287178</ScaleDenominator><TopLeftCorner>-20037508.342789244 20037508.342789244</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>
 <TileMatrix><ows:Identifier>1</ows:Identifier><ScaleDenominator>279541132.0143589</ScaleDenominator><TopLeftCorner>-20037508.342789244 20037508.342789244</TopLeftCorner><TileWidth>256</TileWidth><TileHeight>256</TileHeight></TileMatrix>
</TileMatrixSet></Contents></Capabilities>"#;
        let s = parse("https://maps.example.org/1.0.0/WMTSCapabilities.xml", xml.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 1, "{:?}", s.notes);
        let l = &s.layers[0];
        assert_eq!(l.offer, Offer::Tiles { template: "https://maps.example.org/1.0.0/topo/default/{Time}/3857/{z}/{x}/{y}.jpeg".into() });
        assert_eq!(l.time.as_ref().map(|t| t.default.as_str()), Some("current"));
    }

    #[test]
    fn wmts_time_dimensions() {
        let s = parse("https://gibs.example.org/wmts/1.0.0/WMTSCapabilities.xml", GIBS.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 3, "{:?}", s.notes);
        let tc = &s.layers[0];
        assert_eq!(
            tc.offer,
            Offer::Tiles { template: "https://gibs.example.org/TC/default/{Time}/GoogleMapsCompatible_Level9/{z}/{y}/{x}.jpeg".into() }
        );
        let time = tc.time.as_ref().unwrap();
        assert_eq!(time.default, "2024-06-02");
        assert_eq!(time.values, ["2000-02-24/2024-06-02/P1D"]);
        let coast = &s.layers[1];
        assert_eq!(coast.time, None);
        assert_eq!(
            coast.offer,
            Offer::Tiles { template: "https://gibs.example.org/Coast/default/GoogleMapsCompatible_Level9/{z}/{y}/{x}.png".into() }
        );
        // A default that isn't a time never reaches an address: with no time listed either, the
        // layer has no time.
        assert_eq!(s.layers[2].time, None);
        let listed = GIBS.replace("<Default>../../x?y</Default>", "<Default>?</Default><Value>2020-01-01/2020-02-01/P1D</Value>");
        let s = parse("https://gibs.example.org/wmts/1.0.0/WMTSCapabilities.xml", listed.as_bytes()).unwrap();
        assert_eq!(s.layers[2].time.as_ref().map(|t| t.default.as_str()), Some("2020-02-01"));
        // The latest of many listed times, past the few kept.
        let many: String = (0..MAX_TIME_VALUES + 100).map(|i| format!("<Value>{}-01-01</Value>", 1000 + i)).collect();
        let late = GIBS.replace("<Default>../../x?y</Default>", &many);
        let s = parse("https://gibs.example.org/wmts/1.0.0/WMTSCapabilities.xml", late.as_bytes()).unwrap();
        let t = s.layers[2].time.as_ref().unwrap();
        assert_eq!((t.default.as_str(), t.values.len()), ("2099-01-01", MAX_TIME_VALUES));
        assert!(t.cut == 100 && s.notes.contains(&long_times_note(1)), "{} {:?}", t.cut, s.notes);
        assert!(checked_time("2024-06-01").is_ok() && checked_time("2024-06-01T10:00:00Z").is_ok());
        assert!(checked_time("default").is_ok() && checked_time("current").is_ok());
        for bad in ["", "..", ".", "../x", "2024-06-01/../..", "a b", "x?y=1", "latest", &"9".repeat(50)] {
            assert!(checked_time(bad).is_err(), "{bad}");
        }
    }

    /// WMS layers with a time dimension (WMS 1.3.0 Annex C, as swisstopo's: years listed, a range
    /// by years, `99991231` for the latest): its GetMap template takes `{Time}`, at the default
    /// given (any value `TIME` takes, a range too), else the latest listed; a sublayer inherits
    /// its parent's.
    #[test]
    fn wms_time_dimensions() {
        let layer = |name: &str, dim: &str| {
            format!(r#"<Layer queryable="1"><Name>{name}</Name><Title>{name}</Title><CRS>EPSG:3857</CRS>{dim}</Layer>"#)
        };
        let dim = |attributes: &str, values: &str| format!(r#"<Dimension name="time" units="ISO8601" {attributes}>{values}</Dimension>"#);
        let parent = format!(
            "<Layer><Name>series</Name><Title>Series</Title><CRS>EPSG:3857</CRS>{}{}</Layer>",
            dim(r#"default="2020""#, "2000,2010,2020"),
            layer("part", "")
        );
        let layers = [
            layer("population", &dim(r#"default="2025" nearestValue="0""#, "1990, 2000,2025")),
            layer("strips", &dim(r#"default="2005/2025""#, "2005/2025")),
            layer("oblique", &dim("", "1927,1950,2004")),
            layer("photos", &dim(r#"default="99991231""#, "19291231,19341231,99991231")),
            layer("several", &dim(r#"default="2010" multipleValues="1""#, "1990/2020/P10Y")),
            layer("bad", &dim(r#"default="../x""#, "")),
            layer("plain", ""),
            parent,
        ]
        .concat();
        let caps = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>Maps</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="https://maps.example.org/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><Title>Root</Title>{layers}</Layer></Capability></WMS_Capabilities>"#
        );
        let url = "https://maps.example.org/wms?SERVICE=WMS&REQUEST=GetCapabilities";
        let s = parse(url, caps.as_bytes()).unwrap();
        let time = |name: &str| {
            let l = s.layers.iter().find(|l| l.name == name).unwrap_or_else(|| panic!("{name}: {:?}", s.layers));
            let Offer::Tiles { template } = &l.offer else { panic!("{name}") };
            assert_eq!(template.ends_with("&TIME={Time}"), l.time.is_some(), "{name}: {template}");
            l.time.clone()
        };
        let population = time("population").unwrap();
        assert_eq!(
            (population.default.as_str(), population.values.as_slice(), population.multiple),
            ("2025", &["1990", "2000", "2025"].map(String::from)[..], false)
        );
        // The service's default as it gives it, a range too.
        assert_eq!(time("strips").map(|t| t.default), Some("2005/2025".into()));
        // No default: the latest listed.
        assert_eq!(time("oblique").map(|t| t.default), Some("2004".into()));
        assert_eq!(time("photos").map(|t| t.default), Some("99991231".into()));
        assert!(time("several").unwrap().multiple);
        // A default that isn't a time, and no time listed: no time, as for WMTS.
        assert_eq!(time("bad"), None);
        assert_eq!(time("plain"), None);
        assert_eq!(time("series").map(|t| t.default), Some("2020".into()));
        assert_eq!(time("part"), time("series"), "inherited");
        // WMS 1.1.1: the parent declares the dimension, the layer gives its extent.
        let old = caps.replace(r#"version="1.3.0""#, r#"version="1.1.1""#).replace("<CRS>", "<SRS>").replace("</CRS>", "</SRS>").replace(
            r#"<Dimension name="time" units="ISO8601" default="2025" nearestValue="0">1990, 2000,2025</Dimension>"#,
            r#"<Dimension name="time" units="ISO8601"/><Extent name="time" default="2000">1990,2000</Extent>"#,
        );
        let s = parse(url, old.as_bytes()).unwrap();
        let population = s.layers.iter().find(|l| l.name == "population").unwrap();
        assert_eq!(population.time.as_ref().map(|t| t.default.as_str()), Some("2000"));
        // What TIME takes (WMS 1.3.0 Table C.2): a time, a list, an interval with its resolution or
        // not; never a path or another parameter.
        for good in ["2024-06-01", "1990, 2000", "1990/2020", "1952/2026/P1Y", "2017-08-31T23:59:59Z/current/P1M", "1990,2000/2010"] {
            assert!(checked_wms_time(good).is_ok(), "{good}");
        }
        assert_eq!(checked_wms_time(" 1990, 2000 "), Ok("1990,2000".into()));
        assert_eq!(checked_wms_time("1990/ 2000 / P1Y, 2010"), Ok("1990/2000/P1Y,2010".into()));
        for good in ["P1DT12H", "PT30M", "PT0.5S", "P2W", "P1Y2M3D"] {
            assert!(is_duration(good), "{good}");
        }
        for bad in ["Pfoo", "P", "PT", "P1YT", "P1D1Y", "P1.5Y", "P.5D", "PT1H1H", "P1Q", "PT1..2S", "PT1.2.3S"] {
            assert!(!is_duration(bad), "{bad}");
        }
        for bad in [
            "",
            "1990,",
            "/",
            "1990/",
            "1990/2000/2010",
            "1990/2000/P",
            "1990/2000/Pfoo",
            "1990/2000/P1Y/x",
            "../x",
            "1990&LAYERS=x",
            &"1990,".repeat(300),
        ] {
            assert!(checked_wms_time(bad).is_err(), "{bad}");
        }
        // A sublayer's own dimension replaces its parent's, even one that gives no time.
        let broken = caps.replace(
            "<Name>part</Name><Title>part</Title><CRS>EPSG:3857</CRS>",
            r#"<Name>part</Name><Title>part</Title><CRS>EPSG:3857</CRS><Dimension name="time" units="ISO8601" default="../x">..</Dimension>"#,
        );
        let s = parse(url, broken.as_bytes()).unwrap();
        assert_eq!(s.layers.iter().find(|l| l.name == "part").unwrap().time, None);
        // An empty one too (WMS 1.3.0); in WMS 1.1.1 a `Dimension` alone declares the one inherited.
        let empty = caps.replace(
            "<Name>part</Name><Title>part</Title><CRS>EPSG:3857</CRS>",
            r#"<Name>part</Name><Title>part</Title><CRS>EPSG:3857</CRS><Dimension name="time" units="ISO8601"/>"#,
        );
        assert_eq!(parse(url, empty.as_bytes()).unwrap().layers.iter().find(|l| l.name == "part").unwrap().time, None);
        let declared = empty.replace(r#"version="1.3.0""#, r#"version="1.1.1""#).replace("<CRS>", "<SRS>").replace("</CRS>", "</SRS>");
        let s = parse(url, declared.as_bytes()).unwrap();
        assert_eq!(s.layers.iter().find(|l| l.name == "part").unwrap().time.as_ref().map(|t| t.default.as_str()), Some("2020"));
        // A document within the cap keeps all its times, and says nothing of them.
        let clean = parse(url, caps.as_bytes()).unwrap();
        assert!(!clean.notes.iter().any(|n| n.contains("of their times") || n.contains("list more than")));
        // A parent's many times, inherited by a great many layers, aren't kept for each.
        let many: String = (0..1000).map(|i| format!("{},", 1000 + i)).collect();
        let children: String = (0..1500).map(|i| layer(&format!("child{i}"), "")).collect();
        let crowd = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS>{}{children}</Layer></Capability></WMS_Capabilities>"#,
            dim(r#"default="1999""#, many.trim_end_matches(','))
        );
        let s = parse(url, crowd.as_bytes()).unwrap();
        let kept: usize = s.layers.iter().filter_map(|l| l.time.as_ref()).map(|t| t.values.len()).sum();
        assert!(s.layers.len() == 1500 && kept == MAX_DOCUMENT_TIME_VALUES, "{} layers, {kept} values", s.layers.len());
        assert!(s.layers.iter().all(|l| l.time.as_ref().is_some_and(|t| t.default == "1999")));
        // (They go to the layers listed first, and the others are counted.)
        let note = format!(
            "1450 layers keep fewer or none of their times: RustGIS keeps {MAX_DOCUMENT_TIME_VALUES} for one document, and they come after them"
        );
        assert!(s.notes.contains(&note), "{:?}", s.notes);
        assert!(s.layers[..MAX_DOCUMENT_TIME_VALUES / 1000].iter().all(|l| l.time.as_ref().is_some_and(|t| t.values.len() == 1000)));
        // Layers with dimensions of their own (not inherited): the budget goes in document order,
        // and the layers after it keep none, counted with the times they lose.
        let own: String = (0..MAX_DOCUMENT_TIME_VALUES / 1000 + 10)
            .map(|i| layer(&format!("own{i}"), &dim(r#"default="1999""#, many.trim_end_matches(','))))
            .collect();
        let owned = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS>{own}</Layer></Capability></WMS_Capabilities>"#
        );
        let s = parse(url, owned.as_bytes()).unwrap();
        let with_values = MAX_DOCUMENT_TIME_VALUES / 1000;
        assert!(s.layers[..with_values].iter().all(|l| l.time.as_ref().is_some_and(|t| t.values.len() == 1000 && t.cut == 0)));
        assert!(s.layers[with_values..].iter().all(|l| l.time.as_ref().is_some_and(|t| t.values.is_empty() && t.cut == 1000)));
        let note = format!(
            "10 layers keep fewer or none of their times: RustGIS keeps {MAX_DOCUMENT_TIME_VALUES} for one document, and they come after them"
        );
        assert!(s.notes.contains(&note), "{:?}", s.notes);
        // One layer's own list past its cap: the earliest are left out, and the note counts it.
        let long: String = (0..MAX_TIME_VALUES + 100).map(|i| format!("{},", 1000 + i)).collect();
        let doc = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS>{}</Layer></Capability></WMS_Capabilities>"#,
            layer("long", &dim(r#"default="2099""#, long.trim_end_matches(',')))
        );
        let s = parse(url, doc.as_bytes()).unwrap();
        let t = s.layers[0].time.as_ref().unwrap();
        assert_eq!((t.values.len(), t.cut, t.values[0].as_str()), (MAX_TIME_VALUES, 100, "1100"));
        assert!(s.notes.contains(&long_times_note(1)), "{:?}", s.notes);
        // So a document with more layers than are listed gives them to the listed ones (#1519).
        let children: String = (0..MAX_LISTED_LAYERS + 500).map(|i| layer(&format!("child{i}"), "")).collect();
        let crowd = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS>{}{children}</Layer></Capability></WMS_Capabilities>"#,
            dim(r#"default="1999""#, many.trim_end_matches(','))
        );
        let s = parse(url, crowd.as_bytes()).unwrap();
        let with_values = MAX_DOCUMENT_TIME_VALUES / 1000;
        assert_eq!(s.listed, Some(MAX_LISTED_LAYERS));
        assert!(s.layers[..with_values].iter().all(|l| l.time.as_ref().is_some_and(|t| t.values.len() == 1000)), "{:?}", s.layers[0].time);
        assert!(s.layers[with_values..].iter().all(|l| l.time.as_ref().is_some_and(|t| t.values.is_empty())));
        assert!(s.notes.iter().any(|n| n.starts_with("2450 layers keep fewer or none of their times")), "{:?}", s.notes);
        // A GetMap address that carries a TIME of its own (or other GetMap parameters) gives the
        // template one TIME, the layer's.
        let carried = caps.replace("https://maps.example.org/wms?", "https://maps.example.org/wms?map=m&amp;TIME=2000&amp;");
        let s = parse(url, carried.as_bytes()).unwrap();
        let Offer::Tiles { template } = &s.layers.iter().find(|l| l.name == "population").unwrap().offer else { panic!() };
        assert!(template.starts_with("https://maps.example.org/wms?map=m&SERVICE=WMS&"), "{template}");
        assert_eq!(template.matches("TIME=").count(), 1, "{template}");
        // GetFeatureInfo at the template's time; none for a layer without one, and before a fragment.
        let request = "https://maps.example.org/wms?REQUEST=GetFeatureInfo".to_string();
        assert_eq!(
            at_map_time(request.clone(), "https://maps.example.org/wms?LAYERS=x&TIME=1990%2F2000"),
            format!("{request}&TIME=1990%2F2000")
        );
        assert_eq!(at_map_time(request.clone(), "https://maps.example.org/wms?LAYERS=x"), request);
        assert_eq!(at_map_time(request.clone(), "https://maps.example.org/wms?LAYERS=x&TIME=../x"), request);
        assert_eq!(at_map_time(format!("{request}#v"), "https://maps.example.org/wms?TIME=1990"), format!("{request}&TIME=1990#v"));
        // Filled where `{Time}` is a query value, encoded; in a path, as it is.
        assert_eq!(
            with_time("https://a.example/wms?LAYERS=x&TIME={Time}", "2024-06-01T10:00:00+02:00/2024-06-02"),
            "https://a.example/wms?LAYERS=x&TIME=2024-06-01T10:00:00%2B02:00%2F2024-06-02"
        );
        assert_eq!(with_time("https://a.example/{Time}/{z}/{x}/{y}.png", "2024-06-01"), "https://a.example/2024-06-01/{z}/{x}/{y}.png");
    }

    /// A layer's times on the time slider, in the forms swisstopo's WMS and NASA's WMTS list them:
    /// the format they are written in (filled back to the very text listed), and steps: a period
    /// regular ones, a list (ranges in it too) dated ones, the latest's stand-ins left out.
    #[test]
    fn layer_times_on_the_time_slider() {
        use crate::time::{Unit, fill_template, parse_text};
        let lt = |default: &str, values: &[&str]| LayerTime {
            default: default.into(),
            values: values.iter().map(|v| v.to_string()).collect(),
            multiple: false,
            cut: 0,
        };
        let ms = |t: &str| parse_text(t).unwrap();
        let every = |start: &str, end: &str, unit, interval| SliderSteps::Every { start: ms(start), end: ms(end), unit, interval };
        // swisstopo's national map, a year at a time.
        let map = lt("2026", &["1952/2026/P1Y"]).slider().unwrap();
        assert_eq!((map.format, &map.steps, map.at), ("YYYY", &every("1952-01-01", "2026-01-01", Unit::Year, 1), Some(ms("2026-01-01"))));
        // A range without a period: by the unit its times name.
        assert_eq!(lt("1915", &["1870/1949"]).slider().unwrap().steps, every("1870-01-01", "1949-01-01", Unit::Year, 1));
        // NASA GIBS, day by day.
        let gibs = lt("2024-06-02", &["2000-02-24/2024-06-02/P1D"]).slider().unwrap();
        assert_eq!((gibs.format, gibs.steps), ("YYYY-MM-DD", every("2000-02-24", "2024-06-02", Unit::Day, 1)));
        // Years listed, a range among them.
        let settled = lt("2025", &["1919", "1950", "2019/2025"]).slider().unwrap();
        let years = |ys: &[i32]| SliderSteps::Dates(ys.iter().map(|y| ms(&format!("{y}-01-01"))).collect());
        assert_eq!(settled.steps, years(&[1919, 1950, 2019, 2020, 2021, 2022, 2023, 2024, 2025]));
        // Aerial photos by compact dates, the latest's stand-in left out (and no default to start at).
        let photos = lt("99991231", &["19291231", "19341231", "99991231"]).slider().unwrap();
        assert_eq!(
            (photos.format, &photos.steps, photos.at),
            ("YYYYMMDD", &SliderSteps::Dates(vec![ms("1929-12-31"), ms("1934-12-31")]), Some(ms("1934-12-31")))
        );
        // Date-times, filled back to exactly the times listed (the service takes no other).
        let ndvi = lt("2026-08-31T23:59:59Z", &["2025-08-31T23:59:59Z", "2026-08-31T23:59:59Z"]).slider().unwrap();
        assert_eq!(ndvi.format, "YYYY-MM-DD[T]HH:mm:ss[Z]");
        for (st, listed) in [(&ndvi, "2026-08-31T23:59:59Z"), (&photos, "19341231"), (&map, "2026")] {
            let at = match &st.steps {
                SliderSteps::Dates(d) => *d.last().unwrap(),
                SliderSteps::Every { end, .. } => *end,
            };
            assert_eq!(
                fill_template(&format!("https://wms.example.org/?TIME={{date:{}}}", st.format), at),
                format!("https://wms.example.org/?TIME={listed}")
            );
        }
        // Month ends in a list stay month ends; times with milliseconds (GeoServer's, ncWMS's).
        let months = lt("2024-04-30", &["2023-12-31", "2024-01-31/2024-04-30/P1M"]).slider().unwrap();
        let days = |ds: &[&str]| SliderSteps::Dates(ds.iter().map(|d| ms(d)).collect());
        assert_eq!(months.steps, days(&["2023-12-31", "2024-01-31", "2024-02-29", "2024-03-31", "2024-04-30"]));
        let geoserver = lt("2024-01-03T00:00:00.000Z", &["2024-01-01T00:00:00.000Z/2024-01-03T00:00:00.000Z/P1D"]).slider().unwrap();
        assert_eq!(geoserver.format, "YYYY-MM-DD[T]HH:mm:ss[.000Z]");
        assert_eq!(geoserver.steps, every("2024-01-01", "2024-01-03", Unit::Day, 1));
        assert_eq!(fill_template("TIME={date:YYYY-MM-DD[T]HH:mm:ss[.000Z]}", ms("2024-01-02")), "TIME=2024-01-02T00:00:00.000Z");
        // A range longer than the slider's steps: every second (fourth…) day of it, to its end.
        let long = lt("2025-01-01", &["1950-01-01/2025-01-01/P1D"]).slider().unwrap();
        assert_eq!(long.steps, every("1950-01-01", "2025-01-01", Unit::Day, 2));
        // Of a list longer than is read, the latest (and the default) still.
        let read: Vec<String> = (0..MAX_TIMES_READ + 500).map(|i| format!("{}", 1000 + i)).collect();
        assert_eq!(last(read, MAX_TIMES_READ).last().map(String::as_str), Some("21499"));
        // Of a long list, the latest are kept, those the default is among.
        let all: Vec<String> = (0..1500).map(|i| format!("{}", 1000 + i)).collect();
        let listed = layer_time(None, all, checked_wms_time, false).unwrap();
        assert_eq!((listed.default.as_str(), listed.values.len(), listed.values[0].as_str()), ("2499", MAX_TIME_VALUES, "1500"));
        // No dates to step to: one time (a name, a date), or none listed.
        assert_eq!(lt("current", &["current"]).slider(), None);
        assert_eq!(lt("1946", &["1946"]).slider(), None);
        assert!(!lt("current", &["current"]).changes());
        assert!(!lt("1946", &["1946"]).changes());
        assert!(!lt("2024", &[]).changes());
        assert!(lt("2026", &["1952/2026/P1Y"]).changes() && lt("current", &["current", "2025"]).changes());
        assert_eq!(lt("2024", &[]).slider(), None);
        assert_eq!(lt("2024", &["2024/2020"]).slider(), None);
        assert_eq!(period_step("PT6H"), Some((Unit::Hour, 6)));
        assert_eq!(period_step("P2W"), Some((Unit::Day, 14)));
        for bad in ["P", "PT", "P0Y", "P1S", "PT1D", "1Y", "P1.5Y"] {
            assert_eq!(period_step(bad), None, "{bad}");
        }
    }

    #[test]
    fn wmts_512_pyramids_and_kept_queries() {
        // A 512 px Web Mercator pyramid: half the scale denominator of a 256 px one at each zoom.
        let mut matrices = String::new();
        for z in 0..=3 {
            let sd = Z0_SCALE / f64::from(1u32 << (z + 1));
            matrices.push_str(&format!("<TileMatrix><ows:Identifier>{z}</ows:Identifier><ScaleDenominator>{sd}</ScaleDenominator><TopLeftCorner>-20037508.3427892 20037508.3427892</TopLeftCorner><TileWidth>512</TileWidth><TileHeight>512</TileHeight></TileMatrix>"));
        }
        let xml = format!(
            r#"<Capabilities xmlns="http://www.opengis.net/wmts/1.0" xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0">
<Contents><Layer><ows:Title>Big</ows:Title><ows:Identifier>big</ows:Identifier><Style isDefault="true"><ows:Identifier>s</ows:Identifier></Style><Format>image/png</Format><TileMatrixSetLink><TileMatrixSet>m512</TileMatrixSet></TileMatrixSetLink>
 <ResourceURL format="image/png" resourceType="tile" template="https://t.example.org/{{TileMatrix}}/{{TileRow}}/{{TileCol}}.png"/></Layer>
<TileMatrixSet><ows:Identifier>m512</ows:Identifier><ows:SupportedCRS>EPSG:3857</ows:SupportedCRS>{matrices}</TileMatrixSet></Contents></Capabilities>"#
        );
        let s = parse("https://t.example.org/WMTSCapabilities.xml", xml.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), 1, "{:?}", s.notes);
        // MapServer's map= (and a token) stay; the request's own parameters go.
        assert_eq!(
            endpoint("https://m.example.org/cgi-bin/mapserv?map=/maps/demo.map&SERVICE=WMS&REQUEST=GetCapabilities&token=t"),
            "https://m.example.org/cgi-bin/mapserv?map=/maps/demo.map&token=t"
        );
        assert_eq!(endpoint("https://m.example.org/wms?service=WMS"), "https://m.example.org/wms");
        // An ArcGIS service's token goes with its requests.
        let fs = br#"{"layers": [{"id": 0, "name": "Parcels"}]}"#;
        let s = parse("https://gis.example.org/arcgis/rest/services/P/FeatureServer?token=abc", fs).unwrap();
        let Offer::Features { url } = &s.layers[0].offer else { panic!() };
        assert!(url.ends_with("&token=abc"), "{url}");
        // A bound service constructs the same requests while retaining only its own login.
        for address in [
            "https://gis.example.org/arcgis/rest/services/P/FeatureServer",
            "https://gis.example.org/arcgis/rest/services/P/FeatureServer?token=abc",
        ] {
            let expected = parse(address, fs).unwrap();
            let bound = crate::login_address::bind("0123456789abcdef", "https://gis.example.org", address).unwrap();
            let service = parse(&bound, fs).unwrap();
            let Offer::Features { url } = &service.layers[0].offer else { panic!("features expected") };
            let offered = crate::login_address::parse(url).unwrap().unwrap();
            assert_eq!((offered.binding, offered.origin), ("0123456789abcdef", "https://gis.example.org"));
            let Offer::Features { url: expected } = &expected.layers[0].offer else { panic!("features expected") };
            assert_eq!(offered.url, expected, "{address}");
            assert_eq!(service.withheld_addresses, 0, "{address}");
        }
    }

    #[test]
    fn ogc_landing_fixture_discovers_json_and_resolves_items() {
        let address = "https://example.org/ogc/user/test-token?f=json";
        let service = parse(address, super::fixtures::fixture_landing().as_bytes()).unwrap();
        let catalog = service.collections_url.unwrap();
        assert_eq!(catalog, "https://example.org/ogc/user/test-token/catalog?f=json&key=fixture-key");
        let collections = parse(&catalog, super::fixtures::fixture_collections().as_bytes()).unwrap();
        assert_eq!(collections.layers.len(), 1);
        assert_eq!(collections.layers[0].title, "Places");
        assert_eq!(
            collections.layers[0].offer,
            Offer::Features { url: "https://example.org/ogc/user/test-token/collections/places/items?key=fixture-key&limit=10000".into() }
        );
        // The existing parser omits a point's zero-area bounds as a map-view extent.
        assert_eq!(collections.layers[0].bbox, None);
    }

    #[test]
    fn ogc_landing_links_are_resolved_without_inventing_paths_or_credentials() {
        let data_uri = "http://www.opengis.net/def/rel/ogc/1.0/data";
        for (href, expected) in [
            ("https://other.example/catalog?key=other", "https://other.example/catalog?key=other&f=json"),
            ("/catalog", "https://example.org/catalog?f=json"),
            ("catalog", "https://example.org/api/catalog?f=json"),
            ("./catalog", "https://example.org/api/catalog?f=json"),
            ("../catalog", "https://example.org/catalog?f=json"),
            ("?catalog=1", "https://example.org/api/root?catalog=1&f=json"),
        ] {
            let body = serde_json::json!({"links": [{"rel": "data", "href": href}]}).to_string();
            let result = parse("https://example.org/api/root?token=private&f=json", body.as_bytes()).unwrap();
            assert_eq!(result.collections_url.as_deref(), Some(expected));
        }
        let body = serde_json::json!({"links": [{"rel": data_uri, "href": "/catalog"}]}).to_string();
        let result = parse("https://example.org/api", body.as_bytes()).unwrap();
        assert_eq!(result.collections_url.as_deref(), Some("https://example.org/catalog?f=json"));
        for link in [
            serde_json::json!({"rel":"data", "href":"javascript:alert(1)"}),
            serde_json::json!({"rel":"data", "href":"file:///etc/passwd"}),
            serde_json::json!({"rel":"data", "href":"/catalog", "type":"text/html"}),
            serde_json::json!({"rel":"data", "href":""}),
            serde_json::json!({"rel":data_uri, "href":"/catalog", "type":"text/html"}),
        ] {
            let doc = serde_json::json!({"links":[link]}).to_string();
            assert!(parse("https://example.org/api", doc.as_bytes()).unwrap_err().contains("no usable JSON collections link"));
        }
        assert!(parse("https://example.org/api", br#"{"links":[]}"#).is_err());
        assert!(parse("https://example.org/api", br#"{"collections":[]}"#).unwrap().layers.is_empty());
        let chosen = parse(
            "https://example.org/api",
            br#"{"links":[
            {"rel":"data","href":"/untyped"},
            {"rel":"data","href":"/json","type":"application/json; charset=utf-8"}
        ]}"#,
        )
        .unwrap();
        assert_eq!(chosen.collections_url.as_deref(), Some("https://example.org/json"));
    }

    #[test]
    fn collections_links_count_only_settings_the_selected_link_omits() {
        let body = br#"{"links":[{"rel":"data","type":"application/json","href":"/catalog?f=json"}]}"#;
        for (from, count) in
            [("https://collections.invalid/root?f=json", 0), ("https://collections.invalid/root?f=json&token=RGSYNTH_link", 1)]
        {
            let service = parse(from, body).unwrap();
            assert_eq!(service.collections_url.as_deref(), Some("https://collections.invalid/catalog?f=json"));
            assert_eq!(service.withheld_addresses, count);
        }
    }

    #[test]
    fn ogc_json_format_is_idempotent() {
        let url = capabilities_url("https://example.org/api?f=html&key=a%2Fb&f=json#fragment", Some("ogcapi"));
        assert_eq!(url, "https://example.org/api?f=json&key=a%2Fb");
        assert_eq!(capabilities_url(&url, Some("ogcapi")), url);
    }

    #[test]
    fn ogc_format_preserves_opaque_query_bytes_and_typed_links() {
        let raw = "https://example.org/api?token=%FF%2f%20&f=json&signature=a~b&flag";
        assert_eq!(json_url(raw), raw);
        assert_eq!(json_url("https://example.org/api?token=%FF%2f%20&%66=html&signature=a~b&F=json&flag"), raw);
        for href in ["/catalog?token=%FF%2f%20&signature=a~b&flag", "/catalog?f=application%2Fjson&token=%FF%2f%20"] {
            let body = serde_json::json!({"links":[{"rel":"data","type":"application/json","href":href}]}).to_string();
            let service = parse("https://example.org/api", body.as_bytes()).unwrap();
            assert_eq!(service.collections_url, Some(format!("https://example.org{href}")));
        }
    }

    #[test]
    fn ogc_api_tiles() {
        // A collection with features and vector tiles, one with map tiles only, and one whose
        // tiles link is no web address.
        let doc = br#"{"title": "Wine", "collections": [
            {"id": "vineyards", "title": "Vineyards", "extent": {"spatial": {"bbox": [[6, 49, 8, 50]]}}, "links": [
                {"rel": "http://www.opengis.net/def/rel/ogc/1.0/tilesets-vector", "href": "https://x.org/wine/collections/vineyards/tiles"},
                {"rel": "http://www.opengis.net/def/rel/ogc/1.0/tilesets-vector", "type": "text/html", "href": "https://x.org/wine/collections/vineyards/tiles?f=html"},
                {"rel": "items", "type": "application/geo+json", "href": "https://x.org/wine/collections/vineyards/items"}]},
            {"id": "relief", "links": [{"rel": "tilesets-map", "type": "application/json", "href": "collections/relief/map/tiles?f=json"}]},
            {"id": "odd", "links": [{"rel": "tilesets-map", "href": "javascript:alert(1)"}]}]}"#;
        let s = parse("https://x.org/wine/collections", doc).unwrap();
        assert_eq!(s.kind, "OGC API Features and Tiles");
        let vt = s.layers.iter().find(|l| l.name == "vineyards (vector tiles)").unwrap();
        assert_eq!(
            vt.offer,
            Offer::VectorTiles {
                template: "https://x.org/wine/collections/vineyards/tiles/WebMercatorQuad/{z}/{y}/{x}?f=mvt".into(),
                layers: vec!["vineyards".into()]
            }
        );
        assert_eq!(vt.bbox, Some([6.0, 49.0, 8.0, 50.0]));
        assert!(s.layers.iter().any(|l| l.name == "vineyards" && matches!(l.offer, Offer::Features { .. })));
        // Map tiles only: no features offered; the relative link is resolved.
        let relief: Vec<&ServiceLayer> = s.layers.iter().filter(|l| l.name.starts_with("relief")).collect();
        assert_eq!(relief.len(), 1);
        assert_eq!(
            relief[0].offer,
            Offer::Tiles { template: "https://x.org/wine/collections/relief/map/tiles/WebMercatorQuad/{z}/{y}/{x}".into() }
        );
        assert!(!s.layers.iter().any(|l| l.name.starts_with("odd (")), "a link that isn't a web address is left out");
        // A landing page with the dataset's map tiles.
        let landing = br#"{"title": "Earth at Night", "links": [
            {"rel": "http://www.opengis.net/def/rel/ogc/1.0/tilesets-map", "href": "https://x.org/night/map/tiles"}]}"#;
        let s = parse("https://x.org/night/", landing).unwrap();
        assert_eq!(s.kind, "OGC API Tiles");
        assert!(s.layers.is_empty(), "dataset tiles need advertised metadata rather than a guessed path");
        assert_eq!(s.dataset.as_ref().and_then(|d| d.next()), Some(("https://x.org/night/", "https://x.org/night/map/tiles?f=json")));
        // A landing page advertises the collections document instead of rejecting it.
        assert_eq!(
            parse("https://x.org/a/", br#"{"links": [{"rel": "data", "href": "https://x.org/a/collections"}]}"#)
                .unwrap()
                .collections_url
                .as_deref(),
            Some("https://x.org/a/collections?f=json")
        );
        // The tileset list to read the advertised template from, with the link's query kept (but
        // its `f`), on the list and the usual-path template alike.
        assert_eq!(vt.tilesets.as_deref(), Some("https://x.org/wine/collections/vineyards/tiles?f=json"));
        let tokened = br#"{"collections": [{"id": "roads", "links": [
            {"rel": "tilesets-map", "href": "https://x.org/c/roads/map/tiles?token=abc&f=json"}]}]}"#;
        let s = parse("https://x.org/c", tokened).unwrap();
        assert_eq!(
            s.layers[0].offer,
            Offer::Tiles { template: "https://x.org/c/roads/map/tiles/WebMercatorQuad/{z}/{y}/{x}?token=abc".into() }
        );
        assert_eq!(s.layers[0].tilesets.as_deref(), Some("https://x.org/c/roads/map/tiles?token=abc&f=json"));
    }

    #[test]
    fn bound_tiles_keep_query_rules_without_rebinding_after_a_foreign_hop() {
        let origin = "https://x.org";
        let bound = crate::login_address::bind("0123456789abcdef", origin, "https://x.org/c").unwrap();
        let document = br#"{"collections":[{"id":"roads","links":[{"rel":"tilesets-map","href":"https://x.org/c/roads/tiles?token=RGSYNTH_tiles_r15&f=json"}]}]}"#;
        let service = parse(&bound, document).unwrap();
        let Offer::Tiles { template } = &service.layers[0].offer else { panic!("tiles expected") };
        let template = crate::login_address::parse(template).unwrap().unwrap();
        assert_eq!(template.url, "https://x.org/c/roads/tiles/WebMercatorQuad/{z}/{y}/{x}?token=RGSYNTH_tiles_r15");
        assert_eq!(service.withheld_addresses, 0);
        let list = service.layers[0].tilesets.as_deref().unwrap();
        let foreign = br#"{"links":[{"rel":"item","type":"image/png","href":"https://x.org/back/{tileMatrix}/{tileRow}/{tileCol}.png"}]}"#;
        let resolution = resolve_tiles(list, "https://foreign-r15.example.invalid/tiles", foreign, false).unwrap();
        let TilesStep::Template(url) = resolution.step else { panic!("template expected") };
        assert_eq!(url, "https://x.org/back/{z}/{y}/{x}.png");
        assert!(crate::login_address::parse(&url).unwrap().is_none());
        assert_eq!(resolution.withheld_addresses, 1);
    }

    #[test]
    fn ogc_api_advertised_tile_templates() {
        let list = "https://x.org/c/roads/tiles?token=abc&f=json";
        // A list whose WebMercatorQuad tileset (named otherwise, as CubeWerx's `smerc`) points to
        // the tileset document; a tileset of another grid is passed over.
        let sets = br#"{"tilesets": [
            {"tileMatrixSetURI": "http://www.opengis.net/def/tilematrixset/OGC/1.0/WorldCRS84Quad", "links": [{"rel": "self", "href": "crs84"}]},
            {"dataType": "vector", "tileMatrixSetURI": "http://www.opengis.net/def/tilematrixset/OGC/1.0/WebMercatorQuad", "links": [{"rel": "self", "href": "https://x.org/c/roads/tiles/smerc"}]}]}"#;
        assert_eq!(
            resolve_tiles(list, list, sets, true).map(|r| r.step),
            Some(TilesStep::Next("https://x.org/c/roads/tiles/smerc?f=json".into()))
        );
        assert_eq!(resolve_tiles(list, list, sets, false).map(|r| r.step), None, "no map tileset in WebMercatorQuad");
        // The tileset's item links: MVT for vector tiles, PNG first for map tiles, the list's token withheld under F3.
        let tileset = br#"{"links": [
            {"rel": "item", "type": "image/jpeg", "templated": true, "href": "https://x.org/c/roads/tiles/smerc/{tileMatrix}/{tileRow}/{tileCol}.jpg"},
            {"rel": "item", "type": "image/png", "templated": true, "href": "https://x.org/c/roads/tiles/smerc/{tileMatrix}/{tileRow}/{tileCol}.png"},
            {"rel": "item", "type": "application/vnd.mapbox-vector-tile", "templated": true, "href": "smerc/{tileMatrix}/{tileRow}/{tileCol}.mvt"}]}"#;
        let doc = "https://x.org/c/roads/tiles/smerc?token=abc&f=json";
        assert_eq!(
            resolve_tiles(list, doc, tileset, true).map(|r| r.step),
            Some(TilesStep::Template("https://x.org/c/roads/tiles/smerc/{z}/{y}/{x}.mvt".into()))
        );
        assert_eq!(
            resolve_tiles(list, doc, tileset, false).map(|r| r.step),
            Some(TilesStep::Template("https://x.org/c/roads/tiles/smerc/{z}/{y}/{x}.png".into()))
        );
        // A PNG link cannot turn a declared coverage (or unknown type) into a map offer.
        for kind in ["map", "vector", "coverage", "unknown"] {
            let mut declared: serde_json::Value = serde_json::from_slice(tileset).unwrap();
            declared["dataType"] = serde_json::json!(kind);
            declared["tileMatrixSetId"] = serde_json::json!("WebMercatorQuad");
            for document in [declared.clone(), serde_json::json!({"tilesets":[declared]})] {
                let body = document.to_string();
                for vector in [false, true] {
                    assert_eq!(
                        resolve_tiles(list, doc, body.as_bytes(), vector).is_some(),
                        kind == if vector { "vector" } else { "map" },
                        "{kind}, vector={vector}: {document}"
                    );
                }
            }
        }
        // A list that carries its tilesets' item links needs no second document.
        let inline = br#"{"tilesets": [{"tileMatrixSetId": "WebMercatorQuad", "links": [
            {"rel": "item", "type": "image/png", "href": "https://x.org/t/{tileMatrix}/{tileRow}/{tileCol}"}]}]}"#;
        assert_eq!(
            resolve_tiles(list, list, inline, false).map(|r| r.step),
            Some(TilesStep::Template("https://x.org/t/{z}/{y}/{x}".into()))
        );
        // A template with other variables, or no web address, isn't taken.
        for bad in [
            br#"{"links": [{"rel": "item", "href": "https://x.org/{style}/{tileMatrix}/{tileRow}/{tileCol}"}]}"#.as_slice(),
            br#"{"links": [{"rel": "item", "href": "javascript:{tileMatrix}"}]}"#.as_slice(),
            b"not json",
        ] {
            assert_eq!(resolve_tiles(list, doc, bad, false).map(|r| r.step), None);
        }
        // F3 is independent of origin and directory containment. Destination-owned keys stay;
        // only the allowlisted collection choice may follow from the list.
        let list = "https://h.invalid/svc?token=RGSYNTH_list_20261103&k=RGSYNTH_unknown_20261103&collections=roads";
        for host in ["h.invalid", "elsewhere.invalid"] {
            let doc = format!(
                r#"{{"links":[{{"rel":"item","type":"image/png","href":"https://{host}/svc/{{tileMatrix}}/{{tileRow}}/{{tileCol}}?own=destination"}}]}}"#
            );
            let resolved = resolve_tiles(list, list, doc.as_bytes(), false).unwrap();
            assert_eq!(resolved.withheld_addresses, 1);
            let TilesStep::Template(template) = resolved.step else { panic!("expected template") };
            assert_eq!(template, format!("https://{host}/svc/{{z}}/{{y}}/{{x}}?own=destination&collections=roads"));
        }
        let clean = "https://h.invalid/svc?collections=roads";
        assert_eq!(resolve_tiles(clean, clean, tileset, false).unwrap().withheld_addresses, 0);
        // Even a suffix appended by RustGIS must pass the raw-path check. The normal style
        // stays under its service; an advertised '..' style does not inherit its token.
        let address = "https://h.invalid/rest/services/a/VectorTileServer?token=RGSYNTH_style_20261103";
        let bound = crate::login_address::bind("0123456789abcdef", "https://h.invalid", address).unwrap();
        for (style, withheld) in [("resources/styles", 0), ("../other/styles", 1), ("%2e%2e/other/styles", 1)] {
            let description = serde_json::json!({"defaultStyles": style});
            for address in [address, bound.as_str()] {
                let service = parse(address, description.to_string().as_bytes()).unwrap();
                assert_eq!(service.withheld_addresses, withheld, "{address}: {style}");
                let Offer::Style { url } = &service.layers[0].offer else { panic!("expected style") };
                assert_eq!(url.contains("RGSYNTH_style_20261103"), withheld == 0, "{address}: {style}");
            }
        }
    }

    #[test]
    fn wfs_and_ogc_api_features() {
        let xml = r#"<wfs:WFS_Capabilities version="2.0.0" xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:ows="http://www.opengis.net/ows/1.1" xmlns:xlink="http://www.w3.org/1999/xlink">
<ows:ServiceIdentification><ows:Title>Parcels</ows:Title></ows:ServiceIdentification>
<ows:OperationsMetadata><ows:Operation name="GetFeature"><ows:DCP><ows:HTTP><ows:Get xlink:href="https://gis.example.org/wfs?"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
<wfs:FeatureTypeList><wfs:FeatureType><wfs:Name>ns:parcels</wfs:Name><wfs:Title>Parcels</wfs:Title><ows:WGS84BoundingBox><ows:LowerCorner>-1 2</ows:LowerCorner><ows:UpperCorner>3 4</ows:UpperCorner></ows:WGS84BoundingBox></wfs:FeatureType></wfs:FeatureTypeList></wfs:WFS_Capabilities>"#;
        let s = parse("https://gis.example.org/wfs", xml.as_bytes()).unwrap();
        assert_eq!(s.kind, "WFS");
        let Offer::Features { url } = &s.layers[0].offer else { panic!() };
        assert!(
            url.starts_with("https://gis.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=ns:parcels&OUTPUTFORMAT=application%2Fjson&SRSNAME=EPSG:4326&COUNT="),
            "{url}"
        );
        assert_eq!(s.layers[0].bbox, Some([-1.0, 2.0, 3.0, 4.0]));
        // The JSON format the server names, or a note when it has none.
        let named = xml.replace("<ows:DCP>", r#"<ows:Parameter name="outputFormat"><ows:Value>text/xml; subtype=gml/3.1.1</ows:Value><ows:Value>application/json; subtype=geojson</ows:Value></ows:Parameter><ows:DCP>"#);
        let s = parse("https://gis.example.org/wfs", named.as_bytes()).unwrap();
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url.contains("OUTPUTFORMAT=application%2Fjson%3B%20subtype%3Dgeojson"))
        );
        let gml_only = xml.replace(
            "<ows:DCP>",
            r#"<ows:Parameter name="outputFormat"><ows:Value>text/xml; subtype=gml/3.1.1</ows:Value></ows:Parameter><ows:DCP>"#,
        );
        let s = parse("https://gis.example.org/wfs", gml_only.as_bytes()).unwrap();
        assert!(s.layers.is_empty() && s.notes.iter().any(|n| n.contains("no GeoJSON")));

        let json = r#"{"title": "API", "collections": [
            {"id": "buildings", "title": "Buildings", "extent": {"spatial": {"bbox": [[7, 46, 8, 47]]}},
             "links": [{"rel": "items", "type": "application/geo+json", "href": "https://api.example.org/collections/buildings/items"}]},
            {"id": "roads"}]}"#;
        let s = parse("https://api.example.org/collections?f=json", json.as_bytes()).unwrap();
        assert_eq!(s.kind, "OGC API Features");
        assert_eq!(s.layers.len(), 2);
        assert!(
            matches!(&s.layers[0].offer, Offer::Features { url } if url == "https://api.example.org/collections/buildings/items?limit=10000")
        );
        assert!(
            matches!(&s.layers[1].offer, Offer::Features { url } if url == "https://api.example.org/collections/roads/items?limit=10000&f=json")
        );
        assert_eq!(s.layers[0].bbox, Some([7.0, 46.0, 8.0, 47.0]));
        assert!(parse("x", br#"{"links": [{"rel": "data", "href": "c"}]}"#).unwrap_err().contains("landing page"));
        assert!(parse("x", b"<ServiceExceptionReport>boom</ServiceExceptionReport>").unwrap_err().contains("boom"));
        assert!(parse("x", b"<html/>").is_err());
        assert!(parse("x", &[0xff]).is_err());
    }

    /// A coverage in a projected system RustGIS reads is asked for in it (#2032): WCS 2.0 by its
    /// axis labels in either order (or EPSG's order without names), with no CRS asked for, and
    /// WCS 1.0 by its native CRS; the area's box there stays within its envelope. A geographic
    /// coverage, one RustGIS doesn't read, or one without axis labels is asked in EPSG:4326 as before.
    #[test]
    fn wcs_coverages_are_asked_for_in_their_own_system() {
        let c2 = Coverage {
            endpoint: "https://x.org/wcs".into(),
            version: "2.0.1".into(),
            id: "dem".into(),
            formats: std::sync::Arc::from(vec![]),
        };
        let desc = |srs: &str, labels: &str, lo: &str, hi: &str| {
            format!(
                r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="{srs}" axisLabels="{labels}"><lowerCorner>{lo}</lowerCorner><upperCorner>{hi}</upperCorner></Envelope><nativeFormat>image/tiff</nativeFormat></CoverageDescription></CoverageDescriptions>"#
            )
        };
        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        let srs = "http://www.opengis.net/def/crs/EPSG/0/2056";
        let east_first = parse_describe(&c2, desc(srs, "E N", "2590000 1190000", "2610000 1210000").as_bytes()).unwrap();
        let north_first = parse_describe(&c2, desc(srs, "N E", "1190000 2590000", "1210000 2610000").as_bytes()).unwrap();
        let own = east_first.native.clone().unwrap();
        assert_eq!(
            (own.crs, own.envelope, own.axes.clone()),
            (lv95, [2_590_000.0, 1_190_000.0, 2_610_000.0, 1_210_000.0], Some(("E".into(), "N".into())))
        );
        assert_eq!(north_first.native.as_ref().unwrap().envelope, own.envelope);
        assert_eq!(north_first.native.as_ref().unwrap().axes, own.axes);
        // Its longitude/latitude bounds come from its envelope.
        let [w, s, e, n] = east_first.bbox.unwrap();
        assert!(
            (7.30..7.32).contains(&w) && (7.56..7.58).contains(&e) && (46.85..46.87).contains(&s) && (47.03..47.05).contains(&n),
            "{:?}",
            east_first.bbox
        );
        // The whole coverage: its envelope, no conversion asked for.
        let whole = get_coverage_url(&c2, &east_first, east_first.bbox.unwrap());
        assert_eq!(
            whole,
            "https://x.org/wcs?SERVICE=WCS&VERSION=2.0.1&REQUEST=GetCoverage&COVERAGEID=dem&FORMAT=image%2Ftiff&SUBSETTINGCRS=http://www.opengis.net/def/crs/EPSG/0/2056&OUTPUTCRS=http://www.opengis.net/def/crs/EPSG/0/2056&SUBSET=E(2590000,2610000)&SUBSET=N(1190000,1210000)&SCALESIZE=E(2048),N(2048)"
        );
        assert_eq!(get_coverage_url(&c2, &north_first, north_first.bbox.unwrap()), whole);
        // Part of it: the area's box in LV95, within the envelope.
        let part = get_coverage_url(&c2, &east_first, [7.40, 46.90, 7.50, 47.10]);
        let subset = |get: &str, axis: &str| -> (f64, f64) {
            let v = get.split(&format!("SUBSET={axis}(")).nth(1).unwrap().split(')').next().unwrap();
            let (a, b) = v.split_once(',').unwrap();
            (a.parse().unwrap(), b.parse().unwrap())
        };
        let ((x0, x1), (y0, y1)) = (subset(&part, "E"), subset(&part, "N"));
        assert!(x0 > 2_590_000.0 && x1 < 2_610_000.0 && (y0, y1).1 == 1_210_000.0 && y0 > 1_190_000.0, "{part}");
        assert!(part.contains("&OUTPUTCRS=http://www.opengis.net/def/crs/EPSG/0/2056&"), "{part}");
        // The address says the system it asks in, for an answer that doesn't say its own.
        assert_eq!(coverage_request_system(&part), Some(lv95));
        assert_eq!(
            coverage_request_system(&part.replace(
                "OUTPUTCRS=http://www.opengis.net/def/crs/EPSG/0/2056",
                "OUTPUTCRS=http%3A%2F%2Fwww.opengis.net%2Fdef%2Fcrs%2FEPSG%2F0%2F2056"
            )),
            Some(lv95)
        );
        assert_eq!(coverage_request_system(&part.replace("EPSG/0/2056", "EPSG/0/4326")), None);
        assert_eq!(
            coverage_request_system(
                "https://x.org/wcs?SERVICE=WCS&VERSION=1.0.0&REQUEST=GetCoverage&COVERAGE=dem&CRS=EPSG:2056&BBOX=1,2,3,4"
            ),
            Some(lv95)
        );
        assert_eq!(coverage_request_system("https://x.org/wcs?SERVICE=WCS&REQUEST=GetCoverage&CRS=EPSG:2056&RESPONSE_CRS=EPSG:4326"), None);
        assert_eq!(coverage_request_system("https://x.org/wms?SERVICE=WMS&REQUEST=GetMap&CRS=EPSG:2056"), None);
        // EPSG's axis order decides, not the labels' names: LV03 names its east axis Y, and
        // Gauss-Krüger zone 3 its north axis X.
        let lv03 =
            parse_describe(&c2, desc("http://www.opengis.net/def/crs/EPSG/0/21781", "Y X", "590000 190000", "610000 210000").as_bytes())
                .unwrap();
        let lv03 = lv03.native.unwrap();
        assert_eq!((lv03.envelope, lv03.axes), ([590_000.0, 190_000.0, 610_000.0, 210_000.0], Some(("Y".into(), "X".into()))));
        let gk = parse_describe(
            &c2,
            desc("http://www.opengis.net/def/crs/EPSG/0/31467", "X Y", "5420000 3480000", "5440000 3500000").as_bytes(),
        )
        .unwrap();
        let gk = gk.native.unwrap();
        assert_eq!((gk.envelope, gk.axes), ([3_480_000.0, 5_420_000.0, 3_500_000.0, 5_440_000.0], Some(("Y".into(), "X".into()))));
        // A polar coverage: its bounds reach the pole within it.
        let polar = parse_describe(
            &c2,
            desc("http://www.opengis.net/def/crs/EPSG/0/3031", "x y", "-3000000 -3000000", "3000000 3000000").as_bytes(),
        )
        .unwrap();
        let [w, s, e, _] = polar.bbox.unwrap();
        assert_eq!((w, s, e), (-180.0, -90.0, 180.0), "{:?}", polar.bbox);
        // Scaling names the grid's axes, matched by their offset vectors; the request says the
        // system it asks in, which the EPSG:4326 one doesn't.
        let gridded = |labels: &str, offsets: &str| {
            desc(srs, "E N", "2590000 1190000", "2610000 1210000").replace(
                "<nativeFormat>",
                &format!(
                    r#"<domainSet><RectifiedGrid><axisLabels>{labels}</axisLabels>{offsets}</RectifiedGrid></domainSet><nativeFormat>"#
                ),
            )
        };
        let ij =
            parse_describe(&c2, gridded("i j", "<offsetVector>10 0</offsetVector><offsetVector>0 -10</offsetVector>").as_bytes()).unwrap();
        let (get, asked) = get_coverage(&c2, &ij, ij.bbox.unwrap());
        assert!(get.contains("&SUBSET=E(2590000,2610000)&SUBSET=N(1190000,1210000)&SCALESIZE=i(2048),j(2048)"), "{get}");
        assert_eq!(asked, Some(lv95));
        let ji =
            parse_describe(&c2, gridded("i j", "<offsetVector>0 -10</offsetVector><offsetVector>10 0</offsetVector>").as_bytes()).unwrap();
        assert_eq!(ji.native.unwrap().grid_axes, Some(("j".into(), "i".into())));
        let unmatched =
            parse_describe(&c2, gridded("i j", "<offsetVector>10 10</offsetVector><offsetVector>0 -10</offsetVector>").as_bytes()).unwrap();
        // Offsets that don't say: still the grid's labels (scaling must name grid axes), in its
        // own order.
        assert!(get_coverage_url(&c2, &unmatched, unmatched.bbox.unwrap()).contains("SCALESIZE=i(2048),j(2048)"));
        let no_offsets = parse_describe(&c2, gridded("i j", "").as_bytes()).unwrap();
        assert_eq!(no_offsets.native.unwrap().grid_axes, Some(("i".into(), "j".into())));
        // The offsets say where a grid axis runs, whatever its name: a grid whose axis `N` runs
        // east-west (offsets 10 0, then 0 -10) scales it by the width, on a coverage twice as wide
        // as it is high.
        let wide = |labels: &str, offsets: &str| {
            desc(srs, "E N", "2590000 1190000", "2610000 1200000").replace(
                "<nativeFormat>",
                &format!(
                    r#"<domainSet><RectifiedGrid><axisLabels>{labels}</axisLabels>{offsets}</RectifiedGrid></domainSet><nativeFormat>"#
                ),
            )
        };
        let crossed =
            parse_describe(&c2, wide("N E", "<offsetVector>10 0</offsetVector><offsetVector>0 -10</offsetVector>").as_bytes()).unwrap();
        let get = get_coverage_url(&c2, &crossed, crossed.bbox.unwrap());
        assert!(get.contains("&SCALESIZE=N(2048),E(1024)"), "{get}");
        // Without offsets, grid labels repeating the envelope's pair by name.
        let named = parse_describe(&c2, wide("N E", "").as_bytes()).unwrap();
        let get = get_coverage_url(&c2, &named, named.bbox.unwrap());
        assert!(get.contains("&SCALESIZE=E(2048),N(1024)"), "{get}");
        // A coverage across the antimeridian (UTM zone 60, about 174° to 182° east): a west-east box
        // can't hold its bounds, so they aren't known, and the view is asked for unclipped.
        let utm60 =
            parse_describe(&c2, desc("http://www.opengis.net/def/crs/EPSG/0/32660", "E N", "300000 5000000", "900000 5100000").as_bytes())
                .unwrap();
        assert!(utm60.native.is_some());
        assert_eq!(utm60.bbox, None);
        // A world-wide one keeps its bounds: Web Mercator as WCS 2.0 names it, and an equal-area one.
        for (code, lo, hi) in [("3857", "-20037508 -20037508", "20037508 20037508"), ("6933", "-17367530 -7314540", "17367530 7314540")] {
            let world =
                parse_describe(&c2, desc(&format!("http://www.opengis.net/def/crs/EPSG/0/{code}"), "x y", lo, hi).as_bytes()).unwrap();
            let [w, _, e, _] = world.bbox.unwrap_or_else(|| panic!("{code}: no bounds"));
            assert!(w <= -179.9 && e >= 179.9, "{code}: {:?}", world.bbox);
        }
        // North first (Gauss-Krüger zone 3, `N E`): the grid's axes follow the file's order, then
        // turn with the system's.
        let gk = desc("http://www.opengis.net/def/crs/EPSG/0/31467", "N E", "5420000 3480000", "5440000 3500000").replace(
            "<nativeFormat>",
            "<domainSet><RectifiedGrid><axisLabels>i j</axisLabels><offsetVector>0 10</offsetVector><offsetVector>-10 0</offsetVector></RectifiedGrid></domainSet><nativeFormat>",
        );
        let gk = parse_describe(&c2, gk.as_bytes()).unwrap();
        let get = get_coverage_url(&c2, &gk, gk.bbox.unwrap());
        assert!(get.contains("&SUBSET=E(3480000,3500000)&SUBSET=N(5420000,5440000)&SCALESIZE=i(2048),j(2048)"), "{get}");
        // Without offsets, the grid's first axis is its columns, east-west, north first or not.
        let gk = desc("http://www.opengis.net/def/crs/EPSG/0/31467", "N E", "5420000 3480000", "5440000 3500000")
            .replace("<nativeFormat>", "<domainSet><RectifiedGrid><axisLabels>i j</axisLabels></RectifiedGrid></domainSet><nativeFormat>");
        let gk = parse_describe(&c2, gk.as_bytes()).unwrap();
        assert_eq!(gk.native.unwrap().grid_axes, Some(("i".into(), "j".into())));
        // The system named by the code the description writes, an alias included.
        let alias =
            parse_describe(&c2, desc("http://www.opengis.net/def/crs/EPSG/0/900913", "x y", "800000 5900000", "850000 5950000").as_bytes())
                .unwrap();
        assert_eq!(alias.native.as_ref().map(|o| o.crs), Some(crate::raster::Crs::WebMercator));
        let get = get_coverage_url(&c2, &alias, alias.bbox.unwrap());
        assert!(get.contains("&OUTPUTCRS=http://www.opengis.net/def/crs/EPSG/0/900913&"), "{get}");
        // No axis names it knows: EPSG's order (LV95 is east first).
        let unnamed = parse_describe(&c2, desc(srs, "i j", "2590000 1190000", "2610000 1210000").as_bytes()).unwrap();
        assert_eq!(unnamed.native.unwrap().axes, Some(("i".into(), "j".into())));
        // Geographic, unread, or no labels: EPSG:4326 as before.
        for (srs, labels, lo, hi) in [
            ("http://www.opengis.net/def/crs/EPSG/0/4258", "Lat Long", "46 7", "47 8"),
            ("http://www.opengis.net/def/crs/EPSG/0/999999", "E N", "2590000 1190000", "2610000 1210000"),
            (srs, "", "2590000 1190000", "2610000 1210000"),
        ] {
            let d = desc(srs, labels, lo, hi).replace(r#" axisLabels="""#, "");
            let info = parse_describe(&c2, d.as_bytes()).unwrap();
            assert!(info.native.is_none(), "{srs} {labels}");
            let (get, asked) = get_coverage(&c2, &info, [7.4, 46.9, 7.5, 47.0]);
            assert!(get.contains("OUTPUTCRS=http://www.opengis.net/def/crs/EPSG/0/4326") && asked.is_none(), "{srs}");
        }
        // WCS 1.0: its native CRS, the box east first in it.
        let c1 = Coverage { version: "1.0.0".into(), ..c2.clone() };
        let v1 = r#"<CoverageDescription xmlns="http://www.opengis.net/wcs" xmlns:gml="http://www.opengis.net/gml"><CoverageOffering><name>dem</name>
            <lonLatEnvelope><gml:pos>7.3 46.8</gml:pos><gml:pos>7.6 47.1</gml:pos></lonLatEnvelope>
            <domainSet><spatialDomain><gml:Envelope srsName="EPSG:2056"><gml:pos>2590000 1190000</gml:pos><gml:pos>2610000 1210000</gml:pos></gml:Envelope></spatialDomain></domainSet>
            <supportedCRSs><requestResponseCRSs>EPSG:2056 EPSG:4326</requestResponseCRSs><nativeCRSs>EPSG:2056</nativeCRSs></supportedCRSs>
            <supportedFormats><formats>GeoTIFF</formats></supportedFormats></CoverageOffering></CoverageDescription>"#;
        let info = parse_describe(&c1, v1.as_bytes()).unwrap();
        assert_eq!(info.native.as_ref().map(|o| (o.crs, o.envelope)), Some((lv95, [2_590_000.0, 1_190_000.0, 2_610_000.0, 1_210_000.0])));
        assert_eq!(info.bbox, Some([7.3, 46.8, 7.6, 47.1]));
        assert_eq!(
            get_coverage_url(&c1, &info, [7.0, 46.0, 8.0, 48.0]),
            "https://x.org/wcs?SERVICE=WCS&VERSION=1.0.0&REQUEST=GetCoverage&COVERAGE=dem&CRS=EPSG:2056&BBOX=2590000,1190000,2610000,1210000&WIDTH=2048&HEIGHT=2048&FORMAT=GeoTIFF"
        );
        // MapServer: an envelope in EPSG:4326 before the native one; a native system named by URN
        // is asked for as `EPSG:<code>`.
        let mapserver = v1
            .replace(r#"<gml:Envelope srsName="EPSG:2056">"#, r#"<gml:Envelope srsName="EPSG:4326"><gml:pos>7.3 46.8</gml:pos><gml:pos>7.6 47.1</gml:pos></gml:Envelope><gml:Envelope srsName="EPSG:2056">"#)
            .replace("<nativeCRSs>EPSG:2056</nativeCRSs>", "<nativeCRSs>urn:ogc:def:crs:EPSG::2056</nativeCRSs>");
        let info2 = parse_describe(&c1, mapserver.as_bytes()).unwrap();
        assert_eq!(
            info2.native.as_ref().map(|o| (o.name.as_str(), o.envelope)),
            Some(("EPSG:2056", [2_590_000.0, 1_190_000.0, 2_610_000.0, 1_210_000.0]))
        );
        // Its envelope in another system than its native one: EPSG:4326 as before.
        let other = parse_describe(&c1, v1.replace(r#"srsName="EPSG:2056""#, r#"srsName="EPSG:21781""#).as_bytes()).unwrap();
        assert!(other.native.is_none());
        // Its native system asked for only when the server takes it in requests and answers: listed
        // in requestResponseCRSs, or in both requestCRSs and responseCRSs, or with no list at all.
        let lists = "<requestResponseCRSs>EPSG:2056 EPSG:4326</requestResponseCRSs>";
        for (with, native) in [
            ("<requestResponseCRSs>EPSG:4326</requestResponseCRSs>", false),
            ("<requestCRSs>EPSG:2056</requestCRSs><responseCRSs>EPSG:2056</responseCRSs>", true),
            ("<requestCRSs>EPSG:2056</requestCRSs><responseCRSs>EPSG:4326</responseCRSs>", false),
            ("", true),
        ] {
            let info = parse_describe(&c1, v1.replace(lists, with).as_bytes()).unwrap();
            assert_eq!(info.native.is_some(), native, "{with}");
        }
    }

    #[test]
    fn wcs_coverages() {
        let v2 = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0" xmlns:xlink="http://www.w3.org/1999/xlink">
            <ows:ServiceIdentification><ows:Title>Soils</ows:Title></ows:ServiceIdentification>
            <ows:OperationsMetadata><ows:Operation name="GetCoverage"><ows:DCP><ows:HTTP>
              <ows:Get xlink:href="https://maps.example.org/mapserv?map=/m/soc.map&amp;amp;"/></ows:HTTP></ows:DCP></ows:Operation></ows:OperationsMetadata>
            <wcs:ServiceMetadata><wcs:formatSupported>image/png</wcs:formatSupported><wcs:formatSupported>image/tiff</wcs:formatSupported></wcs:ServiceMetadata>
            <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soc_mean</wcs:CoverageId>
              <ows:WGS84BoundingBox><ows:LowerCorner>-180 -56</ows:LowerCorner><ows:UpperCorner>180 84</ows:UpperCorner></ows:WGS84BoundingBox>
            </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
        let s = parse("https://maps.example.org/mapserv?map=/m/soc.map&SERVICE=WCS&REQUEST=GetCapabilities", v2.as_bytes()).unwrap();
        assert_eq!((s.kind.as_str(), s.title.as_str()), ("WCS", "Soils"));
        assert_eq!(s.layers[0].bbox, Some([-180.0, -56.0, 180.0, 84.0]));
        let Offer::Coverage(c) = &s.layers[0].offer else { panic!("{:?}", s.layers[0].offer) };
        assert_eq!((c.version.as_str(), c.id.as_str()), ("2.0.1", "soc_mean"));
        assert_eq!(
            describe_coverage_url(c),
            "https://maps.example.org/mapserv?map=/m/soc.map&SERVICE=WCS&VERSION=2.0.1&REQUEST=DescribeCoverage&COVERAGEID=soc_mean"
        );
        let desc = r#"<wcs:CoverageDescriptions xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2">
            <wcs:CoverageDescription><gml:boundedBy><gml:Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="lat long">
              <gml:lowerCorner>-56 -180</gml:lowerCorner><gml:upperCorner>84 180</gml:upperCorner></gml:Envelope></gml:boundedBy>
            <wcs:ServiceParameters><wcs:nativeFormat>image/tiff</wcs:nativeFormat></wcs:ServiceParameters></wcs:CoverageDescription></wcs:CoverageDescriptions>"#;
        let info = parse_describe(c, desc.as_bytes()).unwrap();
        assert_eq!(info.axes, Some(("long".into(), "lat".into())));
        assert_eq!(info.bbox, Some([-180.0, -56.0, 180.0, 84.0]));
        assert_eq!(info.format, "image/tiff");
        let area = coverage_area(&info, [170.0, 80.0, 190.0, 90.0]).unwrap();
        assert_eq!(area, [170.0, 80.0, 180.0, 84.0]);
        assert_eq!(coverage_size(area), (2048, 819));
        assert_eq!(coverage_size([0.0, 0.0, 1.0, 4.0]), (512, 2048));
        assert!(coverage_area(&info, [0.0, 85.0, 1.0, 89.0]).is_none());
        let get = get_coverage_url(c, &info, [7.0, 46.0, 8.0, 47.0]);
        assert!(
            get.contains("COVERAGEID=soc_mean&FORMAT=image%2Ftiff&")
                && get.contains("&SUBSET=long(7,8)&SUBSET=lat(46,47)&SCALESIZE=long(2048),lat(2048)"),
            "{get}"
        );
        assert!(
            parse_describe(c, b"<ows:ExceptionReport xmlns:ows='o'>no such coverage</ows:ExceptionReport>")
                .unwrap_err()
                .contains("no such coverage")
        );
        assert!(parse_describe(c, b"<CoverageDescriptions/>").is_err());
        // No axis labels: EPSG:4326's corners are latitude first.
        let unlabelled = desc.replace(r#" axisLabels="lat long""#, "");
        assert_eq!(parse_describe(c, unlabelled.as_bytes()).unwrap().bbox, Some([-180.0, -56.0, 180.0, 84.0]));

        let v1 = r#"<WCS_Capabilities version="1.0.0" xmlns="http://www.opengis.net/wcs" xmlns:gml="http://www.opengis.net/gml" xmlns:xlink="http://www.w3.org/1999/xlink">
            <Service><name>MapServer WCS</name><label>Elevation</label></Service>
            <Capability><Request><GetCoverage><DCPType><HTTP><Get><OnlineResource xlink:href="https://dem.example.org/wcs?"/></Get></HTTP></DCPType></GetCoverage></Request></Capability>
            <ContentMetadata><CoverageOfferingBrief><name>dem</name><label>Terrain</label>
              <lonLatEnvelope srsName="urn:ogc:def:crs:OGC:1.3:CRS84"><gml:pos>5 45</gml:pos><gml:pos>11 48</gml:pos></lonLatEnvelope>
            </CoverageOfferingBrief></ContentMetadata></WCS_Capabilities>"#;
        let s = parse("https://dem.example.org/wcs", v1.as_bytes()).unwrap();
        assert_eq!((s.layers[0].title.as_str(), s.layers[0].bbox), ("Terrain", Some([5.0, 45.0, 11.0, 48.0])));
        let Offer::Coverage(c) = &s.layers[0].offer else { panic!() };
        assert_eq!(c.version, "1.0.0");
        let desc = r#"<CoverageDescription xmlns="http://www.opengis.net/wcs" xmlns:gml="http://www.opengis.net/gml"><CoverageOffering><name>dem</name>
            <lonLatEnvelope><gml:pos>5 45</gml:pos><gml:pos>11 48</gml:pos></lonLatEnvelope>
            <supportedFormats><formats>PNG</formats><formats>GEOTIFF_INT16</formats></supportedFormats></CoverageOffering></CoverageDescription>"#;
        let info = parse_describe(c, desc.as_bytes()).unwrap();
        assert_eq!((info.format.as_str(), info.bbox), ("GEOTIFF_INT16", Some([5.0, 45.0, 11.0, 48.0])));
        assert_eq!(
            get_coverage_url(c, &info, [6.0, 46.0, 7.0, 46.5]),
            "https://dem.example.org/wcs?SERVICE=WCS&VERSION=1.0.0&REQUEST=GetCoverage&COVERAGE=dem&CRS=EPSG:4326&BBOX=6,46,7,46.5&WIDTH=2048&HEIGHT=1024&FORMAT=GEOTIFF_INT16"
        );
        assert!(parse_describe(c, b"<CoverageDescription/>").is_err());

        let v11 = r#"<Capabilities version="1.1.1" xmlns="http://www.opengis.net/wcs/1.1.1" xmlns:ows="http://www.opengis.net/ows/1.1">
            <Contents><CoverageSummary><Identifier>ndvi</Identifier></CoverageSummary></Contents></Capabilities>"#;
        let s = parse("https://x.org/wcs", v11.as_bytes()).unwrap();
        assert_eq!(s.kind, "WCS");
        assert!(matches!(&s.layers[0].offer, Offer::Coverage(c) if c.version == "1.0.0" && c.endpoint == "https://x.org/wcs"));
        assert!(!s.notes.is_empty());
        assert_eq!(
            capabilities_url("https://x.org/geoserver/wcs", None),
            "https://x.org/geoserver/wcs?SERVICE=WCS&REQUEST=GetCapabilities"
        );

        assert_eq!(lonlat_axes(&["Lat", "Long"], ""), Some(("Long".into(), "Lat".into())));
        assert_eq!(lonlat_axes(&["x", "y"], "EPSG:4326"), Some(("x".into(), "y".into())));
        assert_eq!(lonlat_axes(&["a", "b"], "http://www.opengis.net/def/crs/EPSG/0/4326"), Some(("b".into(), "a".into())));
        assert_eq!(lonlat_axes(&["x(1)", "y"], ""), None);
        assert_eq!(lonlat_axes(&["x"], ""), None);
    }

    /// A document that isn't one RustGIS reads names its root element without brackets, which
    /// the redactor would read as the start of a body (#4220).
    #[test]
    fn a_document_that_is_not_capabilities_names_its_root_whole() {
        use crate::diagnostics::redact;
        let body = b"<Metadata><Item>x</Item></Metadata>";
        let said = "not a WMS, WMTS, WFS or WCS capabilities document (root element Metadata)";
        assert_eq!(parse("https://example.invalid/ows", body).err().as_deref(), Some(said));
        assert_eq!(redact(said), said);
        let said = "not a catalogue's (CSW) answer (root element Metadata)";
        assert_eq!(parse_records("https://example.invalid/csw", body).err().as_deref(), Some(said));
        assert_eq!(redact(said), said);
        // A hostile server's name is cut at 40 characters.
        let long = format!("<{0}/>", "a".repeat(100));
        let err = parse("https://example.invalid/ows", long.as_bytes()).err().unwrap_or_default();
        assert!(err.ends_with(&format!("(root element {})", "a".repeat(40))), "{err}");
        let err = parse_records("https://example.invalid/csw", long.as_bytes()).err().unwrap_or_default();
        assert!(err.ends_with(&format!("(root element {})", "a".repeat(40))), "{err}");
        // A capabilities document still reads.
        let wms = br#"<WMS_Capabilities version="1.3.0"><Service><Title>T</Title></Service><Capability/></WMS_Capabilities>"#;
        assert!(parse("https://example.invalid/ows", wms).is_ok());
    }

    #[test]
    fn csw_records() {
        let u = records_url(
            "https://cat.example.org/csw?SERVICE=CSW&REQUEST=GetCapabilities",
            "O'Brien\u{7}",
            Some([7.0, 46.0, 8.0, 47.0]),
            true,
            21,
        );
        assert!(u.starts_with("https://cat.example.org/csw?SERVICE=CSW&VERSION=2.0.2&REQUEST=GetRecords&"), "{u}");
        assert!(u.contains("&startPosition=21&") && u.contains("O%27Brien%25"), "{u}");
        assert!(!records_url("https://cat.example.org/csw", " ", None, true, 0).contains("constraint"));

        let xml = r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:dct="http://purl.org/dc/terms/" xmlns:ows="http://www.opengis.net/ows">
            <csw:SearchResults numberOfRecordsMatched="45" numberOfRecordsReturned="2" nextRecord="3">
              <csw:Record><dc:identifier>a1</dc:identifier><dc:title>Forests
                Wälder</dc:title><dct:abstract>Forest cover.</dct:abstract>
                <dc:URI protocol="OGC:WMS" name="forests">https://geo.example.org/wms?SERVICE=WMS&amp;REQUEST=GetCapabilities</dc:URI>
                <dc:URI protocol="WWW:DOWNLOAD-1.0-http--download">https://geo.example.org/forests.zip</dc:URI>
                <dc:URI protocol="WWW:DOWNLOAD-1.0-http--download">https://geo.example.org/forests.zip</dc:URI>
                <dct:references scheme="ESRI:REST">https://x.org/arcgis/rest/services/F/MapServer</dct:references>
                <dc:URI>/files/doc.pdf</dc:URI>
                <dc:URI>https://geo.example.org/geoserver/wfs</dc:URI>
                <ows:BoundingBox crs="urn:ogc:def:crs:EPSG:6.6:4326"><ows:LowerCorner>45.8 5.9</ows:LowerCorner><ows:UpperCorner>47.8 10.5</ows:UpperCorner></ows:BoundingBox>
              </csw:Record>
              <csw:Record><dc:title>Lakes</dc:title>
                <ows:WGS84BoundingBox><ows:LowerCorner>6 46</ows:LowerCorner><ows:UpperCorner>7 47</ows:UpperCorner></ows:WGS84BoundingBox></csw:Record>
            </csw:SearchResults></csw:GetRecordsResponse>"#;
        let page = parse_records("https://cat.example.org/csw?x=1", xml.as_bytes()).unwrap();
        assert_eq!((page.matched, page.next, page.records.len()), (45, Some(3), 2));
        let r = &page.records[0];
        assert_eq!((r.id.as_str(), r.title.as_str(), r.summary.as_str()), ("a1", "Forests", "Forest cover."));
        assert_eq!(r.bbox, Some([5.9, 45.8, 10.5, 47.8]));
        let kinds: Vec<&str> = r.links.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, ["wms", "download", "arcgis", "web", "wfs"]);
        assert_eq!(r.links[0].name.as_deref(), Some("forests"));
        assert_eq!(r.links[3].url, "https://cat.example.org/files/doc.pdf");
        assert_eq!((page.records[1].title.as_str(), page.records[1].bbox), ("Lakes", Some([6.0, 46.0, 7.0, 47.0])));

        let last = xml.replace(r#"nextRecord="3""#, r#"nextRecord="0""#);
        assert_eq!(parse_records("https://c.org/csw", last.as_bytes()).unwrap().next, None);
        assert!(
            parse_records("https://c.org/csw", b"<ows:ExceptionReport xmlns:ows='o'>bad CQL</ows:ExceptionReport>")
                .unwrap_err()
                .contains("bad CQL")
        );
        assert!(parse_records("https://c.org/csw", b"<WMS_Capabilities/>").is_err());
        assert!(parse_records("https://c.org/csw", &[0xff, 0xfe]).is_err());
        let deep = format!("<GetRecordsResponse>{}{}</GetRecordsResponse>", "<a>".repeat(5000), "</a>".repeat(5000));
        assert!(
            parse("https://c.org/wms", deep.replace("GetRecordsResponse", "WMS_Capabilities").as_bytes()).unwrap_err().contains("deep")
        );
        assert!(parse_records("https://c.org/csw", deep.as_bytes()).unwrap_err().contains("deep"));
        let many = format!("<GetRecordsResponse>{}</GetRecordsResponse>", "<Record><title>t</title></Record>".repeat(1000));
        assert_eq!(parse_records("https://c.org/csw", many.as_bytes()).unwrap().records.len(), RECORDS_PAGE as usize * 5);
    }

    /// A search is a filter in XML which parses, with what was typed found as written (#2889): its
    /// markup, and the wildcards and escape of the search, stand for themselves.
    #[test]
    fn a_catalogue_is_searched_by_a_filter_in_xml() {
        // The constraint of a request, read back.
        let filter = |words: &str, bbox: Option<[f64; 4]>, named: bool| {
            let u = records_url("https://cat.example.org/csw?map=a", words, bbox, named, 1);
            assert!(u.starts_with("https://cat.example.org/csw?map=a&SERVICE=CSW&"), "{u}");
            let (head, constraint) = u.split_once("&constraint=").unwrap();
            assert!(head.ends_with("&constraintLanguage=FILTER&constraint_language_version=1.1.0"), "{u}");
            let mut bytes = Vec::new();
            let mut rest = constraint.bytes();
            while let Some(b) = rest.next() {
                bytes.push(match b {
                    b'%' => u8::from_str_radix(std::str::from_utf8(&[rest.next().unwrap(), rest.next().unwrap()]).unwrap(), 16).unwrap(),
                    b => b,
                });
            }
            String::from_utf8(bytes).unwrap()
        };
        let literal = |words: &str| {
            let f = filter(words, None, true);
            let doc = xml(&f, 1000).unwrap();
            let name = doc.descendants().find(|n| local(n) == "PropertyName").unwrap();
            assert_eq!((local(&name.parent().unwrap()), text_of(&name).as_str()), ("PropertyIsLike", "csw:AnyText"));
            doc.descendants().find(|n| local(n) == "Literal").and_then(|n| n.text().map(String::from)).unwrap()
        };
        assert_eq!(literal(" solos "), "%solos%");
        assert_eq!(literal("uso & <cobertura> ]]> \"d'água\""), "%uso & <cobertura> ]]> \"d'água\"%");
        assert_eq!(literal(r"100%_a\b"), r"%100\%\_a\\b%");
        assert_eq!(literal("a\u{7}b\u{FFFF}c"), "%abc%");
        assert_eq!(literal(&"é".repeat(250)), format!("%{}%", "é".repeat(200)));
        // A tab or line break keeps the words apart; another control character is left out.
        assert_eq!(search_words(" a\tb\nc "), ("a b c".to_string(), 0, 0));
        assert_eq!(search_words("a\u{0B}b\u{0C}c\u{85}d"), ("a b c d".to_string(), 0, 0));
        assert_eq!(search_words("a\u{7}b"), ("ab".to_string(), 1, 0));
        assert_eq!(search_words(&"é".repeat(250)), ("é".repeat(200), 0, 50));
        assert_eq!(search_words("solos"), ("solos".to_string(), 0, 0));

        let area = Some([-43.5, -21.0, -42.0, -20.25]);
        for named in [true, false] {
            let f = filter("", area, named);
            let doc = xml(&f, 1000).unwrap();
            assert_eq!(local(&doc.root_element().first_child().unwrap()), "BBOX", "{f}");
            let envelope = doc.descendants().find(|n| local(n) == "Envelope").unwrap();
            assert_eq!(envelope.attribute("srsName"), named.then_some("urn:ogc:def:crs:OGC:1.3:CRS84"));
            assert_eq!(child_text(&envelope, "lowerCorner").as_deref(), Some("-43.5 -21"));
            assert_eq!(child_text(&envelope, "upperCorner").as_deref(), Some("-42 -20.25"));
        }
        // Both together.
        let f = filter("solos", area, true);
        let doc = xml(&f, 1000).unwrap();
        let and = doc.root_element().first_child().unwrap();
        assert_eq!(local(&and), "And", "{f}");
        assert_eq!(and.children().map(|n| local(&n).to_string()).collect::<Vec<_>>(), ["PropertyIsLike", "BBOX"]);

        // A refusal, told from records, a page that isn't a catalogue's and one that isn't XML.
        assert!(records_refused(b"<ows:ExceptionReport xmlns:ows='o'>bad filter</ows:ExceptionReport>"));
        assert!(records_refused(b"<?xml version='1.0'?>\n<ServiceExceptionReport/>"));
        for other in [&b"<GetRecordsResponse/>"[..], b"<html/>", b"", b"\xff", b"<ExceptionReport>"] {
            assert!(!records_refused(other), "{other:?}");
        }
    }

    /// Every kind of document is read up to the limit, and what's past it is counted in a note.
    #[test]
    fn a_document_past_the_read_limit_says_how_much_it_left_out() {
        fn many(n: usize, item: impl Fn(usize) -> String) -> String {
            (0..n).map(item).collect()
        }
        fn list(n: usize, item: impl Fn(usize) -> serde_json::Value) -> serde_json::Value {
            (0..n).map(item).collect()
        }
        let wfs = |n| {
            let types = many(n, |i| format!("<FeatureType><Name>t{i}</Name></FeatureType>"));
            format!(r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#)
        };
        // Named layers in an unnamed one, which isn't counted.
        let wms = |n| {
            let layers = many(n, |i| format!("<Layer><Name>t{i}</Name></Layer>"));
            format!(
                r#"<WMS_Capabilities version="1.3.0"><Capability><Layer><CRS>EPSG:3857</CRS>{layers}</Layer></Capability></WMS_Capabilities>"#
            )
        };
        let wmts = |n| {
            let layers = many(n, |i| format!("<Layer><ows:Identifier>t{i}</ows:Identifier></Layer>"));
            format!(
                r#"<Capabilities xmlns:ows="http://www.opengis.net/ows/1.1" version="1.0.0"><Contents>{layers}</Contents></Capabilities>"#
            )
        };
        let wcs2 = |n| {
            let coverages = many(n, |i| format!("<CoverageSummary><CoverageId>c{i}</CoverageId></CoverageSummary>"));
            format!("<Capabilities><Contents>{coverages}</Contents></Capabilities>")
        };
        let wcs1 = |n| {
            let coverages = many(n, |i| format!("<CoverageOfferingBrief><name>c{i}</name></CoverageOfferingBrief>"));
            format!("<WCS_Capabilities><ContentMetadata>{coverages}</ContentMetadata></WCS_Capabilities>")
        };
        let arcgis = |n| serde_json::json!({"layers": list(n, |i| serde_json::json!({"id": i, "name": format!("l{i}")}))}).to_string();
        let folders = |n| serde_json::json!({"folders": list(n, |i| serde_json::json!(format!("f{i}")))}).to_string();
        let services =
            |n| serde_json::json!({"services": list(n, |i| serde_json::json!({"name": format!("s{i}"), "type": "MapServer"}))}).to_string();
        let ogc = |n| {
            let items =
                |i| serde_json::json!({"id": format!("c{i}"), "links": [{"rel": "items", "href": format!("collections/c{i}/items")}]});
            serde_json::json!({"collections": list(n, items)}).to_string()
        };
        // (A WMTS layer needs a tile matrix set to be kept: only the note is looked at.)
        // (ArcGIS's lists are read as far as they are listed.)
        let kinds: [(&str, &str, &dyn Fn(usize) -> String, usize, bool); 9] = [
            ("feature types", "https://x.org/wfs", &wfs, MAX_READ_LAYERS, true),
            ("layers", "https://x.org/wms", &wms, MAX_READ_LAYERS, true),
            ("layers", "https://x.org/wmts", &wmts, MAX_READ_LAYERS, false),
            ("coverages", "https://x.org/wcs", &wcs2, MAX_READ_LAYERS, true),
            ("coverages", "https://x.org/wcs", &wcs1, MAX_READ_LAYERS, true),
            ("layers", "https://x.org/arcgis/rest/services/P/FeatureServer", &arcgis, MAX_LISTED_LAYERS, true),
            ("folders", "https://x.org/arcgis/rest/services", &folders, MAX_LISTED_LAYERS, true),
            ("services", "https://x.org/arcgis/rest/services", &services, MAX_LISTED_LAYERS, true),
            ("collections", "https://x.org/collections", &ogc, MAX_READ_LAYERS, true),
        ];
        for (what, url, doc, limit, kept) in kinds {
            let s = parse(url, doc(limit).as_bytes()).unwrap();
            assert!(!s.notes.iter().any(|n| n.contains(PAST_READ_LIMIT)), "{url}: {:?}", s.notes);
            assert_eq!(s.past_read_limit, None, "{url}");
            assert_eq!(s.layers.len(), if kept { limit } else { 0 }, "{url}");
            let s = parse(url, doc(limit + 2).as_bytes()).unwrap();
            let note = format!("{PAST_READ_LIMIT} {limit} {what} from one document: 2 left out");
            assert!(s.notes.contains(&note), "{url}: {:?}", s.notes);
            assert_eq!(s.past_read_limit.as_ref(), Some(&note), "{url}");
            assert_eq!(s.layers.len(), if kept { limit } else { 0 }, "{url}");
            // What was read past the listing is there to be found, but isn't listed.
            let cut = kept && limit > MAX_LISTED_LAYERS;
            assert_eq!(s.listed, cut.then_some(MAX_LISTED_LAYERS), "{url}");
            assert_eq!(parse(url, doc(MAX_LISTED_LAYERS).as_bytes()).unwrap().listed, None, "{url}");
        }
        // A long request address, copied into each layer, lowers how many are read (a 4 KB one not
        // below the listing).
        let href = format!("https://x.org/{}?", "a".repeat(4000));
        let types = many(MAX_READ_LAYERS, |i| format!("<FeatureType><Name>t{i}</Name></FeatureType>"));
        let long = format!(
            r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="{href}"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#
        );
        let s = parse("https://x.org/wfs", long.as_bytes()).unwrap();
        let read = s.layers.len();
        assert!((MAX_LISTED_LAYERS..MAX_READ_LAYERS).contains(&read), "{read}");
        let note = format!("{PAST_READ_LIMIT} {read} feature types from one document: {} left out", MAX_READ_LAYERS - read);
        assert_eq!(s.past_read_limit.as_ref(), Some(&note));
        assert!(s.notes.iter().any(|n| n.starts_with("each of its layers copies 40")), "{:?}", s.notes);
        let long_wms = format!(
            r#"<WMS_Capabilities version="1.3.0"><Capability><Request><GetMap><DCPType><HTTP><Get><OnlineResource href="{href}"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS>{}</Layer></Capability></WMS_Capabilities>"#,
            many(MAX_READ_LAYERS, |i| format!("<Layer><Name>t{i}</Name></Layer>"))
        );
        let s = parse("https://x.org/wms", long_wms.as_bytes()).unwrap();
        assert!((MAX_LISTED_LAYERS..MAX_READ_LAYERS).contains(&s.layers.len()), "{}", s.layers.len());
        assert!(s.notes.iter().any(|n| n.starts_with("each of its layers copies 40")), "{:?}", s.notes);
        // An OGC API's collections without an items link copy the document's own address, which
        // nothing bounds: a long one lowers how many are read too, and a short one doesn't.
        let bare = serde_json::json!({"collections": list(MAX_READ_LAYERS, |i| serde_json::json!({"id": format!("c{i}")}))}).to_string();
        let s = parse(&format!("https://x.org/{}/collections", "a".repeat(4000)), bare.as_bytes()).unwrap();
        let read = s.layers.len();
        assert!((MAX_LISTED_LAYERS..MAX_READ_LAYERS).contains(&read), "{read}");
        let note = format!("{PAST_READ_LIMIT} {read} collections from one document: {} left out", MAX_READ_LAYERS - read);
        assert_eq!(s.past_read_limit.as_ref(), Some(&note));
        assert!(s.notes.iter().any(|n| n.starts_with("each of its layers copies 40")), "{:?}", s.notes);
        let s = parse("https://x.org/collections", bare.as_bytes()).unwrap();
        assert_eq!((s.layers.len(), s.past_read_limit), (MAX_READ_LAYERS, None));
        // An address so long that the listing's copies would pass the budget reads fewer than are
        // listed (at least one), and the collections are said to be incomplete for a group.
        let huge = "a".repeat(1 << 20);
        let few = serde_json::json!({"collections": list(100, |i| serde_json::json!({"id": format!("c{i}")}))}).to_string();
        let s = parse(&format!("https://x.org/{huge}/collections"), few.as_bytes()).unwrap();
        let read = s.layers.len();
        assert!((1..100).contains(&read) && s.incomplete && s.listed.is_none(), "{read}");
        let note = format!("{PAST_READ_LIMIT} {read} collections from one document: {} left out", 100 - read);
        assert_eq!(s.past_read_limit.as_ref(), Some(&note));
        let types = many(100, |i| format!("<FeatureType><Name>t{i}</Name></FeatureType>"));
        let wfs = format!(
            r#"<WFS_Capabilities version="2.0.0"><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="https://x.org/{huge}?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#
        );
        let s = parse("https://x.org/wfs", wfs.as_bytes()).unwrap();
        assert!((1..100).contains(&s.layers.len()), "{}", s.layers.len());
        assert!(s.notes.iter().any(|n| n.starts_with("each of its layers copies 10")), "{:?}", s.notes);
        // A WMS is read in document order: the layers past the limit are its last, and a parent
        // comes before its sublayers.
        let s = parse("https://x.org/wms", wms(MAX_READ_LAYERS + 1).as_bytes()).unwrap();
        assert_eq!(s.layers[0].name, "t0");
        assert_eq!(s.layers[MAX_READ_LAYERS - 1].name, format!("t{}", MAX_READ_LAYERS - 1));
        let nested = r#"<WMS_Capabilities version="1.3.0"><Capability><Layer><CRS>EPSG:3857</CRS><Layer><Name>parent</Name><Layer><Name>child</Name></Layer></Layer><Layer><Name>next</Name></Layer></Layer></Capability></WMS_Capabilities>"#;
        let names: Vec<String> = parse("https://x.org/wms", nested.as_bytes()).unwrap().layers.into_iter().map(|l| l.name).collect();
        assert_eq!(names, ["parent", "child", "next"]);
        // Past the limit here are only layers without a name, so nothing that could be added is
        // left out.
        let layers =
            many(MAX_READ_LAYERS, |i| format!("<Layer><Name>t{i}</Name></Layer>")) + &"<Layer><Title>group</Title></Layer>".repeat(2);
        let doc = format!(
            r#"<WMS_Capabilities version="1.3.0"><Capability><Layer><CRS>EPSG:3857</CRS>{layers}</Layer></Capability></WMS_Capabilities>"#
        );
        let s = parse("https://x.org/wms", doc.as_bytes()).unwrap();
        assert_eq!(s.layers.len(), MAX_READ_LAYERS);
        assert!(!s.notes.iter().any(|n| n.contains(PAST_READ_LIMIT)), "{:?}", s.notes);
        assert_eq!(s.past_read_limit, None);
        // A note quoting the document can carry the words of this one; it isn't taken for it.
        let quoted = format!(
            r#"{{"collections": [{{"id": "{PAST_READ_LIMIT}", "links": [{{"rel": "items", "href": "https://x.org/c/3dtiles"}}]}}]}}"#
        );
        let s = parse("https://x.org/collections", quoted.as_bytes()).unwrap();
        assert!(s.notes.iter().any(|n| n.contains(PAST_READ_LIMIT)), "{:?}", s.notes);
        assert_eq!(s.past_read_limit, None);
    }

    /// A document's format lists are one for all its layers: a document may have 100,000 of them.
    #[test]
    fn a_documents_format_lists_are_shared_by_its_layers() {
        let wcs = r#"<Capabilities version="2.0.1"><ServiceMetadata><formatSupported>image/tiff</formatSupported></ServiceMetadata><Contents><CoverageSummary><CoverageId>a</CoverageId></CoverageSummary><CoverageSummary><CoverageId>b</CoverageId></CoverageSummary></Contents></Capabilities>"#;
        let s = parse("https://x.org/wcs", wcs.as_bytes()).unwrap();
        let [Offer::Coverage(a), Offer::Coverage(b)] = [&s.layers[0].offer, &s.layers[1].offer] else { panic!("{:?}", s.layers) };
        assert_eq!(*a.formats, ["image/tiff"]);
        assert!(std::sync::Arc::ptr_eq(&a.formats, &b.formats));
        let wms = r#"<WMS_Capabilities version="1.3.0"><Capability><Request><GetFeatureInfo><Format>application/json</Format><DCPType><HTTP><Get><OnlineResource href="https://x.org/wms?"/></Get></HTTP></DCPType></GetFeatureInfo></Request><Layer><CRS>EPSG:3857</CRS><Layer queryable="1"><Name>a</Name></Layer><Layer queryable="1"><Name>b</Name></Layer></Layer></Capability></WMS_Capabilities>"#;
        let s = parse("https://x.org/wms", wms.as_bytes()).unwrap();
        let [Some(a), Some(b)] = [&s.layers[0].feature_info, &s.layers[1].feature_info] else { panic!("{:?}", s.layers) };
        assert_eq!(*a.formats, ["application/json"]);
        assert!(std::sync::Arc::ptr_eq(&a.formats, &b.formats));
    }

    /// A coverage whose identifier is too long for an address is counted in a note.
    #[test]
    fn a_coverage_with_a_long_identifier_is_said_to_be_left_out() {
        let long = "c".repeat(501);
        let v2 = format!(
            "<Capabilities><Contents><CoverageSummary><CoverageId>{long}</CoverageId></CoverageSummary><CoverageSummary><CoverageId>c</CoverageId></CoverageSummary></Contents></Capabilities>"
        );
        let v1 = format!(
            "<WCS_Capabilities><ContentMetadata><CoverageOfferingBrief><name>{long}</name></CoverageOfferingBrief><CoverageOfferingBrief><name>c</name></CoverageOfferingBrief></ContentMetadata></WCS_Capabilities>"
        );
        for doc in [v2, v1] {
            let s = parse("https://x.org/wcs", doc.as_bytes()).unwrap();
            assert_eq!(s.layers.len(), 1);
            assert_eq!(s.notes, ["1 coverages are left out: their identifiers are longer than 500 bytes"]);
            let clean = doc.replace(&long, "d");
            assert!(parse("https://x.org/wcs", clean.as_bytes()).unwrap().notes.is_empty());
        }
    }

    /// An OGC API past what's listed is read whole, and still marked for those that need it whole.
    #[test]
    fn collections_past_the_listing_are_read_and_marked_incomplete() {
        let doc = |n: usize| {
            let collections: Vec<_> = (0..n)
                .map(|i| serde_json::json!({"id": format!("c{i}"), "links": [{"rel": "items", "href": format!("collections/c{i}/items")}]}))
                .collect();
            serde_json::json!({"collections": collections}).to_string()
        };
        let s = parse("https://x.org/collections", doc(MAX_LISTED_LAYERS).as_bytes()).unwrap();
        assert!(!s.incomplete);
        assert_eq!(s.listed, None);
        let s = parse("https://x.org/collections", doc(MAX_LISTED_LAYERS + 1).as_bytes()).unwrap();
        assert!(s.incomplete);
        assert_eq!(s.layers.len(), MAX_LISTED_LAYERS + 1);
        assert_eq!(s.listed, Some(MAX_LISTED_LAYERS));
        assert!(!s.notes.iter().any(|n| n.contains(PAST_READ_LIMIT)), "{:?}", s.notes);
    }

    #[test]
    fn linked_pages_stop_on_endless_empty_next_chain() {
        let url = "https://api.example.org/collections/a/items?page=0";
        let empty = |next: usize| {
            format!(
                r#"{{"type":"FeatureCollection","features":[],"links":[{{"rel":"next","type":"application/geo+json","href":"items?page={next}"}}]}}"#
            )
            .into_bytes()
        };
        let mut calls = 0usize;
        let (_joined, note) = join_pages(url, empty(1), 100, |_u| {
            calls += 1;
            assert!(calls <= MAX_EMPTY_LINKED_PAGES * 2, "linked paging did not stop on endless empty next links");
            Ok(empty(calls + 1))
        });
        assert!(calls <= MAX_EMPTY_LINKED_PAGES, "expected cutoff after consecutive empty pages, got {calls} fetches");
        assert!(note.is_some_and(|n| n.contains("empty pages")), "missing empty-page stop notice");
    }

    /// Linked pages carrying only already-seen service ids count towards `MAX_EMPTY_LINKED_PAGES`
    /// instead of running up to `MAX_LINKED_PAGES`.
    #[test]
    fn wfs_linked_pages_stop_on_endless_duplicate_only_next_chain() {
        let url = "https://wfs.example.org/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads&sortBy=id";
        let page = |id: &str, next_page: Option<usize>| {
            let mut body = serde_json::json!({"type": "FeatureCollection", "features": [{"id": id}]});
            if let Some(p) = next_page {
                body["links"] = serde_json::json!([{
                    "rel": "next",
                    "type": "application/geo+json",
                    "href": format!("?service=wfs&version=2.0.0&request=getfeature&typenames=roads&page={p}")
                }]);
            }
            body.to_string().into_bytes()
        };

        let mut calls = 0usize;
        let (bytes, note) = join_pages_note(url, page("roads.1", Some(2)), 100, |_u| {
            calls += 1;
            assert!(calls <= MAX_EMPTY_LINKED_PAGES * 2, "linked paging did not stop on endless duplicate-only next links");
            Ok(page("roads.1", Some(calls + 2)))
        });
        assert_eq!(calls, MAX_EMPTY_LINKED_PAGES);
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1"]);
        let note = note.unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature), "{note:?}");
        assert!(note.text.contains("pages in a row without a new feature") && note.text.contains("repeated service-id"), "{note:?}");

        // Clean case: a few duplicate-only pages followed by a new feature reset the streak and finish.
        let mut step = 0usize;
        let (bytes, note) = join_pages_note(url, page("roads.1", Some(2)), 100, |u| {
            if query_value(u, "RESULTTYPE") == Some("hits") {
                return Ok(br#"<FeatureCollection numberMatched="2"/>"#.to_vec());
            }
            step += 1;
            if step <= 2 { Ok(page("roads.1", Some(step + 2))) } else { Ok(page("roads.2", None)) }
        });
        let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["roads.1", "roads.2"]);
        let note = note.unwrap();
        assert_eq!(note.loss, None, "{note:?}");
        assert_eq!(note.text, "2 repeated service-id rows ignored");
    }
}
