//! STAC (SpatioTemporal Asset Catalog) APIs: their collections, a search for items, and the
//! assets an item offers. Requests are built and answers read here; the fetching is the caller's
//! (blocking on the command line, off the frame in the app). Answers are hostile input: counts,
//! lengths and coordinates are bounded.

use serde_json::Value;

pub mod area;
pub mod bands;
pub mod catalog;
pub mod dated;
pub mod pages;

/// Element 84's Earth Search (Sentinel-2, Landsat, Copernicus DEM and more, on AWS), the default.
pub const EARTH_SEARCH: &str = "https://earth-search.aws.element84.com/v1";
/// Microsoft's Planetary Computer, whose assets are signed with a token of their collection's
/// (see [`sas_token_url`]), for items read from this API ([`is_planetary_computer`]).
pub const PLANETARY_COMPUTER: &str = "https://planetarycomputer.microsoft.com/api/stac/v1";
/// The Planetary Computer's host and the path of its STAC API, as [`PLANETARY_COMPUTER`] is made of them.
const PC_HOST: &str = "planetarycomputer.microsoft.com";
const PC_API_PATH: &str = "/api/stac/v1";
/// The Planetary Computer's token service.
const SAS_API: &str = "https://planetarycomputer.microsoft.com/api/sas/v1/token";
/// How long a token is used: the service's last an hour; a shorter reuse leaves a COG read in
/// place time to draw.
const TOKEN_REUSE: web_time::Duration = web_time::Duration::from_secs(30 * 60);

/// The most items a search asks for.
pub const MAX_ITEMS: usize = 200;

/// The most collections one search asks: the rest are left out of its request.
pub const MOST_COLLECTIONS: usize = 50;

/// The most collections read from an API.
const MAX_COLLECTIONS: usize = 2000;
/// The most assets read from an item.
const MAX_ASSETS: usize = 100;
/// The longest text kept (titles, ids, addresses).
pub const MAX_TEXT: usize = 2000;
/// The most coordinates a footprint keeps.
const MAX_FOOTPRINT: usize = 20_000;
/// The most properties kept with an item.
const MAX_PROPERTIES: usize = 100;
/// The most codes for a failed retrieval kept with an asset.
pub const MAX_INVALID: usize = 32;

/// A collection an API offers.
#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: String,
    pub title: String,
}

/// An asset of an item: a file, by its address.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub key: String,
    pub href: String,
    /// Its media type (`image/tiff; application=geotiff; profile=cloud-optimized`…).
    pub media_type: String,
    pub roles: Vec<String>,
    pub title: String,
    /// Its first band's `raster:bands` scale and offset: a stored value `v` means
    /// `v · scale + offset`.
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    /// Its first band's stored no-data value (`raster:bands` or `eo:bands` `nodata`), for files
    /// whose own header doesn't name it.
    pub nodata: Option<f64>,
    /// Stored values that are codes for a failed retrieval rather than values (JAXA Earth's
    /// `je:rasters` `dn.error`).
    pub invalid: Vec<f64>,
    /// Whether its metadata names such codes but they couldn't be read whole (one isn't a number,
    /// or there are more than are kept): its values can't be told from them.
    pub codes_unread: bool,
    /// Each band of its file as the catalog describes it (`eo:bands`, `raster:bands`, or STAC 1.1's
    /// `bands`), in file order; empty when it describes none. See [`bands`].
    pub bands: Vec<BandInfo>,
    /// Whether the catalog describes more bands than are kept (`bands` stops at the first
    /// [`MAX_BANDS`]): the ones past them can't be found by name.
    pub bands_cut: bool,
    /// Whether JAXA Earth's `je:rasters` gives its first band's scale, offset or no-data as something
    /// that isn't a number (a string, say): not read, so a band made from it is refused where it is used.
    pub je_unread: bool,
    /// Whether a band list (`eo:bands`, `raster:bands`, `bands`) is there but isn't a list: none of its
    /// numbers or names were read, so every band of the asset is refused where it is used.
    pub lists_unread: bool,
    /// How many bands the catalog says the file has (more than `bands` keeps, when it is cut).
    pub declared_bands: usize,
}

/// One band of an asset's file, as its catalog describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BandInfo {
    /// Its common name (`red`, `nir`, `swir16`…), lower case; empty when it has none.
    pub common: String,
    /// Its `raster:bands` scale and offset: a stored value `v` means `v · scale + offset`.
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    /// Its stored no-data value, when the catalog gives a number (`"nan"` is not one).
    pub nodata: Option<f64>,
    /// Whether the catalog gives its scale, offset or no-data as something that isn't a number (a
    /// string such as `"0.0001"`, or a number that isn't finite): they were not read, and a band
    /// made from it would come out unscaled, so it is refused where it is used.
    pub unread: bool,
}

/// The most bands of one asset that are kept.
const MAX_BANDS: usize = 64;

/// How many bands an asset describes, before the cut to [`MAX_BANDS`].
fn declared_bands(asset: &Value) -> usize {
    let list = |key: &str| asset.get(key).and_then(Value::as_array);
    let named = list("eo:bands").or_else(|| list("bands"));
    named.map_or(0, |l| l.len()).max(list("raster:bands").map_or(0, |l| l.len()))
}

/// The longest common name kept, in characters.
const MAX_NAME: usize = 32;

/// Whether a band of the asset (or the asset itself) has a common name that `asset_bands` doesn't keep whole: longer
/// than [`MAX_NAME`] characters (cut), or not text (dropped). Said like the bands past
/// [`MAX_BANDS`] are (`bands_cut`).
fn long_name(asset: &Value) -> bool {
    let name_is_long = |v: &Value| match v {
        Value::Null => false,
        Value::String(t) => t.trim().chars().count() > MAX_NAME,
        _ => true,
    };
    let list = |key: &str| asset.get(key).and_then(Value::as_array);
    // The asset's own `eo:common_name` (a file of one band described by no list) is held to the same.
    asset.get("eo:common_name").is_some_and(name_is_long)
        || list("eo:bands").or_else(|| list("bands")).is_some_and(|l| {
            l.iter().take(MAX_BANDS).any(|b| b.get("common_name").or_else(|| b.get("eo:common_name")).is_some_and(name_is_long))
        })
}

/// Whether a band list (`eo:bands`, `raster:bands`, STAC 1.1's `bands`) is there but isn't a list (an
/// object, or text): none of its numbers or names are read, which is said like an unreadable number.
fn bands_odd(asset: &Value) -> bool {
    ["eo:bands", "raster:bands", "bands"].iter().any(|k| asset.get(*k).is_some_and(|v| !v.is_null() && !v.is_array()))
}

/// Whether JAXA Earth's `je:rasters` gives the number `field` (`scale`, `offset` or `nodata`, as
/// `dn2value.slope`, `dn2value.offset`, `dn.nodata`) that is there but not a number (a string such
/// as `"0.0001"`, or one that isn't finite); a no-data may be `"nan"`, `"inf"` or `"-inf"`, as in
/// [`odd_numbers`].
fn je_field_odd(asset: &Value, field: &str) -> bool {
    let Some(je) = asset.get("je:rasters") else { return false };
    let (group, name, nodata) = match field {
        "scale" => ("dn2value", "slope", false),
        "offset" => ("dn2value", "offset", false),
        "nodata" => ("dn", "nodata", true),
        _ => return false,
    };
    match je.get(group).and_then(|g| g.get(name)) {
        None | Some(Value::Null) => false,
        Some(Value::Number(n)) => !n.as_f64().is_some_and(f64::is_finite),
        Some(Value::String(s)) => !(nodata && matches!(s.as_str(), "nan" | "inf" | "-inf")),
        Some(_) => true,
    }
}

/// Whether any of JAXA's numbers is odd (see [`je_field_odd`]).
fn je_odd(asset: &Value) -> bool {
    // Only for a number the asset itself leaves undeclared: a declared one is read before JAXA's.
    NUMBER_FIELDS.iter().any(|(keys, _)| !declares(Some(asset), keys) && je_field_odd(asset, keys[0]))
}

/// Whether an asset describes no bands at all (no list, no `eo:common_name`): it is read as one band,
/// numbered from the asset itself.
fn describes_no_bands(asset: &Value) -> bool {
    declared_bands(asset) == 0 && asset.get("eo:common_name").and_then(Value::as_str).is_none()
}

/// Whether a band's scale, offset or no-data is there but not a number: a string (`"0.0001"`) or
/// a number that isn't finite. A no-data may be `"nan"`, `"inf"` or `"-inf"`, which the raster
/// extension allows, and is then not odd. [`item_json`] marks a band it passed on with `rg:unread`.
fn odd_numbers(band: Option<&Value>) -> bool {
    let Some(band) = band else { return false };
    band.get("rg:unread").and_then(Value::as_bool) == Some(true)
        || NUMBER_FIELDS.iter().any(|(keys, nodata)| odd_field(band, keys, *nodata))
}

/// The numbers a band carries, each as the keys it may be spelled with (bare or `raster:`), and whether
/// it is a no-data, which may be `"nan"`, `"inf"` or `"-inf"`.
const NUMBER_FIELDS: [(&[&str], bool); 3] =
    [(&["scale", "raster:scale"], false), (&["offset", "raster:offset"], false), (&["nodata", "raster:nodata"], true)];

/// Whether the object gives one of the number's keys at all (a value, odd or not; null is none).
fn declares(object: Option<&Value>, keys: &[&str]) -> bool {
    keys.iter().any(|k| object.and_then(|o| o.get(*k)).is_some_and(|v| !v.is_null()))
}

/// Whether the object's number is there but not a number: a string (`"0.0001"`), an object, or a
/// number that isn't finite. Without the mark [`item_json`] writes (the asset's is JAXA's).
fn odd_field(object: &Value, keys: &[&str], nodata: bool) -> bool {
    keys.iter().any(|k| match object.get(*k) {
        None | Some(Value::Null) => false,
        Some(Value::Number(n)) => !n.as_f64().is_some_and(f64::is_finite),
        Some(Value::String(s)) => !(nodata && matches!(s.as_str(), "nan" | "inf" | "-inf")),
        Some(_) => true,
    })
}

/// Whether an asset that describes no bands (no list, no `eo:common_name`: it is read as one band,
/// numbered from the asset itself) gives its scale, offset or no-data as something that isn't a number.
/// For an asset with bands, `asset_bands` marks the ones that would take the asset's number.
fn lone_odd(asset: &Value) -> bool {
    declared_bands(asset) == 0
        && asset.get("eo:common_name").and_then(Value::as_str).is_none()
        && NUMBER_FIELDS.iter().any(|(keys, nodata)| odd_field(asset, keys, *nodata))
}

/// The bands an asset describes, from `eo:bands` (names) or STAC 1.1's unified `bands`, and
/// `raster:bands` (scale, offset, no-data), matched by position. Both spellings of the raster
/// terms are read (`scale` and `raster:scale`). A band's own declaration of a number (even
/// `"nodata": "nan"`) is its own: only a band that declares none takes the asset's, then, for the
/// first band, JAXA's; an asset's number given as text marks the bands that would take it unread.
/// Hostile input: at most [`MAX_BANDS`], text cut (an asset with more says so in `bands_cut`).
fn asset_bands(asset: &Value) -> Vec<BandInfo> {
    let list = |key: &str| asset.get(key).and_then(Value::as_array);
    let named = list("eo:bands").or_else(|| list("bands"));
    let raster = list("raster:bands");
    // STAC's EO extension allows the name on the asset itself, for a file of one band described by no list.
    let asset_name = asset.get("eo:common_name").and_then(Value::as_str);
    // An asset whose own number is text makes one band of it, so that band is refused by name.
    let odd_asset = NUMBER_FIELDS.iter().any(|(keys, nodata)| odd_field(asset, keys, *nodata));
    let count = declared_bands(asset).max(usize::from(asset_name.is_some() || odd_asset)).min(MAX_BANDS);
    let number = |band: Option<&Value>, keys: &[&str]| keys.iter().find_map(|k| band?.get(*k)?.as_f64()).filter(|v| v.is_finite());
    (0..count)
        .map(|i| {
            let (named, raster) = (named.and_then(|l| l.get(i)), raster.and_then(|l| l.get(i)));
            let first = i == 0;
            // Whether the band declares the number itself, and what it is: that stops every fallback.
            let own = |keys: &[&str]| declares(raster, keys) || declares(named, keys);
            let pick = |(keys, _): (&[&str], bool)| {
                if own(keys) {
                    number(raster, keys).or_else(|| number(named, keys))
                } else {
                    number(Some(asset), keys).or_else(|| first.then(|| band_number(asset, keys[0])).flatten())
                }
            };
            // The asset's number given as text, for a band that takes it from there.
            let inherited_odd = NUMBER_FIELDS.iter().any(|(keys, nodata)| !own(keys) && odd_field(asset, keys, *nodata))
                // The first band takes JAXA's number only for a field it, and the asset, leave undeclared.
                || (first && NUMBER_FIELDS.iter().any(|(keys, _)| !own(keys) && number(Some(asset), keys).is_none() && je_field_odd(asset, keys[0])));
            BandInfo {
                common: named
                    .and_then(|b| b.get("common_name").or_else(|| b.get("eo:common_name")))
                    .and_then(Value::as_str)
                    .or_else(|| (first && named.is_none()).then_some(asset_name).flatten())
                    .map(|t| t.trim().to_ascii_lowercase().chars().take(MAX_NAME).collect())
                    .unwrap_or_default(),
                scale: pick(NUMBER_FIELDS[0]),
                offset: pick(NUMBER_FIELDS[1]),
                nodata: pick(NUMBER_FIELDS[2]),
                unread: odd_numbers(raster) || odd_numbers(named) || inherited_odd,
            }
        })
        .collect()
}

/// An item: a scene (or tile) with its footprint, time and assets.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    pub collection: String,
    pub datetime: String,
    /// Whether `datetime` is the item's own `properties.datetime`: false when that is null or
    /// missing, and `datetime` stands in with `start_datetime` (which an API sorting on
    /// `datetime` did not sort by).
    pub own_datetime: bool,
    /// `properties.end_datetime` when present as non-empty text, kept outside `properties`'s
    /// display cap so range items (`datetime: null`) do not lose their end date.
    pub end_datetime: Option<String>,
    /// West, south, east, north.
    pub bbox: Option<[f64; 4]>,
    /// Its footprint, a GeoJSON geometry.
    pub geometry: Option<Value>,
    /// `eo:cloud_cover`, in percent.
    pub cloud: Option<f64>,
    pub assets: Vec<Asset>,
    /// Its own address (its `self` link), which relative asset addresses are resolved against.
    pub url: Option<String>,
    /// It has a `self` link, but one longer than [`MAX_TEXT`], which is not kept (so `url` is `None`).
    pub url_too_long: bool,
    /// Its `root` link is the Planetary Computer's API ([`is_planetary_computer`]): what an item given
    /// whole (with no fetch address) says of where it came from, as its `self` link does.
    pub root_is_planetary_computer: bool,
    /// The address it was fetched from, which its asset addresses are judged by (never its own
    /// `self` link, which it could point anywhere); `None` for an item given whole, whose assets
    /// may then only be public web addresses.
    pub origin: Option<String>,
    /// Observed network reach of the document this item was read from.
    pub origin_reach: crate::address::Reach,
    /// Its properties, to show: the first hundred plain values (not objects or arrays), long
    /// text cut.
    pub properties: Option<Value>,
    /// The tile of a grid it covers, when its properties name one (`grid:code`, `s2:mgrs_tile`,
    /// the MGRS extension's zone, band and square, Landsat's WRS path and row, Brazil Data Cube's
    /// `bdc:tiles`): items of a data cube on one tile, at different dates.
    pub tile: Option<String>,
}

/// What a search asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Search {
    pub collections: Vec<String>,
    /// West, south, east, north, in longitude/latitude.
    pub bbox: Option<[f64; 4]>,
    /// A shape the items must meet (STAC's `intersects`), in longitude/latitude, as
    /// [`area::merge`] makes it. It replaces `bbox`: Item Search takes one or the other.
    pub intersects: Option<rustgis_data::Geometry>,
    /// A date or a range: `2024-06-01`, `2024-06-01/2024-06-30`, `2024-06-01/..`, or RFC 3339.
    pub datetime: Option<String>,
    pub limit: usize,
    /// The most cloud cover, in percent.
    pub max_cloud: Option<f64>,
    /// The order of the items: a property, `-` first for descending (`eo:cloud_cover`,
    /// `-datetime`), for APIs with the sort extension.
    pub sortby: Option<String>,
}

/// An API's address from what the user gave: without a trailing `/search` or `/collections`,
/// checked like any address the user names. Empty gives Earth Search.
pub fn api(url: Option<&str>) -> Result<String, String> {
    let Some(u) = url.map(str::trim).filter(|u| !u.is_empty()) else { return Ok(EARTH_SEARCH.to_string()) };
    crate::address::check(u, None)?;
    let inner = crate::logins::inner(u);
    let inner = inner.split(['?', '#']).next().unwrap_or(inner).trim_end_matches('/');
    let inner = inner.strip_suffix("/search").or_else(|| inner.strip_suffix("/collections")).unwrap_or(inner);
    Ok(crate::logins::inherit(u, inner))
}

/// The request for an API's collections.
pub fn collections_url(api: &str) -> String {
    crate::template::join(api, &format!("{}/collections", crate::logins::inner(api)))
}

/// The request for a search (STAC API's `GET /search`).
pub fn search_url(api: &str, s: &Search) -> Result<String, String> {
    let mut q = vec![format!("limit={}", s.limit.clamp(1, MAX_ITEMS))];
    let ids: Vec<&str> = s.collections.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).take(MOST_COLLECTIONS).collect();
    if !ids.is_empty() {
        q.push(format!("collections={}", encode(&ids.join(","))));
    }
    if let Some(shape) = &s.intersects {
        let json = intersects_json(shape)?;
        // The query carries it as JSON, and servers refuse a long one.
        if json.len() > MAX_GET_SHAPE {
            return Err("the search area is too detailed to send in a web address: simplify it".into());
        }
        q.push(format!("intersects={}", encode(&json)));
    } else if let Some([w, south, e, n]) = s.bbox {
        let ok = |x: f64, lim: f64| x.is_finite() && (-lim..=lim).contains(&x);
        if !(ok(w, 180.0) && ok(e, 180.0) && ok(south, 90.0) && ok(n, 90.0) && south < n) {
            return Err("bbox is [west, south, east, north] in longitude/latitude".into());
        }
        q.push(format!("bbox={w},{south},{e},{n}"));
    }
    if let Some(d) = s.datetime.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        q.push(format!("datetime={}", encode(&datetime(d)?)));
    }
    if let Some(c) = s.max_cloud.filter(|c| c.is_finite()) {
        let c = c.clamp(0.0, 100.0);
        q.push(format!("query={}", encode(&format!(r#"{{"eo:cloud_cover":{{"lte":{c}}}}}"#))));
    }
    if let Some((sign, field)) = sort_parts(s.sortby.as_deref())? {
        q.push(format!("sortby={}", encode(&format!("{sign}{field}"))));
    }
    Ok(crate::template::join(api, &format!("{}/search?{}", crate::logins::inner(api), q.join("&"))))
}

/// The longest shape (as JSON) a GET request carries.
const MAX_GET_SHAPE: usize = 4000;

/// A search shape as the JSON `intersects` takes, refused when it isn't on the globe or has more
/// positions than a request should.
fn intersects_json(shape: &rustgis_data::Geometry) -> Result<String, String> {
    if !area::on_globe(shape) {
        return Err("the search area has a position that isn't a longitude (-180 to 180) and latitude (-90 to 90)".into());
    }
    if area::positions(shape) > area::MAX_POSITIONS {
        return Err(format!("the search area has more than {} positions: simplify it", area::MAX_POSITIONS));
    }
    Ok(area::to_geojson(shape).to_string())
}

/// A sort as a sign (`+` or `-`) and a property's full name, or none.
fn sort_parts(sortby: Option<&str>) -> Result<Option<(&'static str, String)>, String> {
    let Some(by) = sortby.map(str::trim).filter(|b| !b.is_empty()) else { return Ok(None) };
    let (sign, field) = by.strip_prefix('-').map(|f| ("-", f)).unwrap_or(("+", by.trim_start_matches('+')));
    if field.is_empty() || field.len() > 100 || !field.chars().all(|c| c.is_ascii_alphanumeric() || "_:.-".contains(c)) {
        return Err(format!("{by}: sortby is a property's name, - first for descending"));
    }
    let field = if field.starts_with("properties.") || matches!(field, "id" | "collection") {
        field.to_string()
    } else {
        format!("properties.{field}")
    };
    Ok(Some((sign, field)))
}

/// Whether `v` is in order, ascending or descending (equal neighbours are fine).
fn ordered<T: PartialOrd>(v: &[T], descending: bool) -> bool {
    v.windows(2).all(|w| if descending { w[0] >= w[1] } else { w[0] <= w[1] })
}

/// Whether `items`, as an API answered a search sorted by `sortby`, are visibly not in that
/// order: `Some(false)` when two neighbours are the wrong way round, `Some(true)` when they are
/// all in order, `None` when it can't be told: no sort, a sort on anything but date or cloud
/// cover, dates that are not comparable as text, or fewer than two values. An API without the
/// sort extension may ignore a sort rather than refuse it, and this is how that shows.
pub fn sort_followed(items: &[Item], sortby: Option<&str>) -> Option<bool> {
    let (sign, field) = sort_parts(sortby).ok().flatten()?;
    let descending = sign == "-";
    match field.as_str() {
        "properties.eo:cloud_cover" => {
            let v: Vec<f64> = items.iter().filter_map(|i| i.cloud).collect();
            (v.len() >= 2).then(|| ordered(&v, descending))
        }
        // Dates compare as written, which orders them only when they are UTC (`Z`) and of one
        // length (the same fraction of a second); any other offset or form is not compared.
        "properties.datetime" => {
            let len = items.first()?.datetime.len();
            // An item whose own `datetime` is null carries its `start_datetime` here, which the
            // API did not sort by: it can't be compared.
            if len == 0
                || items.len() < 2
                || items.iter().any(|i| {
                    !i.own_datetime || i.datetime.len() != len || !i.datetime.ends_with('Z') || i.datetime.get(10..11) != Some("T")
                })
            {
                return None;
            }
            let v: Vec<&str> = items.iter().map(|i| i.datetime.as_str()).collect();
            Some(ordered(&v, descending))
        }
        _ => None,
    }
}

/// Whether a sort was asked for and `items` can't show if the API followed it: two or more items
/// (one is in order whatever the sort) that [`sort_followed`] can't tell, because the sort is on
/// something it doesn't compare or the dates are not comparable. The caller says so rather than
/// leave the user to assume the sort was applied.
pub fn sort_unchecked(items: &[Item], sortby: Option<&str>) -> bool {
    items.len() >= 2 && sort_parts(sortby).ok().flatten().is_some() && sort_followed(items, sortby).is_none()
}

/// The address a POST search goes to.
pub fn search_post_url(api: &str) -> String {
    crate::template::join(api, &format!("{}/search", crate::logins::inner(api)))
}

/// The body of a POST search (STAC API's `POST /search`), which carries a shape of any size.
pub fn search_body(s: &Search) -> Result<Value, String> {
    let mut b = serde_json::json!({"limit": s.limit.clamp(1, MAX_ITEMS)});
    let ids: Vec<&str> = s.collections.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).take(MOST_COLLECTIONS).collect();
    if !ids.is_empty() {
        b["collections"] = serde_json::json!(ids);
    }
    if let Some(shape) = &s.intersects {
        intersects_json(shape)?;
        b["intersects"] = area::to_geojson(shape);
    } else if let Some([w, south, e, n]) = s.bbox {
        let ok = |x: f64, lim: f64| x.is_finite() && (-lim..=lim).contains(&x);
        if !(ok(w, 180.0) && ok(e, 180.0) && ok(south, 90.0) && ok(n, 90.0) && south < n) {
            return Err("bbox is [west, south, east, north] in longitude/latitude".into());
        }
        b["bbox"] = serde_json::json!([w, south, e, n]);
    }
    if let Some(d) = s.datetime.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        b["datetime"] = Value::String(datetime(d)?);
    }
    if let Some(c) = s.max_cloud.filter(|c| c.is_finite()) {
        b["query"] = serde_json::json!({"eo:cloud_cover": {"lte": c.clamp(0.0, 100.0)}});
    }
    if let Some((sign, field)) = sort_parts(s.sortby.as_deref())? {
        b["sortby"] = serde_json::json!([{"field": field, "direction": if sign == "-" { "desc" } else { "asc" }}]);
    }
    Ok(b)
}

/// Whether an address is a web address.
fn is_web(u: &str) -> bool {
    let u = crate::logins::inner(u);
    let l = u.get(..8).unwrap_or(u).to_ascii_lowercase();
    l.starts_with("https://") || l.starts_with("http://")
}

/// Where an item given whole is taken to come from: the web, whose documents may not point into
/// the local network.
const UNTRUSTED: &str = "https://item.invalid/";

/// A date range as STAC asks for it (RFC 3339): a bare date starts or ends its day.
fn datetime(d: &str) -> Result<String, String> {
    let bad = || format!("{d}: give a date (2024-06-01) or a range (2024-06-01/2024-06-30)");
    if d.len() > 100 || !d.chars().all(|c| c.is_ascii_digit() || "-:.TZtz+/".contains(c)) {
        return Err(bad());
    }
    // Each side is open (`..` or empty), a date, or a date and time.
    let side_ok = |s: &str| {
        let s = s.trim();
        let date = |x: &str| {
            let b = x.as_bytes();
            b.len() >= 10
                && b.get(4) == Some(&b'-')
                && b.get(7) == Some(&b'-')
                && x.get(..4).is_some_and(|y| y.bytes().all(|c| c.is_ascii_digit()))
        };
        s.is_empty() || s == ".." || (date(s) && (s.len() == 10 || s.get(10..11).is_some_and(|t| t.eq_ignore_ascii_case("t"))))
    };
    let open = |s: &str| matches!(s.trim(), "" | "..");
    if !d.split('/').all(side_ok) || d.split('/').count() > 2 || d.split('/').all(open) {
        return Err(bad());
    }
    let bare = |s: &str| s.len() == 10 && s.as_bytes().get(4) == Some(&b'-') && s.as_bytes().get(7) == Some(&b'-');
    let end = |s: &str, end: bool| -> String {
        let s = s.trim();
        if s.is_empty() || s == ".." {
            "..".to_string()
        } else if bare(s) {
            format!("{s}T{}Z", if end { "23:59:59" } else { "00:00:00" })
        } else {
            s.to_string()
        }
    };
    Ok(match d.split_once('/') {
        Some((a, b)) => format!("{}/{}", end(a, false), end(b, true)),
        // One day.
        None if bare(d.trim()) => format!("{}/{}", end(d, false), end(d, true)),
        None => d.trim().to_string(),
    })
}

/// Percent-encodes a query parameter.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn text(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").chars().take(MAX_TEXT).collect()
}

/// A document of any size parsed: in a run that can be cancelled, Cancel is looked at before each
/// 64 KiB of it.
fn json(bytes: &[u8]) -> Result<Value, String> {
    use rustgis_data::progress;
    struct Checked<'a>(&'a [u8]);
    impl std::io::Read for Checked<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            progress::check().map_err(std::io::Error::other)?;
            self.0.read(buf)
        }
    }
    let not_json = |_| "the STAC API's answer isn't JSON".to_string();
    // Without a run to cancel, or in one look, straight from the slice, which is faster.
    if bytes.len() <= CHECK_EVERY || progress::current().is_none() {
        return serde_json::from_slice(bytes).map_err(not_json);
    }
    let parsed = serde_json::from_reader(std::io::BufReader::with_capacity(CHECK_EVERY, Checked(bytes)));
    progress::check().map_err(|e| e.to_string())?;
    parsed.map_err(not_json)
}

/// How much of a document is parsed between two looks at Cancel.
const CHECK_EVERY: usize = 64 << 10;

/// An API's collections, and how many of them the listing leaves out.
#[derive(Debug, Default)]
pub struct CollectionListing {
    /// The first `MAX_COLLECTIONS` ids, in the answer's order, each once.
    pub collections: Vec<Collection>,
    /// Entries without an id, which can't be searched.
    pub skipped: usize,
    /// Collections with an id past the limit, each once.
    pub omitted: usize,
    /// Collections the server says it has and didn't send: only the first page is asked for.
    pub unsent: usize,
    /// Whether the server has another page without saying how many collections are on it.
    pub more: bool,
}

impl CollectionListing {
    /// Whether the list isn't all the API has.
    pub fn truncated(&self) -> bool {
        self.skipped > 0 || self.omitted > 0 || self.unsent > 0 || self.more
    }
}

/// The collections in an API's `/collections` answer. Every entry is passed over, to count those left
/// out, with looks at Cancel. An id given again is the same collection, so it isn't counted.
pub fn parse_collections(bytes: &[u8]) -> Result<CollectionListing, String> {
    let v = json(bytes)?;
    let list = v.get("collections").and_then(Value::as_array).ok_or("the answer has no collections (is this a STAC API?)")?;
    let mut listing = CollectionListing::default();
    // A total that covers what was sent says whether there is more; without one, a next page does.
    let sent = list.len() as u64;
    match matched(&v).filter(|m| *m >= sent) {
        Some(m) => listing.unsent = usize::try_from(m - sent).unwrap_or(usize::MAX),
        None => listing.more = any_next(&v),
    }
    let mut seen = std::collections::HashSet::new();
    for (i, c) in list.iter().enumerate() {
        if i % catalog::LOOK_EVERY == 0 {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        let id = text(c.get("id"));
        if id.is_empty() {
            listing.skipped += 1;
        } else if !seen.insert(id.clone()) {
            continue;
        } else if listing.collections.len() == MAX_COLLECTIONS {
            listing.omitted += 1;
        } else {
            listing.collections.push(Collection { title: text(c.get("title")), id });
        }
    }
    Ok(listing)
}

/// The items of a search's answer (an ItemCollection), and the address of its next page. `from`
/// is the address the answer came from, which relative addresses are resolved against.
pub fn parse_items(bytes: &[u8], from: &str) -> Result<(Vec<Item>, Option<String>), String> {
    parse_items_from_origin(bytes, &crate::address::Origin::named(from))
}

/// Like [`parse_items`], carrying the observed post-redirect [`crate::address::Origin`] and reach.
pub fn parse_items_from_origin(bytes: &[u8], origin: &crate::address::Origin) -> Result<(Vec<Item>, Option<String>), String> {
    parse_items_noted(bytes, origin).map(|listing| (listing.items.into_iter().map(|parsed| parsed.item).collect(), listing.next))
}

/// Counts bounded-parser omissions separately from invalid input entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseLosses {
    pub skipped_items: usize,
    pub omitted_items: usize,
    pub skipped_assets: usize,
    pub omitted_assets: usize,
}

impl ParseLosses {
    /// Whether every item and asset entry was retained.
    pub fn is_empty(&self) -> bool {
        self.skipped_items == 0 && self.omitted_items == 0 && self.skipped_assets == 0 && self.omitted_assets == 0
    }
}

/// An item and the asset entries its bounded parser could not retain.
#[derive(Debug)]
pub struct ParsedItem {
    pub item: Item,
    pub losses: ParseLosses,
}

/// Search results with both aggregate and per-item losses, preserving observed provenance.
#[derive(Debug)]
pub struct ItemListing {
    pub items: Vec<ParsedItem>,
    pub next: Option<String>,
    pub next_refused: bool,
    pub matched: Option<u64>,
    pub losses: ParseLosses,
}

/// Like [`parse_items_from_origin`], retaining counts of invalid and capped items and assets.
pub fn parse_items_noted(bytes: &[u8], origin: &crate::address::Origin) -> Result<ItemListing, String> {
    let v = json(bytes)?;
    let features = v.get("features").and_then(Value::as_array).ok_or("the answer isn't a list of STAC items")?;
    let mut losses = ParseLosses { omitted_items: features.len().saturating_sub(MAX_ITEMS), ..Default::default() };
    let mut items = Vec::new();
    for feature in features.iter().take(MAX_ITEMS) {
        if let Some(parsed) = item_noted(feature, origin) {
            losses.skipped_assets += parsed.losses.skipped_assets;
            losses.omitted_assets += parsed.losses.omitted_assets;
            items.push(parsed);
        } else {
            losses.skipped_items += 1;
        }
    }
    let next = link(&v, "next", origin.url());
    let next_refused = next.as_ref().is_some_and(|url| origin.check(url).is_err());
    let next = next.filter(|_| !next_refused);
    let matched = matched(&v);
    Ok(ItemListing { items, next, next_refused, matched, losses })
}

/// Whether an answer's `next` link is one `origin`'s reach refuses. [`parse_items_from_origin`]
/// drops such a link without saying so, so a caller that must say it asks here.
pub fn next_refused(bytes: &[u8], origin: &crate::address::Origin) -> bool {
    json(bytes).ok().and_then(|v| link(&v, "next", origin.url())).is_some_and(|u| origin.check(&u).is_err())
}

/// Whether a search's answer has a `next` link of any method. [`parse_items`] gives none for a
/// POST link (it needs its body, which isn't an address), so this tells a POST search that more
/// items match than the page holds.
pub fn has_next(bytes: &[u8]) -> bool {
    json(bytes).is_ok_and(|v| any_next(&v))
}

fn any_next(v: &Value) -> bool {
    v.get("links")
        .and_then(Value::as_array)
        .is_some_and(|ls| ls.iter().take(100).any(|l| l.get("rel").and_then(Value::as_str) == Some("next")))
}

/// How many items a search's answer says match in all (`numberMatched`, or the context
/// extension's `matched`).
pub fn parse_matched(bytes: &[u8]) -> Option<u64> {
    matched(&json(bytes).ok()?)
}

fn matched(v: &Value) -> Option<u64> {
    v.get("numberMatched").or_else(|| v.get("context").and_then(|c| c.get("matched"))).and_then(Value::as_u64)
}

/// The STAC API an item or collection fetched from `from` belongs to: the address before
/// `/collections/`, else its `root` link's (a static catalog's `….json` root is no API), else the
/// collection its `parent` link names. `None` when nothing says.
pub fn api_of(bytes: &[u8], from: &str) -> Option<String> {
    let before = |u: &str| crate::logins::inner(u).split_once("/collections/").map(|(a, _)| crate::logins::inherit(u, a));
    if let Some(a) = before(from) {
        return Some(a);
    }
    let v = json(bytes).ok()?;
    if let Some(root) = link(&v, "root", from) {
        let inner = crate::logins::inner(&root);
        let r = inner.split(['?', '#']).next().unwrap_or(inner).trim_end_matches('/');
        if !r.to_ascii_lowercase().ends_with(".json") && is_web(r) {
            return Some(crate::logins::inherit(&root, r));
        }
    }
    link(&v, "parent", from).and_then(|p| before(&p))
}

pub fn parse_item(bytes: &[u8], from: &str) -> Result<Item, String> {
    parse_item_from_origin(bytes, &crate::address::Origin::named(from))
}

/// Like [`parse_item`], carrying the observed post-redirect [`crate::address::Origin`] and reach.
pub fn parse_item_from_origin(bytes: &[u8], origin: &crate::address::Origin) -> Result<Item, String> {
    parse_item_noted(bytes, origin).map(|parsed| parsed.item)
}

/// Like [`parse_item_from_origin`], retaining counts of invalid and capped asset entries.
pub fn parse_item_noted(bytes: &[u8], origin: &crate::address::Origin) -> Result<ParsedItem, String> {
    item_noted(&json(bytes)?, origin).ok_or_else(|| "the answer isn't a STAC item".to_string())
}

fn item_noted(value: &Value, origin: &crate::address::Origin) -> Option<ParsedItem> {
    let item = item_with_reach(value, Some(origin.url()), Some(origin.reach()))?;
    let assets = value.get("assets").and_then(Value::as_object).map_or(0, serde_json::Map::len);
    let losses = ParseLosses {
        skipped_assets: assets.min(MAX_ASSETS).saturating_sub(item.assets.len()),
        omitted_assets: assets.saturating_sub(MAX_ASSETS),
        ..Default::default()
    };
    Some(ParsedItem { item, losses })
}

/// An item from its JSON (as STAC gives it, or as [`item_json`] wrote it).
/// `from` is the address it was fetched from, if it was.
pub fn item_from_json(v: &Value, from: Option<&str>) -> Option<Item> {
    item(v, from)
}

/// A link by its relation: its plain GET entry, if it has one.
fn link_entry<'a>(v: &'a Value, rel: &str) -> Option<&'a Value> {
    let l = v.get("links")?.as_array()?.iter().take(100).find(|l| l.get("rel").and_then(Value::as_str) == Some(rel))?;
    // A POST link needs its body: only a plain GET is followed.
    if l.get("method").and_then(Value::as_str).is_some_and(|m| !m.eq_ignore_ascii_case("GET")) {
        return None;
    }
    Some(l)
}

/// A link's address by its relation, resolved against `from`.
fn link(v: &Value, rel: &str, from: &str) -> Option<String> {
    resolve(from, link_entry(v, rel)?.get("href")?.as_str()?)
}

/// Whether a link has an address longer than the text limit, which [`link`] refuses.
fn link_too_long(v: &Value, rel: &str) -> bool {
    link_entry(v, rel).and_then(|l| l.get("href")?.as_str()).is_some_and(|h| h.trim().len() > MAX_TEXT)
}

fn item(f: &Value, from: Option<&str>) -> Option<Item> {
    item_with_reach(f, from, None)
}

pub(crate) fn item_with_reach(f: &Value, from: Option<&str>, reach: Option<crate::address::Reach>) -> Option<Item> {
    if f.get("type").and_then(Value::as_str) != Some("Feature") {
        return None;
    }
    let id = text(f.get("id"));
    if id.is_empty() {
        return None;
    }
    // Without a fetch address, only a self link that is a whole web address counts.
    let url = match from {
        Some(from) => link(f, "self", from),
        None => link(f, "self", "").filter(|u| is_web(u)),
    };
    // Kept on every item of a search only up to the text limit; a longer one is said to be so.
    let url_too_long = url.is_none() && link_too_long(f, "self");
    let root_is_planetary_computer = match from {
        Some(from) => link(f, "root", from),
        None => link(f, "root", "").filter(|u| is_web(u)),
    }
    .is_some_and(|root| is_planetary_computer(&root));
    let base = url.clone().or_else(|| from.map(str::to_string));
    let props = f.get("properties");
    let bbox = f.get("bbox").and_then(Value::as_array).and_then(|b| {
        let n: Vec<f64> = b.iter().filter_map(Value::as_f64).collect();
        // A 3D bbox gives six numbers: west, south, low, east, north, high.
        let [w, s, e, n] = match n.as_slice() {
            [w, s, e, n] => [*w, *s, *e, *n],
            [w, s, _, e, n, _] => [*w, *s, *e, *n],
            _ => return None,
        };
        let ok = |x: f64, lim: f64| x.is_finite() && (-lim..=lim).contains(&x);
        (ok(w, 180.0) && ok(e, 180.0) && ok(s, 90.0) && ok(n, 90.0) && s <= n).then_some([w, s, e, n])
    });
    let geometry = f.get("geometry").filter(|g| g.is_object() && footprint_size(g) <= MAX_FOOTPRINT).cloned();
    let cloud = props.and_then(|p| p.get("eo:cloud_cover")).and_then(Value::as_f64).filter(|c| c.is_finite());
    let own_datetime = props.and_then(|p| p.get("datetime")).is_some_and(Value::is_string);
    let datetime = props
        .and_then(|p| p.get("datetime").filter(|d| d.is_string()).or_else(|| p.get("start_datetime")))
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(40)
        .collect();
    let end_datetime =
        props.and_then(|p| p.get("end_datetime")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(|s| s.chars().take(40).collect());
    let mut assets: Vec<Asset> = f
        .get("assets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .take(MAX_ASSETS)
        .filter_map(|(k, a)| {
            // Codes for a failed retrieval are stored values that aren't values: read whole, or
            // `None` when one isn't a number or there are more than are kept, so that none is read
            // as a value (a data cube leaves such an asset's item out, and says so).
            let invalid = match a.get("je:rasters").and_then(|r| r.get("dn")?.get("error")) {
                None => Some(Vec::new()),
                Some(codes) => codes
                    .as_array()
                    .filter(|c| c.len() <= MAX_INVALID)
                    .and_then(|c| c.iter().map(|c| c.as_f64().filter(|v| v.is_finite())).collect::<Option<Vec<f64>>>()),
            };
            Some(Asset {
                key: k.chars().take(200).collect(),
                href: {
                    let h = a.get("href")?.as_str()?;
                    match &base {
                        Some(b) => resolve(b, h)?,
                        // Nothing to resolve a relative address against: whole ones only.
                        None => resolve("", h)?,
                    }
                },
                media_type: text(a.get("type")),
                roles: a
                    .get("roles")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .take(20)
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                title: text(a.get("title")),
                scale: band_number(a, "scale"),
                offset: band_number(a, "offset"),
                nodata: band_number(a, "nodata"),
                invalid: invalid.clone().unwrap_or_default(),
                codes_unread: invalid.is_none() || a.get("rg:codes_unread").and_then(Value::as_bool) == Some(true),
                bands: asset_bands(a),
                bands_cut: declared_bands(a) > MAX_BANDS || long_name(a) || a.get("rg:bands_cut").and_then(Value::as_bool) == Some(true),
                je_unread: (describes_no_bands(a) && je_odd(a)) || lone_odd(a) || a.get("rg:unread").and_then(Value::as_bool) == Some(true),
                lists_unread: bands_odd(a) || a.get("rg:lists_unread").and_then(Value::as_bool) == Some(true),
                declared_bands: declared_bands(a)
                    .max(a.get("rg:band_count").and_then(Value::as_u64).map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX))),
            })
        })
        .collect();
    assets.sort_by(|a, b| a.key.cmp(&b.key));
    let properties = props.and_then(Value::as_object).map(|p| {
        // Shown, not used: the first hundred plain values, short text kept whole and long text cut.
        let kept: serde_json::Map<String, Value> = p
            .iter()
            .filter(|(_, v)| !v.is_object() && !v.is_array())
            .take(MAX_PROPERTIES)
            .map(|(k, v)| {
                let v = match v {
                    Value::String(t) if t.len() > 200 => Value::String(t.chars().take(200).collect()),
                    other => other.clone(),
                };
                (k.chars().take(100).collect(), v)
            })
            .collect();
        Value::Object(kept)
    });
    let origin_reach =
        reach.unwrap_or_else(|| from.map_or(crate::address::Reach::Public, |u| crate::address::reach(crate::logins::inner(u))));
    Some(Item {
        id,
        collection: text(f.get("collection")),
        datetime,
        own_datetime,
        end_datetime,
        bbox,
        geometry,
        cloud,
        assets,
        url,
        url_too_long,
        root_is_planetary_computer,
        origin: from.map(str::to_string),
        origin_reach,
        properties,
        tile: props.and_then(tile_of),
    })
}

/// The grid tile an item's properties name (see [`Item::tile`]), as text of sane length.
fn tile_of(p: &Value) -> Option<String> {
    let plain = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Array(a) => a.first().and_then(|x| x.as_str()).map(str::to_string),
        _ => None,
    };
    let given = |k: &str| p.get(k).and_then(plain).filter(|t| !t.trim().is_empty());
    let wrs = || Some(format!("{}/{}", given("landsat:wrs_path")?, given("landsat:wrs_row")?));
    // The MGRS extension's square (`LS`) repeats in every zone and band: the three make the tile.
    let mgrs = || Some(format!("{}{}{}", given("mgrs:utm_zone")?, given("mgrs:latitude_band")?, given("mgrs:grid_square")?));
    // The first key with a value: one present but empty doesn't stop the others being tried.
    ["grid:code", "s2:mgrs_tile"]
        .iter()
        .find_map(|k| given(k))
        .or_else(mgrs)
        .or_else(|| ["bdc:tiles", "bdc:tile"].iter().find_map(|k| given(k)))
        .or_else(wrs)
        .map(|t| t.chars().take(64).collect())
}

/// An asset's first band's number `key` (`scale`, `offset`, `nodata`): from `raster:bands`, else from
/// `eo:bands`, where some catalogs (Brazil Data Cube's) put it, else from STAC 1.1's unified `bands`
/// (where it may be `raster:scale`, as [`item_json`] writes it), else from JAXA Earth's `je:rasters`.
fn band_number(asset: &Value, key: &str) -> Option<f64> {
    let je = || {
        let (group, name) = match key {
            "scale" => ("dn2value", "slope"),
            "offset" => ("dn2value", "offset"),
            "nodata" => ("dn", "nodata"),
            _ => return None,
        };
        asset.get("je:rasters")?.get(group)?.get(name)?.as_f64()
    };
    ["raster:bands", "eo:bands", "bands"]
        .iter()
        .find_map(|b| {
            let first = asset.get(*b)?.as_array()?.first()?;
            first.get(key).or_else(|| first.get(format!("raster:{key}")))?.as_f64()
        })
        // Or the asset's own (STAC 1.1 lets bands share numbers on the asset, bare or `raster:`).
        .or_else(|| asset.get(key).or_else(|| asset.get(format!("raster:{key}")))?.as_f64())
        .or_else(je)
        .filter(|v| v.is_finite())
}

/// How many numbers a GeoJSON geometry holds (bounded by how deep it goes).
fn footprint_size(g: &Value) -> usize {
    fn count(v: &Value, depth: usize) -> usize {
        match v {
            // Saturating: an array nested too deep counts as too many, and many of them can't
            // wrap around to a small number.
            Value::Array(a) if depth < 6 => a.iter().fold(0usize, |n, x| n.saturating_add(count(x, depth + 1))),
            Value::Number(_) => 1,
            Value::Array(_) => usize::MAX / 4,
            _ => 0,
        }
    }
    g.get("coordinates").map(|c| count(c, 0)).unwrap_or(0)
}

/// An address relative to another, as a browser would resolve it (`s3://` and others are kept
/// as they are, so they can be refused by name).
pub fn resolve(base: &str, href: &str) -> Option<String> {
    resolve_up_to(base, href, MAX_TEXT, false)
}

/// [`resolve`] for an address from an item's own document, which is not cut to the parsed item's
/// text limit: up to [`MAX_DOCUMENT_HREF`] bytes (64 KB), so a long relative address still resolves.
pub fn resolve_document_href(base: &str, href: &str) -> Option<String> {
    resolve_up_to(base, href, MAX_DOCUMENT_HREF, true)
}

/// The most bytes of an address taken from an item's own document.
pub const MAX_DOCUMENT_HREF: usize = 64 << 10;

fn resolve_up_to(base: &str, href: &str, limit: usize, schemes: bool) -> Option<String> {
    // A login binding rides along only to an address on the base's own origin (`inherit`).
    let plain_base = rustgis_data::login_address::parse(base).ok()?.map_or(base, |b| b.url);
    rustgis_data::login_address::parse(href).ok()?;
    let resolved = resolve_plain(plain_base, crate::logins::inner(href), limit, schemes)?;
    Some(crate::logins::inherit(base, &resolved))
}

/// Whether `s` begins with an RFC 3986 scheme followed by `://`.
fn has_scheme(s: &str) -> bool {
    let Some((scheme, _)) = s.split_once("://") else { return false };
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic()) && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Whether `href` begins with a URI scheme even without `//` (`data:`, `mailto:`): a letter, then
/// letters, digits, `+`, `-` or `.`, then a colon. A single letter (`c:/a.tif`) is a drive, not a
/// scheme, which matches what `check_asset_scheme` names.
fn has_uri_scheme(href: &str) -> bool {
    href.split_once(':').is_some_and(|(s, rest)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
            && (s.len() > 1 || !rest.starts_with(['/', '\\']))
    })
}

fn resolve_plain(base: &str, href: &str, limit: usize, schemes: bool) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.len() > limit || href.chars().any(char::is_control) {
        return None;
    }
    // A document's address with a scheme of its own (`data:`, `mailto:`) is kept as written too.
    if has_scheme(href) || (schemes && has_uri_scheme(href)) {
        return Some(href.to_string());
    }
    let (scheme, rest) = base.split_once("://")?;
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", rest.get(..host_end)?);
    if let Some(abs) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{abs}"));
    }
    let (href_path, tail) = match href.find(['?', '#']) {
        Some(i) => (href.get(..i)?, href.get(i..)?),
        None => (href, ""),
    };
    let normalize = |raw: &str| {
        let mut out: Vec<&str> = Vec::new();
        let segments: Vec<&str> = raw.split('/').collect();
        let last = segments.len().saturating_sub(1);
        for (i, seg) in segments.iter().enumerate() {
            match *seg {
                "." => {}
                ".." => {
                    if out.len() > 1 {
                        out.pop();
                    }
                }
                s => out.push(s),
            }
            if i == last && matches!(*seg, "." | "..") {
                out.push("");
            }
        }
        out.join("/")
    };
    if href.starts_with('/') {
        return Some(format!("{origin}{}{tail}", normalize(href_path)));
    }
    let path = rest.get(host_end..).unwrap_or("").split(['?', '#']).next().unwrap_or("");
    if href_path.is_empty() {
        // RFC 3986 section 5.2.2: an empty reference path keeps the document path, and keeps its
        // query only when the reference supplies none. A base fragment is never inherited.
        let query = if href.starts_with('?') {
            ""
        } else {
            rest.split('#').next().and_then(|r| r.find('?').and_then(|i| r.get(i..))).unwrap_or("")
        };
        return Some(format!("{origin}{path}{query}{tail}"));
    }
    let dir = path.rfind('/').map_or("/", |i| path.get(..=i).unwrap_or("/"));
    Some(format!("{origin}{}{tail}", normalize(&format!("{dir}{href_path}"))))
}

impl Asset {
    /// Whether it is a GeoTIFF (cloud-optimised or not).
    pub fn is_geotiff(&self) -> bool {
        let t = self.media_type.to_ascii_lowercase();
        let path = crate::logins::inner(&self.href).split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
        t.contains("geotiff") || t.starts_with("image/tiff") || path.ends_with(".tif") || path.ends_with(".tiff")
    }

    /// Whether it is a LiDAR point cloud (LAS, LAZ or COPC).
    pub fn is_point_cloud(&self) -> bool {
        let t = self.media_type.to_ascii_lowercase();
        let path = crate::logins::inner(&self.href).split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
        t.contains("vnd.las") || t.contains("laszip") || path.ends_with(".laz") || path.ends_with(".las")
    }
}

impl Item {
    /// The asset `key` names, else the one a map most likely wants: `visual` (a true-colour
    /// image), else the first GeoTIFF, else the first data asset.
    pub fn pick(&self, key: Option<&str>) -> Result<&Asset, String> {
        if let Some(k) = key.map(str::trim).filter(|k| !k.is_empty()) {
            return self.assets.iter().find(|a| a.key == k).ok_or_else(|| {
                let keys: Vec<&str> = self.assets.iter().map(|a| a.key.as_str()).collect();
                format!("{}: no asset '{k}' (it has {})", self.id, keys.join(", "))
            });
        }
        // Among those on the web first (others are refused by name when nothing else is there).
        let web = |a: &&Asset| is_web(&a.href);
        let choose = |only_web: bool| {
            let ok = |a: &&Asset| !only_web || web(a);
            self.assets
                .iter()
                .filter(ok)
                .find(|a| a.key == "visual")
                .or_else(|| self.assets.iter().filter(ok).find(|a| a.is_geotiff()))
                .or_else(|| self.assets.iter().filter(ok).find(|a| a.is_point_cloud()))
                .or_else(|| self.assets.iter().filter(ok).find(|a| a.roles.iter().any(|r| r == "data")))
        };
        choose(true).or_else(|| choose(false)).ok_or_else(|| format!("{}: no asset RustGIS can add", self.id))
    }

    /// Its preview picture: the `thumbnail` asset (or one with that role, or a `preview`), a PNG
    /// or JPEG on the web.
    pub fn thumbnail(&self) -> Option<&Asset> {
        let picture = |a: &&Asset| {
            let t = a.media_type.to_ascii_lowercase();
            let path = crate::logins::inner(&a.href).split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
            is_web(&a.href)
                && (t.starts_with("image/png")
                    || t.starts_with("image/jpeg")
                    || t.starts_with("image/jpg")
                    || (t.is_empty() && [".png", ".jpg", ".jpeg"].iter().any(|e| path.ends_with(e))))
        };
        let named = |k: &str| self.assets.iter().filter(picture).find(|a| a.key == k);
        named("thumbnail")
            .or_else(|| self.assets.iter().filter(picture).find(|a| a.roles.iter().any(|r| r == "thumbnail")))
            .or_else(|| named("preview"))
            .or_else(|| self.assets.iter().filter(picture).find(|a| a.roles.iter().any(|r| r == "overview")))
    }

    /// Whether the item came from the Planetary Computer's STAC API, so that its unsigned Azure
    /// Blob assets are read with a token from the Planetary Computer ([`needs_signing`]).
    pub fn signs_with_planetary_computer(&self) -> bool {
        // Where it was fetched from, not what its own links say (which could be anything); an item
        // given whole has no fetch address, so its `self` or `root` link is all there is. Either one
        // only asks the Planetary Computer's token service for a token for the asset's account and container.
        match &self.origin {
            Some(origin) => is_planetary_computer(origin),
            None => self.root_is_planetary_computer || self.url.as_deref().is_some_and(is_planetary_computer),
        }
    }

    /// Checks `href` against the document origin and observed reach this item was read from.
    pub fn check_href(&self, href: &str) -> Result<(), String> {
        let origin = crate::address::Origin { url: self.origin.clone().unwrap_or_else(|| UNTRUSTED.to_string()), reach: self.origin_reach };
        origin.check(href)
    }

    /// The address of the asset to add (see [`Item::pick`]), checked: a plain web address the item
    /// may point to, not one that needs signing or a cloud store's own protocol.
    pub fn asset_href(&self, key: Option<&str>) -> Result<(String, String), String> {
        let a = self.pick(key)?;
        self.check_asset_href(&a.key, &a.href)?;
        Ok((a.key.clone(), a.href.clone()))
    }

    /// Checks an address given for asset `key` as [`Item::asset_href`] checks the item's own: a
    /// web or s3:// address that the item's origin and reach allow.
    pub fn check_asset_href(&self, key: &str, href: &str) -> Result<(), String> {
        self.check_asset_scheme(key, href)?;
        // Judged by where the item came from; an item given whole may only point at public
        // addresses (as a document on the web may). A Planetary Computer asset is signed by the
        // caller ([`needs_signing`]).
        self.check_href(href)
    }

    /// The scheme half of [`Item::check_asset_href`], for an address judged against another
    /// document's origin: a web or s3:// address, else an error naming what it is.
    pub fn check_asset_scheme(&self, key: &str, href: &str) -> Result<(), String> {
        let lower = crate::logins::inner(href).to_ascii_lowercase();
        if lower.starts_with("https://") || lower.starts_with("http://") || crate::s3::is_s3(&lower) {
            return Ok(());
        }
        // The scheme is the letters before the first colon (`data:` and `mailto:` have no `//`).
        let scheme = lower
            .split_once(':')
            .filter(|(s, rest)| s.len() > 1 || !rest.starts_with(['/', '\\']))
            .map(|(s, _)| s)
            .filter(|s| s.starts_with(|c: char| c.is_ascii_alphabetic()))
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')));
        let slashes = lower.split_once(':').is_some_and(|(_, rest)| rest.starts_with("//"));
        let what = match (scheme, slashes) {
            (Some(scheme), true) => format!("a {scheme}:// address"),
            (Some(scheme), false) => format!("a {scheme}: address"),
            (None, _) => "a relative address that couldn't be made absolute".to_string(),
        };
        let cut = href.chars().count() > 200;
        let shown: String = href.chars().take(200).chain(cut.then_some('…')).collect();
        Err(format!(
            "{}: asset '{}' is at {shown} ({what}); RustGIS adds assets by their web or s3:// address",
            self.id,
            key.chars().take(200).collect::<String>()
        ))
    }
}

/// The host of a web address, lower-cased.
fn host_of(url: &str) -> String {
    let url = crate::logins::inner(url);
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    host.split(':').next().unwrap_or(host).to_ascii_lowercase()
}

/// Whether `url` is under the Planetary Computer's STAC API ([`PLANETARY_COMPUTER`]): the address
/// itself or a path, query or fragment of it, never a longer name (`…/v1evil`, `….com.evil.org`).
pub fn is_planetary_computer(url: &str) -> bool {
    // Compared by parts, on the address as given: it can be megabytes long, so nothing is copied.
    let url = crate::logins::inner(url).trim();
    let Some(rest) = url.get(.."https://".len()).filter(|h| h.eq_ignore_ascii_case("https://")).and_then(|h| url.get(h.len()..)) else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (Some(authority), Some(path)) = (rest.get(..end), rest.get(end..)) else { return false };
    // The default HTTPS port names the same host; a login or any other port does not.
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    let n = PC_API_PATH.len();
    host.eq_ignore_ascii_case(PC_HOST)
        && path.get(..n).is_some_and(|head| head.eq_ignore_ascii_case(PC_API_PATH))
        && path.get(n..).is_some_and(|tail| tail.is_empty() || tail.starts_with(['/', '?', '#']))
}

/// Whether an asset's address is in Azure Blob Storage without a signature and its item came from
/// the Planetary Computer (`from_planetary_computer`: [`Item::signs_with_planetary_computer`], or
/// [`is_planetary_computer`] of the API): read with a token from its token service
/// ([`sas_token_url`]). The same address from any other API or catalog is read as it is.
pub fn needs_signing(href: &str, from_planetary_computer: bool) -> bool {
    if !from_planetary_computer {
        return false;
    }
    let lower = crate::logins::inner(href).to_ascii_lowercase();
    if !lower.starts_with("https://") || !host_of(&lower).ends_with(".blob.core.windows.net") {
        return false;
    }
    let query = lower.split('#').next().and_then(|u| u.split_once('?')).map(|(_, q)| q).unwrap_or("");
    !query.split('&').any(|kv| kv.split('=').next() == Some("sig"))
}

/// The request for a token that reads `href`'s storage container (the Planetary Computer's
/// `token/{account}/{container}`).
pub fn sas_token_url(href: &str) -> Result<String, String> {
    let lower = crate::logins::inner(href).to_ascii_lowercase();
    let host = host_of(&lower);
    let account = host.strip_suffix(".blob.core.windows.net").unwrap_or("");
    let path = lower.split_once("://").map(|(_, r)| r).unwrap_or("");
    let container = path.split(['?', '#']).next().unwrap_or("").split('/').nth(1).unwrap_or("");
    let ok =
        |s: &str, max: usize| (3..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok(account, 24) || !ok(container, 63) {
        return Err(rustgis_data::diagnostics::message_with_address(
            href,
            "not an Azure Blob Storage address the Planetary Computer signs",
        ));
    }
    Ok(format!("{SAS_API}/{account}/{container}"))
}

/// The token in the token service's answer (`{"token": "st=…&se=…&sig=…", "msft:expiry": …}`).
pub fn parse_sas(bytes: &[u8]) -> Result<String, String> {
    let v = serde_json::from_slice::<Value>(bytes).map_err(|_| "the Planetary Computer's token service didn't answer JSON".to_string())?;
    let token = v.get("token").and_then(Value::as_str).unwrap_or("").trim().trim_start_matches('?');
    // A query string's characters only: the token is pasted into addresses.
    let ok = !token.is_empty()
        && token.len() <= 4096
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || b"=&%-_.:+/".contains(&b))
        && token.split('&').any(|kv| kv.starts_with("sig="));
    if !ok {
        return Err("the Planetary Computer's token service gave no usable token".into());
    }
    Ok(token.to_string())
}

/// An address with a token's query added.
pub fn sign(href: &str, token: &str) -> String {
    let inner = crate::logins::inner(href);
    let (base, frag) = inner.split_once('#').map(|(b, f)| (b, Some(f))).unwrap_or((inner, None));
    let sep = if base.contains('?') { "&" } else { "?" };
    let signed = match frag {
        Some(f) => format!("{base}{sep}{token}#{f}"),
        None => format!("{base}{sep}{token}"),
    };
    crate::logins::inherit(href, &signed)
}

fn tokens() -> &'static std::sync::Mutex<std::collections::HashMap<String, (String, web_time::Instant)>> {
    static T: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, (String, web_time::Instant)>>> =
        std::sync::OnceLock::new();
    T.get_or_init(Default::default)
}

/// A token fetched from `token_url` in the last half hour, if any.
pub fn cached_token(token_url: &str) -> Option<String> {
    let t = tokens().lock().unwrap_or_else(|e| e.into_inner());
    t.get(token_url).filter(|(_, at)| at.elapsed() < TOKEN_REUSE).map(|(tok, _)| tok.clone())
}

/// Keeps a token for reuse ([`cached_token`]).
pub fn remember_token(token_url: &str, token: &str) {
    let mut t = tokens().lock().unwrap_or_else(|e| e.into_inner());
    if t.len() > 64 {
        t.clear();
    }
    t.insert(token_url.to_string(), (token.to_string(), web_time::Instant::now()));
}

/// `href` signed if it needs it ([`needs_signing`], given `from_planetary_computer`), waiting for the token service (the command
/// line; the app fetches tokens off the frame).
#[cfg(not(target_arch = "wasm32"))]
pub fn sign_blocking(href: &str, from_planetary_computer: bool) -> Result<String, String> {
    if !needs_signing(href, from_planetary_computer) {
        return Ok(href.to_string());
    }
    let url = sas_token_url(href)?;
    let token = match cached_token(&url) {
        Some(t) => t,
        None => {
            let t = parse_sas(&crate::cache::download_blocking(&url)?)?;
            remember_token(&url, &t);
            t
        }
    };
    Ok(sign(href, &token))
}

/// An item as the commands return it (and read back in `stac.addAsset`, `stac.addBands` and
/// `stac.addIndex`), with its date and cloud cover as its properties: small, for the command line
/// and the AI Assistant, except that it keeps each band's description (name, scale, offset,
/// no-data) that the last two need to find and scale the bands: without the catalog's scale and
/// offset a Sentinel-2 band's values would come out wrong. That is about 1.5 KB more for each
/// Sentinel-2 scene: about 15 KB more for `stac.search`'s default of 10 items, and 290 KB for the
/// most it returns, 200.
pub fn item_json(i: &Item) -> Value {
    item_json_with(i, false)
}

/// [`item_json`], with every property kept when `all` (`stac.search`'s `"properties": true`).
pub fn item_json_with(i: &Item, all: bool) -> Value {
    // The date and cloud cover read are always there, whatever properties were kept.
    let kept = i.properties.as_ref().and_then(Value::as_object).filter(|_| all);
    let mut props = kept.cloned().unwrap_or_default();
    if props.get("datetime").is_none_or(Value::is_null) {
        props.insert("datetime".into(), Value::String(i.datetime.clone()));
    }
    if props.get("eo:cloud_cover").is_none_or(Value::is_null) {
        props.insert("eo:cloud_cover".into(), serde_json::json!(i.cloud));
    }
    let signs = i.signs_with_planetary_computer();
    // A `self` link claiming the Planetary Computer's API on an item that doesn't sign for it (fetched from
    // another catalog) isn't written: read back with no fetch address, it would make the item sign.
    let mut links: Vec<Value> =
        i.url.iter().filter(|u| signs || !is_planetary_computer(u)).map(|u| serde_json::json!({"rel": "self", "href": u})).collect();
    // An item fetched from the Planetary Computer whose own `self` link doesn't say so (it has none) would
    // read back as another catalog's: its `root` link carries where it came from to the next command.
    if signs && !i.url.as_deref().is_some_and(is_planetary_computer) {
        links.push(serde_json::json!({"rel": "root", "href": PLANETARY_COMPUTER}));
    }
    serde_json::json!({
        "type": "Feature",
        "id": i.id,
        "collection": i.collection,
        "bbox": i.bbox,
        "geometry": i.geometry,
        "properties": props,
        "assets": i.assets.iter().map(|a| (a.key.clone(), asset_json(a))).collect::<serde_json::Map<_, _>>(),
        "links": links,
    })
}

/// An asset as [`item_json_with`] writes it. Its bands are written as STAC 1.1's `bands` (name,
/// scale, offset and no-data), which [`item_from_json`] reads back, so an item passed on to a
/// command (`stac.addBands`) keeps what it needs to find and scale them. An asset that names no
/// band but has a first band's scale, offset or no-data keeps them as one unnamed band.
fn asset_json(a: &Asset) -> Value {
    let number = |v: Option<f64>| v.filter(|v| v.is_finite());
    let band = |b: &BandInfo| {
        let mut o = serde_json::Map::new();
        if !b.common.is_empty() {
            o.insert("eo:common_name".into(), Value::String(b.common.clone()));
        }
        for (key, v) in [("raster:scale", b.scale), ("raster:offset", b.offset), ("nodata", b.nodata)] {
            if let Some(v) = number(v) {
                o.insert(key.into(), serde_json::json!(v));
            }
        }
        // That a number was there and not read goes with the band, for the command that gets it.
        if b.unread {
            o.insert("rg:unread".into(), Value::Bool(true));
        }
        Value::Object(o)
    };
    let bands: Vec<Value> = if a.bands.is_empty() {
        let first = BandInfo { common: String::new(), scale: a.scale, offset: a.offset, nodata: a.nodata, unread: false };
        if first == BandInfo::default() { Vec::new() } else { vec![band(&first)] }
    } else {
        a.bands.iter().map(band).collect()
    };
    let mut out = serde_json::json!({"href": a.href, "type": a.media_type, "roles": a.roles, "title": a.title});
    if let (false, Some(o)) = (bands.is_empty(), out.as_object_mut()) {
        o.insert("bands".into(), Value::Array(bands));
    }
    // That JAXA numbers were there and not read goes with the asset, for the command that gets it.
    if let (true, Some(o)) = (a.je_unread, out.as_object_mut()) {
        o.insert("rg:unread".into(), Value::Bool(true));
    }
    // That a band list was not a list (so no band of the asset was read) goes with it too, and how
    // many bands the file has when the catalog describes more than are kept.
    if let (true, Some(o)) = (a.lists_unread, out.as_object_mut()) {
        o.insert("rg:lists_unread".into(), Value::Bool(true));
    }
    if let (true, Some(o)) = (a.declared_bands > a.bands.len(), out.as_object_mut()) {
        o.insert("rg:band_count".into(), serde_json::json!(a.declared_bands));
    }
    // The failed-retrieval codes, and that they could not be read whole, go with the asset.
    if let (false, Some(o)) = (a.invalid.is_empty(), out.as_object_mut()) {
        o.insert("je:rasters".into(), serde_json::json!({"dn": {"error": a.invalid}}));
    }
    if let (true, Some(o)) = (a.codes_unread, out.as_object_mut()) {
        o.insert("rg:codes_unread".into(), Value::Bool(true));
    }
    // The cut is kept, so the command that gets this item can say that bands were left out.
    if let (true, Some(o)) = (a.bands_cut, out.as_object_mut()) {
        o.insert("rg:bands_cut".into(), Value::Bool(true));
    }
    out
}

/// A GeoJSON FeatureCollection of items' footprints (their geometry, or their bbox), with the
/// id, collection, date, cloud cover and asset keys of each.
pub fn footprints_geojson(items: &[Item]) -> Value {
    let features: Vec<Value> = items
        .iter()
        .filter_map(|i| {
            let geometry = i.geometry.clone().or_else(|| {
                i.bbox.map(|[w, s, e, n]| serde_json::json!({"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}))
            })?;
            Some(serde_json::json!({
                "type": "Feature",
                "geometry": geometry,
                "properties": {
                    "id": i.id,
                    "collection": i.collection,
                    "datetime": i.datetime,
                    "cloud_cover": i.cloud,
                    "assets": i.assets.iter().map(|a| a.key.as_str()).collect::<Vec<_>>().join(", "),
                },
            }))
        })
        .collect();
    serde_json::json!({"type": "FeatureCollection", "features": features})
}

#[cfg(test)]
mod tests {
    #[test]
    fn noted_parsing_counts_capped_and_invalid_items_and_assets() {
        use super::*;
        let origin = crate::address::Origin::named("https://public.example/search");
        let item = |id: usize| serde_json::json!({"type":"Feature","id":id.to_string(),"properties":{},"assets":{}});
        let features: Vec<_> = (0..MAX_ITEMS + 1).map(item).collect();
        let body = serde_json::json!({"features":features}).to_string();
        let parsed = parse_items_noted(body.as_bytes(), &origin).unwrap();
        assert_eq!(parsed.items.len(), MAX_ITEMS);
        assert_eq!(parsed.losses, ParseLosses { omitted_items: 1, ..Default::default() });
        let body = serde_json::json!({"features":[item(0),{"type":"Feature"},item(2)]}).to_string();
        let parsed = parse_items_noted(body.as_bytes(), &origin).unwrap();
        assert_eq!(parsed.items.len(), 2);
        assert_eq!(parsed.losses, ParseLosses { skipped_items: 1, ..Default::default() });
        let body = serde_json::json!({"features":[item(0),item(1),item(2)]}).to_string();
        assert!(parse_items_noted(body.as_bytes(), &origin).unwrap().losses.is_empty());

        let mut assets = serde_json::Map::new();
        assets.insert("000_bad".into(), serde_json::json!({"href":42}));
        for i in 0..MAX_ASSETS + 1 {
            assets.insert(format!("a{i:03}"), serde_json::json!({"href":format!("https://public.example/{i}.tif")}));
        }
        let mut feature = item(0);
        feature["assets"] = serde_json::Value::Object(assets);
        let parsed = parse_item_noted(feature.to_string().as_bytes(), &origin).unwrap();
        assert_eq!(parsed.item.assets.len(), MAX_ASSETS - 1);
        assert_eq!(parsed.losses, ParseLosses { skipped_assets: 1, omitted_assets: 2, ..Default::default() });
        let body = serde_json::json!({"features":[feature]}).to_string();
        let listed = parse_items_noted(body.as_bytes(), &origin).unwrap();
        assert_eq!(listed.losses, parsed.losses);
        assert_eq!(listed.items[0].losses, parsed.losses);
    }

    use super::*;

    #[test]
    fn bound_stac_api_catalog_and_assets_follow_only_same_origin_links() {
        let _turn = crate::cache::turn();
        let origin = "https://stac-bound.test";
        // A binding is authority only while its runtime owns it, so install a live one.
        let token = crate::logins::activate(origin, "test-owner", crate::logins::Method::Header("X-Key".into()), "secret", false).unwrap();
        let base = rustgis_data::login_address::bind(&token, origin, "https://stac-bound.test/catalog.json").unwrap();
        let document = br#"{"type":"Catalog","links":[
            {"rel":"child","href":"collection.json"},
            {"rel":"child","href":"https://other.test/collection.json"}]}"#;
        let children = catalog::parse_children(document, &base).unwrap();
        assert!(children.iter().any(|c| rustgis_data::login_address::parse(&c.url).unwrap().is_some()));
        assert!(children.iter().any(|c| c.url == "https://other.test/collection.json"));
        let item = br#"{"type":"Feature","id":"x","properties":{},"geometry":null,
            "assets":{"data":{"href":"data.tif","type":"image/tiff"}},
            "links":[{"rel":"self","href":"items/x.json"}]}"#;
        let item = parse_item(item, &base).unwrap();
        assert_eq!(rustgis_data::login_address::parse(&item.assets[0].href).unwrap().unwrap().binding, token);
        let api = api(Some(&rustgis_data::login_address::bind(&token, origin, "https://stac-bound.test/v1/search").unwrap())).unwrap();
        for url in [collections_url(&api), search_url(&api, &Search::default()).unwrap()] {
            assert_eq!(rustgis_data::login_address::parse(&url).unwrap().unwrap().binding, token);
        }
        for foreign in ["http://stac-bound.test/tile", "https://stac-bound.test:444/tile", "https://other.test/tile"] {
            assert_eq!(resolve(&base, foreign).as_deref(), Some(foreign));
        }
        crate::logins::deactivate(&token);
    }

    #[test]
    fn a_next_link_the_reach_refuses_is_reported_as_refused() {
        let page = br#"{"type":"FeatureCollection","features":[],"links":[{"rel":"next","href":"http://10.0.0.5/v1/search?page=2"}]}"#;
        // A public document's next page on the local network is refused: dropped, and said so.
        let public = crate::address::Origin::named("https://x.org/v1/search");
        assert!(next_refused(page, &public));
        assert_eq!(parse_items_from_origin(page, &public).unwrap().1, None);
        // The same link from a local API is followed, and nothing is refused.
        let local = crate::address::Origin::named("http://10.0.0.5/v1/search");
        assert!(!next_refused(page, &local));
        assert!(parse_items_from_origin(page, &local).unwrap().1.is_some());
        // No next link, nothing refused.
        assert!(!next_refused(b"{\"features\":[]}", &public));
    }

    #[test]
    fn api_of_a_linked_document() {
        // The address before /collections/.
        assert_eq!(api_of(b"{}", "https://x.org/v1/collections/s2/items/a").as_deref(), Some("https://x.org/v1"));
        // Else the root link (a static catalog's .json root is no API), else the parent collection's.
        let item = br#"{"links": [{"rel": "root", "href": "https://api.example.org/stac/v1/"}]}"#;
        assert_eq!(api_of(item, "https://cdn.example.org/items/a.json").as_deref(), Some("https://api.example.org/stac/v1"));
        let static_root = br#"{"links": [{"rel": "root", "href": "../catalog.json"},
            {"rel": "parent", "href": "https://api.example.org/v1/collections/s2"}]}"#;
        assert_eq!(api_of(static_root, "https://cdn.example.org/s2/a.json").as_deref(), Some("https://api.example.org/v1"));
        assert_eq!(api_of(br#"{"links": [{"rel": "root", "href": "catalog.json"}]}"#, "https://cdn.example.org/a.json"), None);
    }

    /// Items with these dates and cloud covers, as an API answers them.
    fn answered(rows: &[(&str, Option<f64>)]) -> Vec<Item> {
        let features: Vec<Value> = rows
            .iter()
            .enumerate()
            .map(|(n, (d, c))| {
                let mut props = serde_json::json!({"datetime": d});
                if let Some(c) = c {
                    props["eo:cloud_cover"] = serde_json::json!(c);
                }
                serde_json::json!({"type": "Feature", "id": format!("i{n}"), "bbox": [0, 0, 1, 1], "properties": props})
            })
            .collect();
        let body = serde_json::json!({"type": "FeatureCollection", "features": features}).to_string();
        parse_items(body.as_bytes(), "https://x.org/v1/search").unwrap().0
    }

    #[test]
    fn a_sort_the_api_ignored_shows_in_the_order_of_its_items() {
        let newest =
            answered(&[("2024-06-03T00:00:00Z", Some(9.0)), ("2024-06-02T00:00:00Z", Some(1.0)), ("2024-06-01T00:00:00Z", Some(5.0))]);
        assert_eq!(sort_followed(&newest, Some("-datetime")), Some(true));
        assert_eq!(sort_followed(&newest, Some("datetime")), Some(false));
        // Cloud cover goes the other way: 9, 1, 5 is in neither order.
        assert_eq!(sort_followed(&newest, Some("eo:cloud_cover")), Some(false));
        assert_eq!(sort_followed(&newest, Some("-eo:cloud_cover")), Some(false));
        let least =
            answered(&[("2024-06-03T00:00:00Z", Some(1.0)), ("2024-06-01T00:00:00Z", Some(1.0)), ("2024-06-02T00:00:00Z", Some(5.0))]);
        assert_eq!(sort_followed(&least, Some("eo:cloud_cover")), Some(true));
        // Nothing to tell by: no sort, another field, one item, no cloud covers, dates of other lengths.
        assert_eq!(sort_followed(&newest, None), None);
        assert_eq!(sort_followed(&newest, Some("")), None);
        assert_eq!(sort_followed(&newest, Some("platform")), None);
        assert_eq!(sort_followed(&newest, Some("bad sort!")), None);
        assert_eq!(sort_followed(&newest[..1], Some("-datetime")), None);
        assert_eq!(
            sort_followed(&answered(&[("2024-06-03T00:00:00Z", None), ("2024-06-01T00:00:00Z", None)]), Some("eo:cloud_cover")),
            None
        );
        assert_eq!(sort_followed(&answered(&[("2024-06-03", None), ("2024-06-01T00:00:00Z", None)]), Some("datetime")), None);
        assert_eq!(sort_followed(&[], Some("datetime")), None);
        // Dates that are not UTC are not compared as text: the same length is no proof of the same zone.
        let zones = answered(&[("2024-06-03T10:00:00+02:00", None), ("2024-06-03T06:00:00-05:00", None)]);
        assert_eq!(sort_followed(&zones, Some("-datetime")), None);
        assert_eq!(sort_followed(&zones, Some("datetime")), None);
        // The same instant written two ways is not out of order.
        let same = answered(&[("2024-06-01T00:00:00.0000Z", None), ("2024-06-01T00:00:00+00:00", None)]);
        assert_eq!(sort_followed(&same, Some("datetime")), None);
        // A lowercase `t` or a space for the separator sorts differently as text: not compared.
        let sep = answered(&[("2024-06-01t00:00:00Z", None), ("2024-06-01T01:00:00Z", None)]);
        assert_eq!(sort_followed(&sep, Some("datetime")), None);
        let space = answered(&[("2024-06-01 00:00:00Z", None), ("2024-06-01T01:00:00Z", None)]);
        assert_eq!(sort_followed(&space, Some("datetime")), None);
    }

    /// A sort whose order can't be checked is said so, and only when there is something to check:
    /// a sort asked for, two or more items, and the answer can't tell.
    #[test]
    fn a_sort_that_cannot_be_checked_is_told_apart_from_one_that_can() {
        let newest = answered(&[("2024-06-03T00:00:00Z", Some(9.0)), ("2024-06-02T00:00:00Z", Some(1.0))]);
        // In order, or visibly out of it: checked either way.
        assert!(!sort_unchecked(&newest, Some("-datetime")));
        assert!(!sort_unchecked(&newest, Some("datetime")));
        // No sort asked, or one that isn't a sort: nothing to say.
        assert!(!sort_unchecked(&newest, None));
        assert!(!sort_unchecked(&newest, Some(" ")));
        assert!(!sort_unchecked(&newest, Some("bad sort!")));
        // A field that isn't compared, dates in other zones, no cloud covers: asked, not known.
        assert!(sort_unchecked(&newest, Some("platform")));
        let zones = answered(&[("2024-06-03T10:00:00+02:00", None), ("2024-06-03T06:00:00-05:00", None)]);
        assert!(sort_unchecked(&zones, Some("-datetime")));
        let bare = answered(&[("2024-06-03T00:00:00Z", None), ("2024-06-01T00:00:00Z", None)]);
        assert!(sort_unchecked(&bare, Some("eo:cloud_cover")));
        // One item is in order whatever the sort, and no items have no order.
        assert!(!sort_unchecked(&zones[..1], Some("-datetime")));
        assert!(!sort_unchecked(&[], Some("-datetime")));
    }

    /// An item with a null `datetime` carries its `start_datetime` as its date, which the API did
    /// not sort by: a correctly sorted answer with one is not called out of order.
    #[test]
    fn a_range_item_with_no_datetime_is_not_compared_by_its_start() {
        let features = serde_json::json!([
            {"type": "Feature", "id": "a", "bbox": [0, 0, 1, 1], "properties": {"datetime": "2024-06-03T00:00:00Z"}},
            {"type": "Feature", "id": "b", "bbox": [0, 0, 1, 1], "properties": {"datetime": null, "start_datetime": "2024-06-05T00:00:00Z"}},
        ]);
        let body = serde_json::json!({"type": "FeatureCollection", "features": features}).to_string();
        let items = parse_items(body.as_bytes(), "https://x.org/v1/search").unwrap().0;
        assert_eq!(items[1].datetime, "2024-06-05T00:00:00Z");
        assert!(items[0].own_datetime && !items[1].own_datetime);
        // Newest first by `datetime`: the API may have put the null one last. Can't be told.
        assert_eq!(sort_followed(&items, Some("-datetime")), None);
        // Items that all have their own date are still checked.
        let own = answered(&[("2024-06-03T00:00:00Z", None), ("2024-06-05T00:00:00Z", None)]);
        assert_eq!(sort_followed(&own, Some("-datetime")), Some(false));
    }

    #[test]
    fn deep_footprints_saturate() {
        // Many arrays nested too deep: counted as too many, never wrapped to a small number.
        let deep = serde_json::json!([[[[[[[1]]]]]]]);
        let g = serde_json::json!({"type": "Polygon", "coordinates": vec![deep; 8]});
        assert_eq!(footprint_size(&g), usize::MAX);
    }

    #[test]
    fn requests() {
        assert_eq!(api(None).unwrap(), EARTH_SEARCH);
        assert_eq!(api(Some(" https://x.org/stac/v1/search?x=1 ")).unwrap(), "https://x.org/stac/v1");
        assert_eq!(api(Some("https://x.org/stac/collections/")).unwrap(), "https://x.org/stac");
        assert!(api(Some("file:///etc")).is_err() && api(Some("http://169.254.169.254/")).is_err());
        let s = Search {
            collections: vec!["sentinel-2-l2a".into(), " ".into()],
            bbox: Some([7.0, 46.0, 7.1, 46.1]),
            datetime: Some("2024-06-01/2024-06-30".into()),
            limit: 999,
            max_cloud: Some(20.0),
            sortby: None,
            intersects: None,
        };
        let u = search_url("https://x.org/v1", &s).unwrap();
        assert_eq!(
            u,
            "https://x.org/v1/search?limit=200&collections=sentinel-2-l2a&bbox=7,46,7.1,46.1&datetime=2024-06-01T00%3A00%3A00Z%2F2024-06-30T23%3A59%3A59Z&query=%7B%22eo%3Acloud_cover%22%3A%7B%22lte%22%3A20%7D%7D"
        );
        // A shape replaces the box, in the query and in the body.
        let shape = rustgis_data::Geometry::Point(rustgis_geom::Coord::new(7.5, 46.5));
        let with_shape = Search { intersects: Some(shape.clone()), sortby: Some("-datetime".into()), max_cloud: Some(10.0), ..s.clone() };
        let u = search_url("https://x.org/v1", &with_shape).unwrap();
        assert!(u.contains("intersects=%7B%22coordinates%22%3A%5B7.5%2C46.5%5D%2C%22type%22%3A%22Point%22%7D"), "{u}");
        assert!(!u.contains("bbox="), "{u}");
        let body = search_body(&with_shape).unwrap();
        assert_eq!(body["intersects"], serde_json::json!({"type": "Point", "coordinates": [7.5, 46.5]}));
        assert!(body.get("bbox").is_none());
        assert_eq!(body["sortby"], serde_json::json!([{"field": "properties.datetime", "direction": "desc"}]));
        assert_eq!(body["query"], serde_json::json!({"eo:cloud_cover": {"lte": 10.0}}));
        assert_eq!(body["limit"], 200);
        assert_eq!(search_body(&s).unwrap()["bbox"], serde_json::json!([7.0, 46.0, 7.1, 46.1]));
        assert_eq!(search_post_url("https://x.org/v1"), "https://x.org/v1/search");
        // A long shape goes in a body, not in a web address; one off the globe goes nowhere.
        let long = rustgis_data::Geometry::MultiPoint((0..2000).map(|i| rustgis_geom::Coord::new(f64::from(i) / 100.0, 1.0)).collect());
        let long = Search { intersects: Some(long), ..Default::default() };
        assert!(search_url("https://x.org/v1", &long).is_err());
        assert!(search_body(&long).is_ok());
        let off = Search { intersects: Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(500.0, 0.0))), ..Default::default() };
        assert!(search_url("https://x.org/v1", &off).is_err() && search_body(&off).is_err());
        let sorted = |by: &str| search_url("https://x.org/v1", &Search { sortby: Some(by.into()), ..Default::default() });
        assert!(sorted("eo:cloud_cover").unwrap().ends_with("&sortby=%2Bproperties.eo%3Acloud_cover"));
        assert!(sorted("-datetime").unwrap().ends_with("&sortby=-properties.datetime"));
        assert!(sorted("a&b=c").is_err() && sorted("-").is_err());
        assert_eq!(datetime("2024-06-01").unwrap(), "2024-06-01T00:00:00Z/2024-06-01T23:59:59Z");
        assert_eq!(datetime("2024-06-01/..").unwrap(), "2024-06-01T00:00:00Z/..");
        assert!(datetime("yesterday").is_err());
        assert!(search_url("https://x.org", &Search { bbox: Some([0.0, 50.0, 1.0, 40.0]), ..Default::default() }).is_err());
    }

    /// What an API has and didn't send is said by its total, or else by a next page (#6560).
    #[test]
    fn a_collections_page_says_what_the_server_did_not_send() {
        let next = serde_json::json!([{"rel": "self", "href": "x"}, {"rel": "next", "href": "https://x.org/collections?page=2"}]);
        for (answer, unsent, more) in [
            (serde_json::json!({}), 0, false),
            (serde_json::json!({"links": [{"rel": "root", "href": "x"}]}), 0, false),
            (serde_json::json!({"links": next}), 0, true),
            (serde_json::json!({"links": next, "numberMatched": 443}), 441, false),
            (serde_json::json!({"numberMatched": 3}), 1, false),
            (serde_json::json!({"context": {"matched": 9}}), 7, false),
            // The total is what was sent, entries without an id included: a next page would be empty.
            (serde_json::json!({"links": next, "numberMatched": 2}), 0, false),
            // A total below what was sent, or that is no count, says nothing.
            (serde_json::json!({"links": next, "numberMatched": 1}), 0, true),
            (serde_json::json!({"numberMatched": 0}), 0, false),
            (serde_json::json!({"links": next, "numberMatched": "many"}), 0, true),
        ] {
            let mut body = answer.clone();
            body["collections"] = serde_json::json!([{"id": "a"}, {"title": "no id"}]);
            let listing = parse_collections(body.to_string().as_bytes()).unwrap();
            assert_eq!((listing.unsent, listing.more, listing.skipped, listing.omitted), (unsent, more, 1, 0), "{answer}");
        }
    }

    #[test]
    fn answers() {
        let cols =
            br#"{"collections": [{"id": "sentinel-2-l2a", "title": "Sentinel-2 Level-2A"}, {"title": "no id"}, {"id": "cop-dem-glo-30"}]}"#;
        let listing = parse_collections(cols).unwrap();
        assert_eq!((listing.skipped, listing.omitted), (1, 0));
        let c = listing.collections;
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].id.as_str(), c[0].title.as_str()), ("sentinel-2-l2a", "Sentinel-2 Level-2A"));
        assert!(parse_collections(b"[]").is_err() && parse_collections(b"<html>").is_err());
        // An entry without an id takes no place in the list, and one past the limit counts as without an id.
        for (past, unnamed) in [(0, 0), (0, 3), (1, 0), (500, 3)] {
            let mut entries: Vec<Value> = (0..MAX_COLLECTIONS + past).map(|i| serde_json::json!({"id": format!("c{i}")})).collect();
            for at in [0, MAX_COLLECTIONS / 2, entries.len() + 2].into_iter().take(unnamed) {
                entries.insert(at, serde_json::json!({"title": "no id", "id": 7}));
            }
            let listing = parse_collections(serde_json::json!({"collections": entries}).to_string().as_bytes()).unwrap();
            assert_eq!((listing.collections.len(), listing.skipped, listing.omitted), (MAX_COLLECTIONS, unnamed, past));
            assert_eq!(listing.collections[MAX_COLLECTIONS - 1].id, format!("c{}", MAX_COLLECTIONS - 1));
        }
        // An id given again is the same collection: listed once, and not left out when it is past the limit.
        let mut entries: Vec<Value> = (0..MAX_COLLECTIONS).map(|i| serde_json::json!({"id": format!("c{i}")})).collect();
        entries.insert(1, serde_json::json!({"id": "c0", "title": "again"}));
        entries.push(serde_json::json!({"id": "c1"}));
        let listing = parse_collections(serde_json::json!({"collections": entries}).to_string().as_bytes()).unwrap();
        assert!(!listing.truncated() && listing.collections.len() == MAX_COLLECTIONS, "{} {}", listing.collections.len(), listing.omitted);
        let page = br#"{"type": "FeatureCollection", "features": [
            {"type": "Feature", "id": "S2A_1", "collection": "sentinel-2-l2a", "bbox": [7, 46, 8, 47],
             "geometry": {"type": "Polygon", "coordinates": [[[7, 46], [8, 46], [8, 47], [7, 47], [7, 46]]]},
             "properties": {"datetime": "2024-06-02T10:30:00Z", "eo:cloud_cover": 3.5},
             "links": [{"rel": "self", "href": "/v1/collections/sentinel-2-l2a/items/S2A_1"}],
             "assets": {"visual": {"href": "https://data.org/S2A_1/TCI.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized", "roles": ["visual"]},
                        "thumbnail": {"href": "./thumb.jpg", "type": "image/jpeg", "roles": ["thumbnail"]},
                        "b04": {"href": "s3://bucket/B04.tif", "type": "image/tiff; application=geotiff", "roles": ["data"]}}},
            {"type": "Feature", "id": "bad", "bbox": [0, 95, 1, 96], "properties": {}},
            {"type": "Nope", "id": "x"}],
            "links": [{"rel": "next", "href": "https://x.org/v1/search?token=abc"}]}"#;
        let (items, next) = parse_items(page, "https://x.org/v1/search?limit=2").unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(next.as_deref(), Some("https://x.org/v1/search?token=abc"));
        assert_eq!(parse_matched(page), None);
        // A POST link is no address (`parse_items` drops it) but still says there is more.
        let post = br#"{"features": [], "links": [{"rel": "next", "method": "POST", "href": "https://x.org/v1/search", "body": {}}]}"#;
        assert_eq!(parse_items(post, "https://x.org/v1/search").unwrap().1, None);
        assert!(has_next(post) && has_next(page));
        assert!(!has_next(br#"{"features": [], "links": [{"rel": "self", "href": "https://x.org/"}]}"#));
        assert!(!has_next(br#"{"features": []}"#) && !has_next(b"nope"));
        assert_eq!(parse_matched(br#"{"numberMatched": 1234}"#), Some(1234));
        assert_eq!(parse_matched(br#"{"context": {"matched": 7}}"#), Some(7));
        assert_eq!(parse_matched(br#"{"numberMatched": -1}"#), None);
        let i = &items[0];
        assert_eq!((i.datetime.as_str(), i.cloud, i.bbox), ("2024-06-02T10:30:00Z", Some(3.5), Some([7.0, 46.0, 8.0, 47.0])));
        assert_eq!(i.url.as_deref(), Some("https://x.org/v1/collections/sentinel-2-l2a/items/S2A_1"));
        assert_eq!(
            i.assets.iter().find(|a| a.key == "thumbnail").unwrap().href,
            "https://x.org/v1/collections/sentinel-2-l2a/items/thumb.jpg"
        );
        assert_eq!(items[1].bbox, None, "a bbox off the globe is dropped");
        // The asset added: the one named, else visual; an s3:// address is kept (fetched through
        // the S3 connection serving its bucket, or anonymously from AWS).
        assert_eq!(i.asset_href(None).unwrap().0, "visual");
        // The thumbnail: by key, a picture on the web.
        assert_eq!(i.thumbnail().unwrap().key, "thumbnail");
        assert!(items[1].thumbnail().is_none());
        assert_eq!(i.properties.as_ref().unwrap()["eo:cloud_cover"], 3.5);
        assert_eq!(i.asset_href(Some("b04")).unwrap().1, "s3://bucket/B04.tif");
        assert!(i.asset_href(Some("nope")).unwrap_err().contains("visual"));
        let mut pc = i.clone();
        pc.assets = vec![Asset {
            key: "B04".into(),
            href: "https://sentinel2l2a01.blob.core.windows.net/sentinel2-l2/B04.tif".into(),
            media_type: String::new(),
            roles: vec![],
            title: String::new(),
            scale: None,
            offset: None,
            nodata: None,
            invalid: Vec::new(),
            codes_unread: false,
            bands: Vec::new(),
            bands_cut: false,
            je_unread: false,
            lists_unread: false,
            declared_bands: 0,
        }];
        // A Planetary Computer asset is added after signing it with its container's token.
        let (_, href) = pc.asset_href(None).unwrap();
        assert!(needs_signing(&href, true));
        assert_eq!(sas_token_url(&href).unwrap(), "https://planetarycomputer.microsoft.com/api/sas/v1/token/sentinel2l2a01/sentinel2-l2");
        let token =
            parse_sas(br#"{"msft:expiry": "2026-10-13T14:00:00Z", "token": "st=2026&se=2026&sp=rl&sv=2024&sr=c&sig=a%2Bb%3D"}"#).unwrap();
        let signed = sign(&href, &token);
        assert_eq!(
            signed,
            "https://sentinel2l2a01.blob.core.windows.net/sentinel2-l2/B04.tif?st=2026&se=2026&sp=rl&sv=2024&sr=c&sig=a%2Bb%3D"
        );
        assert!(!needs_signing(&signed, true) && !needs_signing("https://data.org/x.tif", true));
        assert!(needs_signing("https://a.blob.core.windows.net/c/x.tif?mysig=1", true));
        // Tokens that aren't a plain query, and addresses that aren't a storage container's.
        for bad in [&br#"{"token": "sig=x\"<script>"}"#[..], br#"{"token": "st=1"}"#, b"[]", b"<html>"] {
            assert!(parse_sas(bad).is_err());
        }
        assert!(sas_token_url("https://evil.org/x.blob.core.windows.net/c/x.tif").is_err());
        let error = sas_token_url("https://a.blob.core.windows.net/?token=hidden unescaped hidden").unwrap_err();
        let error = rustgis_data::diagnostics::redact(&error);
        assert!(error.contains("not an Azure Blob Storage address") && !error.contains("hidden"), "{error}");
        remember_token("k", "sig=1");
        assert_eq!(cached_token("k").as_deref(), Some("sig=1"));
        // A web item can't point into the local network.
        let mut local = i.clone();
        local.assets[2].href = "http://192.168.1.2/x.tif".into();
        assert!(local.asset_href(Some("visual")).is_err());
        // Written out and read back.
        let again = item_from_json(&item_json(i), i.origin.as_deref()).unwrap();
        assert_eq!(&again, i);
        // A date read from start_datetime is written out too.
        let ranged = serde_json::json!({"type": "Feature", "id": "r", "properties": {"start_datetime": "2024-01-01T00:00:00Z", "eo:cloud_cover": null}});
        let r = item_from_json(&ranged, None).unwrap();
        let out = item_json(&r);
        // Only the date and cloud cover, unless every property is asked for.
        assert_eq!(item_json(i)["properties"].as_object().map(|p| p.len()), Some(2));
        let mut wide = i.clone();
        wide.properties = Some(serde_json::json!({"gsd": 10, "platform": "sentinel-2a"}));
        assert_eq!(item_json_with(&wide, true)["properties"]["platform"], "sentinel-2a");
        assert!(item_json(&wide)["properties"].get("platform").is_none());
        assert_eq!(out["properties"]["datetime"], "2024-01-01T00:00:00Z");
        assert_eq!(item_from_json(&out, None).unwrap().datetime, r.datetime);
        assert_eq!(footprints_geojson(&items)["features"].as_array().unwrap().len(), 1);
        assert!(parse_items(b"{}", "https://x.org").is_err());
    }

    #[test]
    fn azure_assets_are_signed_only_for_items_from_the_planetary_computer() {
        let pc = "https://planetarycomputer.microsoft.com/api/stac/v1";
        assert_eq!(pc, PLANETARY_COMPUTER);
        assert_eq!(pc, format!("https://{PC_HOST}{PC_API_PATH}"));
        for yes in [
            pc,
            "https://planetarycomputer.microsoft.com/api/stac/v1/",
            "HTTPS://PlanetaryComputer.Microsoft.com/api/stac/V1/search?x=1",
            "  https://planetarycomputer.microsoft.com/api/stac/v1#a ",
            "https://planetarycomputer.microsoft.com:443/api/stac/v1/collections/c/items/a",
            "https://PLANETARYCOMPUTER.microsoft.com:443/api/stac/v1?x",
        ] {
            assert!(is_planetary_computer(yes), "{yes}");
        }
        let junk = "a".repeat(1_000_000);
        for no in [
            "https://stac.overturemaps.org/2026-11-18.0/addresses/address/00000/00000.json",
            "https://planetarycomputer.microsoft.com.evil.org/api/stac/v1",
            "https://planetarycomputer.microsoft.com/api/stac/v1evil",
            "https://planetarycomputer.microsoft.com/api/stac/v1@evil.org",
            "http://planetarycomputer.microsoft.com/api/stac/v1",
            "https://planetarycomputer.microsoft.com:8443/api/stac/v1",
            "https://planetarycomputer.microsoft.com:/api/stac/v1",
            "https://planetarycomputer.microsoft.com:443@evil.org/api/stac/v1",
            "https://evil.org@planetarycomputer.microsoft.com/api/stac/v1",
            "https://planetarycomputer.microsoft.com",
            "https://planetarycomputer.microsoft.com/api/stac",
            "https://planetarycomputer.microsoft.com?/api/stac/v1",
            "",
            "é",
            junk.as_str(),
        ] {
            assert!(!is_planetary_computer(no), "{}", no.chars().take(80).collect::<String>());
        }
        // The same unsigned Azure address: signed for the Planetary Computer's items, read as it is for any other.
        let azure = "https://overturemapswestus2.blob.core.windows.net/release/2026-11-18.0/a.parquet";
        assert!(needs_signing(azure, true) && !needs_signing(azure, false));
        assert!(!needs_signing("https://a.blob.core.windows.net/c/x.tif?sig=1", true) && !needs_signing("https://data.org/x.tif", true));
        assert_eq!(sign_blocking(azure, false).as_deref(), Ok(azure), "no token is asked for");
        // An item's source: where it was fetched from, else (an item given whole) its own link.
        let item = |links: &str| {
            serde_json::json!({"type": "Feature", "id": "a", "links": [{"rel": "self", "href": links}],
                "assets": {"d": {"href": azure, "type": "application/vnd.apache.parquet"}}})
        };
        let from = |v: &Value, origin: Option<&str>| item_from_json(v, origin).unwrap();
        assert!(from(&item(&format!("{pc}/collections/c/items/a")), Some(&format!("{pc}/search"))).signs_with_planetary_computer());
        // A self link can't make an item the Planetary Computer's when it was fetched elsewhere.
        assert!(
            !from(&item(&format!("{pc}/collections/c/items/a")), Some("https://stac.example.org/search")).signs_with_planetary_computer()
        );
        assert!(from(&item(&format!("{pc}/collections/c/items/a")), None).signs_with_planetary_computer());
        assert!(!from(&item("https://stac.example.org/items/a"), None).signs_with_planetary_computer());
        // Written out and read back (`stac.search` to `stac.addAsset`).
        let pc_item = from(&item(&format!("{pc}/collections/c/items/a")), Some(&format!("{pc}/search")));
        assert!(item_from_json(&item_json(&pc_item), None).unwrap().signs_with_planetary_computer());
        // An item fetched from the Planetary Computer without a `self` link keeps its source through `item_json` (stac.search to stac.addAsset).
        let no_self =
            serde_json::json!({"type": "Feature", "id": "a", "assets": {"d": {"href": azure, "type": "application/vnd.apache.parquet"}}});
        let fetched = from(&no_self, Some(&format!("{pc}/search")));
        assert!(fetched.signs_with_planetary_computer() && fetched.url.is_none());
        assert!(item_from_json(&item_json(&fetched), None).unwrap().signs_with_planetary_computer());
        // A self link claiming the API on an item fetched elsewhere doesn't survive `item_json`: read back with no
        // fetch address it would sign (stac.search to stac.addAsset).
        let hostile = from(&item(&format!("{pc}/collections/c/items/a")), Some("https://stac.example.org/search"));
        assert!(hostile.url.as_deref().is_some_and(is_planetary_computer) && !hostile.signs_with_planetary_computer());
        let written = item_json(&hostile);
        assert!(!item_from_json(&written, None).unwrap().signs_with_planetary_computer(), "{written}");
        // ...and an item of another catalog gains no source by it.
        let other = from(&no_self, Some("https://stac.example.org/search"));
        assert!(!item_from_json(&item_json(&other), None).unwrap().signs_with_planetary_computer());
        assert!(item_json(&other)["links"].as_array().is_some_and(Vec::is_empty));
        // An item given whole with only a `root` link to the API (the issue's own condition), a port or not; a root elsewhere is nothing.
        let rooted = |root: &str| {
            let mut v = no_self.clone();
            v["links"] = serde_json::json!([{"rel": "root", "href": root}]);
            from(&v, None).signs_with_planetary_computer()
        };
        assert!(rooted(pc) && rooted(&format!("{pc}/")) && rooted("https://planetarycomputer.microsoft.com:443/api/stac/v1"));
        assert!(!rooted("https://stac.example.org/v1") && !rooted(&format!("{pc}evil")) && !rooted("/api/stac/v1"));
        // Fetched from elsewhere, a root link claiming the API changes nothing (the fetch address wins).
        let mut claims = no_self.clone();
        claims["links"] = serde_json::json!([{"rel": "root", "href": pc}]);
        assert!(!from(&claims, Some("https://stac.example.org/search")).signs_with_planetary_computer());
    }

    #[test]
    fn assets_are_judged_by_where_items_came_from() {
        let f = |self_link: &str, href: &str| {
            serde_json::json!({"type": "Feature", "id": "a", "links": [{"rel": "self", "href": self_link}],
                "assets": {"visual": {"href": href, "type": "image/tiff; application=geotiff"}}})
        };
        // A web answer's own self link can't make a local asset trusted.
        let v = f("http://192.168.1.2/item.json", "http://192.168.1.2/x.tif");
        let i = item_from_json(&v, Some("https://stac.example.org/search")).unwrap();
        assert!(i.asset_href(None).is_err());
        // Fetched from a local server, its local assets are fine.
        let i = item_from_json(&v, Some("http://192.168.1.2/search")).unwrap();
        assert!(i.asset_href(None).is_ok());
        // An item given whole: public assets only, and nothing relative to resolve against.
        let i = item_from_json(&f("item.json", "http://127.0.0.1/x.tif"), None).unwrap();
        assert!(i.url.is_none() && i.asset_href(None).is_err());
        let i = item_from_json(&f("item.json", "https://data.example.org/x.tif"), None).unwrap();
        assert!(i.asset_href(None).is_ok());
        assert!(item_from_json(&f("item.json", "x.tif"), None).unwrap().assets.is_empty());
        // A self address past the 2,000-byte text limit is not kept, and the item says so.
        for n in [3000, 100_000] {
            let long = format!("https://stac.example.org/items/{}", "a".repeat(n));
            let i = item_from_json(&f(&long, "https://data.example.org/x.tif"), None).unwrap();
            assert!(i.url.is_none() && i.url_too_long, "{n}");
        }
        assert!(!item_from_json(&f("item.json", "https://data.example.org/x.tif"), None).unwrap().url_too_long);
        // Dates: each side a date, a date and time, or open.
        for good in ["2024-06-01", "2024-06-01/2024-06-30", "2024-06-01/..", "../2024-06-30", "2024-06-01T10:00:00Z/.."] {
            assert!(datetime(good).is_ok(), "{good}");
        }
        for bad in ["2024-06-01 2024-06-30", "--/--", "2024", "a/b", "2024-06-01/2024-06-30/2024-07-01", "/"] {
            assert!(datetime(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn relative_addresses() {
        assert_eq!(resolve("https://x.org/a/b/item.json", "../c/d.tif").as_deref(), Some("https://x.org/a/c/d.tif"));
        assert_eq!(resolve("https://x.org/a/b/", "./d.tif").as_deref(), Some("https://x.org/a/b/d.tif"));
        assert_eq!(resolve("https://x.org/a/b", "/d.tif").as_deref(), Some("https://x.org/d.tif"));
        assert_eq!(resolve("https://x.org/a", "//y.org/d.tif").as_deref(), Some("https://y.org/d.tif"));
        assert_eq!(resolve("https://x.org/a", "s3://b/k").as_deref(), Some("s3://b/k"));
        assert_eq!(resolve("https://x.org/a", ""), None);
        // RFC 3986 query/fragment links, scheme detection, and authority boundary on `?` and `#`.
        assert_eq!(resolve("https://api.example/v1/search", "?token=page2").as_deref(), Some("https://api.example/v1/search?token=page2"));
        assert_eq!(
            resolve("https://api.example/v1/search?limit=10", "?next=https://other.example/x").as_deref(),
            Some("https://api.example/v1/search?next=https://other.example/x")
        );
        assert_eq!(
            resolve("https://api.example/v1/search?limit=10#old", "#new").as_deref(),
            Some("https://api.example/v1/search?limit=10#new")
        );
        assert_eq!(resolve("https://stac.example?f=json", "/items/1").as_deref(), Some("https://stac.example/items/1"));
        assert_eq!(resolve("https://stac.example?f=json", "items/1").as_deref(), Some("https://stac.example/items/1"));
        assert_eq!(resolve("https://x.org/a/b", "rel/https://not-a-scheme").as_deref(), Some("https://x.org/a/rel/https://not-a-scheme"));
    }

    /// JAXA Earth's codes for a failed retrieval: read whole, or the asset says they weren't.
    #[test]
    fn retrieval_error_codes_are_read_whole_or_said_unread() {
        let with = |codes: serde_json::Value| {
            let v = serde_json::json!({"type": "Feature", "id": "t", "properties": {"datetime": "2024-01-01T00:00:00Z"},
                "assets": {"V": {"href": "https://x.org/v.tiff", "je:rasters": {"dn": {"error": codes}}}}});
            item_from_json(&v, None).unwrap().assets
        };
        let read = |codes: serde_json::Value| with(codes).pop().map(|a| (a.invalid, a.codes_unread)).unwrap();
        assert_eq!(read(serde_json::json!([5, 6.5])), (vec![5.0, 6.5], false));
        assert_eq!(read(serde_json::json!(null)), (vec![], true), "named but not a list");
        // A code that isn't a number, or more than are kept, would be read as a value: the asset
        // stays (a search shows it) but says its codes weren't read.
        assert_eq!(read(serde_json::json!([5, "x"])), (vec![], true));
        assert!(read(serde_json::json!((0..=MAX_INVALID).collect::<Vec<_>>())).1);
        assert_eq!(read(serde_json::json!((0..MAX_INVALID).collect::<Vec<_>>())).0.len(), MAX_INVALID);
    }

    /// A data cube's tile and a band's scale (#559): the grid codes catalogs use, and
    /// `raster:bands` before `eo:bands`.
    #[test]
    fn tiles_and_band_scales() {
        let p = |v: Value| tile_of(&v);
        assert_eq!(p(serde_json::json!({"grid:code": "MGRS-32TLS"})).as_deref(), Some("MGRS-32TLS"));
        assert_eq!(p(serde_json::json!({"s2:mgrs_tile": "32TLS"})).as_deref(), Some("32TLS"));
        assert_eq!(p(serde_json::json!({"bdc:tiles": ["020019"]})).as_deref(), Some("020019"));
        assert_eq!(p(serde_json::json!({"landsat:wrs_path": "220", "landsat:wrs_row": 71})).as_deref(), Some("220/71"));
        assert_eq!(p(serde_json::json!({"platform": "sentinel-2a"})), None);
        // The MGRS extension: the square alone repeats from zone to zone, so it is never the tile.
        let square = |zone: &str| serde_json::json!({"mgrs:utm_zone": zone, "mgrs:latitude_band": "T", "mgrs:grid_square": "LS"});
        assert_eq!(p(square("32")).as_deref(), Some("32TLS"));
        assert_eq!(p(square("33")).as_deref(), Some("33TLS"));
        assert_eq!(p(serde_json::json!({"mgrs:grid_square": "LS"})), None);
        // An empty code doesn't hide the next one.
        assert_eq!(p(serde_json::json!({"grid:code": "", "bdc:tiles": ["020019"]})).as_deref(), Some("020019"));
        let a = serde_json::json!({"raster:bands": [{"scale": 0.0001, "offset": -0.1}], "eo:bands": [{"scale": 2.0}]});
        assert_eq!((band_number(&a, "scale"), band_number(&a, "offset")), (Some(0.0001), Some(-0.1)));
        assert_eq!(band_number(&serde_json::json!({"eo:bands": [{"scale": 0.0001}]}), "scale"), Some(0.0001));
        assert_eq!(band_number(&serde_json::json!({"type": "image/tiff"}), "scale"), None);
        // STAC 1.1's unified `bands`, with the raster terms bare or prefixed (as `item_json` writes them).
        assert_eq!(band_number(&serde_json::json!({"bands": [{"raster:scale": 0.5, "raster:offset": 2.0}]}), "scale"), Some(0.5));
        assert_eq!(band_number(&serde_json::json!({"bands": [{"raster:scale": 0.5, "raster:offset": 2.0}]}), "offset"), Some(2.0));
        assert_eq!(band_number(&serde_json::json!({"bands": [{"scale": 0.25}]}), "scale"), Some(0.25));
        // Numbers shared on the asset (STAC 1.1), for a band list that gives none: what `stac.addAsset` scales by.
        let shared = serde_json::json!({"raster:scale": 0.0001, "raster:offset": -0.1, "bands": [{"eo:common_name": "red"}]});
        assert_eq!((band_number(&shared, "scale"), band_number(&shared, "offset")), (Some(0.0001), Some(-0.1)));
        assert_eq!(band_number(&serde_json::json!({"raster:bands": [{"nodata": -3000.0}]}), "nodata"), Some(-3000.0));
    }
}
