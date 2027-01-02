//! STAC: an API's collections, a search for items (with their footprints as a layer), and adding
//! an item's asset by its web address.

use rustgis_data::loss::LossCode;
use serde_json::{Value, json};

use super::{b, f, ps};
use crate::render::rustgis_tiles::s3;
use crate::render::rustgis_tiles::stac::{self, Item, Search, area};
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("stac.collections", "List STAC Collections", "Home › Add › Web Data › STAC Search", collections).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network))
            .view()
            // Refused when no thread can be had, as stac.search is.
            .scoped_read(crate::ScopedRead::SearchArea).read_ahead(LISTING, true, collections_ahead).opens(open_login)
            .params(r#"{"url"?: "a STAC API (default: Earth Search, https://earth-search.aws.element84.com/v1; Planetary Computer: https://planetarycomputer.microsoft.com/api/stac/v1), or a static catalog's catalog.json or collection.json (its child catalogs and collections are listed)", "connection"?: "as service.add: the saved web-service connection whose login the request uses", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)}"#),
        C::new("stac.search", "STAC Search", "Home › Add › Web Data › STAC Search", search).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network))
            // Refused when no thread can be had: run here, its requests would hold the window (60 s each).
            .scoped_read(crate::ScopedRead::SearchArea).read_ahead(SEARCHING, true, search_ahead).opens(open_login)
            // A script's line is asked by the script's worker ([`Ahead`]), unless it would send a login.
            .on_a_copy(crate::OnACopy::Yes).params(
            r#"{"url"?: "a STAC API (default: Earth Search), or a static catalog's catalog.json or collection.json (walked from there, at most 400 documents)", "collections"?: id | [ids] (APIs), "bbox"?: [west, south, east, north] | "view" (the map's extent), "intersects"?: GeoJSON (a geometry, a feature or a collection of features, as stac.area returns) | "selection" (the selected features of "layer"): the search area, which replaces bbox; only the highest dimension present is kept (polygons, then lines, then points) and what is left out is reported, "layer"?: the layer (name or id) whose selection "selection" uses (default the active layer), "buffer"?: the distance to widen an intersects point or line into a polygon (default 0), "unit"?: "Meters" | "Feet" | "Kilometers" | "Miles" (the buffer's unit, default Meters), "datetime"?: "2024-06-01" | "2024-06-01/2024-06-30", "limit"?: 1–200 (default 10), "maxCloud"?: percent, "sortby"?: "eo:cloud_cover" | "-datetime" (APIs that sort), "phase"?: "pre" | "post" (static catalogs of events), "properties"?: bool (every property of each item, not only its date and cloud cover; default false), "footprints"?: bool (adds the items' footprints as a layer, default true), "connection"?: "as service.add: the saved web-service connection whose login the request uses", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)}"#,
        ),
        C::new("stac.addFootprints", "Add STAC Footprints", "Home › Add › Web Data › STAC Search", add_footprints_cmd).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"footprints": GeoJSON FeatureCollection (items' footprints, as STAC Search finds them), "name"?: text}"#),
        C::new("stac.addCube", "Add STAC Data Cube", "Home › Add › Web Data › STAC Search", add_cube).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).params(
            r#"{"url"?: a STAC API (default: Earth Search), or the collection.json of a static collection laid out by date (JAXA Earth's), "collection": id, "asset": key (a band, such as NDVI), "bbox"?: [west, south, east, north] | "view" (default: the map's extent), "start", "end": dates, "maxCloud"?: percent, "range"?: [low, high] (the values shown from black to white, in the asset's own units after its raster:bands scale and offset, the same for every date and tile; default: each file's 2nd–98th percentile) | "auto" (one range for every date and tile, the 2nd–98th percentiles of a sample: the newest file of up to four tiles, read at an overview), "name"?: text, "attribution"?: text, at most 500 characters (the credit its tile layers show, as in tiles.add), "connection"?: "as service.add: the saved web-service connection whose login the request uses", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → a tile layer per tile of the grid the items cover, each a file per date following the time slider, which turns on over their dates when it is off (desktop)"#,
        )
        .read_ahead(ADDING_CUBE, true, cube_ahead)
        .opens(open_cube_login),
        C::new("stac.addAsset", "Add STAC Asset", "Home › Add › Web Data › STAC Search", add_asset).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network))
            .scoped_read(crate::ScopedRead::SearchArea).read_ahead(READING_ITEM, true, asset_ahead).opens(open_item_login).params(
            r#"{"item": a STAC item (as stac.search returns it) | "url": an item's address (Planetary Computer assets are signed), "asset"?: key (default: visual, else the first GeoTIFF, else the first data asset), "name"?: text, "connection"?: "as service.add", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)}"#,
        ),
    ]
}

fn request_api(s: &mut Session, p: &Value) -> Result<String, String> {
    let bound = crate::service_logins::request_params(s, p)?;
    let api = stac::api(ps(bound.as_ref(), "url"))?;
    let connection = ps(bound.as_ref(), "connection");
    // Asked anonymously, no saved login is looked for: prepared ahead, it isn't in an anonymous scope yet.
    if connection.is_none_or(|c| c.trim().is_empty()) && super::asks_anonymous(p) {
        return Ok(crate::render::rustgis_tiles::logins::inner(&api).to_string());
    }
    crate::service_logins::request(s, connection, &api)
}

/// The search a command describes (`view` is the map's current extent).
pub fn search_params(s: &Session, p: &Value) -> Result<Search, String> {
    let collections = match p.get("collections") {
        Some(Value::String(c)) => c.split(',').map(|c| c.trim().to_string()).filter(|c| !c.is_empty()).collect(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let bbox = match p.get("bbox") {
        Some(Value::String(v)) if v.trim().eq_ignore_ascii_case("view") => Some(view(s)?),
        Some(v @ Value::Array(_)) => {
            // Four numbers, every one: `[10, 45, 11, 46, "extra"]` is refused, not read without its last.
            let n: Option<Vec<f64>> = v.as_array().map(|a| a.iter().map(Value::as_f64).collect()).unwrap_or_default();
            match n.as_deref() {
                Some([w, south, e, n]) => Some([*w, *south, *e, *n]),
                _ => return Err("bbox is [west, south, east, north], or \"view\"".into()),
            }
        }
        None | Some(Value::Null) if b(p, "view").unwrap_or(false) => Some(view(s)?),
        None | Some(Value::Null) => None,
        // Anything else ("nowhere", a number) is refused rather than read as no area at all.
        Some(_) => return Err("bbox is [west, south, east, north], or \"view\"".into()),
    };
    Ok(Search {
        collections,
        bbox,
        datetime: ps(p, "datetime").map(str::to_string),
        limit: f(p, "limit").map(|l| l.clamp(1.0, stac::MAX_ITEMS as f64) as usize).unwrap_or(10),
        max_cloud: f(p, "maxCloud"),
        sortby: ps(p, "sortby").map(str::to_string),
        intersects: None,
    })
}

/// The map's extent in longitude/latitude, within the globe.
pub fn view(s: &Session) -> Result<[f64; 4], String> {
    let e = super::workspace::view_extent(s);
    if e.is_empty() {
        return Err("the map's extent isn't known; give bbox".into());
    }
    Ok([e.min_x.max(-180.0), e.min_y.max(-90.0), e.max_x.min(180.0), e.max_y.min(90.0)])
}

/// `stac.addFootprints`: the footprints the app found (a GeoJSON FeatureCollection) as a layer,
/// through the command so the change is undoable like any other.
fn add_footprints_cmd(s: &mut Session, p: &Value) -> CmdResult {
    let fc = p.get("footprints").ok_or("footprints is a GeoJSON FeatureCollection")?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("STAC footprints");
    match add_collection(s, fc, name)? {
        Some(id) => Ok(serde_json::json!({"layer": id})),
        None => Err("no footprints to add".into()),
    }
}

pub(crate) fn add_collection(s: &mut Session, fc: &Value, name: &str) -> Result<Option<u32>, String> {
    Ok(collection_dataset(fc, name)?.map(|ds| add_outlines(s, ds)))
}

/// A GeoJSON FeatureCollection's rows, for a layer called `name`; `None` when it has no features.
fn collection_dataset(fc: &Value, name: &str) -> Result<Option<rustgis_data::Dataset>, String> {
    if fc["features"].as_array().is_none_or(Vec::is_empty) {
        return Ok(None);
    }
    let text = fc.to_string();
    if text.len() > 64 << 20 {
        return Err("the footprints are too large".into());
    }
    rustgis_data::io::read_geojson(&text, name).map(|(ds, _)| Some(ds)).map_err(|e| e.to_string())
}

fn add_outlines(s: &mut Session, ds: rustgis_data::Dataset) -> u32 {
    let id = super::layer::add_dataset(s, ds);
    // Outlines over a faint fill, so the map (and the scenes added later) show through.
    if let Some(l) = s.map_mut().layer_mut(id)
        && let rustgis_map::Renderer::Single(sym) = &mut l.renderer
    {
        let [r, g, b, _] = sym.fill.0;
        sym.fill = rustgis_map::Rgba::new(r, g, b, 25);
        sym.stroke = rustgis_map::Rgba::new(r, g, b, 255);
        sym.stroke_width = 1.5;
    }
    id
}

pub(super) fn collections(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        request_api(s, p)?;
        Err("in the web app, browse STAC with Home › Add › Web Data › STAC Search".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let listed = match super::reads::take::<Result<Listed, String>>(s, LISTING) {
            Some(read) => {
                // Read again only so that one that isn't true or false is said by the command, once.
                let _ = b(p, "anonymous");
                read?
            }
            // Nothing was read ahead: the command line, Python and a standalone MCP server have no window to
            // hold. A line of a desktop script does, on the window's thread and without Cancel, as its
            // read-ahead doesn't cover it yet (#6442).
            None => ListAsk::of(s, p)?.read()?,
        };
        Ok(listed.say(s))
    }
}

/// The answer of `stac.collections`, at most as long as a listing may be, and what to warn of.
struct Listed {
    out: Value,
    links: CatalogLosses,
}

impl Listed {
    /// What `bytes`, the document `api` lists itself with, holds. It takes as long as the document is large.
    fn parse(api: &str, bytes: &[u8], origin: &crate::render::rustgis_tiles::address::Origin) -> Result<Listed, String> {
        if stac::catalog::is_static(api) {
            let listing = stac::catalog::parse_children_noted(bytes, origin)?;
            let truncated = listing.refused > 0 || listing.omitted > 0 || listing.skipped > 0;
            let links =
                CatalogLosses { refused: listing.refused, skipped: listing.skipped, omitted: listing.omitted, ..Default::default() };
            let c = listing.links;
            let mut out = json!({"count": c.len(), "static": true, "collections": c.iter().map(|c| json!({"id": c.url, "title": c.title})).collect::<Vec<_>>()});
            if truncated {
                out["truncated"] = json!(true);
            }
            return Ok(Listed { out, links });
        }
        let listing = stac::parse_collections(bytes)?;
        let (truncated, links) = (listing.truncated(), CatalogLosses::of_api(&listing));
        let c = listing.collections;
        let mut out = json!({"count": c.len(), "collections": c.iter().map(|c| json!({"id": c.id, "title": c.title})).collect::<Vec<_>>()});
        if truncated {
            out["truncated"] = json!(true);
        }
        Ok(Listed { out, links })
    }

    fn say(self, s: &mut Session) -> Value {
        self.links.say(s);
        self.out
    }
}

/// What `stac.collections` is called while it reads on a thread of its own, and the key it takes the read by.
const LISTING: &str = "List STAC Collections";

/// The document that lists an API's collections or a static catalog's children, taken from the session before
/// it is read.
#[cfg(not(target_arch = "wasm32"))]
struct ListAsk {
    api: String,
    /// The document's address, as it is fetched.
    fetch_url: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl ListAsk {
    fn of(s: &mut Session, p: &Value) -> Result<ListAsk, String> {
        let api = request_api(s, p)?;
        let url = if stac::catalog::is_static(&api) {
            crate::render::rustgis_tiles::address::check(&api, None)?;
            api.clone()
        } else {
            stac::collections_url(&api)
        };
        let fetch_url = crate::service_logins::fetch_url(s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true), &url);
        Ok(ListAsk { api, fetch_url })
    }

    /// One request, which Cancel doesn't interrupt, and its answer parsed, during which Cancel is looked at.
    fn read(&self) -> Result<Listed, String> {
        let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
        check()?;
        let fetched = crate::render::rustgis_tiles::cache::download_blocking_with_origin(&self.fetch_url)?;
        check()?;
        let listed = Listed::parse(&self.api, &fetched.bytes, &fetched.origin.without_anonymous())?;
        check()?;
        Ok(listed)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn collections_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let asked = ListAsk::of(s, p)?;
    Ok(Some(super::reads::ahead(LISTING, LISTING.into(), move || asked.read())).into())
}

#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as collections_ahead, no_read as asset_ahead};

pub(super) fn collections_json(s: &mut Session, api: &str, bytes: &[u8]) -> CmdResult {
    Listed::parse(api, bytes, &crate::render::rustgis_tiles::address::Origin::named(api)).map(|listed| listed.say(s))
}

/// Links a static catalog left out, and collections an API's list did. Keep the counts until the command lands, separate
/// from the search API's warnings about sorting and pagination.
#[derive(Clone, Default)]
pub(super) struct CatalogLosses {
    pub refused: usize,
    pub skipped: usize,
    pub omitted: usize,
    pub unusable_nodes: usize,
    /// Collections of an API without an id.
    pub unnamed_collections: usize,
    /// Collections of an API past the listing limit.
    pub omitted_collections: usize,
    /// Collections an API says it has and didn't send.
    pub unsent_collections: usize,
    /// Whether an API has another page of collections, without saying how many.
    pub more_collections: bool,
}

impl CatalogLosses {
    /// What the list of an API's collections leaves out.
    pub(super) fn of_api(listing: &stac::CollectionListing) -> CatalogLosses {
        CatalogLosses {
            unnamed_collections: listing.skipped,
            omitted_collections: listing.omitted,
            unsent_collections: listing.unsent,
            more_collections: listing.more,
            ..Default::default()
        }
    }

    pub(super) fn say(self, s: &mut Session) {
        let mut say = |code, n: usize, one, many| {
            s.notify_counted(Some(code), if n == 1 { one } else { many }, u32::try_from(n).unwrap_or(u32::MAX));
        };
        say(
            LossCode::DroppedCatalogLink,
            self.refused,
            "{n} catalog link was refused by the document's network reach",
            "{n} catalog links were refused by the document's network reach",
        );
        say(
            LossCode::DroppedCatalogLink,
            self.skipped,
            "{n} catalog link was left out because its address is missing, invalid or not HTTP(S)",
            "{n} catalog links were left out because their addresses are missing, invalid or not HTTP(S)",
        );
        say(
            LossCode::DroppedOverLimit,
            self.omitted,
            "{n} catalog link was left out because the listing limit was reached",
            "{n} catalog links were left out because the listing limit was reached",
        );
        say(
            LossCode::DroppedCatalogLink,
            self.unusable_nodes,
            "{n} catalog link was left out because its node address is too long or contains control characters",
            "{n} catalog links were left out because their node addresses are too long or contain control characters",
        );
        say(
            LossCode::DroppedCollection,
            self.unnamed_collections,
            "{n} collection was left out because it has no id",
            "{n} collections were left out because they have no id",
        );
        say(
            LossCode::DroppedOverLimit,
            self.omitted_collections,
            "{n} collection was left out because the listing limit was reached",
            "{n} collections were left out because the listing limit was reached",
        );
        say(
            LossCode::DroppedOverLimit,
            self.unsent_collections,
            "{n} collection was left out because the server sent only the first page of its list",
            "{n} collections were left out because the server sent only the first page of its list",
        );
        if self.more_collections {
            let text =
                "Some collections were left out because the server sent only the first page of its list, without saying how many there are";
            s.notify_loss(LossCode::DroppedOverLimit, crate::notice_text::NoticeText::term(text));
        }
    }
}

/// The search `p` describes, limited to the shape it names (`intersects`, widened by `buffer`),
/// which replaces its bbox.
pub fn search_with_area(s: &mut Session, p: &Value) -> Result<(Search, Option<area::Area>), String> {
    let mut search = search_params(s, p)?;
    let area = super::stac_area::from_params(s, p)?;
    if let Some(a) = &area {
        within(&mut search, a);
    }
    say_unused(s, p, area.is_some());
    Ok((search, area))
}

/// `search` over `area`, which replaces its extent.
fn within(search: &mut Search, area: &area::Area) {
    search.bbox = None;
    search.intersects = Some(area.geometry.clone());
}

/// Says which of an extent and a buffer given isn't used: an extent beside a search area (`shaped`),
/// or a buffer without one.
fn say_unused(s: &mut Session, p: &Value, shaped: bool) {
    if shaped {
        if super::stac_area::names_bbox(p) {
            s.warn("bbox (or view) is not used: the search area replaces it");
        }
    } else if p.get("buffer").is_some_and(|b| !b.is_null()) {
        s.warn("buffer is not used: it widens the search area (intersects), and none was given");
    }
}

/// Says what a search's request cuts or moves without the caller asking: collections past the most
/// a search names (`tiles::MOST_COLLECTIONS`), a `limit` past the most items a page holds, and a
/// `limit` or `maxCloud` moved to the nearest bound. `stac.search` and `stac.exportScript` both say
/// it, so a script and the pane's own search tell the same of the same request.
pub(super) fn say_cuts(s: &mut Session, p: &Value, search: &Search) {
    let named = search.collections.iter().filter(|c| !c.trim().is_empty()).count();
    let kept = named.min(stac::MOST_COLLECTIONS);
    s.notify_counted(
        Some(rustgis_data::loss::LossCode::DroppedOverLimit),
        "{n} collection(s) past the first 50 are left out of the search (a search asks at most 50)",
        u32::try_from(named - kept).unwrap_or(u32::MAX),
    );
    let asked = f(p, "limit").unwrap_or(0.0);
    if asked > stac::MAX_ITEMS as f64 {
        s.notify_counted(
            Some(rustgis_data::loss::LossCode::DroppedOverLimit),
            "{n} item(s) past the most a search returns (200) are left out of the search's limit",
            u32::try_from((asked - stac::MAX_ITEMS as f64) as u64).unwrap_or(u32::MAX),
        );
    }
    // Moved to the nearest bound, which loses no data: said, but not as a loss.
    if let Some(limit) = f(p, "limit").filter(|l| *l < 1.0) {
        s.warn(format!("limit {limit} is below 1: the search asks for 1"));
    }
    if let Some(cloud) = f(p, "maxCloud").filter(|c| !(0.0..=100.0).contains(c)) {
        s.warn(format!("maxCloud {cloud} is outside 0 to 100: the search asks for the nearest of them"));
    }
}

/// What `stac.search` is called while it reads on a thread of its own, and the key it takes the read by.
const SEARCHING: &str = "STAC Search";

fn search(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let api = request_api(s, p)?;
        if stac::catalog::is_static(&api) {
            crate::render::rustgis_tiles::address::check(&api, None)?;
        }
        search_with_area(s, p)?;
        Err("in the web app, search STAC with Home › Add › Web Data › STAC Search".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let read = match super::reads::take::<Result<SearchRead, String>>(s, SEARCHING) {
            Some(read) => read?,
            None => read_for_line(s, p)?,
        };
        read.land(s, p)
    }
}

/// The searches a script's worker made for its lines, in order, for the run that lands to take
/// instead of asking again on the window's thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum Ahead {
    Recording {
        answers: Vec<Answered>,
        /// The servers the run's session has a saved login for ([`login_origins`]), which the worker's
        /// copy is given no other word of: a search of one is left to the run.
        ///
        /// [`login_origins`]: crate::service_logins::login_origins
        logins: Vec<String>,
    },
    Taking(std::collections::VecDeque<Answered>),
}

/// A search as it was asked and what it read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Answered = (SearchKey, Result<SearchRead, String>);

/// What makes one search's answer another's: everything read of the session as it is asked.
#[cfg(not(target_arch = "wasm32"))]
#[derive(PartialEq)]
pub(crate) struct SearchKey {
    api: String,
    search: Search,
    area: Option<super::stac_area::Asked>,
    phase: Option<String>,
    session_anonymous: bool,
    flags: Flags,
}

/// The read of a search run as a command: the worker's when it asked this same one, else made here.
/// From the first that differs, the rest are made here too.
#[cfg(not(target_arch = "wasm32"))]
fn read_for_line(s: &mut Session, p: &Value) -> Result<SearchRead, String> {
    let asked = SearchAsk::of(s, p)?;
    if s.searches_ahead.is_none() {
        return asked.read();
    }
    let key = asked.key();
    if let Some(Ahead::Taking(answers)) = &mut s.searches_ahead {
        match answers.pop_front() {
            Some((made, read)) if made == key => return read,
            _ => s.searches_ahead = None,
        }
    }
    let read = asked.read();
    if let Some(Ahead::Recording { answers, .. }) = &mut s.searches_ahead {
        answers.push((key, read.clone()));
    }
    read
}

/// Whether a script's `stac.search` line would send a login, or read with credentials kept here.
/// A script's worker is given neither, so such a line is asked where the script runs, on the window's
/// thread and without Cancel (#6442).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn sends_login(s: &Session, p: &Value) -> bool {
    if ps(p, "connection").is_some_and(|c| !c.trim().is_empty()) {
        return true;
    }
    // An address the command refuses asks nothing.
    let Ok(api) = stac::api(ps(p, "url")) else { return false };
    if !api.starts_with("http://") && !api.starts_with("https://") {
        return true;
    }
    if s.web_logins.is_anonymous() || super::asks_anonymous(p) {
        return false;
    }
    let left_to_the_run = match &s.searches_ahead {
        Some(Ahead::Recording { logins, .. }) => crate::service_logins::address_origin(&api).is_some_and(|o| logins.contains(&o)),
        _ => false,
    };
    left_to_the_run || crate::service_logins::may_carry_login(s, &api)
}

/// Opens the login a search or a data cube sends, as its request would, before the accounts it is bound to are recorded.
pub(super) fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
    request_api(s, p).map(drop)
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_open as open_cube_login;
/// `stac.addCube`'s: the browser refuses it, so opens nothing for it.
#[cfg(not(target_arch = "wasm32"))]
use open_login as open_cube_login;

/// A search read ahead on a thread, with Cancel, its area made there too: of the login, extent and
/// selection there are as it is asked. Why it can't be asked is kept for the command to say, so that a
/// request that waited doesn't look at a later selection instead.
#[cfg(not(target_arch = "wasm32"))]
fn search_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    use super::reads::{Preparation, Ready, ahead};
    Ok(match SearchAsk::of(s, p) {
        Ok(asked) => Some(ahead(SEARCHING, SEARCHING.into(), move || asked.read())).into(),
        Err(why) => {
            let value = Box::new(Err::<SearchRead, String>(why));
            Preparation { ready: Some(Ready { key: SEARCHING.into(), value }), ..Default::default() }
        }
    })
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as search_ahead;

/// A search `stac.search` makes, taken from the session before anything is read.
#[cfg(not(target_arch = "wasm32"))]
struct SearchAsk {
    api: String,
    search: Search,
    area: Option<super::stac_area::Asked>,
    phase: Option<String>,
    /// The session itself sends no login.
    session_anonymous: bool,
    flags: Flags,
}

/// The true/false values a search reads as it is asked.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, PartialEq)]
struct Flags {
    anonymous: bool,
    /// Every property of each item is given.
    properties: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Flags {
    fn of(p: &Value, session_anonymous: bool) -> Flags {
        Flags { anonymous: session_anonymous || b(p, "anonymous") == Some(true), properties: b(p, "properties").unwrap_or(false) }
    }
}

/// A search's answer, to be said and added to the map.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(crate) struct SearchRead {
    search: Search,
    /// The API was asked, not a static catalog walked.
    by_api: bool,
    session_anonymous: bool,
    area: Option<super::stac_area::Made>,
    /// `None` when there was no area to search with, which `area` says why.
    found: Option<Result<Found, String>>,
}

/// What a search found: its items, the command's answer, and what to warn of.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct Found {
    /// The items' footprints, made once: a script's worker and the run that lands add the same rows,
    /// so the tools the worker ran after the search are taken too.
    footprints: Result<Option<rustgis_data::Dataset>, String>,
    out: Value,
    said: Vec<String>,
    links: CatalogLosses,
}

#[cfg(not(target_arch = "wasm32"))]
impl SearchAsk {
    fn of(s: &mut Session, p: &Value) -> Result<SearchAsk, String> {
        let api = request_api(s, p)?;
        if stac::catalog::is_static(&api) {
            crate::render::rustgis_tiles::address::check(&api, None)?;
        }
        let session_anonymous = s.web_logins.is_anonymous();
        Ok(SearchAsk {
            api,
            search: search_params(s, p)?,
            area: super::stac_area::Asked::of_search(s, p)?,
            phase: ps(p, "phase").map(str::to_string),
            session_anonymous,
            flags: Flags::of(p, session_anonymous),
        })
    }

    fn key(&self) -> SearchKey {
        SearchKey {
            api: self.api.clone(),
            search: self.search.clone(),
            area: self.area.clone(),
            phase: self.phase.clone(),
            session_anonymous: self.session_anonymous,
            flags: self.flags,
        }
    }

    /// Makes the area and searches with it, waiting for each request; Cancel is looked at between them.
    fn read(self) -> Result<SearchRead, String> {
        let SearchAsk { api, mut search, area, phase, session_anonymous, flags } = self;
        let Flags { anonymous, properties } = flags;
        let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
        let by_api = !stac::catalog::is_static(&api);
        let area = area.map(super::stac_area::Asked::make);
        check()?;
        let found = match area.as_ref().map(super::stac_area::Made::area) {
            Some(None) => None,
            made => {
                if let Some(a) = made.flatten() {
                    within(&mut search, a);
                }
                Some(if by_api {
                    ask_api(&api, &search, anonymous, properties)
                } else {
                    walk_catalog(&api, &search, phase.as_deref(), anonymous, properties)
                })
            }
        };
        check()?;
        Ok(SearchRead { search, by_api, session_anonymous, area, found })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl SearchRead {
    fn land(self, s: &mut Session, p: &Value) -> CmdResult {
        let SearchRead { search, by_api, session_anonymous, area, found } = self;
        // Read again only so that one that isn't true or false is said by the command, once: what
        // was read as the search was asked is said by nothing (#1600).
        let _ = Flags::of(p, session_anonymous);
        if p.get("bbox").is_none_or(Value::is_null) {
            b(p, "view");
        }
        let area = area.map(|made| super::stac_area::landed(s, made)).transpose()?;
        say_unused(s, p, area.is_some());
        if by_api {
            say_cuts(s, p, &search);
        }
        let Found { footprints, mut out, said, links } = found.ok_or("the search area could not be made")??;
        for note in said {
            s.warn(note);
        }
        links.say(s);
        if let Some(a) = &area {
            out["intersects"] = area::to_geojson(&a.geometry);
        }
        if b(p, "footprints").unwrap_or(true)
            && let Some(rows) = footprints?
        {
            let id = add_outlines(s, rows);
            out["layer"] = json!(id);
            if let Some(e) = s.map().layer(id).map(|l| l.extent()) {
                s.zoom_to(&e);
            }
        }
        Ok(out)
    }
}

/// The first page of an API's answer to `search`.
#[cfg(not(target_arch = "wasm32"))]
fn ask_api(api: &str, search: &Search, anonymous: bool, properties: bool) -> Result<Found, String> {
    // A shape goes in the body of a POST, which has no limit that matters; a server that
    // refuses it is asked again in the query, when the shape is short enough for one.
    let (fetched, posted) = if search.intersects.is_some() {
        let post = crate::service_logins::fetch_url(anonymous, &stac::search_post_url(api));
        let body = stac::search_body(search)?.to_string();
        match crate::render::rustgis_tiles::cache::post_json_named_blocking_with_origin(&post, &body) {
            Ok(fetched) => (fetched, true),
            Err(e) => {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                let url = crate::service_logins::fetch_url(anonymous, &stac::search_url(api, search).map_err(|_| e.clone())?);
                // The POST's error is said, unless asking again by address says the network's
                // cause (#4972): then the server wasn't reached either way.
                let got = crate::render::rustgis_tiles::cache::download_blocking_with_origin(&url);
                let network = |again: &str| {
                    use rustgis_data::error::ErrorCode;
                    matches!(ErrorCode::from_message(again), Some(ErrorCode::NetworkTimeout | ErrorCode::NetworkUnreachable))
                };
                (got.map_err(|again| if network(&again) { again } else { e })?, false)
            }
        }
    } else {
        let url = crate::service_logins::fetch_url(anonymous, &stac::search_url(api, search)?);
        (crate::render::rustgis_tiles::cache::download_blocking_with_origin(&url)?, false)
    };
    let bytes = fetched.bytes;
    // Read anonymously, its links resolve against the plain address.
    let origin = fetched.origin.without_anonymous();
    let (items, next) = stac::parse_items_from_origin(&bytes, &origin)?;
    let mut said = Vec::new();
    // A POST's next link is a request with a body, which is not an address to give back.
    let next = if posted {
        // `parse_items` drops a POST link, so the answer itself says whether there are more.
        let more = stac::has_next(&bytes) || stac::parse_matched(&bytes).is_some_and(|m| m > items.len() as u64);
        if more {
            said.push(format!("more items meet the search area than the {} loaded: raise limit or narrow the search", items.len()));
        }
        None
    } else {
        // `parse_items` drops a next link the reach refuses: said, so the missing page isn't taken for none.
        if stac::next_refused(&bytes, &origin) {
            said.push(
                "the answer's next page link is refused (it points where this search may not read), so only this page is loaded".into(),
            );
        }
        next
    };
    // An API without the sort extension may ignore a sort instead of refusing it.
    said.extend(sort_ignored(&items, search.sortby.as_deref()).or_else(|| sort_unchecked(&items, search.sortby.as_deref())));
    let out = json!({"count": items.len(), "items": items_json(&items, properties), "next": next});
    Ok(Found { footprints: footprints_of(&items), out, said, links: CatalogLosses::default() })
}

#[cfg(not(target_arch = "wasm32"))]
fn footprints_of(items: &[Item]) -> Result<Option<rustgis_data::Dataset>, String> {
    collection_dataset(&stac::footprints_geojson(items), "STAC footprints")
}

/// The items as the command answers them, with every property when `all`.
#[cfg(not(target_arch = "wasm32"))]
fn items_json(items: &[Item], all: bool) -> Vec<Value> {
    items.iter().map(|i| stac::item_json_with(i, all)).collect()
}

/// What to warn when the items an API answered are visibly not in the order asked for (an API
/// without the sort extension may ignore a sort rather than refuse it); none when they are in
/// order or it can't be told. Only the desktop searches here (the web app searches from its pane).
#[cfg(not(target_arch = "wasm32"))]
fn sort_ignored(items: &[Item], sortby: Option<&str>) -> Option<String> {
    (stac::sort_followed(items, sortby) == Some(false)).then(|| {
        format!(
            "sortby {} was not followed: the items are not in that order, so this API may not sort (its first {} items are shown in its own order)",
            sortby.unwrap_or("").trim(),
            items.len()
        )
    })
}

/// What to say when a sort was asked for and the items can't show whether the API followed it
/// (the sort is on a field that isn't compared, or the dates can't be compared): the order is
/// the API's, and not known to be the one asked for.
#[cfg(not(target_arch = "wasm32"))]
fn sort_unchecked(items: &[Item], sortby: Option<&str>) -> Option<String> {
    stac::sort_unchecked(items, sortby).then(|| {
        format!(
            "sortby {} could not be checked: the items' order can't be told, so it is not known whether this API sorted them",
            sortby.unwrap_or("").trim()
        )
    })
}

/// A search of a static catalog: a walk from its document (`root`), keeping the items that match.
#[cfg(not(target_arch = "wasm32"))]
fn walk_catalog(root: &str, search: &Search, phase: Option<&str>, anonymous: bool, properties: bool) -> Result<Found, String> {
    // A static catalog has no search: it is walked in its own order, and its nodes are its
    // collections.
    let mut ignored = Vec::new();
    if search.sortby.as_deref().is_some_and(|b| !b.trim().is_empty()) {
        ignored.push("sortby");
    }
    if !search.collections.is_empty() {
        ignored.push("collections");
    }
    let filter = stac::catalog::Filter::from_search(search, phase)?;
    let walk = stac::catalog::walk_blocking_with(root, filter, search.limit, anonymous);
    // A walk stopped partway isn't an answer.
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let complete = walk.complete();
    let (read, failed) = (walk.reads, walk.failed);
    let (refused, skipped) = (walk.refused(), walk.skipped());
    let items = walk.into_items();
    let mut out = json!({"count": items.len(), "items": items_json(&items, properties),
        "complete": complete, "read": read, "failed": failed, "refused": refused, "skipped": skipped});
    if !ignored.is_empty() {
        out["note"] = json!(format!(
            "{} ignored: a static catalog is walked in its own order (the first items found that match, then sorted by date); give a collection's collection.json as url",
            ignored.join(" and ")
        ));
    }
    Ok(Found { footprints: footprints_of(&items), out, said: Vec::new(), links: CatalogLosses { refused, skipped, ..Default::default() } })
}

/// The item a command names: given whole, or by its address.
pub(super) fn item(p: &Value, anonymous: bool) -> Result<Item, String> {
    if let Some(v) = p.get("item").filter(|v| v.is_object()) {
        // Given whole (by the assistant or a plugin, maybe from another answer): it came from no
        // address, so its assets may only be public web addresses.
        return stac::item_from_json(v, None).ok_or_else(|| "item isn't a STAC item".to_string());
    }
    let url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("give item (a STAC item) or url (an item's address)")?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (url, anonymous);
        Err("in the web app, add STAC assets with Home › Add › Web Data › STAC Search".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let fetch_url = crate::service_logins::fetch_url(anonymous, url);
        item_downloaded(crate::render::rustgis_tiles::cache::download_blocking_fetched(&fetch_url)?, url)
    }
}

/// Revalidates the item at its fresh transport-observed origin, including any redirects.
#[cfg(not(target_arch = "wasm32"))]
fn item_downloaded(fetched: crate::render::rustgis_tiles::cache::Fetched, requested: &str) -> Result<Item, String> {
    // Read anonymously, its assets resolve against the plain address.
    let mut item = stac::parse_item_from_origin(&fetched.bytes, &fetched.origin.clone().without_anonymous())?;
    item.url.get_or_insert_with(|| requested.to_string());
    Ok(item)
}

/// What `stac.addAsset` is called while it reads on a thread of its own, and the key it takes the read by.
const READING_ITEM: &str = "Add STAC Asset";

/// An item's asset to add: the item, and the asset's key and address, signed if it needs it.
struct AssetRead {
    item: Item,
    key: String,
    href: String,
}

impl AssetRead {
    /// Reads the item `p` names and signs its asset's address. Each asks for at most one document, which
    /// Cancel doesn't interrupt; it is looked at between them.
    fn of(p: &Value, anonymous: bool) -> Result<AssetRead, String> {
        let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
        check()?;
        let item = item(p, anonymous)?;
        let (key, href) = item.asset_href(ps(p, "asset"))?;
        check()?;
        // A Planetary Computer asset is read with its storage container's token; the same Azure
        // address from any other API or catalog is read as it is.
        #[cfg(not(target_arch = "wasm32"))]
        let href = stac::sign_blocking(&href, item.signs_with_planetary_computer())?;
        check()?;
        Ok(AssetRead { item, key, href })
    }
}

/// Opens the login an item is read with, before the accounts its read is bound to are recorded.
fn open_item_login(s: &mut Session, p: &Value) -> Result<(), String> {
    crate::service_logins::request_params(s, p).map(drop)
}

/// The item read and its asset's address signed on a thread, with Cancel. The asset's own file is added
/// as the command lands: left to the app, or downloaded there for an agent ([`add_asset`]).
#[cfg(not(target_arch = "wasm32"))]
fn asset_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let p = crate::service_logins::request_params(s, p)?.into_owned();
    let anonymous = s.web_logins.is_anonymous() || b(&p, "anonymous") == Some(true);
    Ok(Some(super::reads::ahead(READING_ITEM, READING_ITEM.into(), move || AssetRead::of(&p, anonymous))).into())
}

fn add_asset(s: &mut Session, p: &Value) -> CmdResult {
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    #[cfg(not(target_arch = "wasm32"))]
    let read = super::reads::take::<Result<AssetRead, String>>(s, READING_ITEM);
    #[cfg(target_arch = "wasm32")]
    let read: Option<Result<AssetRead, String>> = None;
    let ahead = read.is_some();
    // Not read ahead, the item is read here, for the same callers as `collections`' list: a desktop script's
    // line holds the window for it (#6442).
    let AssetRead { item: i, key, href } = read.unwrap_or_else(|| AssetRead::of(p, anonymous))?;
    // Codes for a failed retrieval (JAXA Earth's `dn.error`), which a data cube skips but a
    // single file draws as values: of the asset `asset_href` picked, by the same selector.
    let codes = i.pick(ps(p, "asset")).ok().map(|a| (a.invalid.clone(), a.codes_unread)).unwrap_or_default();
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| format!("{} {key}", i.id));
    let mut add = json!({"url": href, "name": name});
    // This value comes from the freshly fetched item (or a conservative JSON parser), never a caller's reach claim.
    if i.origin_reach == crate::render::rustgis_tiles::address::Reach::Forbidden {
        return Err("this STAC item's origin is forbidden from fetching assets".into());
    }
    if i.origin_reach == crate::render::rustgis_tiles::address::Reach::Public {
        add["fromDocument"] = json!(true);
    }
    if let Some(connection) = p.get("connection") {
        add["connection"] = connection.clone();
    }
    if b(p, "anonymous") == Some(true) {
        add["anonymous"] = json!(true);
    }
    // A read that lands leaves the file to the app, off the frame. An agent is answered with the layer
    // added, not that it is coming, so its file is downloaded here, as `layer.addUrl` does for it.
    let left = s.leave_downloads;
    s.leave_downloads = left && !(ahead && s.policy_agent());
    let added = super::layer::add_url(s, &add);
    s.leave_downloads = left;
    let added = added?;
    match codes {
        (_, true) => s.warn(format!(
            "{name}: its metadata's codes for a failed retrieval (je:rasters dn.error) couldn't be read whole (not a list of numbers, or too many), so the map draws any such codes in the file as values"
        )),
        (invalid, false) if !invalid.is_empty() => {
            // The first few, large ones (a float's lowest, -3.4e38) in exponent form.
            const SHOWN: usize = 5;
            let code = |v: &f64| if v.abs() >= 1e6 { format!("{v:e}") } else { v.to_string() };
            let mut listed = invalid.iter().take(SHOWN).map(code).collect::<Vec<_>>().join(", ");
            if invalid.len() > SHOWN {
                listed.push_str(&format!(" and {} more", invalid.len() - SHOWN));
            }
            s.warn(format!(
                "{name}: its metadata marks failed retrievals with {} code(s) ({listed}), which the map draws as values",
                invalid.len()
            ));
        }
        _ => {}
    }
    Ok(added)
}

/// The most items a data cube on the time slider takes (its search is paged up to this).
pub const MAX_CUBE_ITEMS: usize = 2000;
/// The most items a trend or a summary over a STAC collection takes (`cube.trend`, `cube.reduce`)
/// where only a shell waits on it ([`Session::long_runs`]): their reads are bounded by their
/// cells and dates (pieces, pairs), not their files, so a state's four MODIS tiles over 25 years
/// (2,304) fit. In the app, which waits for the search with no Cancel, and in Python, they take
/// [`MAX_CUBE_ITEMS`].
pub const MAX_SERIES_ITEMS: usize = 10_000;
/// The most pages of a search a data cube reads, whatever they hold.
pub const MAX_CUBE_PAGES: usize = 100;

/// A STAC collection's band as files: by grid tile, then by day, the address of the first item's
/// asset found (the search's order) and whether it came from a public `s3://` asset (#5906), with
/// the asset's scale and offset. What `stac.addCube` adds as tile layers and `cube.trend` reads as
/// a data cube (#559, #579).
pub struct CubeFiles {
    pub tiles: std::collections::BTreeMap<String, std::collections::BTreeMap<i64, (String, bool)>>,
    /// The first asset's (scale, offset), from `raster:bands` or `eo:bands`.
    pub scale: Option<(f64, f64)>,
    /// Each file's own (scale, offset), by its address: a trend reads each date's values as its
    /// own metadata says to (#579).
    pub scales: std::collections::HashMap<String, (f64, f64)>,
    /// Each file's stored values that aren't values, from its asset's metadata, where it names
    /// them (MODIS NDVI's -3000 at the Brazil Data Cube, JAXA Earth's codes for a failed
    /// retrieval), skipped as the file's own header no-data is.
    pub nodata: std::collections::HashMap<String, Vec<f64>>,
    /// The items found, and those left out (no date, or no such asset).
    pub items: usize,
    pub without: usize,
    /// Whether any item names its grid tile (otherwise each footprint counts as one).
    pub named_tiles: bool,
    /// Items left out because their tile and day already had a file.
    pub duplicates: usize,
    /// Whether the assets' scale or offset differ from the first one's.
    pub scales_differ: bool,
    /// Files whose metadata names codes for a failed retrieval (JAXA Earth's `dn.error`).
    pub coded: usize,
    /// Each file's mask, the same item's quality asset (with its public `s3://` flag), with the
    /// values its metadata says aren't values, by the file's tile and day (one item each): only
    /// when a mask is asked for (`cube.reduce`'s `"mask"`).
    pub masks: std::collections::HashMap<(String, i64), (String, bool, Vec<f64>)>,
    /// Each file's item's other bands, in the order asked, by the file's tile and day: only when
    /// several are asked for (`cube.reduce`'s `"assets"`).
    pub bands: std::collections::HashMap<(String, i64), Vec<Band>>,
    pub collection: String,
    pub asset: String,
}

/// One of an item's other bands: its address, whether it stays anonymous (public `s3://` or an
/// anonymous cube), (scale, offset), and the stored values its metadata says aren't values.
pub type Band = (String, bool, (f64, f64), Vec<f64>);

/// The first moment after a period given as a year (`"2024"`) or a month (`"2024-03"`), so an
/// end given so takes all of it; `None` for a date (an end on that day) or anything else.
pub(crate) fn period_after(v: &Value) -> Option<f64> {
    let given = v.as_str().map_or_else(|| v.to_string(), |s| s.trim().to_string());
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let next = match given.split_once('-') {
        None if given.len() == 4 && digits(&given) => given.parse::<i32>().ok().map(|y| format!("{}-01-01", y + 1)),
        Some((y, m)) if y.len() == 4 && m.len() == 2 && digits(y) && digits(m) => match (y.parse::<i32>(), m.parse::<u32>()) {
            (Ok(y), Ok(12)) => Some(format!("{}-01-01", y + 1)),
            (Ok(y), Ok(m)) if (1..12).contains(&m) => Some(format!("{y:04}-{:02}-01", m + 1)),
            _ => None,
        },
        _ => None,
    };
    next.and_then(|n| rustgis_data::time::parse_text(&n))
}

/// The refusal of a cube or trend whose files `api` (the Planetary Computer's) has signed with a token.
fn refuse_signed<'a>(api: &str, collection: &str, mut files: impl Iterator<Item = &'a String>) -> Result<(), String> {
    if stac::is_planetary_computer(api) && files.any(|href| stac::needs_signing(href, true)) {
        return Err(format!(
            "{collection}'s files are reached through signed addresses that expire within hours, which neither a data cube on the map nor a trend reads: use an API with public files (Earth Search, the Brazil Data Cube)"
        ));
    }
    Ok(())
}

/// Searches a collection over an area and period, every page up to `max_items`, and
/// groups the items' asset by tile and day: `{"url"?, "collection", "asset", "bbox"? | "view",
/// "start", "end", "maxCloud"?}`. With `mask`, an asset key, each file's mask is the same item's
/// asset of that key, and an item without one is left out (and said). With `others`, more band
/// keys (`cube.reduce`'s `"assets"` after the first), each file's item's assets of those keys go
/// in [`CubeFiles::bands`], and an item without one of them is left out (and said).
fn cube_search(s: &mut Session, p: &Value, max_items: usize, mask: Option<&str>, others: &[String]) -> Result<CubeSearch, String> {
    let api = request_api(s, p)?;
    let collection = ps(p, "collection").map(str::trim).filter(|c| !c.is_empty()).ok_or("collection is required")?;
    let asset = ps(p, "asset").map(str::trim).filter(|a| !a.is_empty()).ok_or("asset is required (a band, such as NDVI)")?;
    let date = |k: &str| {
        p.get(k)
            .and_then(rustgis_data::time::parse_input)
            .ok_or_else(|| format!("{k} is a date (2024-06-01, a year, or milliseconds since 1970)"))
    };
    let (start, mut end) = (date("start")?, date("end")?);
    // An end given as a year or a month is the end of it: "end": "2024" takes all of 2024.
    if let Some(after) = p.get("end").and_then(period_after) {
        end = after - 86_400_000.0;
    }
    if end < start {
        return Err("end is before start".into());
    }
    let day = |ms: f64| rustgis_data::time::format(ms, "YYYY-MM-DD");
    // RFC 3339, as STAC asks: the whole of the last day included.
    let mut q = json!({"collections": collection, "datetime": format!("{}T00:00:00Z/{}T23:59:59Z", day(start), day(end)), "limit": 200});
    for k in ["bbox", "maxCloud"] {
        if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
            q[k] = v.clone();
        }
    }
    if q.get("bbox").is_none() {
        q["bbox"] = json!("view");
    }
    let search = search_params(s, &q)?;
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    // A static collection has no search: read by its layout, and no pages follow. An API's
    // pages are read from its own host (a next link elsewhere ends the search).
    let how = if stac::catalog::is_static(&api) {
        crate::render::rustgis_tiles::address::check(&api, None)?;
        SearchHow::Static { filter: Box::new(stac::catalog::Filter::from_search(&search, None)?), period: (day(start), day(end)) }
    } else {
        SearchHow::Api(stac::search_url(&api, &search)?)
    };
    Ok(CubeSearch {
        collection: collection.to_string(),
        asset: asset.to_string(),
        api,
        mask: mask.map(str::to_string),
        others: others.to_vec(),
        max_items,
        anonymous,
        how,
    })
}

/// Searches a collection over an area and period, every page up to `max_items`, and
/// groups the items' asset by tile and day (see [`cube_search`]), waiting for each document.
#[cfg(not(target_arch = "wasm32"))]
pub fn cube_files(s: &mut Session, p: &Value, max_items: usize, mask: Option<&str>, others: &[String]) -> Result<CubeFiles, String> {
    let search = cube_search(s, p, max_items, mask, others)?;
    let found = search.items_blocking();
    search.files(found, &mut |why| s.warn(why), &region_finder(None, probe_bucket))
}

/// A data cube's search, prepared on the session before anything is read (#3883): read waiting
/// ([`CubeSearch::items_blocking`]) or with callbacks, then its items' files ([`CubeSearch::files`]).
#[derive(Clone)]
struct CubeSearch {
    api: String,
    collection: String,
    asset: String,
    mask: Option<String>,
    others: Vec<String>,
    max_items: usize,
    anonymous: bool,
    how: SearchHow,
}

/// How a cube's items are found: a static collection's layout, or an API's pages from the first.
#[derive(Clone)]
enum SearchHow {
    Static { filter: Box<stac::catalog::Filter>, period: (String, String) },
    Api(String),
}

impl CubeSearch {
    /// The items of the search, waiting for each document (the desktop and the command line), and
    /// how many documents of a static collection couldn't be read.
    #[cfg(not(target_arch = "wasm32"))]
    fn items_blocking(&self) -> Result<(Vec<Item>, usize), String> {
        let anonymous = self.anonymous;
        match &self.how {
            SearchHow::Static { filter, period } => {
                let found = stac::dated::search_blocking_with(&self.api, filter, (&period.0, &period.1), self.max_items, anonymous)?;
                Ok((found.items, found.unread))
            }
            SearchHow::Api(first) => {
                let items = stac::pages::pages_blocking(first.clone(), self.max_items, MAX_CUBE_PAGES, move |url| {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    crate::render::rustgis_tiles::cache::download_blocking(&crate::service_logins::fetch_url(anonymous, url))
                })?;
                Ok((items, 0))
            }
        }
    }

    /// [`CubeSearch::items_blocking`] with callbacks (#3883): each document downloaded, `done` given
    /// what was found. Each is asked for through `stop`'s gate ([`through_gate`]): once the Cancel
    /// is set, none is asked for, and each answers "cancelled".
    fn items_with_callbacks(&self, stop: std::sync::Arc<Stop>, done: Box<dyn FnOnce(Result<(Vec<Item>, usize), String>) + Send>) {
        use stac::pages::{Answer, AsyncFetch};
        let anonymous = self.anonymous;
        let heard = stop.clone();
        match &self.how {
            SearchHow::Static { filter, period } => {
                let fetch: AsyncFetch<'static> = std::sync::Arc::new(move |u: &str, answer: Answer<'static>| {
                    let fetch_u = if anonymous { crate::render::rustgis_tiles::s3::anonymous_once(u) } else { u.to_string() };
                    through_gate(&heard, answer, |given| crate::render::rustgis_tiles::cache::download(&fetch_u, given));
                });
                stac::dated::search_async(
                    &self.api,
                    filter,
                    (&period.0, &period.1),
                    self.max_items,
                    fetch,
                    Box::new(move |r| done(r.map(|found| (found.items, found.unread)))),
                );
            }
            SearchHow::Api(first) => {
                let fetch: AsyncFetch<'static> = std::sync::Arc::new(move |u: &str, answer: Answer<'static>| {
                    let fetch_u = crate::service_logins::fetch_url(anonymous, u);
                    through_gate(&stop, answer, |given| crate::render::rustgis_tiles::cache::download(&fetch_u, given));
                });
                stac::pages::pages_async(
                    first.clone(),
                    self.max_items,
                    MAX_CUBE_PAGES,
                    fetch,
                    Box::new(move |r| done(r.map(|items| (items, 0)))),
                );
            }
        }
    }

    /// The files of what the search `found` (its items, and how many documents of a static
    /// collection couldn't be read), what is left out of them given to `warn`; an `s3://` file's
    /// bucket placed by `region_of` ([`public_web`]).
    fn files(
        self,
        found: Result<(Vec<Item>, usize), String>,
        warn: &mut dyn FnMut(String),
        region_of: &RegionOf<'_>,
    ) -> Result<CubeFiles, String> {
        let (items, unread) = found?;
        let CubeSearch { api, collection, asset, mask, others, max_items: _, anonymous: _, how } = self;
        let (collection, asset, mask, others) = (collection.as_str(), asset.as_str(), mask.as_deref(), others.as_slice());
        if matches!(how, SearchHow::Static { .. }) {
            // Its items say which collection it is; another name given is a mistake.
            if let Some(other) = items.iter().map(|i| i.collection.as_str()).find(|c| !c.is_empty() && *c != collection) {
                return Err(format!("{api} holds {other}, not {collection}"));
            }
            if unread > 0 {
                warn(format!(
                    "{collection}: {unread} document(s) couldn't be read, were refused or weren't read whole, so some of its dates or tiles may be missing from the cube"
                ));
            }
        }
        if items.is_empty() {
            return Err(format!("no item of {collection} in the area and period"));
        }
        // By tile, then by day: the first item found for a tile and day (the search's order).
        let mut tiles: std::collections::BTreeMap<String, std::collections::BTreeMap<i64, (String, bool)>> = Default::default();
        let mut scale: Option<(f64, f64)> = None;
        let mut scales: std::collections::HashMap<String, (f64, f64)> = Default::default();
        let mut nodata: std::collections::HashMap<String, Vec<f64>> = Default::default();
        let mut scales_differ = false;
        let mut coded = 0usize;
        let mut codes_unread = 0usize;
        let mut duplicates = 0usize;
        let mut without = 0usize;
        let mut masks: std::collections::HashMap<(String, i64), (String, bool, Vec<f64>)> = Default::default();
        let mut unmasked = 0usize;
        let mut bands: std::collections::HashMap<(String, i64), Vec<Band>> = Default::default();
        let mut lacking = 0usize;
        // Each public bucket's region, found once ([`public_web`]).
        let mut regions: std::collections::HashMap<String, Option<String>> = Default::default();
        let mut resolve_public = |href: String| -> Result<(String, bool), String> {
            if s3::is_s3(&href) { Ok((public_web(&href, &mut regions, region_of)?, true)) } else { Ok((href, false)) }
        };
        for i in &items {
            let Some(ms) = rustgis_data::time::parse_text(&i.datetime) else {
                without += 1;
                continue;
            };
            let Some(a) = i.assets.iter().find(|a| a.key.eq_ignore_ascii_case(asset)) else {
                // With several bands asked for, said with the items lacking one of the others.
                lacking += usize::from(!others.is_empty());
                without += 1;
                continue;
            };
            // Its mask, the same item's quality asset: an item without one can't be masked.
            let masked_by = match mask {
                None => None,
                Some(key) => match i.assets.iter().find(|m| m.key.eq_ignore_ascii_case(key)) {
                    // Its codes for a failed retrieval not read whole: they could pass for classes.
                    Some(m) if m.codes_unread => {
                        codes_unread += 1;
                        without += 1;
                        continue;
                    }
                    Some(m) => Some(m),
                    None => {
                        unmasked += 1;
                        without += 1;
                        continue;
                    }
                },
            };
            // Its other bands: an item without one of them would give some cells' bands from
            // another date's item.
            let more: Option<Vec<_>> = others.iter().map(|k| i.assets.iter().find(|b| b.key.eq_ignore_ascii_case(k))).collect();
            let Some(more) = more else {
                lacking += 1;
                without += 1;
                continue;
            };
            // Its codes for a failed retrieval not read whole: its values can't be told from them.
            if a.codes_unread || more.iter().any(|b| b.codes_unread) {
                codes_unread += 1;
                without += 1;
                continue;
            }
            let key = i.tile.clone().unwrap_or_else(|| match i.bbox {
                Some([w, so, e, n]) => format!("{w:.2},{so:.2},{e:.2},{n:.2}"),
                None => i.id.clone(),
            });
            let d = (ms / 86_400_000.0).floor() as i64;
            let by_day = tiles.entry(key.clone()).or_default();
            if by_day.contains_key(&d) {
                // A tile and day already have a file; this one is left out (and counted), its scale too.
                duplicates += 1;
                continue;
            }
            // The file's address without a fragment of its own, so the range look is the only one.
            let href = crate::render::rustgis_tiles::logins::inherit(&api, a.href.split('#').next().unwrap_or(&a.href));
            // A public bucket's `s3://` file (Digital Earth Australia's, the Copernicus DEM's) is read
            // anonymously at its web address, as a cube's files are kept.
            let (href, public_s3) = resolve_public(href)?;
            if let Some(m) = masked_by {
                let mh = crate::render::rustgis_tiles::logins::inherit(&api, m.href.split('#').next().unwrap_or(&m.href));
                let (mh, m_pub) = resolve_public(mh)?;
                let stored = m.nodata.iter().chain(&m.invalid).copied().collect();
                masks.insert((key.clone(), d), (mh, m_pub, stored));
            }
            if !more.is_empty() {
                let mut these = Vec::with_capacity(more.len());
                for b in more {
                    let bh = crate::render::rustgis_tiles::logins::inherit(&api, b.href.split('#').next().unwrap_or(&b.href));
                    let (bh, b_pub) = resolve_public(bh)?;
                    let stored = b.nodata.iter().chain(&b.invalid).copied().collect();
                    these.push((bh, b_pub, (b.scale.unwrap_or(1.0), b.offset.unwrap_or(0.0)), stored));
                }
                bands.insert((key, d), these);
            }
            // No scale or offset in the metadata reads as 1 and 0, the values as stored.
            let this = (a.scale.unwrap_or(1.0), a.offset.unwrap_or(0.0));
            scales.insert(href.clone(), this);
            let stored: Vec<f64> = a.nodata.iter().chain(&a.invalid).copied().collect();
            if !stored.is_empty() {
                nodata.insert(href.clone(), stored);
            }
            coded += usize::from(!a.invalid.is_empty());
            by_day.insert(d, (href, public_s3));
            scales_differ |= scale.is_some_and(|s| s != this);
            scale.get_or_insert(this);
        }
        // Items left out for their codes: said, in the error when nothing else is left.
        let unread_codes = (codes_unread > 0).then(|| {
            format!(
                "{codes_unread} item(s) left out, as their codes for a failed retrieval couldn't be read whole (one isn't a number, or there are more than {} of them)",
                stac::MAX_INVALID
            )
        });
        let no_mask =
            mask.filter(|_| unmasked > 0).map(|key| format!("{unmasked} item(s) left out, as they have no asset {key} to mask them by"));
        let all_of = std::iter::once(asset).chain(others.iter().map(String::as_str)).collect::<Vec<_>>().join(", ");
        let no_band = (lacking > 0).then(|| format!("{lacking} item(s) left out, as they don't have all the assets {all_of}"));
        if tiles.is_empty() {
            let has = if others.is_empty() { format!("an asset {asset}") } else { format!("all the assets {all_of}") };
            return Err(match (unread_codes, no_mask) {
                (Some(why), _) => format!("{collection}: {why}"),
                (None, Some(_)) => format!("no item of {collection} has both {has} and the mask's {}", mask.unwrap_or_default()),
                (None, None) => format!("no item of {collection} has {has}"),
            });
        }
        for why in unread_codes.into_iter().chain(no_mask).chain(no_band) {
            warn(format!("{collection}: {why}"));
        }
        // Files reached through signed addresses (Planetary Computer's) expire within hours, so a
        // cube of them couldn't be kept in a project or read a day later.
        // The files' addresses come from the API's answer: each is checked as one that answer points
        // to (http or https, never a forbidden address, and not into the local network from a public
        // API), before a cube on the map or a trend reads it.
        let all = || {
            tiles
                .values()
                .flat_map(|by_day| by_day.values().map(|(h, _)| h))
                .chain(masks.values().map(|(m, ..)| m))
                .chain(bands.values().flatten().map(|(b, ..)| b))
        };
        if let Some(e) = all().find_map(|href| crate::render::rustgis_tiles::address::check(href, Some(&api)).err()) {
            return Err(e);
        }
        refuse_signed(&api, collection, all())?;
        Ok(CubeFiles {
            tiles,
            scale,
            scales,
            nodata,
            items: items.len(),
            named_tiles: items.iter().any(|i| i.tile.is_some()),
            without,
            duplicates,
            scales_differ,
            coded,
            masks,
            bands,
            collection: collection.to_string(),
            asset: asset.to_string(),
        })
    }
}

/// Where a public bucket's `s3://` file is read: its bucket's region, or `None` for AWS's global
/// endpoint ([`region_finder`]).
type RegionOf<'a> = dyn Fn(&str) -> Result<Option<String>, String> + 'a;

/// The web address a public bucket's `s3://` file is read at, anonymously, at its bucket's region
/// as `region_of` places it. `regions` keeps each bucket's, so a cube's thousands of files cost
/// one look a bucket.
pub(super) fn public_web(
    href: &str,
    regions: &mut std::collections::HashMap<String, Option<String>>,
    region_of: &RegionOf<'_>,
) -> Result<String, String> {
    let (bucket, _) = s3::parse(href)?;
    let region = match regions.get(&bucket) {
        Some(r) => r.clone(),
        None => {
            let r = region_of(href)?;
            regions.insert(bucket, r.clone());
            r
        }
    };
    s3::public_url(href, region.as_deref())
}

/// Tests: replaces the native bucket probe for [`probe_bucket`] in isolated-process tests.
#[cfg(all(test, not(target_arch = "wasm32")))]
type BucketProbe = std::sync::Arc<dyn Fn(&str) -> Result<(), crate::render::rustgis_tiles::failure::Failure> + Send + Sync>;

#[cfg(all(test, not(target_arch = "wasm32")))]
static REGION_PROBE: std::sync::Mutex<Option<BucketProbe>> = std::sync::Mutex::new(None);

/// Probes one public bucket address on the desktop, using [`REGION_PROBE`] in tests when installed.
#[cfg(not(target_arch = "wasm32"))]
fn probe_bucket(url: &str) -> Result<(), crate::render::rustgis_tiles::failure::Failure> {
    #[cfg(test)]
    {
        let probe = REGION_PROBE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(f) = probe {
            return f(url);
        }
    }
    crate::render::rustgis_tiles::cache::probe_blocking(url)
}

/// Where a bucket's files are read on the desktop: AWS's global endpoint, or the bucket's region's
/// when the global one doesn't reach it (Digital Earth Africa's af-south-1), found by reading one
/// byte of the bucket's first file with `probe`, anonymously: a connection given the bucket doesn't
/// sign it (#5897). A build with callbacks gives its `stop`: once it, or the run this is in,
/// is cancelled, no other bucket is probed, nor another probe of the same bucket (its retry or
/// its region's, #3883); a probe under way ends first.
#[cfg(not(target_arch = "wasm32"))]
fn region_finder<'a>(
    stop: Option<&'a Stop>,
    probe: impl Fn(&str) -> Result<(), crate::render::rustgis_tiles::failure::Failure> + 'a,
) -> impl Fn(&str) -> Result<Option<String>, String> + 'a {
    move |href| {
        s3::public_region(
            href,
            |url| probe(&s3::anonymous_once(url)),
            || stop.is_some_and(Stop::is_stopped) || rustgis_data::progress::check().is_err(),
        )
    }
}

/// Where a bucket's files are read in the browser, which can't wait for a probe (#3883): the region
/// the address names, or else AWS's global endpoint. A bucket that endpoint doesn't reach fails
/// when its file is read, and the read says so.
#[cfg(target_arch = "wasm32")]
fn region_finder(_: Option<&Stop>) -> impl Fn(&str) -> Result<Option<String>, String> {
    |href| Ok(s3::region_in(href))
}

/// The most cells a STAC collection's trend covers: its four outputs take 16 bytes a cell, 400 MB
/// at the cap (the dates are read in pieces, each within [`super::cube::MAX_VALUES`]).
pub const MAX_TREND_CELLS: usize = 25_000_000;

/// Dates a STAC collection's trend reads at once: its files are read over the network.
const STAC_READERS: usize = 8;

/// Tiles' headers a STAC collection's trend reads, beyond the first file's, looking for one that
/// covers the area: each can take up to two minutes on a stalled server.
const COVER_PROBES: usize = 8;

/// The most pixels of the files one slice of a piece reads: 1 million. A reader holds them (4
/// bytes each) with its cells' sums, counts and values (16 bytes a cell, as many cells as pixels
/// at most), about 20 MB, so the [`STAC_READERS`] hold about 160 MB together; the slices read and
/// waiting to go into the block (as many as readers) keep only their values, 4 MB each, 32 MB
/// more. The block itself is within [`super::cube::MAX_VALUES`]. A trend over few
/// dates would otherwise make pieces of many cells, and averaging reads `factor²` pixels a cell.
const MAX_PIECE_PIXELS: u64 = 1_000_000;

#[cfg(test)]
thread_local! {
    /// For tests: the values a piece holds at most, in place of [`super::cube::MAX_VALUES`], so a
    /// small cube is read in several pieces.
    pub(crate) static PIECE_VALUES: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// For tests: the dates read at once, in place of [`STAC_READERS`], so one at a time reads
    /// them in turn.
    pub(crate) static READERS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// For tests: the points a clear share takes, in place of [`SHARE_PIXELS`], so a small mask is
    /// read in several bands of rows.
    pub(crate) static SHARE_POINTS: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

/// The points a clear share takes ([`SHARE_PIXELS`], or a test's).
fn share_pixels() -> f64 {
    #[cfg(test)]
    if let Some(n) = SHARE_POINTS.with(std::cell::Cell::get) {
        return n;
    }
    SHARE_PIXELS
}

/// For tests: the band files a STAC cube read the values of, by address, in the order read.
#[cfg(test)]
pub(crate) static BANDS_READ: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// A STAC collection's band as a data cube for `cube.trend` (#579): each date's files (a grid
/// tile each, MODIS's h13v09 and h13v10 for one date), read in place from their tiled GeoTIFFs
/// over an area, at one level of their overviews, and put together on one grid. A large area is
/// read in pieces, bands of rows each within a run's block, so a state's 25 years of 16-day
/// composites can be worked out whole.
pub struct StacCube {
    dates: Vec<f64>,
    /// Each date's files: address, whether it stays anonymous (public `s3://` or an anonymous
    /// cube, #5906), (scale, offset), the stored values their metadata says aren't values, and
    /// when masked their mask (the same item's quality asset), plus its item's other bands when
    /// several are asked for (`"assets"`).
    files: Vec<Vec<(String, bool, (f64, f64), Vec<f64>, Option<Mask>, Vec<Band>)>>,
    /// The bands asked for, when several (`"assets"`): a slice holds one band for each.
    assets: Vec<String>,
    /// Pixels with a value in some of the bands but not all at a date, left out of it (so each
    /// cell's bands are the mean of the same pixels): said once the run has read its slices.
    partial: std::sync::atomic::AtomicU64,
    /// The quality values that let a cell through, for a cube masked by its items' quality band.
    mask: Option<super::cube_mask::Test>,
    /// Band pixels read that their item's mask file doesn't cover, left out as not clear, and the
    /// first such mask's address: said once the run has read its slices.
    uncovered: std::sync::Mutex<(u64, Option<String>)>,
    /// The level read (0: the full images), and how many of its pixels a cell's side takes: 1
    /// when the cells are that level's own pixels (`"resampling": "nearest"`, an overview as the
    /// file stores it), more when a cell is the mean of the full images' pixels in it.
    level: usize,
    factor: u32,
    /// The area on that level's grid: its georeferencing (from its top-left corner), columns and
    /// rows, in the files' coordinate system.
    transform: rustgis_data::raster::GeoTransform,
    width: u32,
    height: u32,
    crs: rustgis_data::raster::Crs,
    /// Rows a piece reads.
    rows: u32,
    /// Whether any file met a piece read: the tiles past the cover probes may all miss the area.
    met: std::sync::atomic::AtomicBool,
    label: String,
}

/// Where a grid's columns and rows fall in a file's: the offsets (in the file's pixels) of the
/// grid's top-left corner, when both are on one grid of pixels (the same size, corners a whole
/// number of pixels apart); `None` otherwise.
fn offset_in(grid: &rustgis_data::raster::GeoTransform, file: &rustgis_data::raster::GeoTransform) -> Option<(i64, i64)> {
    let same = |a: f64, b: f64| (a - b).abs() <= a.abs().max(b.abs()) * 1e-6;
    if !same(grid.pixel_width, file.pixel_width) || !same(grid.pixel_height, file.pixel_height) {
        return None;
    }
    let dx = (grid.origin_x - file.origin_x) / file.pixel_width;
    let dy = (grid.origin_y - file.origin_y) / file.pixel_height;
    let whole = |v: f64| v.is_finite() && (v - v.round()).abs() <= 1e-3 && v.abs() < 1e9;
    (whole(dx) && whole(dy)).then(|| (dx.round() as i64, dy.round() as i64))
}

/// The rows a piece reads: as many as `max` values hold over `width` columns and `dates` dates,
/// a whole number of the files' tile rows when that many fit (so a tile is read by at most the two
/// pieces its rows straddle, the area's top not being on a tile's), at least one. When fewer rows
/// than a tile's fit (Piauí at 1 km over 575 dates: ~170 rows against 512), each tile row is read
/// by every piece within it, for each date: the cost of the area's size. `None` when a single row is too many.
pub fn piece_rows(width: u32, height: u32, dates: usize, tile_height: u32, max: u64) -> Option<u32> {
    let per_row = u64::from(width.max(1)).saturating_mul(dates.max(1) as u64);
    let fit = max / per_row;
    if fit == 0 {
        return None;
    }
    // The whole area in one piece when it fits, however its rows fall on the tiles.
    let height = height.max(1);
    if fit >= u64::from(height) {
        return Some(height);
    }
    let fit = u32::try_from(fit).unwrap_or(u32::MAX);
    let th = tile_height.max(1);
    Some(if fit >= th { fit / th * th } else { fit })
}

/// Prepares a STAC collection's band as a cube: the search (as `stac.addCube` makes it), the
/// overview level for `cellSize`, the area's grid, and the pieces it is read in. Reading the
/// first file's header (and up to [`COVER_PROBES`] more) is a step Cancel doesn't interrupt.
fn cube_plan(s: &mut Session, p: &Value) -> Result<CubePlan, String> {
    // The parameters read here, before the search and the first header are waited for.
    let mask = super::cube_mask::parse(p)?;
    let size = match p.get("cellSize").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => {
            Some(v.as_f64().filter(|c| c.is_finite() && *c > 0.0).ok_or("cellSize is a size in the files' units (metres for most)")?)
        }
    };
    // An overview is often made by taking one pixel in each block (the Brazil Data Cube's are,
    // GDAL's NEAREST), so a cell of it is one of the full images' pixels, which can differ much
    // from the place's mean: "average" reads the full images and takes the mean of each cell's.
    let average = match p.get("resampling").filter(|v| !v.is_null()) {
        None => false,
        Some(v) => match v.as_str().map(str::trim) {
            Some("") | Some("nearest") => false,
            Some("average") => true,
            Some(x) => return Err(format!("resampling is nearest or average, not {x}")),
            // A number or anything else isn't read as the default: said.
            None => return Err("resampling is nearest or average".into()),
        },
    };
    // The area, in degrees.
    let bbox = match p.get("bbox").filter(|v| !v.is_null()) {
        Some(v) if v.as_str().is_some_and(|t| t.trim().eq_ignore_ascii_case("view")) => view(s)?,
        None => view(s)?,
        Some(v) => {
            let b: Option<Vec<f64>> =
                v.as_array().filter(|a| a.len() == 4).and_then(|a| a.iter().map(|x| x.as_f64().filter(|x| x.is_finite())).collect());
            match b.as_deref() {
                Some([w, so, e, n]) if w < e && so < n => [*w, *so, *e, *n],
                _ => return Err("bbox is [west, south, east, north] in degrees, or \"view\"".into()),
            }
        }
    };
    // The search covers the area as read here: "view" (in any case or spacing) or none given is
    // the map's view, resolved, so the search and the grid agree.
    let mut searched = p.clone();
    if let Some(o) = searched.as_object_mut() {
        o.insert("bbox".into(), json!(bbox));
    }
    // Several bands: the first read as `asset`, the others from the same items.
    let assets = assets(p)?;
    if let (Some(first), Some(o)) = (assets.first(), searched.as_object_mut()) {
        o.insert("asset".into(), json!(first));
    }
    let max_items = if s.long_runs.is_some() { MAX_SERIES_ITEMS } else { MAX_CUBE_ITEMS };
    let search = cube_search(s, &searched, max_items, mask.as_ref().map(|m| m.asset.as_str()), assets.get(1..).unwrap_or_default())?;
    Ok(CubePlan {
        mask,
        size,
        average,
        bbox,
        assets,
        search,
        #[cfg(test)]
        piece_values: PIECE_VALUES.with(|v| v.get()),
    })
}

/// Prepares a STAC collection's band as a cube: the search (as `stac.addCube` makes it), the
/// overview level for `cellSize`, the area's grid, and the pieces it is read in. Reading the
/// first file's header (and up to [`COVER_PROBES`] more) is a step Cancel doesn't interrupt.
#[cfg(not(target_arch = "wasm32"))]
pub fn stac_cube(s: &mut Session, p: &Value) -> Result<StacCube, String> {
    let plan = cube_plan(s, p)?;
    plan.build_waiting(&mut |text, warning| if warning { s.warn(text) } else { s.notify(text, false) })
}

/// A cube built, and what its build says: each notice's text and whether it is a warning.
#[cfg(test)]
pub(crate) type CubeMade = (StacCube, Vec<(String, bool)>);

/// [`stac_cube`] with callbacks (#3883): the same search and cube, each document and header asked
/// for within the request context it was started in, `done` given the cube and its notices to say
/// (the session isn't held while it reads). Once `stop` is set no document or header is asked for, and `done`
/// gets "cancelled".
#[cfg(test)]
pub(crate) fn stac_cube_with_callbacks(s: &mut Session, p: &Value, stop: std::sync::Arc<Stop>, done: StepsDone<CubeMade>) {
    match cube_plan(s, p) {
        Ok(plan) => {
            let said = super::cube::Said::default();
            let kept = said.clone();
            plan.build_with_callbacks(
                stop,
                said,
                Box::new(move |r| done(r.map(|cube| (cube, std::mem::take(&mut *kept.lock().unwrap_or_else(|e| e.into_inner())))))),
            );
        }
        Err(e) => done(Err(e)),
    }
}

/// A STAC collection's cube asked for (#3883): what [`stac_cube_with_callbacks`] reads from the
/// session, before anything is read, so the rest can be taken later without it
/// ([`CubePlan::build_with_callbacks`]).
pub(crate) fn stac_cube_asked(s: &mut Session, p: &Value) -> Result<CubePlan, String> {
    cube_plan(s, p)
}

impl CubePlan {
    /// The cube, its search and first headers waited for here, the run's Cancel looked at between
    /// its documents: what it says given to `say`, a warning or not.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn build_waiting(self, say: &mut dyn FnMut(String, bool)) -> Result<StacCube, String> {
        let found = self.search.items_blocking();
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let built = self.built(found, &mut |why| say(why, true), &region_finder(None, probe_bucket))?;
        let (cube, notes) = read_waiting(BuildSteps { built, made: None }, &uncancelled())?;
        for note in notes {
            say(note, false);
        }
        Ok(cube)
    }

    /// The cube built with callbacks: its search, then its first headers, each asked for within
    /// the request context this is called in; `done` given the cube, its notices to say put in
    /// `said` as they are found, so a build that fails or is cancelled after keeps them (#4465).
    pub(crate) fn build_with_callbacks(self, stop: std::sync::Arc<Stop>, said: super::cube::Said, done: StepsDone<StacCube>) {
        let plan = self;
        let still = crate::render::rustgis_tiles::cache::current_still();
        let search = plan.search.clone();
        let heard = stop.clone();
        search.items_with_callbacks(
            heard,
            Box::new(move |found| {
                // Cancelled while the search was under way: what it found isn't looked at (an s3://
                // file's bucket isn't probed for its region).
                if stop.is_stopped() {
                    return done(Err("cancelled".into()));
                }
                let heard = stop.clone();
                #[cfg(not(target_arch = "wasm32"))]
                let region_of = region_finder(Some(&heard), probe_bucket);
                #[cfg(target_arch = "wasm32")]
                let region_of = region_finder(Some(&heard));
                let built = match plan.built(found, &mut |why| said.lock().unwrap_or_else(|e| e.into_inner()).push((why, true)), &region_of)
                {
                    Ok(built) => built,
                    // A search cut short by the Cancel finds less, or nothing: the build is cancelled.
                    Err(e) => return done(Err(if stop.is_stopped() { "cancelled".into() } else { e })),
                };
                crate::render::rustgis_tiles::cache::with_optional_still(still, || {
                    read_with_callbacks(
                        BuildSteps { built, made: None },
                        stop,
                        Box::new(move |r| {
                            done(r.map(|(cube, notes)| {
                                said.lock().unwrap_or_else(|e| e.into_inner()).extend(notes.into_iter().map(|n| (n, false)));
                                cube
                            }))
                        }),
                    )
                });
            }),
        );
    }
}

/// A cube asked for, read from the session before anything is read (#3883): its parameters, its
/// area and bands, and its search.
pub(crate) struct CubePlan {
    mask: Option<super::cube_mask::Mask>,
    size: Option<f64>,
    average: bool,
    bbox: [f64; 4],
    assets: Vec<String>,
    search: CubeSearch,
    /// Tests: [`PIECE_VALUES`] where the cube was asked for: its build may be taken on the thread
    /// a read answered on.
    #[cfg(test)]
    piece_values: Option<u64>,
}

/// A cube's files found, by date, before any header is read.
struct CubeBuild {
    mask: Option<super::cube_mask::Mask>,
    size: Option<f64>,
    average: bool,
    bbox: [f64; 4],
    assets: Vec<String>,
    tiles: std::collections::BTreeMap<String, std::collections::BTreeMap<i64, (String, bool)>>,
    by_day: std::collections::BTreeMap<i64, Vec<(String, bool, (f64, f64), Vec<f64>, Option<Mask>, Vec<Band>)>>,
    first: (String, bool),
    collection: String,
    asset: String,
    /// Tests: [`CubePlan`]'s.
    #[cfg(test)]
    piece_values: Option<u64>,
}

impl CubePlan {
    /// The files of what its search `found`, by date: what is left out of them given to `warn`.
    fn built(
        self,
        found: Result<(Vec<Item>, usize), String>,
        warn: &mut dyn FnMut(String),
        region_of: &RegionOf<'_>,
    ) -> Result<CubeBuild, String> {
        #[cfg(test)]
        let piece_values = self.piece_values;
        let CubePlan { mask, size, average, bbox, assets, search, .. } = self;
        let anonymous = search.anonymous;
        let CubeFiles { mut tiles, scales, nodata, masks, mut bands, collection, asset, .. } = search.files(found, warn, region_of)?;
        if anonymous {
            for days in tiles.values_mut() {
                for (_, anon) in days.values_mut() {
                    *anon = true;
                }
            }
        }
        // Every tile's file for a date, by day.
        let mut by_day: std::collections::BTreeMap<i64, Vec<(String, bool, (f64, f64), Vec<f64>, Option<Mask>, Vec<Band>)>> =
            Default::default();
        for (tile, days) in &tiles {
            for (d, (href, anon)) in days {
                let scale = scales.get(href).copied().unwrap_or((1.0, 0.0));
                let mask = masks
                    .get(&(tile.clone(), *d))
                    .map(|(m, m_pub, stored)| (m.clone(), anonymous || *m_pub, stored.iter().map(|v| *v as f32).collect()));
                let mut more = bands.remove(&(tile.clone(), *d)).unwrap_or_default();
                if anonymous {
                    for (_, b_anon, ..) in &mut more {
                        *b_anon = true;
                    }
                }
                let file = (href.clone(), *anon, scale, nodata.get(href).cloned().unwrap_or_default(), mask, more);
                by_day.entry(*d).or_default().push(file);
            }
        }
        if by_day.len() > super::cube::MAX_DATES {
            return Err(format!(
                "{} dates; a trend or summary takes {} at most: take a shorter period",
                by_day.len(),
                super::cube::MAX_DATES
            ));
        }
        // The first file's header gives the coordinate system, the grid and its overviews.
        let first = by_day.values().flatten().next().map(|(h, a, ..)| (h.clone(), *a)).ok_or("no file to read")?;
        Ok(CubeBuild {
            mask,
            size,
            average,
            bbox,
            assets,
            tiles,
            by_day,
            first,
            collection,
            asset,
            #[cfg(test)]
            piece_values,
        })
    }
}

impl CubeBuild {
    /// The cube, its grid from the first file's header and its cover from up to [`COVER_PROBES`]
    /// more, each read with `reads`, and what to say of it. It changes nothing, so it can be taken
    /// again once a header it needed ([`Miss::Need`]) is read.
    fn cube(&self, reads: &mut dyn SliceReads) -> Result<(StacCube, Vec<String>), Miss> {
        use crate::render::rustgis_tiles::cog;
        let mut notes = Vec::new();
        let CubeBuild { mask, size, average, bbox, assets, tiles, by_day, first: (first, first_anon), collection, asset, .. } = self;
        let (size, average, bbox) = (*size, *average, *bbox);
        let info = reads.header(first, *first_anon)?;
        let layout = &info.layout;
        if layout.transform.pixel_height > 0.0 {
            return Err(Miss::from(crate::sources::message_with_address(first, "stored bottom up, which a trend doesn't read yet")));
        }
        // The level whose cells are nearest the size asked, by ratio (`1000` takes MODIS's 926.6 m
        // overview, not its 463 m one); the full images by default.
        let level = size.map_or(0, |size| level_near(layout, size));
        let lv = layout.levels.get(level).ok_or("the file has no image")?;
        let mut lt = layout.transform_of(lv);
        let full = layout.levels.first().ok_or("the file has no image")?;
        // A file in strips with no overview near the size (#2592): its full image's blocks of `f` ×
        // `f` pixels are the cells, averaged; nearest would read every pixel to keep one in each, so
        // it is refused, saying what to take.
        let blocks = size.map(|size| (size / lt.pixel_width.abs()).round()).filter(|f| layout.strips && level == 0 && *f >= 2.0);
        if let Some(f) = blocks {
            if !average {
                return Err(Miss::from(crate::sources::message_with_address(
                    first,
                    "a GeoTIFF in strips with no overview near that cellSize: take \"resampling\": \"average\" (each cell the mean of its pixels)",
                )));
            }
            if f > 64.0 {
                return Err(Miss::from(crate::sources::message_with_address(
                    first,
                    &format!("a cellSize of {f} of its cells; averaging takes 64 at most"),
                )));
            }
            lt = rustgis_data::raster::GeoTransform { pixel_width: lt.pixel_width * f, pixel_height: lt.pixel_height * f, ..lt };
        }
        let (read, factor) = if let Some(f) = blocks {
            (0, f as u32)
        } else if average && level > 0 {
            let f = (f64::from(full.width) / f64::from(lv.width.max(1))).round();
            // Averaging takes `f` × `f` full pixels a cell: the overview has to be exactly the full
            // image's size divided by `f` (rounded up), or its cells aren't those blocks.
            let fits = |full: u32, ov: u32| ov.checked_mul(f as u32) == Some(full);
            if !(1.0..=64.0).contains(&f) || !fits(full.width, lv.width) || !fits(full.height, lv.height) {
                return Err(Miss::from(crate::sources::message_with_address(
                    first,
                    &format!(
                        "its overview ({} × {}) isn't its full image ({} × {}) divided by a whole number, so its cells can't be averaged from it: take \"resampling\": \"nearest\"",
                        lv.width, lv.height, full.width, full.height
                    ),
                )));
            }
            (0, f as u32)
        } else {
            (level, 1)
        };
        // The cells read, said when they aren't the size asked (the overview nearest it, or a whole
        // number of a file in strips' cells): the cube is that much finer or coarser.
        if let Some(size) = size {
            let got = lt.pixel_width.abs();
            if (got - size).abs() > size * 1e-6 {
                let show = |v: f64| format!("{v:.9}").trim_end_matches('0').trim_end_matches('.').to_string();
                notes.push(format!("cellSize {} is read as {}: the files' cells nearest it", show(size), show(got)));
            }
        }
        let read_tile_rows = layout.levels.get(read).map_or(1, |l| l.tile_height).div_ceil(factor).max(1);
        // The area, in the files' coordinates: the box's edges, each at 32 points, as a curved grid
        // (MODIS's sinusoidal) bends them. A point the system refuses (one it can't bring back,
        // #1925) is an error: the points left would bound less than the box.
        let tr = layout.crs.transformer()?;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        let [w, so, e, n] = bbox;
        for k in 0..=32 {
            let t = f64::from(k) / 32.0;
            for (lon, lat) in [(w + (e - w) * t, so), (w + (e - w) * t, n), (w, so + (n - so) * t), (e, so + (n - so) * t)] {
                let c = tr.from_lonlat(rustgis_geom::Coord::new(lon, lat)).ok_or_else(|| {
                    format!("the area reaches ({lon:.3}, {lat:.3}), which {} can't hold; choose a smaller area", layout.crs.label())
                })?;
                (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y));
            }
        }
        if !(x0 < x1 && y0 < y1) {
            return Err(Miss::Failed("the area is outside the files' coordinate system".into()));
        }
        // Snapped outwards onto the level's pixels.
        let (pw, ph) = (lt.pixel_width, lt.pixel_height);
        let c0 = ((x0 - lt.origin_x) / pw).floor();
        let c1 = ((x1 - lt.origin_x) / pw).ceil();
        let r0 = ((y1 - lt.origin_y) / ph).floor();
        let r1 = ((y0 - lt.origin_y) / ph).ceil();
        let (width, height) = (c1 - c0, r1 - r0);
        if !(width >= 1.0 && height >= 1.0) || width * height > MAX_TREND_CELLS as f64 {
            return Err(Miss::from(format!(
                "the area is {width:.0} × {height:.0} cells at {:.0}-unit cells; a trend covers {MAX_TREND_CELLS} at most: take a smaller area or a larger cellSize",
                pw.abs()
            )));
        }
        let (width, height) = (width as u32, height as u32);
        let transform = rustgis_data::raster::GeoTransform { origin_x: lt.origin_x + c0 * pw, origin_y: lt.origin_y + r0 * ph, ..lt };
        // Some file has to cover part of the area, or every cell would come out empty: each tile's
        // first file in turn until one does (the first file's header, read already, most often), at
        // most [`COVER_PROBES`] more headers, a header that can't be read ending it as reading would.
        let span = |a: f64, b: f64| (a.min(b), a.max(b));
        let (ax, ay) = (span(c0 * pw, c1 * pw), span(r0 * ph, r1 * ph));
        let (ax, ay) = ((ax.0 + lt.origin_x, ax.1 + lt.origin_x), (ay.0 + lt.origin_y, ay.1 + lt.origin_y));
        let covers = |i: &cog::Info| {
            let (t, Some(full)) = (&i.layout.transform, i.layout.levels.first()) else { return false };
            let x = span(t.origin_x, t.origin_x + f64::from(full.width) * t.pixel_width);
            let y = span(t.origin_y, t.origin_y + f64::from(full.height) * t.pixel_height);
            i.layout.crs == layout.crs && x.0 < ax.1 && ax.0 < x.1 && y.0 < ay.1 && ay.0 < y.1
        };
        let mut others = tiles.values().filter_map(|days| days.values().next()).filter(|(h, _)| h != first);
        let mut covered = covers(&info);
        let mut probed = 0;
        while !covered && probed < COVER_PROBES {
            let Some((h, h_anon)) = others.next() else { break };
            covered = covers(&*reads.header(h, *h_anon)?);
            probed += 1;
        }
        // Tiles beyond the probes are left to the reading, which leaves what none covers empty.
        if !covered && others.next().is_none() {
            return Err(Miss::from(format!("no file of {collection}'s {asset} covers the area, only comes near it: take another bbox")));
        }
        // Within a run's block, and each slice within what a reader holds.
        // Several bands share both: a slice holds one of each.
        let nb = assets.len().max(1) as u64;
        let per_slice = (MAX_PIECE_PIXELS / u64::from(factor).pow(2) / nb).max(1);
        #[cfg(test)]
        let block = self.piece_values.unwrap_or(super::cube::MAX_VALUES) / nb;
        #[cfg(not(test))]
        let block = super::cube::MAX_VALUES / nb;
        let max = block.min(per_slice.saturating_mul(by_day.len() as u64));
        let rows = piece_rows(width, height, by_day.len(), read_tile_rows, max).ok_or_else(|| {
            format!(
                "a row of {width} cells × {} dates is more than a run's block: take a smaller area, a larger cellSize or fewer dates",
                by_day.len()
            )
        })?;
        let dates = by_day.keys().map(|d| *d as f64 * 86_400_000.0).collect();
        let files = by_day.values().cloned().collect();
        let cube = StacCube {
            dates,
            files,
            level: read,
            factor,
            transform,
            width,
            height,
            crs: layout.crs,
            rows,
            met: Default::default(),
            label: if assets.is_empty() { format!("{collection} {asset}") } else { format!("{collection} {}", assets.join("-")) },
            mask: mask.as_ref().map(|m| m.test.clone()),
            uncovered: Default::default(),
            assets: assets.clone(),
            partial: Default::default(),
        };
        Ok((cube, notes))
    }
}

/// A cube's build ([`CubeBuild::cube`]) as one step that reads its headers through
/// [`SliceReads`] (#3883): waited for on the desktop, with callbacks in the browser.
struct BuildSteps {
    built: CubeBuild,
    made: Option<(StacCube, Vec<String>)>,
}

impl ReadSteps for BuildSteps {
    type Out = (StacCube, Vec<String>);
    fn count(&self) -> usize {
        1
    }
    fn step(&mut self, _: usize, reads: &mut dyn SliceReads) -> Result<(), Miss> {
        self.made = Some(self.built.cube(reads)?);
        Ok(())
    }
    fn finish(self) -> Result<Self::Out, String> {
        self.made.ok_or_else(|| "the cube wasn't built".to_string())
    }
}

/// The most bands `"assets"` takes.
const MAX_ASSETS: usize = 16;

/// `cube.reduce`'s `"assets"`: two or more of a collection's bands, read from the same items into
/// one slice of a band each; empty when not given (one `"asset"`).
fn assets(p: &Value) -> Result<Vec<String>, String> {
    let Some(v) = p.get("assets").filter(|v| !v.is_null()) else { return Ok(Vec::new()) };
    if p.get("asset").is_some_and(|a| !a.is_null()) {
        return Err("give asset (one band) or assets (several), not both".into());
    }
    let keys: Option<Vec<String>> =
        v.as_array().and_then(|a| a.iter().map(|k| k.as_str().map(str::trim).filter(|k| !k.is_empty()).map(str::to_string)).collect());
    let keys = keys.ok_or("assets is a list of the collection's bands, such as [\"B04\", \"B03\", \"B02\"]")?;
    if !(2..=MAX_ASSETS).contains(&keys.len()) {
        return Err(format!("assets takes 2 to {MAX_ASSETS} bands (one band is \"asset\"), not {}", keys.len()));
    }
    if let Some(k) = keys.iter().enumerate().find_map(|(n, k)| keys[..n].iter().any(|o| o.eq_ignore_ascii_case(k)).then_some(k)) {
        return Err(format!("assets names {k} twice"));
    }
    Ok(keys)
}

/// The pixels of a clear share's mask read at once, and about the most over an area: its
/// overview level is the one nearest that many pixels over the area.
const SHARE_PIXELS: f64 = 1_000_000.0;

/// A file's mask: its address, whether it stays anonymous (public `s3://` or an anonymous cube),
/// and the stored values its metadata says aren't values (SCL's 0 at the Brazil Data Cube), never
/// let through whatever the test says.
type Mask = (String, bool, Vec<f32>);

/// A mask file's header, its level read for a band window, and the window's columns' and rows'
/// pixels in it (`None` off the file): [`StacCube::mask_place`].
type MaskPlace = (std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, usize, Vec<Option<u32>>, Vec<Option<u32>>);

/// A window of a mask's values (band 1), as `reads` reads them: refused when `f32` rounded any
/// (whole numbers past 2^24, in a 32- or 64-bit band), whose classes or bits can't then be told.
fn mask_values(
    reads: &mut dyn SliceReads,
    info: &std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
    href: &str,
    anonymous: bool,
    level: usize,
    cols: (u32, u32),
    rows: (u32, u32),
) -> Result<std::sync::Arc<Values>, Miss> {
    let read = reads.values(info, href, anonymous, level, cols, rows)?;
    let (_, rounded, lost) = &*read;
    if rounded + lost > 0 {
        return Err(Miss::Failed(crate::sources::message_with_address(
            href,
            &format!(
                "a mask with {} value(s) past 2^24, which can't be read exactly, so its classes or bits can't be tested",
                rounded + lost
            ),
        )));
    }
    Ok(read)
}

/// A file's header for reading its values (a cube's windows, its range's sample): a GeoTIFF in
/// strips too, whose windows are read strip by strip (#2592). Cached per address, as
/// [`info_blocking`](crate::render::rustgis_tiles::cog::info_blocking) caches it. A wait for the
/// header stops when `cancel` is set; a caller with no Cancel to hand passes a fresh flag and says
/// so in its doc comment.
#[cfg(not(target_arch = "wasm32"))]
fn values_header(
    href: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, String> {
    crate::render::rustgis_tiles::cog::window_info_until(href, cancel)
}

/// The flag given [`values_header`] by a caller with none to hand: only the Cancel of the run it is
/// in, if it has one, interrupts the first read of a file's header there.
#[cfg(not(target_arch = "wasm32"))]
fn uncancelled() -> std::sync::atomic::AtomicBool {
    std::sync::atomic::AtomicBool::new(false)
}

/// The level of a file whose pixels are nearest `size` across, by ratio.
fn level_near(layout: &rustgis_data::raster::cog::Layout, size: f64) -> usize {
    let off = |l: &rustgis_data::raster::cog::Level| (layout.transform_of(l).pixel_width.abs() / size).ln().abs();
    (0..layout.levels.len()).min_by(|a, b| off(&layout.levels[*a]).total_cmp(&off(&layout.levels[*b]))).unwrap_or(0)
}

impl StacCube {
    /// Where a band window's pixels (as [`mask_window`](Self::mask_window) takes them) fall in
    /// the mask file `href`: its header, the level read, and each column's and row's pixel of it
    /// (`None` off the file). Only the header is read, cached per address; its first read is a
    /// step Cancel doesn't interrupt on the desktop.
    fn mask_place(
        &self,
        href: &str,
        anonymous: bool,
        lt: &rustgis_data::raster::GeoTransform,
        cols: (u32, u32),
        rows: (u32, u32),
        reads: &mut dyn SliceReads,
    ) -> Result<MaskPlace, Miss> {
        use super::cube_mask::nearest;
        let info = reads.header(href, anonymous)?;
        if info.layout.crs != self.crs {
            return Err(crate::sources::message_with_address(href, "a mask in another coordinate system than its band").into());
        }
        let level = level_near(&info.layout, lt.pixel_width.abs());
        let lv = info.layout.levels.get(level).ok_or_else(|| crate::sources::message_with_address(href, "a mask with no image"))?;
        let mt = info.layout.transform_of(lv);
        let xs = nearest(lt.origin_x, lt.pixel_width, cols, mt.origin_x, mt.pixel_width, lv.width);
        let ys = nearest(lt.origin_y, lt.pixel_height, rows, mt.origin_y, mt.pixel_height, lv.height);
        Ok((info, level, xs, ys))
    }
    /// The mask's say over a window of a band file's level (`lt` its grid; columns `cols`, rows
    /// `rows`), pixel by pixel in the window's order: the mask file `href` read at its level
    /// nearest the band's pixels, each band pixel taking the mask pixel holding its centre;
    /// `None` for a pixel the mask file doesn't cover.
    fn mask_window(
        &self,
        (href, anonymous, stored): &Mask,
        test: &super::cube_mask::Test,
        lt: &rustgis_data::raster::GeoTransform,
        cols: (u32, u32),
        rows: (u32, u32),
        reads: &mut dyn SliceReads,
    ) -> Result<Vec<Option<bool>>, Miss> {
        use super::cube_mask::span;
        let (info, level, xs, ys) = self.mask_place(href, *anonymous, lt, cols, rows, reads)?;
        let (Some(mc), Some(mr)) = (span(&xs), span(&ys)) else { return Ok(vec![None; xs.len() * ys.len()]) };
        let read = mask_values(reads, &info, href, *anonymous, level, mc, mr)?;
        let m = &read.0;
        let across = (mc.1 - mc.0) as usize;
        let mut out = Vec::with_capacity(xs.len() * ys.len());
        for y in &ys {
            for x in &xs {
                let v = match (x, y) {
                    (Some(x), Some(y)) => m.get((y - mr.0) as usize * across + (x - mc.0) as usize),
                    _ => None,
                };
                out.push(v.map(|v| !stored.contains(v) && test.accepts(*v)));
            }
        }
        Ok(out)
    }
}

impl super::cube::TimeCube for StacCube {
    fn with_callbacks(self: std::sync::Arc<Self>) -> Option<std::sync::Arc<dyn super::cube::CubeCallbacks>> {
        Some(self)
    }
    fn dates(&self) -> &[f64] {
        &self.dates
    }
    /// The whole slice, when the area is one piece; read in pieces, a date's whole slice would be
    /// the block the pieces exist to avoid, so it is refused rather than cut to the top rows.
    fn slice(&self, i: usize) -> Result<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>, String> {
        if self.pieces() > 1 {
            return Err(format!("this STAC cube is read in {} pieces: read it piece by piece (slice_of)", self.pieces()));
        }
        self.slice_of(i, 0)
    }
    fn label(&self) -> String {
        self.label.clone()
    }
    fn pieces(&self) -> usize {
        self.height.div_ceil(self.rows.max(1)) as usize
    }
    fn size(&self) -> Option<(usize, usize)> {
        Some((self.width as usize, self.height as usize))
    }
    fn readers(&self) -> usize {
        #[cfg(test)]
        if let Some(n) = READERS.with(std::cell::Cell::get) {
            return n;
        }
        STAC_READERS
    }
    fn nothing_read(&self) -> Option<String> {
        let met = self.met.load(std::sync::atomic::Ordering::Relaxed);
        (!met).then(|| format!("no file of {} covers the area, only comes near it: take another bbox", self.label))
    }
    fn masked(&self) -> bool {
        self.mask.is_some()
    }
    fn assets(&self) -> &[String] {
        &self.assets
    }
    /// Band pixels their item's mask file doesn't cover: left out as not clear, and said with
    /// their count and the first such mask; and pixels left out at a date for a value in only some
    /// of the bands asked for.
    fn lost(&self) -> Vec<rustgis_data::loss::Note> {
        // Pixels with a value left out as not clear: a value lost.
        let mut said = match self.uncovered.lock().map(|u| u.clone()) {
            Ok((n, Some(href))) if n > 0 => vec![rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedValue,
                crate::sources::message_with_address(
                    &href,
                    &format!(
                        "{n} band pixel(s) with a value lie outside their item's mask file (this one the first), so they were left out as not clear"
                    ),
                ),
            )],
            _ => Vec::new(),
        };
        let partial = self.partial.load(std::sync::atomic::Ordering::Relaxed);
        if partial > 0 {
            // Values in some of a date's bands, left out with the rest of that date: values lost.
            said.push(rustgis_data::loss::Note::loss(
                rustgis_data::loss::LossCode::DroppedValue,
                format!(
                    "{}: {partial} pixel(s) had a value in some of the bands {} but not all at a date, so they were left out at that date (each cell's bands are of the same pixels)",
                    self.label,
                    self.assets.join(", ")
                ),
            ));
        }
        said
    }
    /// The part of the area date `i`'s masks let through: a grid over the area of about
    /// [`SHARE_PIXELS`] cells (coarser than the band's for a large area), each cell clear when a
    /// mask lets its centre through, so tiles that overlap count it once. Each mask is read at its
    /// level nearest the grid's cells, in bands of rows of about that many pixels, `cancel`
    /// checked between them and heard within each read; the area's cells no file covers count
    /// as not clear.
    fn clear_share(&self, i: usize, cancel: &std::sync::atomic::AtomicBool) -> Result<Option<f64>, String> {
        match ClearSteps::new(self, i, cancel)? {
            Some(steps) => read_waiting(steps, cancel),
            None => Ok(None),
        }
    }
    /// Rows `piece × rows` on of the area at date `i`: each file's part of them, its values
    /// scaled as its metadata says, a cell the mean of the pixels read in it (one, or a block of
    /// the full images'); a cell no file covers (or none has a value for) is NaN.
    fn slice_of(&self, i: usize, piece: usize) -> Result<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>, String> {
        self.read_slice(i, piece, None)
    }
    /// As [`slice_of`](Self::slice_of), but an item whose pixels the mask lets through (all of
    /// them, unmasked) all fall in `decided` cells isn't read past its mask: its bands' windows
    /// couldn't change a cell. One with pixels its mask file doesn't cover is read, so those are
    /// said as ever; the pixels with a value in only some of the bands are counted over the items
    /// read (a skipped item's lie in cells a better date filled).
    fn first_slice_of(
        &self,
        i: usize,
        piece: usize,
        decided: &(dyn Fn(usize) -> bool + Sync),
    ) -> Result<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>, String> {
        self.read_slice(i, piece, Some(decided))
    }
}

impl StacCube {
    /// [`TimeCube::slice_of`](super::cube::TimeCube::slice_of), or with `decided`
    /// [`TimeCube::first_slice_of`](super::cube::TimeCube::first_slice_of): its files' reads waited
    /// for one after another ([`read_waiting`]). The first read of a file's header is a step Cancel
    /// doesn't interrupt.
    fn read_slice(
        &self,
        i: usize,
        piece: usize,
        decided: Option<&(dyn Fn(usize) -> bool + Sync)>,
    ) -> Result<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>, String> {
        let decided = decided.map(|d| Box::new(move |c: usize| d(c)) as Decided<'_>);
        read_waiting(SliceSteps::new(self, i, piece, decided)?, &uncancelled())
    }
}

/// A window's values as a read gives them: the values, how many `f32` rounded, and how many it
/// can't hold (left out, NaN).
type Values = (Vec<f32>, u64, u64);

/// Which cells of a piece already hold a better date's value, for first ([`SliceSteps`]).
type Decided<'a> = Box<dyn Fn(usize) -> bool + Send + Sync + 'a>;

/// A read a step of a slice (or of a clear share) needs and doesn't have yet (#3883).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Want {
    /// A file's header ([`values_header`]): address and whether it stays anonymous.
    Header(String, bool),
    /// A window of a file's first band, its header read: the file, anonymous flag, level, columns and rows.
    Values(String, bool, usize, (u32, u32), (u32, u32)),
}

/// Why a step stopped: a read it needs, not had yet ([`Want`]), or why it can't go on.
enum Miss {
    Need(Want),
    Failed(String),
}

impl From<String> for Miss {
    fn from(e: String) -> Self {
        Miss::Failed(e)
    }
}

impl From<&str> for Miss {
    fn from(e: &str) -> Self {
        Miss::Failed(e.to_string())
    }
}

/// How the steps of a slice or a clear share read: waiting for each read ([`Waiting`], the
/// desktop's readers), or from what was read for them so far, saying what they need next
/// ([`Stored`], read with callbacks).
trait SliceReads {
    /// A file's header, for reading its values (a GeoTIFF in strips too).
    fn header(&mut self, href: &str, anonymous: bool) -> Result<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, Miss>;
    /// A window of a file's first band.
    fn values(
        &mut self,
        info: &std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
        href: &str,
        anonymous: bool,
        level: usize,
        cols: (u32, u32),
        rows: (u32, u32),
    ) -> Result<std::sync::Arc<Values>, Miss>;
    /// Lets go of a window read for the step under way once the step has counted it, so a step
    /// taken again doesn't hold it (or count it twice): reads that wait hold none.
    fn forget(&mut self, href: &str, anonymous: bool, level: usize, cols: (u32, u32), rows: (u32, u32)) {
        let _ = (href, anonymous, level, cols, rows);
    }
}

/// Reads waited for, as the desktop's readers wait: `stop` and the run's Cancel heard within each,
/// and none asked for once the run is cancelled (a step may read several).
#[cfg(not(target_arch = "wasm32"))]
struct Waiting<'a> {
    stop: &'a std::sync::atomic::AtomicBool,
}

#[cfg(not(target_arch = "wasm32"))]
impl SliceReads for Waiting<'_> {
    fn header(&mut self, href: &str, anonymous: bool) -> Result<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, Miss> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let fetch = crate::service_logins::fetch_url(anonymous, href);
        Ok(values_header(&fetch, self.stop)?)
    }
    fn values(
        &mut self,
        info: &std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
        href: &str,
        anonymous: bool,
        level: usize,
        cols: (u32, u32),
        rows: (u32, u32),
    ) -> Result<std::sync::Arc<Values>, Miss> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let fetch = crate::service_logins::fetch_url(anonymous, href);
        let read = crate::render::rustgis_tiles::cog::read_values_counted_blocking(info, &fetch, level, 0, cols, rows, self.stop)?;
        Ok(std::sync::Arc::new(read))
    }
}

/// A read in steps that each read what they need through [`SliceReads`] and change nothing until
/// they have it all, so a step that needs a read not had yet can be taken again once it is
/// (#3883): a slice's files ([`SliceSteps`]), a date's masks ([`ClearSteps`]).
trait ReadSteps: Send {
    type Out: Send;
    /// How many steps there are.
    fn count(&self) -> usize;
    /// Step `k`: the reads it needs through `reads`, then what it adds to the read.
    fn step(&mut self, k: usize, reads: &mut dyn SliceReads) -> Result<(), Miss>;
    /// What the read gives once every step has been taken.
    fn finish(self) -> Result<Self::Out, String>;
}

/// `steps` taken one after another, each read waited for ([`Waiting`], with `stop`).
#[cfg(not(target_arch = "wasm32"))]
fn read_waiting<T: ReadSteps>(mut steps: T, stop: &std::sync::atomic::AtomicBool) -> Result<T::Out, String> {
    let mut reads = Waiting { stop };
    for k in 0..steps.count() {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match steps.step(k, &mut reads) {
            Ok(()) => {}
            Err(Miss::Failed(e)) => return Err(e),
            // A waiting read reads what it is asked for: never left for later.
            Err(Miss::Need(want)) => return Err(format!("{want:?} wasn't read")),
        }
    }
    steps.finish()
}

/// [`read_waiting`] in the browser, which can't wait for a read (#3883): a STAC cube's runs
/// there read it with callbacks ([`TimeCube::with_callbacks`](super::cube::TimeCube::with_callbacks)),
/// so a read that would wait is refused.
#[cfg(target_arch = "wasm32")]
fn read_waiting<T: ReadSteps>(_: T, _: &std::sync::atomic::AtomicBool) -> Result<T::Out, String> {
    Err("in the web app, a STAC collection's cube is read with callbacks, not waited for".into())
}

/// [`uncancelled`] in the browser, for [`read_waiting`]'s refusal there.
#[cfg(target_arch = "wasm32")]
fn uncancelled() -> std::sync::atomic::AtomicBool {
    std::sync::atomic::AtomicBool::new(false)
}

/// What a read with callbacks ([`read_with_callbacks`]) gives once its steps are taken.
type StepsDone<T> = Box<dyn FnOnce(Result<T, String>) + Send>;

/// A read with callbacks' Cancel (#3883): [`Stop::cancel`] and a request being made
/// ([`Stop::accept`]) take one lock, so each request is made before the read is cancelled or not
/// at all. The flag also stops a window's read under way ([`read_bands_stepped`]).
///
/// [`read_bands_stepped`]: crate::render::rustgis_tiles::cog::read_bands_stepped
#[derive(Default)]
pub struct Stop {
    flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    gate: std::sync::Mutex<()>,
    /// Tests: how many Cancels have come to the lock.
    #[cfg(test)]
    cancels: std::sync::atomic::AtomicUsize,
}

impl Stop {
    /// Cancels the read: once this returns, no request of it is made.
    pub fn cancel(&self) {
        #[cfg(test)]
        self.cancels.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _made = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Whether the read is cancelled.
    pub fn is_stopped(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// The flag [`Stop::cancel`] sets, for work that looks at a Cancel between its items (a
    /// trend's cells).
    pub fn flag(&self) -> &std::sync::atomic::AtomicBool {
        &self.flag
    }
    /// Makes a request with `make` unless the read is cancelled: whether it was made. A request
    /// answered at once only stores its answer (the read's steps are taken by whoever is taking
    /// them), so no request is made from within another, and the lock isn't taken twice.
    fn accept(&self, make: impl FnOnce()) -> bool {
        let _made = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_stopped() {
            return false;
        }
        make();
        true
    }
}

/// A search's document asked for through `stop`'s gate (#3883), as a read's header and windows
/// are ([`Stop::accept`]): `make(given)` asks for it, `answer` getting what `given` is given. Once
/// the read is cancelled, nothing is asked for and `answer` gets "cancelled". An answer given at
/// once, while the gate is held, is kept and given once it is let go: the search asks for its next
/// document from that answer, through the gate again.
fn through_gate(stop: &Stop, answer: stac::pages::Answer<'static>, make: impl FnOnce(stac::pages::Answer<'static>)) {
    type Got = Result<Vec<u8>, String>;
    /// While the request is being made, its answer is kept; after, it is given.
    enum Held {
        Asking(Option<Got>),
        Asked,
    }
    let held = std::sync::Arc::new(std::sync::Mutex::new(Held::Asking(None)));
    let to = std::sync::Arc::new(std::sync::Mutex::new(Some(answer)));
    let give = |to: &std::sync::Mutex<Option<stac::pages::Answer<'static>>>, r: Got| {
        let answer = to.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(answer) = answer {
            answer(r);
        }
    };
    let (kept, sent) = (held.clone(), to.clone());
    let given: stac::pages::Answer<'static> = Box::new(move |r| {
        {
            let mut g = kept.lock().unwrap_or_else(|e| e.into_inner());
            if let Held::Asking(slot) = &mut *g {
                *slot = Some(r);
                return;
            }
        }
        give(&sent, r);
    });
    let made = stop.accept(|| make(given));
    let early = match std::mem::replace(&mut *held.lock().unwrap_or_else(|e| e.into_inner()), Held::Asked) {
        Held::Asking(r) => r,
        Held::Asked => None,
    };
    match (made, early) {
        (false, _) => give(&to, Err("cancelled".into())),
        (true, Some(r)) => give(&to, r),
        (true, None) => {}
    }
}

/// Tests: the requests reads with callbacks made, as they are made (`header:` or `values:` and
/// the file's address).
#[cfg(test)]
pub(crate) static DISPATCHED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// What a read with callbacks had for the step under way.
enum Got {
    Header(std::sync::Arc<crate::render::rustgis_tiles::cog::Info>),
    Values(std::sync::Arc<Values>),
}

/// The reads had so far for the step under way: one not had yet is said ([`Miss::Need`]).
struct Stored<'a>(&'a mut std::collections::HashMap<Want, Result<Got, String>>);

impl SliceReads for Stored<'_> {
    fn header(&mut self, href: &str, anonymous: bool) -> Result<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, Miss> {
        let want = Want::Header(href.to_string(), anonymous);
        match self.0.get(&want) {
            Some(Ok(Got::Header(info))) => Ok(info.clone()),
            Some(Ok(Got::Values(_))) => Err(Miss::Failed(format!("{href}: a header was read as values"))),
            Some(Err(e)) => Err(Miss::Failed(e.clone())),
            None => Err(Miss::Need(want)),
        }
    }
    fn values(
        &mut self,
        _: &std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
        href: &str,
        anonymous: bool,
        level: usize,
        cols: (u32, u32),
        rows: (u32, u32),
    ) -> Result<std::sync::Arc<Values>, Miss> {
        let want = Want::Values(href.to_string(), anonymous, level, cols, rows);
        match self.0.get(&want) {
            Some(Ok(Got::Values(read))) => Ok(read.clone()),
            Some(Ok(Got::Header(_))) => Err(Miss::Failed(format!("{href}: values were read as a header"))),
            Some(Err(e)) => Err(Miss::Failed(e.clone())),
            None => Err(Miss::Need(want)),
        }
    }
    fn forget(&mut self, href: &str, anonymous: bool, level: usize, cols: (u32, u32), rows: (u32, u32)) {
        self.0.remove(&Want::Values(href.to_string(), anonymous, level, cols, rows));
    }
}

/// A read with callbacks under way ([`read_with_callbacks`]).
struct Stepping<T: ReadSteps> {
    stop: std::sync::Arc<Stop>,
    /// The request context it was asked in: every read is asked for within it.
    still: Option<crate::render::rustgis_tiles::cache::Still>,
    state: std::sync::Mutex<SteppingState<T>>,
}

struct SteppingState<T: ReadSteps> {
    steps: Option<T>,
    /// The step under way, and what was read for it so far.
    k: usize,
    store: std::collections::HashMap<Want, Result<Got, String>>,
    /// Someone is taking the steps: a read answered at once leaves the next to them.
    driving: bool,
    /// The step under way can be taken (again): it has what it needed last.
    ready: bool,
    done: Option<StepsDone<T::Out>>,
}

/// `steps` taken one after another, each read they need asked for with callbacks and the step
/// taken again once it is had (#3883): the browser's reads, which can't wait. Once `stop` is set,
/// no more is asked for (the reads under way end, for the cache) and `done` gets "cancelled".
fn read_with_callbacks<T: ReadSteps + 'static>(steps: T, stop: std::sync::Arc<Stop>, done: StepsDone<T::Out>) {
    let run = std::sync::Arc::new(Stepping {
        stop,
        still: crate::render::rustgis_tiles::cache::current_still(),
        state: std::sync::Mutex::new(SteppingState {
            steps: Some(steps),
            k: 0,
            store: std::collections::HashMap::new(),
            driving: false,
            ready: true,
            done: Some(done),
        }),
    });
    step_on(&run);
}

impl<T: ReadSteps> Stepping<T> {
    fn state(&self) -> std::sync::MutexGuard<'_, SteppingState<T>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Takes the steps while they have what they need, asking for what one needs next; ends the read
/// once every step is taken, a step fails, or `stop` is set. A read answered at once is taken in
/// place, and this goes on without calling itself again.
fn step_on<T: ReadSteps + 'static>(run: &std::sync::Arc<Stepping<T>>) {
    {
        // Called with what a step needed (or to start): the step can be taken again, here or by
        // whoever is taking them now.
        let mut state = run.state();
        state.ready = true;
        if state.driving {
            return;
        }
        state.driving = true;
    }
    loop {
        let mut state = run.state();
        if !state.ready || state.done.is_none() {
            state.driving = false;
            return;
        }
        state.ready = false;
        if run.stop.is_stopped() {
            let done = state.done.take();
            state.driving = false;
            drop(state);
            if let Some(done) = done {
                done(Err("cancelled".into()));
            }
            return;
        }
        let count = state.steps.as_ref().map_or(0, ReadSteps::count);
        if state.k >= count {
            let (steps, done) = (state.steps.take(), state.done.take());
            state.driving = false;
            drop(state);
            if let (Some(steps), Some(done)) = (steps, done) {
                let out = steps.finish();
                // Cancelled while it finished: cancelled all the same.
                done(if run.stop.is_stopped() { Err("cancelled".into()) } else { out });
            }
            return;
        }
        let SteppingState { steps, store, k, .. } = &mut *state;
        let taken = match steps {
            Some(steps) => steps.step(*k, &mut Stored(store)),
            None => Ok(()),
        };
        match taken {
            Ok(()) => {
                state.k += 1;
                state.store.clear();
                state.ready = true;
            }
            Err(Miss::Failed(e)) => {
                let done = state.done.take();
                state.driving = false;
                drop(state);
                if let Some(done) = done {
                    // A read cut short by the Cancel (or failing after it) is said as cancelled.
                    done(Err(if run.stop.is_stopped() { "cancelled".into() } else { e }));
                }
                return;
            }
            // Cancelled meanwhile (the step itself may have heard it): nothing more asked for.
            Err(Miss::Need(_)) if run.stop.is_stopped() => {
                let done = state.done.take();
                state.driving = false;
                drop(state);
                if let Some(done) = done {
                    done(Err("cancelled".into()));
                }
                return;
            }
            Err(Miss::Need(want)) => {
                // A window's header was read for this step: it is in the store.
                let info = match &want {
                    Want::Values(href, anonymous, ..) => match state.store.get(&Want::Header(href.clone(), *anonymous)) {
                        Some(Ok(Got::Header(info))) => Some(info.clone()),
                        _ => None,
                    },
                    Want::Header(..) => None,
                };
                drop(state);
                // Refused once cancelled, under the lock the Cancel takes: the read ends.
                if !ask_for(run, want, info) {
                    let done = {
                        let mut state = run.state();
                        state.driving = false;
                        state.done.take()
                    };
                    if let Some(done) = done {
                        done(Err("cancelled".into()));
                    }
                    return;
                }
            }
        }
    }
}

/// Asks for `want` within the read's request context, unless the read is cancelled ([`Stop::accept`]):
/// whether it was asked for. Its answer is stored and the step taken again.
fn ask_for<T: ReadSteps + 'static>(
    run: &std::sync::Arc<Stepping<T>>,
    want: Want,
    info: Option<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>>,
) -> bool {
    use crate::render::rustgis_tiles::{cache, cog};
    let answered = run.clone();
    let key = want.clone();
    let answer = move |got: Result<Got, String>| {
        answered.state().store.insert(key, got);
        step_on(&answered);
    };
    let flag = run.stop.flag.clone();
    run.stop.accept(|| {
        #[cfg(test)]
        if let Ok(mut made) = DISPATCHED.lock() {
            made.push(match &want {
                Want::Header(href, _) => format!("header:{href}"),
                Want::Values(href, ..) => format!("values:{href}"),
            });
        }
        cache::with_optional_still(run.still.clone(), || match want {
            Want::Header(href, anonymous) => {
                let fetch = crate::service_logins::fetch_url(anonymous, &href);
                cog::window_info(&fetch, Box::new(move |r| answer(r.map(Got::Header))))
            }
            Want::Values(href, anonymous, level, cols, rows) => match info {
                Some(info) => {
                    let fetch = crate::service_logins::fetch_url(anonymous, &href);
                    cog::read_bands_stepped(
                        &info,
                        &fetch,
                        level,
                        &[0],
                        cols,
                        rows,
                        1,
                        flag,
                        Box::new(move |r| {
                            let read = r.and_then(|mut bands| bands.pop().ok_or_else(|| "no band was read".to_string()));
                            answer(read.map(|v| Got::Values(std::sync::Arc::new(v))));
                        }),
                    )
                }
                None => answer(Err(format!("{href}: its window was asked for before its header was read"))),
            },
        })
    })
}

impl StacCube {
    /// [`StacCube::read_slice`] with callbacks (#3883): the same slice, its files' reads asked for
    /// as they are needed. Once `stop` is set nothing more is asked for, and `done` gets
    /// "cancelled".
    pub(crate) fn read_slice_with_callbacks(
        self: &std::sync::Arc<Self>,
        i: usize,
        piece: usize,
        decided: Option<Decided<'static>>,
        stop: std::sync::Arc<Stop>,
        done: StepsDone<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>>,
    ) {
        match SliceSteps::new(self.clone(), i, piece, decided) {
            Ok(steps) => read_with_callbacks(steps, stop, done),
            Err(e) => done(Err(e)),
        }
    }

    /// [`TimeCube::clear_share`](super::cube::TimeCube::clear_share) with callbacks (#3883).
    pub(crate) fn clear_share_with_callbacks(
        self: &std::sync::Arc<Self>,
        i: usize,
        stop: std::sync::Arc<Stop>,
        done: StepsDone<Option<f64>>,
    ) {
        // The steps hear Cancel through the read's own stop, between their reads.
        match ClearSteps::new(self.clone(), i, &NEVER) {
            Ok(Some(steps)) => read_with_callbacks(steps, stop, done),
            Ok(None) => done(Ok(None)),
            Err(e) => done(Err(e)),
        }
    }
}

/// A STAC cube's slices and clear shares read with callbacks, for the browser's runs (#3883).
impl super::cube::CubeCallbacks for StacCube {
    fn read_slice(
        self: std::sync::Arc<Self>,
        i: usize,
        piece: usize,
        decided: Option<Decided<'static>>,
        stop: std::sync::Arc<Stop>,
        done: StepsDone<Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>>,
    ) {
        self.read_slice_with_callbacks(i, piece, decided, stop, done);
    }
    fn clear_share(self: std::sync::Arc<Self>, i: usize, stop: std::sync::Arc<Stop>, done: StepsDone<Option<f64>>) {
        self.clear_share_with_callbacks(i, stop, done);
    }
}

/// Tests: a reader that says each read is needed ([`Miss::Need`]) before it has it, as a read
/// with callbacks finds its reads, and counts how often each window is looked at once had.
#[cfg(test)]
struct Twice<'a> {
    waiting: Waiting<'a>,
    had: std::collections::HashMap<Want, Got>,
    looks: std::collections::HashMap<Want, usize>,
}

#[cfg(test)]
impl SliceReads for Twice<'_> {
    fn header(&mut self, href: &str, anonymous: bool) -> Result<std::sync::Arc<crate::render::rustgis_tiles::cog::Info>, Miss> {
        let want = Want::Header(href.to_string(), anonymous);
        if let Some(Got::Header(info)) = self.had.get(&want) {
            return Ok(info.clone());
        }
        let info = self.waiting.header(href, anonymous)?;
        self.had.insert(want.clone(), Got::Header(info));
        Err(Miss::Need(want))
    }
    fn values(
        &mut self,
        info: &std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
        href: &str,
        anonymous: bool,
        level: usize,
        cols: (u32, u32),
        rows: (u32, u32),
    ) -> Result<std::sync::Arc<Values>, Miss> {
        let want = Want::Values(href.to_string(), anonymous, level, cols, rows);
        if let Some(Got::Values(read)) = self.had.get(&want) {
            *self.looks.entry(want).or_default() += 1;
            return Ok(read.clone());
        }
        let read = self.waiting.values(info, href, anonymous, level, cols, rows)?;
        self.had.insert(want.clone(), Got::Values(read));
        Err(Miss::Need(want))
    }
    fn forget(&mut self, href: &str, anonymous: bool, level: usize, cols: (u32, u32), rows: (u32, u32)) {
        self.had.remove(&Want::Values(href.to_string(), anonymous, level, cols, rows));
    }
}

#[cfg(test)]
impl StacCube {
    /// Tests: date `i`'s clear share taken step by step as a read with callbacks takes it, each
    /// read needed before it is had; the most times a window was looked at once had, and the most
    /// bands of rows a file was read in.
    pub(crate) fn clear_share_needing_each_read(self: &std::sync::Arc<Self>, i: usize) -> Result<(Option<f64>, usize, usize), String> {
        let Some(mut steps) = ClearSteps::new(self.clone(), i, &NEVER)? else { return Ok((None, 0, 0)) };
        let mut reads = Twice { waiting: Waiting { stop: &NEVER }, had: Default::default(), looks: Default::default() };
        for k in 0..steps.count() {
            loop {
                match steps.step(k, &mut reads) {
                    Ok(()) => break,
                    Err(Miss::Need(_)) => {}
                    Err(Miss::Failed(e)) => return Err(e),
                }
            }
        }
        let most = reads.looks.values().copied().max().unwrap_or(0);
        let mut bands: std::collections::HashMap<&str, std::collections::HashSet<(u32, u32)>> = Default::default();
        for want in reads.looks.keys() {
            if let Want::Values(href, _, _, _, rows) = want {
                bands.entry(href.as_str()).or_default().insert(*rows);
            }
        }
        let in_bands = bands.values().map(|b| b.len()).max().unwrap_or(0);
        Ok((steps.finish()?, most, in_bands))
    }
}

/// A Cancel never set, for steps that hear theirs elsewhere (a read with callbacks' stop).
static NEVER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Rows `piece × rows` on of the area at date `i`, read file by file ([`StacCube::read_slice`]):
/// each file's part of them, its values scaled as its metadata says, a cell the mean of the
/// pixels read in it (one, or a block of the full images'); a cell no file covers (or none has a
/// value for) is NaN. `C` is the cube, borrowed when waited for, shared when read with callbacks.
struct SliceSteps<'a, C: std::ops::Deref<Target = StacCube>> {
    cube: C,
    i: usize,
    decided: Option<Decided<'a>>,
    top: u32,
    h: u32,
    /// Each band's cells' sum and count of the pixels read in them.
    sums: Vec<Vec<f64>>,
    counts: Vec<Vec<u32>>,
    /// The area's grid at the level read: a cell is `factor` × `factor` of its pixels.
    grid: rustgis_data::raster::GeoTransform,
}

impl<'a, C: std::ops::Deref<Target = StacCube>> SliceSteps<'a, C> {
    fn new(cube: C, i: usize, piece: usize, decided: Option<Decided<'a>>) -> Result<Self, String> {
        cube.files.get(i).ok_or_else(|| format!("no date {i}"))?;
        let top = u32::try_from(piece).ok().and_then(|p| p.checked_mul(cube.rows)).filter(|t| *t < cube.height).ok_or("no such piece")?;
        let h = cube.rows.min(cube.height - top);
        let f = cube.factor.max(1);
        let nb = cube.assets.len().max(1);
        let cells = cube.width as usize * h as usize;
        let grid = rustgis_data::raster::GeoTransform {
            pixel_width: cube.transform.pixel_width / f64::from(f),
            pixel_height: cube.transform.pixel_height / f64::from(f),
            ..cube.transform
        };
        Ok(SliceSteps { i, decided, top, h, sums: vec![vec![0.0f64; cells]; nb], counts: vec![vec![0u32; cells]; nb], grid, cube })
    }
}

impl<C: std::ops::Deref<Target = StacCube> + Send> ReadSteps for SliceSteps<'_, C> {
    type Out = Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>;
    fn count(&self) -> usize {
        self.cube.files.get(self.i).map_or(0, Vec::len)
    }
    fn step(&mut self, k: usize, reads: &mut dyn SliceReads) -> Result<(), Miss> {
        let cube = &*self.cube;
        let Some((href, anon, scale, fill, mask, more)) = cube.files.get(self.i).and_then(|f| f.get(k)) else { return Ok(()) };
        let (w, h, top, f) = (cube.width, self.h, self.top, cube.factor.max(1));
        let grid = &self.grid;
        let (wf, top_f, hf) = (i64::from(w) * i64::from(f), i64::from(top) * i64::from(f), i64::from(h) * i64::from(f));
        // Cached per address for the process (`with_info`, a failure too, for a while), so a
        // file's header is fetched once however many pieces and dates read it.
        let info = reads.header(href, *anon)?;
        if info.layout.crs != cube.crs {
            return Err(crate::sources::message_with_address(href, "in another coordinate system than the first file").into());
        }
        let lv = info
            .layout
            .levels
            .get(cube.level)
            .ok_or_else(|| crate::sources::message_with_address(href, "has fewer overviews than the first file"))?;
        let lt = info.layout.transform_of(lv);
        let (dx, dy) = offset_in(grid, &lt)
            .ok_or_else(|| crate::sources::message_with_address(href, "on another grid of pixels than the first file"))?;
        // Averaged, a cell is a block of `f` × `f` of the file's pixels: a tiled file's corner
        // has to fall on a block's, or the blocks would straddle cells ("nearest" reads its
        // overview instead). A file in strips has none to take (#2592): a block its corner
        // cuts takes its pixels from the files on both sides, each counted in the cell's mean.
        if !info.layout.strips && (dx.rem_euclid(i64::from(f)) != 0 || dy.rem_euclid(i64::from(f)) != 0) {
            return Err(crate::sources::message_with_address(
                href,
                "its pixels don't fall in whole cells of the area: take \"resampling\": \"nearest\"",
            )
            .into());
        }
        // The piece's columns and rows in the file's pixels, within the file.
        let (fc0, fc1) = (dx.max(0), (dx + wf).min(i64::from(lv.width)));
        let (fr0, fr1) = ((dy + top_f).max(0), (dy + top_f + hf).min(i64::from(lv.height)));
        if fc1 <= fc0 || fr1 <= fr0 {
            return Ok(());
        }
        // The window meets the area: said once the step has what it reads (below), so a step
        // taken again after a read it needed, or cancelled before it, says nothing yet.
        let met = || cube.met.store(true, std::sync::atomic::Ordering::Relaxed);
        let cols = (fc0 as u32, fc1 as u32);
        let rows = (fr0 as u32, fr1 as u32);
        let across = (fc1 - fc0) as usize;
        let pixels = across * (fr1 - fr0) as usize;
        // The piece's cell of the window's pixel `i`.
        let cell_of = |i: usize| {
            let row = ((fr0 - dy - top_f) as usize + i / across) / f as usize;
            let col = ((fc0 - dx) as usize + i % across) / f as usize;
            row * w as usize + col
        };
        let decided = self.decided.as_deref();
        // First: an item whose window's cells all hold a better date's value, its mask file
        // covering the window (its header says), could fill none and has no pixel to say
        // outside its mask, so neither its mask nor its bands are read.
        if let Some(decided) = decided
            && (0..pixels).all(|i| decided(cell_of(i)))
            && match (&cube.mask, mask) {
                (Some(_), Some((m, m_anon, _))) => {
                    let (_, _, xs, ys) = cube.mask_place(m, *m_anon, &lt, cols, rows, reads)?;
                    xs.iter().chain(&ys).all(Option::is_some)
                }
                _ => cube.mask.is_none(),
            }
        {
            met();
            return Ok(());
        }
        // A masked cube's pixels go in only where the same item's mask lets them through.
        let keep = match (&cube.mask, mask) {
            (Some(test), Some(m)) => Some(cube.mask_window(m, test, &lt, cols, rows, reads)?),
            // Every file of a masked cube has its item's mask (cube_files leaves out the items
            // without one): one that doesn't would let clouds through unsaid.
            (Some(_), None) => return Err(crate::sources::message_with_address(href, "has no quality band to mask its cells by").into()),
            _ => None,
        };
        // First: an item that could fill no cell (each pixel the mask lets through falls in one
        // holding a better date's value) isn't read; one with pixels its mask doesn't cover
        // is, so they are counted and said as they would be.
        if let Some(decided) = decided
            && !keep.as_ref().is_some_and(|k| k.iter().any(Option::is_none))
        {
            let lets = |i: usize| keep.as_ref().is_none_or(|k| k.get(i).copied().flatten() == Some(true));
            if !(0..pixels).any(|i| lets(i) && !decided(cell_of(i))) {
                met();
                return Ok(());
            }
        }
        let bands = std::iter::once((href, *anon, scale, fill)).chain(more.iter().map(|(h, a, s, f)| (h, *a, s, f)));
        // Every band's window is read before any pixel goes in, so a cell's bands are the mean of
        // the same pixels: one with a value in only some of them goes in none (said).
        let nb = cube.assets.len().max(1);
        let mut reads_of: Vec<(std::sync::Arc<Values>, Vec<f32>, (f64, f64))> = Vec::with_capacity(nb);
        for (b, (bh, b_anon, (k, o), fill)) in bands.enumerate() {
            let fill: Vec<f32> = fill.iter().map(|v| *v as f32).collect();
            // The item's other bands are read on its first band's pixels, the same window.
            let read = if b == 0 {
                reads.values(&info, href, *anon, cube.level, cols, rows)?
            } else {
                let bi = reads.header(bh, b_anon)?;
                let same = bi.layout.crs == cube.crs
                    && bi.layout.levels.get(cube.level).is_some_and(|l| {
                        (l.width, l.height) == (lv.width, lv.height) && offset_in(grid, &bi.layout.transform_of(l)) == Some((dx, dy))
                    });
                if !same {
                    return Err(crate::sources::message_with_address(
                        bh,
                        &format!("not on the pixels of its item's {}: assets takes bands of one cell size", cube.assets.join(", ")),
                    )
                    .into());
                }
                reads.values(&bi, bh, b_anon, cube.level, cols, rows)?
            };
            #[cfg(test)]
            if let Ok(mut read) = BANDS_READ.lock() {
                read.push(bh.clone());
            }
            reads_of.push((read, fill, (*k, *o)));
        }
        // Every read had: from here the step changes the slice, and can't be taken again.
        met();
        // The item's pixels with a value that the mask file doesn't cover, and those with a value
        // in only some of the bands asked for.
        let mut outside = 0u64;
        let mut partial = 0u64;
        let pixels = reads_of.iter().map(|(r, ..)| r.0.len()).min().unwrap_or(0);
        for i in 0..pixels {
            let valued = reads_of.iter().filter(|(read, fill, _)| read.0[i].is_finite() && !fill.contains(&read.0[i])).count();
            if valued == 0 {
                continue;
            }
            let clear = match &keep {
                None => true,
                Some(kept) => match kept.get(i).copied().flatten() {
                    Some(clear) => clear,
                    None => {
                        outside += 1;
                        false
                    }
                },
            };
            if !clear {
                continue;
            }
            if valued < reads_of.len() {
                partial += 1;
                continue;
            }
            let cell = cell_of(i);
            for ((read, _, (k, o)), (sum, count)) in reads_of.iter().zip(self.sums.iter_mut().zip(&mut self.counts)) {
                if let (Some(s), Some(n)) = (sum.get_mut(cell), count.get_mut(cell)) {
                    *s += f64::from(read.0[i]) * k + o;
                    *n += 1;
                }
            }
        }
        cube.partial.fetch_add(partial, std::sync::atomic::Ordering::Relaxed);
        if outside > 0
            && let (Ok(mut u), Some((m, _, _))) = (cube.uncovered.lock(), mask)
        {
            u.0 += outside;
            u.1.get_or_insert_with(|| m.clone());
        }
        Ok(())
    }
    fn finish(self) -> Result<Self::Out, String> {
        let cube = &*self.cube;
        let bands: Vec<Vec<f32>> = self
            .sums
            .iter()
            .zip(&self.counts)
            .map(|(sum, count)| sum.iter().zip(count).map(|(s, n)| if *n > 0 { (s / f64::from(*n)) as f32 } else { f32::NAN }).collect())
            .collect();
        let transform = rustgis_data::raster::GeoTransform {
            origin_y: cube.transform.origin_y + f64::from(self.top) * cube.transform.pixel_height,
            ..cube.transform
        };
        let r = rustgis_data::raster::Raster::new(
            &cube.label,
            cube.width,
            self.h,
            bands,
            transform,
            cube.crs,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .map_err(|e| e.to_string())?;
        Ok(Some((std::sync::Arc::new(r), 0)))
    }
}

/// Date `i`'s clear share of the area, mask by mask ([`TimeCube::clear_share`]): the share of a
/// grid of about [`SHARE_PIXELS`] points over the area where some item's mask lets its centre
/// through. Each mask is read at its level nearest the grid's cells, in bands of rows of about
/// that many pixels, `cancel` checked between them and heard within each read.
///
/// [`TimeCube::clear_share`]: super::cube::TimeCube::clear_share
struct ClearSteps<'a, C: std::ops::Deref<Target = StacCube>> {
    cube: C,
    test: super::cube_mask::Test,
    masks: Vec<Mask>,
    cancel: &'a std::sync::atomic::AtomicBool,
    /// The grid's west, top and bottom, its points' spacing, and its size.
    x0: f64,
    y1: f64,
    size: f64,
    step: (f64, f64),
    across: u32,
    down: u32,
    clear: Vec<bool>,
    /// The mask under way and its next band of grid rows: a step taken again after a read it
    /// needed goes on from there, each band read and counted once.
    at: usize,
    row: u32,
}

impl<'a, C: std::ops::Deref<Target = StacCube>> ClearSteps<'a, C> {
    /// `None` for a cube with no mask, which has no clear share.
    fn new(cube: C, i: usize, cancel: &'a std::sync::atomic::AtomicBool) -> Result<Option<Self>, String> {
        let Some(test) = cube.mask.clone() else { return Ok(None) };
        let files = cube.files.get(i).ok_or_else(|| format!("no date {i}"))?;
        let masks: Vec<Mask> = files.iter().filter_map(|f| f.4.clone()).collect();
        let t = &cube.transform;
        let (x0, x1) = (t.origin_x, t.origin_x + f64::from(cube.width) * t.pixel_width);
        let (y1, y0) = (t.origin_y, t.origin_y + f64::from(cube.height) * t.pixel_height);
        let size = (((x1 - x0) * (y1 - y0)).abs() / share_pixels()).sqrt().max(t.pixel_width.abs());
        let cells = |a: f64, b: f64| ((b - a).abs() / size).ceil().clamp(1.0, 1e5) as u32;
        let (across, down) = (cells(x0, x1), cells(y0, y1));
        // The grid fitted to the area, so every sample's centre is inside it.
        let step = ((x1 - x0) / f64::from(across), (y1 - y0).abs() / f64::from(down));
        let clear = vec![false; across as usize * down as usize];
        Ok(Some(ClearSteps { cube, test, masks, cancel, x0, y1, size, step, across, down, clear, at: usize::MAX, row: 0 }))
    }

    /// Cancel, said as the run's: a read it cut short says so too.
    fn heard<T>(&self, r: Result<T, Miss>) -> Result<T, Miss> {
        match r {
            Err(Miss::Failed(_)) if self.cancel.load(std::sync::atomic::Ordering::Relaxed) => Err(Miss::Failed("cancelled".into())),
            r => r,
        }
    }
}

impl<C: std::ops::Deref<Target = StacCube> + Send> ReadSteps for ClearSteps<'_, C> {
    type Out = Option<f64>;
    fn count(&self) -> usize {
        self.masks.len()
    }
    /// Mask `k`: the grid's points it lets through marked clear. Taken again after a read it
    /// needed, it goes on from the band of rows that needed it.
    fn step(&mut self, k: usize, reads: &mut dyn SliceReads) -> Result<(), Miss> {
        use super::cube_mask::{nearest, span};
        use std::sync::atomic::Ordering::Relaxed;
        let Some((href, anon, stored)) = self.masks.get(k).cloned() else { return Ok(()) };
        let header = reads.header(&href, anon);
        let info = self.heard(header)?;
        if info.layout.crs != self.cube.crs {
            return Err(crate::sources::message_with_address(&href, "a mask in another coordinate system than its band").into());
        }
        let level = level_near(&info.layout, self.size);
        let Some(lv) = info.layout.levels.get(level) else { return Ok(()) };
        let mt = info.layout.transform_of(lv);
        let (sx, sy) = self.step;
        let (gw, gh) = (self.across, self.down);
        let xs = nearest(self.x0, sx, (0, gw), mt.origin_x, mt.pixel_width, lv.width);
        let Some(mc) = span(&xs) else { return Ok(()) };
        // A band of grid rows reads about SHARE_PIXELS of the mask's pixels.
        let per_row = f64::from(mc.1 - mc.0) * (sy / mt.pixel_height.abs()).max(1.0);
        let band = (share_pixels() / per_row).floor().clamp(1.0, f64::from(gh)) as u32;
        if self.at != k {
            (self.at, self.row) = (k, 0);
        }
        let mut r = self.row;
        while r < gh {
            if self.cancel.load(Relaxed) {
                return Err(Miss::Failed("cancelled".into()));
            }
            let next = r.saturating_add(band).min(gh);
            let ys = nearest(self.y1, -sy, (r, next), mt.origin_y, mt.pixel_height, lv.height);
            if let Some(mr) = span(&ys) {
                let read = mask_values(reads, &info, &href, anon, level, mc, mr);
                let read = self.heard(read)?;
                let m = &read.0;
                let across = (mc.1 - mc.0) as usize;
                for (j, y) in ys.iter().enumerate() {
                    let Some(y) = y else { continue };
                    for (kx, x) in xs.iter().enumerate() {
                        let Some(x) = x else { continue };
                        let v = m.get((y - mr.0) as usize * across + (x - mc.0) as usize);
                        if v.is_some_and(|v| !stored.contains(v) && self.test.accepts(*v))
                            && let Some(c) = self.clear.get_mut((r as usize + j) * gw as usize + kx)
                        {
                            *c = true;
                        }
                    }
                }
                // Counted: its window is let go, and a step taken again goes on past it.
                reads.forget(&href, anon, level, mc, mr);
            }
            r = next;
            self.row = next;
        }
        Ok(())
    }
    fn finish(self) -> Result<Self::Out, String> {
        Ok(Some(self.clear.iter().filter(|c| **c).count() as f64 / self.clear.len().max(1) as f64))
    }
}

/// `stac.addCube` (opengeos/RustGIS#559): a STAC collection's band as a data cube on the time
/// slider. The items found are grouped by the grid tile they cover (the tile their properties
/// name, else their bounding box) and by day; each tile becomes a tile layer that reads a file
/// per date in place, the slider showing the last date in its window. A range, when given, is
/// the same for every date and tile, so a grey means one value throughout.
/// The desktop app searches and samples on a thread of its own with Cancel ([`cube_ahead`]).
fn add_cube(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("in the web app, a STAC data cube can't be added yet".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let read = match super::reads::take::<Result<CubeRead, String>>(s, ADDING_CUBE) {
            Some(read) => read?,
            None => CubeAdd::of(s, p)?.read()?,
        };
        read.land(s)
    }
}

/// What `stac.addCube` is called while it reads on a thread of its own.
const ADDING_CUBE: &str = "Add STAC Data Cube";

#[cfg(not(target_arch = "wasm32"))]
fn cube_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let asked = CubeAdd::of(s, p)?;
    Ok(Some(super::reads::ahead(ADDING_CUBE, ADDING_CUBE.into(), move || asked.read())).into())
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as cube_ahead;

/// A data cube `stac.addCube` adds, captured from the session before anything is read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct CubeAdd {
    search: CubeSearch,
    /// The range given; with `auto`, worked out from a sample.
    range: Option<(f64, f64)>,
    auto: bool,
    name: Option<String>,
    attribution: Option<String>,
    connection: Option<Value>,
    anonymous: bool,
    /// How many more tile layers the map takes.
    room: usize,
    /// The time slider's own dates.
    slider: Vec<f64>,
    /// Each tile layer's first file has its header read before it is added: not for a command run
    /// on the frame, which waits for nothing ([`Session::leave_downloads`]).
    probes: bool,
}

/// One tile layer of a cube: a file per date.
#[cfg(not(target_arch = "wasm32"))]
struct CubeTile {
    name: String,
    first: String,
    urls: Vec<(f64, String)>,
    time_public: Vec<f64>,
    anonymous: bool,
}

/// A data cube found and checked, its tile layers to be added.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct CubeRead {
    layers: Vec<CubeTile>,
    /// The first file of each was found to be a cloud-optimised GeoTIFF.
    probed: bool,
    /// The grid tiles found.
    tiles: usize,
    dates: Vec<f64>,
    items: usize,
    without: usize,
    duplicates: usize,
    sampled: Option<[f64; 2]>,
    attribution: Option<String>,
    connection: Option<Value>,
    said: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl CubeAdd {
    pub(crate) fn of(s: &mut Session, p: &Value) -> Result<CubeAdd, String> {
        let bound = crate::service_logins::request_params(s, p)?.into_owned();
        let p = &bound;
        // "auto": worked out from a sample of the files once they are found (an entry of the cube
        // catalog that gives none, as JAXA Earth's don't).
        let auto = p.get("range").and_then(Value::as_str).is_some_and(|r| r.trim() == "auto");
        let range = match p.get("range").filter(|v| !v.is_null() && !auto) {
            None => None,
            Some(v) => {
                // Two finite numbers, nothing else: a value that isn't one is refused, not skipped.
                let r: Option<Vec<f64>> =
                    v.as_array().filter(|a| a.len() == 2).and_then(|a| a.iter().map(|x| x.as_f64().filter(|x| x.is_finite())).collect());
                match r.as_deref() {
                    Some([lo, hi]) if lo < hi => Some((*lo, *hi)),
                    _ => return Err("range is [low, high], low below high, or \"auto\"".into()),
                }
            }
        };
        // The credit each tile layer of the cube shows (a catalog entry's, as JAXA's terms ask).
        if p.get("attribution").is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err("attribution is text, at most 500 characters".into());
        }
        let attribution = ps(p, "attribution").map(str::trim).filter(|a| !a.is_empty()).map(str::to_string);
        // A project keeps 500 characters of a tile layer's credit (TileLayer::repair): a longer one
        // is refused, not cut on the way.
        if let Some(n) = attribution.as_ref().map(|a| a.chars().count()).filter(|n| *n > 500) {
            return Err(format!("attribution is {n} characters; a tile layer's credit is at most 500"));
        }
        let search = cube_search(s, p, MAX_CUBE_ITEMS, None, &[])?;
        Ok(CubeAdd {
            search,
            range,
            auto,
            name: ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string),
            attribution,
            connection: p.get("connection").cloned(),
            anonymous: s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true),
            room: rustgis_map::tiles::MAX_TILE_LAYERS.saturating_sub(s.map().tiles.len()),
            slider: s.map().time.as_ref().map(|t| t.dates.clone()).unwrap_or_default(),
            probes: !s.leave_downloads,
        })
    }

    /// Searches the collection, checks what it found, samples a range and reads each tile layer's
    /// first header, waiting for each; Cancel is looked at between them.
    pub(crate) fn read(self) -> Result<CubeRead, String> {
        let CubeAdd { search, range, auto, name, attribution, connection, anonymous, room, slider, probes } = self;
        let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
        check()?;
        let mut said: Vec<String> = Vec::new();
        let found = search.items_blocking();
        check()?;
        let CubeFiles {
            mut tiles,
            scale,
            mut scales,
            mut nodata,
            items,
            named_tiles,
            without,
            duplicates,
            scales_differ,
            coded,
            collection,
            asset,
            ..
        } = search.files(found, &mut |why| said.push(why), &region_finder(None, probe_bucket))?;
        for by_day in tiles.values_mut() {
            read_shared_files_one_way(by_day, &mut nodata, &mut scales);
        }
        // A tile layer's look has no way to name them, so on the map they are values.
        if coded > 0 {
            said.push(format!(
                "{collection}: {coded} file(s) mark failed retrievals with codes, which the map draws as values (inside its range or stretch); Trend Analysis and cube summaries skip them"
            ));
        }
        // Refused before anything is read for a range. A tile layer per grid tile, each reading its
        // first file's header, within the map's room for tile layers: a catalog without grid tiles
        // (keyed by footprint) could make hundreds.
        if tiles.len() > room {
            // Items naming no grid tile are told apart by footprint, which can differ scene by scene.
            let why = if !named_tiles {
                format!("{collection}'s items name no grid tile, so each footprint counts as one")
            } else {
                "take a smaller area".to_string()
            };
            return Err(format!(
                "{} grid tiles, and the map has room for {room} more tile layers (at most {}): {why}",
                tiles.len(),
                rustgis_map::tiles::MAX_TILE_LAYERS
            ));
        }
        // Every file a web address of sane length, as a project keeps them (TileLayer::repair),
        // so the cube reopens as it was made.
        if let Some((bad, _)) = tiles.values().flat_map(|by_day| by_day.values()).find(|(h, _)| {
            let plain = crate::render::rustgis_tiles::logins::inner(h);
            let lower = plain.to_ascii_lowercase();
            !(lower.starts_with("https://") || lower.starts_with("http://")) || plain.len() > 4000
        }) {
            return Err(format!(
                "{}: a data cube's files are read in place from web addresses (http, https)",
                bad.chars().take(200).collect::<String>()
            ));
        }
        // The cube's dates, all its tiles' (as the slider will step through them), within the
        // slider's steps, its own dates included when it has them: refused before the sample too.
        let mut dates: Vec<f64> = tiles.values().flat_map(|by_day| by_day.keys()).map(|d| *d as f64 * 86_400_000.0).collect();
        dates.sort_by(f64::total_cmp);
        dates.dedup();
        // At most MAX_CUBE_ITEMS dates, well under the slider's steps; were it ever more, the cube
        // is refused rather than left with files the slider can't reach.
        if dates.len() > rustgis_map::time::MAX_STEPS {
            return Err(format!("{} dates; the time slider takes {} at most", dates.len(), rustgis_map::time::MAX_STEPS));
        }
        if !slider.is_empty() {
            let mut all: Vec<f64> = slider.iter().chain(&dates).copied().collect();
            all.sort_by(f64::total_cmp);
            all.dedup();
            if all.len() > rustgis_map::time::MAX_STEPS {
                return Err(format!(
                    "the time slider's dates and the cube's make {}, more than its {} steps: take a shorter period",
                    all.len(),
                    rustgis_map::time::MAX_STEPS
                ));
            }
        }
        // A range from the files themselves: one for every date and tile, as a range given is.
        let mut sampled = None;
        let range = if !auto {
            range
        } else if scales_differ {
            said.push(format!(
                "the {asset} files don't all have the same scale and offset, so no one range fits them all: each file is stretched on its own"
            ));
            None
        } else if let Some((k, o)) = scale.filter(|(k, o)| *k == 0.0 || !k.is_finite() || !o.is_finite()) {
            said.push(format!(
                "the {asset} files' metadata gives a scale of {k} and an offset of {o}, so no range in the band's units fits them: each file is stretched on its own"
            ));
            None
        } else {
            check()?;
            match sample_range(&tiles, &scales, scale, &nodata, anonymous) {
                Ok(Sample::Range(r)) => {
                    sampled = Some(r);
                    Some((r[0], r[1]))
                }
                // Classes drawn in their own colours take no range.
                Ok(Sample::Classes) => {
                    said.push(format!(
                        "{collection}: the {asset} files are classes drawn in their own colours, so no range is set for them"
                    ));
                    None
                }
                Ok(Sample::Empty) => {
                    said.push(format!("{collection}: the sample of the {asset} files holds no values to set a range by, so each file is stretched on its own"));
                    None
                }
                Err(e) => {
                    // Cancelled, not a sample that failed.
                    check()?;
                    said.push(format!(
                        "{collection}: the {asset} files couldn't be sampled for a range ({e}), so each file is stretched on its own"
                    ));
                    None
                }
            }
        };
        // One range can't hold if the files store their values alike no longer (a processing
        // change of scale or offset partway).
        if range.is_some() && scales_differ {
            return Err(format!(
                "the {asset} files don't all have the same scale and offset, so one range can't fit them all: leave range out"
            ));
        }
        // The range in the files' stored values.
        let look = match (range, scale) {
            (Some(_), Some((k, o))) if k == 0.0 || !k.is_finite() || !o.is_finite() => {
                return Err(format!(
                    "the {asset} files' metadata gives a scale of {k} and an offset of {o}, so a range in the band's units can't be set: leave range out"
                ));
            }
            (Some((lo, hi)), Some((k, o))) => {
                let (a, b) = ((lo - o) / k, (hi - o) / k);
                format!("#range={},{}", a.min(b), a.max(b))
            }
            (Some((lo, hi)), None) => format!("#range={lo},{hi}"),
            (None, _) => String::new(),
        };
        let base = name.unwrap_or_else(|| format!("{collection} {asset}"));
        let many = tiles.len() > 1;
        let mut layers = Vec::new();
        for (tile, by_day) in &tiles {
            // Each date's file keeps the cube's look, and says it is a data cube's: the map draws
            // it in place in strips too (#2592), at every date the slider shows.
            let urls: Vec<(f64, String)> = by_day
                .iter()
                .map(|(d, (u, _))| {
                    let file = format!("{u}{look}");
                    let mut cube = crate::render::rustgis_tiles::cog::split(&file).1;
                    cube.cube = true;
                    (*d as f64 * 86_400_000.0, crate::render::rustgis_tiles::cog::with_look(&file, &cube))
                })
                .collect();
            // Public `s3://` dates keep clean https:// URLs on the tile layer while staying anonymous
            // when probed and drawn (#5906): the whole layer where every date is, else date by date
            // beside those a login is for (#5922), one of which the layer is added by, so it takes
            // that login.
            let time_public: Vec<f64> = by_day.iter().filter(|(_, (_, pub_s3))| *pub_s3).map(|(d, _)| *d as f64 * 86_400_000.0).collect();
            let tile_anonymous = anonymous || time_public.len() == urls.len();
            // (`urls` is a day each, in the days' order.)
            let first = urls.iter().zip(by_day.values()).find(|(_, (_, pub_s3))| tile_anonymous || !*pub_s3);
            let Some(first) = first.map(|((_, first), _)| first.clone()) else { continue };
            let name = if many { format!("{base} {tile}") } else { base.clone() };
            if probes {
                use crate::render::rustgis_tiles::cog;
                check()?;
                let file = first.split('#').next().unwrap_or(&first);
                let header = cog::probe_blocking(&crate::service_logins::fetch_url(tile_anonymous, &first));
                check()?;
                if !header.map_err(|e| crate::sources::message_with_address(file, &e))? {
                    return Err(format!("{file}: not a cloud-optimised GeoTIFF read in place; a data cube needs those"));
                }
            }
            layers.push(CubeTile { name, first, urls, time_public, anonymous: tile_anonymous });
        }
        Ok(CubeRead {
            tiles: tiles.len(),
            probed: probes,
            layers,
            dates,
            items,
            without,
            duplicates,
            sampled,
            attribution,
            connection,
            said,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl CubeRead {
    pub(crate) fn land(self, s: &mut Session) -> CmdResult {
        let CubeRead { layers, probed, tiles, mut dates, items, without, duplicates, sampled, attribution, connection, said } = self;
        for why in said {
            s.warn(why);
        }
        let mut added = Vec::new();
        // What the map had: a cube that can't be added whole puts its tile layers back as they
        // were (those it replaced, the same cube added before, included) and takes out the layers
        // it added. The rest (the view a file framed, the slider) comes back with the project
        // snapshot the command runs under (`Session::guarded`), as for any command that fails.
        let (tiles_before, layers_before): (Vec<rustgis_map::TileLayer>, Vec<u32>) =
            (s.map().tiles.clone(), s.map().layers.iter().map(|l| l.id).collect());
        let undo = |s: &mut Session| {
            let m = s.map_mut();
            m.tiles = tiles_before.clone();
            m.layers.retain(|l| layers_before.contains(&l.id));
        };
        for CubeTile { name, first, urls, time_public, anonymous: tile_anonymous } in layers {
            let mut add = json!({"url": &first, "name": name, "cube": true});
            // Its header read, it is a GeoTIFF whatever its address says.
            if probed {
                add["cog"] = json!(true);
            }
            if tile_anonymous {
                add["anonymous"] = json!(true);
            } else if let Some(connection) = connection.as_ref() {
                add["connection"] = connection.clone();
            }
            let r = match super::layer::add_url(s, &add) {
                Ok(r) => r,
                Err(e) => {
                    undo(s);
                    return Err(e);
                }
            };
            let file = first.split('#').next().unwrap_or(&first);
            // A file left to the app to download (a plugin's command in the app, whose address
            // doesn't name a GeoTIFF) added nothing yet, and would come as a file read whole.
            if r.get("pending").and_then(Value::as_bool) == Some(true) {
                undo(s);
                return Err(format!(
                    "{file}: left to the app to download, not read in place as a GeoTIFF; a data cube needs cloud-optimised GeoTIFFs (.tif) read in place"
                ));
            }
            // The tile layer add_url put in (at the index it gives, and the file's address) follows
            // the slider through its dates; a file read whole instead (a GeoTIFF that isn't
            // cloud-optimised) can't.
            let m = s.map_mut();
            let at = r.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
            match at.and_then(|i| m.tiles.get_mut(i)).filter(|t| t.url.split('#').next() == Some(file)) {
                Some(t) => {
                    t.time_urls = urls;
                    t.time_public = time_public;
                    t.name = name;
                    if tile_anonymous {
                        t.anonymous = true;
                        t.connection.clear();
                    }
                    t.settle_public_dates();
                    if let Some(a) = &attribution {
                        t.attribution = a.clone();
                    }
                    added.push(r);
                }
                None => {
                    undo(s);
                    return Err(format!("{file}: not a cloud-optimised GeoTIFF read in place; a data cube needs those"));
                }
            }
        }
        if let Err(e) = cube_slider(s, &mut dates, &json!({})) {
            undo(s);
            return Err(e);
        }
        let mut out = json!({"items": items, "tiles": tiles, "dates": dates.len(), "layers": added.len()});
        if let Some(r) = sampled {
            out["range"] = json!(r);
            out["rangeFrom"] = json!("sample");
        }
        if without > 0 {
            out["skipped"] = json!(without);
        }
        if duplicates > 0 {
            out["duplicates"] = json!(duplicates);
        }
        Ok(out)
    }
}

/// Turns the time slider on over a data cube's dates (sorted and deduplicated here), or, when it
/// is on, takes them in (its own dates and the cube's, or its span widened to theirs), so every
/// file can be reached. `fresh`: what else a slider turned on here is set to (AlphaEarth's years
/// shown as years). Refused, the slider unchanged, when the dates are more than its steps: a cube
/// left with files the slider can't reach would say nothing of them.
pub(crate) fn cube_slider(s: &mut Session, dates: &mut Vec<f64>, fresh: &Value) -> Result<(), String> {
    dates.sort_by(f64::total_cmp);
    dates.dedup();
    if dates.len() > rustgis_map::time::MAX_STEPS {
        return Err(format!("{} dates; the time slider takes {} at most", dates.len(), rustgis_map::time::MAX_STEPS));
    }
    let slider = match s.map().time.as_ref() {
        None => {
            let mut q = if fresh.is_object() { fresh.clone() } else { json!({}) };
            q["dates"] = json!(dates);
            q
        }
        Some(t) if !t.dates.is_empty() => {
            let mut all: Vec<f64> = t.dates.iter().chain(dates.iter()).copied().collect();
            all.sort_by(f64::total_cmp);
            all.dedup();
            if all.len() > rustgis_map::time::MAX_STEPS {
                return Err(format!(
                    "the time slider's dates and the cube's make {}, more than its {} steps: take a shorter period",
                    all.len(),
                    rustgis_map::time::MAX_STEPS
                ));
            }
            json!({"dates": all, "date": t.current})
        }
        Some(t) => {
            let (first, last) = (dates.first().copied().unwrap_or(t.start), dates.last().copied().unwrap_or(t.end));
            let (a, z) = (t.start.min(first), t.end.max(last));
            // Its steps over the span widened (an hourly slider over years): past what it lists,
            // the cube's later dates couldn't be reached.
            let n = rustgis_data::time::steps(a, z, t.unit, t.interval, rustgis_map::time::MAX_STEPS + 1).len();
            if n > rustgis_map::time::MAX_STEPS {
                return Err(format!(
                    "the time slider's steps over the cube's period would be more than its {}: make its step longer (time.set unit) or take a shorter period",
                    rustgis_map::time::MAX_STEPS
                ));
            }
            // Each of the cube's dates shown at some step: a step longer than the dates' spacing
            // (two years over yearly files) shows the later of two in one window, never the other.
            let mut w = t.clone();
            (w.start, w.end) = (a, z);
            let mut shown = vec![false; dates.len()];
            for step in w.steps() {
                w.current = step;
                let (from, to) = w.window();
                let i = dates.partition_point(|d| *d < to);
                if let Some(seen) = i.checked_sub(1).filter(|&j| dates.get(j).is_some_and(|d| *d >= from)).and_then(|j| shown.get_mut(j)) {
                    *seen = true;
                }
            }
            let unseen: Vec<String> =
                dates.iter().zip(&shown).filter(|(_, s)| !**s).map(|(d, _)| rustgis_data::time::format(*d, "YYYY-MM-DD")).collect();
            if !unseen.is_empty() {
                let more = if unseen.len() > 5 { format!(" and {} more", unseen.len() - 5) } else { String::new() };
                return Err(format!(
                    "the time slider's step never shows {} of the cube's {} dates on their own ({}{more}): make its step shorter (time.set unit, interval) or turn it off first",
                    unseen.len(),
                    dates.len(),
                    unseen.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            json!({"start": a, "end": z, "date": t.current})
        }
    };
    super::time::set(s, &slider).map(|_| ())
}

/// The files a cube's range is sampled from, at most, and the most pixels a side read from each.
#[cfg(not(target_arch = "wasm32"))]
const SAMPLE_FILES: usize = 4;
#[cfg(not(target_arch = "wasm32"))]
const SAMPLE_SIDE: u32 = 512;

/// A file another date gives by its web address is read with that date's login at both, so it isn't
/// public ([`rustgis_map::TileLayer::settle_public_dates`]), nor for the sample of the cube's range.
/// `by_day` holds each date's address and whether it is public.
#[cfg(not(target_arch = "wasm32"))]
fn read_shared_files_one_way(
    by_day: &mut std::collections::BTreeMap<i64, (String, bool)>,
    nodata: &mut std::collections::HashMap<String, Vec<f64>>,
    scales: &mut std::collections::HashMap<String, (f64, f64)>,
) {
    use rustgis_map::tiles::file_of;
    let private: std::collections::HashMap<String, String> =
        by_day.values().filter(|(_, s3)| !*s3).map(|(u, _)| (file_of(u).to_string(), u.clone())).collect();
    for file in by_day.values_mut().filter(|(_, s3)| *s3) {
        // (By that date's own address, which holds the login it is bound to.)
        if let Some(bound) = private.get(file_of(&file.0)) {
            // What its item said of the file goes with it, unless the other date's said its own.
            if let Some(own) = nodata.get(&file.0).cloned() {
                nodata.entry(bound.clone()).or_insert(own);
            }
            if let Some(own) = scales.get(&file.0).copied() {
                scales.entry(bound.clone()).or_insert(own);
            }
            *file = (bound.clone(), false);
        }
    }
}

/// A band's range from a sample of a cube's files (`"range": "auto"`), as GeoLibre's JAXA Earth
/// panel sets one: the newest file of up to four of its tiles (spread over them), each read at its
/// finest overview no larger than 512 pixels a side (the middle of its coarsest one otherwise),
/// its values scaled as its metadata says, its codes for no value left out, and the 2nd to 98th
/// percentiles of them all ([`cubes::percentile_range`]). The first read of a file's header is a
/// step Cancel doesn't interrupt.
#[cfg(not(target_arch = "wasm32"))]
fn sample_range(
    tiles: &std::collections::BTreeMap<String, std::collections::BTreeMap<i64, (String, bool)>>,
    scales: &std::collections::HashMap<String, (f64, f64)>,
    scale: Option<(f64, f64)>,
    nodata: &std::collections::HashMap<String, Vec<f64>>,
    anonymous: bool,
) -> Result<Sample, String> {
    use crate::render::rustgis_tiles::{cog, cubes};
    let newest: Vec<&(String, bool)> = tiles.values().filter_map(|by_day| by_day.values().next_back()).collect();
    let n = newest.len();
    let picked: Vec<&(String, bool)> = (0..n.min(SAMPLE_FILES)).filter_map(|i| newest.get(i * n / n.min(SAMPLE_FILES))).copied().collect();
    let mut values = Vec::new();
    for (href, public_s3) in picked {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let fetch_href = crate::service_logins::fetch_url(anonymous || *public_s3, href);
        let info = values_header(&fetch_href, &uncancelled())?;
        let l = &info.layout;
        if l.palette.is_some() {
            return Ok(Sample::Classes);
        }
        let level = l.levels.iter().position(|v| v.width.max(v.height) <= SAMPLE_SIDE).or(l.levels.len().checked_sub(1));
        let Some((level, lv)) = level.and_then(|i| l.levels.get(i).map(|lv| (i, lv))) else {
            return Err(format!("{href}: it has no image to sample"));
        };
        let (w, h) = (lv.width.min(SAMPLE_SIDE), lv.height.min(SAMPLE_SIDE));
        let (c0, r0) = ((lv.width - w) / 2, (lv.height - h) / 2);
        let read = cog::read_values_blocking(&info, &fetch_href, level, 0, (c0, c0 + w), (r0, r0 + h))?;
        let (k, o) = scales.get(href).copied().or(scale).unwrap_or((1.0, 0.0));
        let fill: Vec<f32> = nodata.get(href).map(|f| f.iter().map(|v| *v as f32).collect()).unwrap_or_default();
        values.extend(read.into_iter().filter(|v| v.is_finite() && !fill.contains(v)).map(|v| f64::from(v) * k + o));
    }
    if values.is_empty() {
        return Ok(Sample::Empty);
    }
    // Values there, but spread wider than a number holds (a scale from hostile metadata).
    cubes::percentile_range(values).map(Sample::Range).ok_or_else(|| "its values spread wider than one range can hold".to_string())
}

/// What a sample of a cube's files gives for its range.
#[cfg(not(target_arch = "wasm32"))]
enum Sample {
    Range([f64; 2]),
    /// No value in it.
    Empty,
    /// The files are a palette's classes, drawn in their own colours.
    Classes,
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rustgis_data::raster::GeoTransform;

    /// Once the run is cancelled, no header or window is asked for: a step may read several.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn no_read_is_asked_for_once_the_run_is_cancelled() {
        use super::{Miss, SliceReads as _, Waiting, uncancelled};
        let _cancelled = rustgis_data::progress::also_stop_when(std::sync::Arc::new(true.into()));
        let said = rustgis_data::progress::check().unwrap_err().to_string();
        let stop = uncancelled();
        let Err(Miss::Failed(e)) = (Waiting { stop: &stop }).header("https://headers.invalid/a.tif", true) else { panic!("read") };
        // Not a wait given up, which names the file it asked for.
        assert_eq!(e, said);
    }

    /// Nor is a bucket probed again, or another one, for a run cancelled during a probe.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn no_bucket_is_probed_once_the_run_is_cancelled() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let _run = rustgis_data::progress::also_stop_when(cancel.clone());
        let probes = AtomicUsize::new(0);
        let region_of = super::region_finder(None, |_| {
            probes.fetch_add(1, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            Err("no answer".into())
        });
        for bucket in ["one", "two"] {
            assert!(region_of(&format!("s3://{bucket}/a.tif")).is_err());
        }
        assert_eq!(probes.load(Ordering::Relaxed), 1);
    }

    /// Only the Planetary Computer's own Azure files are signed, so only its cubes and trends are refused for it (#3752).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cube_of_signed_files_is_refused_for_the_planetary_computer_only() {
        let azure = ["https://overturemapswestus2.blob.core.windows.net/release/a.tif".to_string()];
        let plain = ["https://data.example.org/a.tif".to_string()];
        let pc = crate::render::rustgis_tiles::stac::PLANETARY_COMPUTER;
        let refused = super::refuse_signed(pc, "c", azure.iter()).unwrap_err();
        assert!(refused.starts_with("c's files are reached through signed addresses"), "{refused}");
        assert!(super::refuse_signed("https://stac.overturemaps.org/v1", "c", azure.iter()).is_ok());
        assert!(super::refuse_signed("http://127.0.0.1:9/v1", "c", azure.iter()).is_ok());
        assert!(super::refuse_signed(pc, "c", plain.iter()).is_ok());
    }

    /// A cube of the Planetary Computer's signed files is refused from what its search found,
    /// which both builds take (the one waited for, and the browser's with callbacks, #3883) before
    /// any header is read; the same items found through another API are kept.
    #[test]
    fn a_cube_search_found_with_callbacks_refuses_signed_files() {
        use crate::render::rustgis_tiles::stac;
        let body = serde_json::json!({"type": "FeatureCollection", "features": [{"type": "Feature", "id": "i", "bbox": [0, 0, 1, 1],
            "properties": {"datetime": "2024-06-01T00:00:00Z"},
            "assets": {"B04": {"href": "https://sentinel2l2a01.blob.core.windows.net/sentinel2-l2/a.tif"}}}]})
        .to_string();
        let search = |api: &str| super::CubeSearch {
            api: api.to_string(),
            collection: "c".into(),
            asset: "B04".into(),
            mask: None,
            others: Vec::new(),
            max_items: 10,
            anonymous: false,
            how: super::SearchHow::Api(format!("{api}/search")),
        };
        let items = stac::parse_items(body.as_bytes(), "https://x.org/v1/search").unwrap().0;
        let mut warned = Vec::new();
        let refused = search(stac::PLANETARY_COMPUTER)
            .files(Ok((items.clone(), 0)), &mut |w| warned.push(w), &|_| Ok(None))
            .err()
            .unwrap_or_default();
        assert!(refused.starts_with("c's files are reached through signed addresses"), "{refused}");
        let kept = search("https://earth-search.example.org/v1")
            .files(Ok((items, 0)), &mut |w| warned.push(w), &|_| Ok(None))
            .map(|f| f.tiles.len());
        assert_eq!(kept, Ok(1));
        assert!(warned.is_empty(), "{warned:?}");
    }

    /// A build with callbacks cancelled while its files' buckets are being placed probes no other
    /// bucket, nor the same bucket again (#3883): the first probe, cancelling as it times out, is
    /// the last, its retry not started; with no Cancel each bucket is probed once.
    #[test]
    fn a_cancel_while_buckets_are_placed_probes_no_other() {
        use crate::render::rustgis_tiles::stac;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let features: Vec<_> = ["a", "b", "c"]
            .iter()
            .enumerate()
            .map(|(n, bucket)| {
                serde_json::json!({"type": "Feature", "id": format!("i{n}"), "bbox": [0, 0, 1, 1],
                    "properties": {"datetime": format!("2024-06-0{}T00:00:00Z", n + 1)},
                    "assets": {"B04": {"href": format!("s3://rustgis-test-{bucket}/{n}.tif")}}})
            })
            .collect();
        let body = serde_json::json!({"type": "FeatureCollection", "features": features}).to_string();
        let items = stac::parse_items(body.as_bytes(), "https://x.org/v1/search").unwrap().0;
        let search = || super::CubeSearch {
            api: "https://x.org/v1".into(),
            collection: "c".into(),
            asset: "B04".into(),
            mask: None,
            others: Vec::new(),
            max_items: 10,
            anonymous: false,
            how: super::SearchHow::Api("https://x.org/v1/search".into()),
        };
        let probes = AtomicUsize::new(0);
        let stop = super::Stop::default();
        // Cancelled while its first probe times out: the probe's retry isn't started either.
        let cancelling = |u: &str| {
            probes.fetch_add(1, Ordering::SeqCst);
            stop.cancel();
            Err(crate::render::rustgis_tiles::failure::Failure::new(u, "timed out"))
        };
        let e = search().files(Ok((items.clone(), 0)), &mut |_| {}, &super::region_finder(Some(&stop), cancelling)).err();
        assert_eq!((e.as_deref(), probes.load(Ordering::SeqCst)), (Some("cancelled"), 1));
        let probes = AtomicUsize::new(0);
        let counting = |_: &str| {
            probes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let found = search().files(Ok((items, 0)), &mut |_| {}, &super::region_finder(Some(&super::Stop::default()), counting));
        assert_eq!((found.map(|f| f.tiles.len()), probes.load(Ordering::SeqCst)), (Ok(1), 3));
    }

    /// A connection given a public bucket doesn't sign the probe for the bucket's region, at the
    /// global endpoint or at the region's (#5897).
    #[test]
    fn a_connection_given_the_bucket_does_not_sign_the_region_probe() {
        // Connecting signs the whole process out of what it read, so this runs in its own.
        if crate::tests::isolate_process_test("cmd::stac::tests::a_connection_given_the_bucket_does_not_sign_the_region_probe") {
            return;
        }
        use crate::render::rustgis_tiles::s3;
        let bucket = "stac-cube-anonymous-probe";
        s3::connect(s3::Connection {
            name: bucket.into(),
            endpoint: None,
            region: "us-east-1".into(),
            buckets: vec![bucket.into()],
            credentials: Some(s3::Credentials {
                access_key_id: "AKIDEXAMPLE".into(),
                secret_access_key: "secret".into(),
                session_token: None,
            }),
        })
        .unwrap();
        let signed = std::sync::Mutex::new(Vec::new());
        // The global endpoint names the bucket's region, so the region's is probed too.
        let probe = |url: &str| {
            let mut signed = signed.lock().unwrap();
            signed.push(s3::prepare(url).unwrap().signed);
            if signed.len() > 1 {
                return Ok(());
            }
            let mut refused = crate::render::rustgis_tiles::failure::Failure::new(url, "http status: 400");
            refused.answer = Some(Box::new(crate::render::rustgis_tiles::failure::Answer {
                excerpt: Some("The af-south-1 location constraint is incompatible".into()),
                ..Default::default()
            }));
            Err(refused)
        };
        let region = super::region_finder(None, probe)(&format!("s3://{bucket}/a.tif"));
        s3::disconnect(bucket);
        assert_eq!(region, Ok(Some("af-south-1".to_string())));
        assert_eq!(*signed.lock().unwrap(), [false, false]);
    }

    /// A public date whose file another date reads with a login is read as that one is, by the
    /// address its login is bound to; the others stay public.
    #[test]
    fn a_file_shared_with_a_private_date_is_read_with_its_login() {
        let (file, own) = ("https://b.s3.amazonaws.com/a.tif", "https://b.s3.amazonaws.com/b.tif");
        let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://b.s3.amazonaws.com", file).unwrap();
        let mut by_day = [(1, (bound.clone(), false)), (2, (file.to_string(), true)), (3, (own.to_string(), true))].into();
        let mut nodata = [(file.to_string(), vec![255.0])].into();
        super::read_shared_files_one_way(&mut by_day, &mut nodata, &mut [].into());
        assert_eq!(nodata.get(&bound), Some(&vec![255.0]), "what the public date's item said of the file");
        assert_eq!(by_day.into_values().collect::<Vec<_>>(), [(bound.clone(), false), (bound, false), (own.to_string(), true)]);
    }

    /// A connection given a public bucket doesn't sign `stac.addCube` or `StacCube` file reads for
    /// public `s3://` assets, while stored and reopened cube tile URLs stay clean (#5906).
    #[test]
    fn public_web_stays_anonymous_with_a_bucket_connection() {
        // Connecting and installing fetch hooks are process-wide, so this runs in its own process.
        if crate::tests::isolate_process_test("cmd::stac::tests::public_web_stays_anonymous_with_a_bucket_connection") {
            return;
        }
        use crate::cmd::cube::TimeCube;
        use crate::render::rustgis_tiles::{cache, s3};
        use std::sync::{Arc, Mutex, mpsc};

        let bucket = "stac-cube-anonymous-public-web";
        s3::connect(s3::Connection {
            name: bucket.into(),
            endpoint: None,
            region: "us-east-1".into(),
            buckets: vec![bucket.into()],
            credentials: Some(s3::Credentials {
                access_key_id: "AKIDEXAMPLE".into(),
                secret_access_key: "secret".into(),
                session_token: None,
            }),
        })
        .unwrap();

        let probe_signed = Arc::new(Mutex::new(Vec::<bool>::new()));
        let probe_seen = probe_signed.clone();
        *super::REGION_PROBE.lock().unwrap() = Some(Arc::new(move |url: &str| {
            let mut seen = probe_seen.lock().unwrap();
            seen.push(s3::prepare(url).unwrap().signed);
            if url.contains(".s3.af-south-1.amazonaws.com/") {
                return Ok(());
            }
            let mut refused = crate::render::rustgis_tiles::failure::Failure::new(url, "http status: 400");
            refused.answer = Some(Box::new(crate::render::rustgis_tiles::failure::Answer {
                excerpt: Some("The af-south-1 location constraint is incompatible".into()),
                ..Default::default()
            }));
            Err(refused)
        }));

        let cog = Arc::new(rustgis_data::raster::cog::example(512, 256));
        let search_body = serde_json::json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "id": "i1",
                "collection": "cube",
                "bbox": [10.0, 45.0, 11.0, 46.0],
                "geometry": null,
                "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["T1"]},
                "assets": {
                    "B04": {"href": format!("s3://{bucket}/b04.tif")},
                    "SCL": {"href": format!("s3://{bucket}/scl.tif")}
                }
            }]
        })
        .to_string();
        // Blocking STAC searches use the native HTTP agent; serve `/v1/search` locally on loopback.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}/v1", listener.local_addr().unwrap());
        let reply_body = search_body.clone();
        let server = std::thread::Builder::new()
            .spawn(move || {
                use std::io::{Read, Write};
                for _ in 0..2 {
                    let Ok((mut stream, _)) = listener.accept() else { break };
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply_body.len(),
                        reply_body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            })
            .unwrap();

        let bucket_reads = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
        let seen_reads = bucket_reads.clone();
        let cog_bytes = cog.clone();
        cache::set_fetcher(move |url, done| {
            let (clean, _) = cache::split_download_limit(&url);
            let (base, range) = cache::split_range(clean);
            let (plain, _) = s3::split_anonymous(base);
            if plain.contains(bucket) {
                let prepared = s3::prepare(base).unwrap();
                seen_reads.lock().unwrap().push((base.to_string(), prepared.signed));
                let slice = match range {
                    Some((a, b)) => {
                        let a = (a as usize).min(cog_bytes.len());
                        let b = (b as usize).saturating_add(1).min(cog_bytes.len());
                        cog_bytes[a..b].to_vec()
                    }
                    None => cog_bytes.as_ref().clone(),
                };
                done(Ok(slice));
                return;
            }
            done(Err(format!("unexpected test URL: {url}")));
        });

        let expected_url = format!("https://{bucket}.s3.af-south-1.amazonaws.com/b04.tif");
        let p = serde_json::json!({
            "url": api,
            "collection": "cube",
            "asset": "B04",
            "bbox": [10.0, 45.0, 11.0, 46.0],
            "start": "2024-06-01",
            "end": "2024-06-02",
            "range": "auto"
        });
        let mut s = crate::Session::new(crate::Project::default());
        let added = s.run("stac.addCube", &p).unwrap_or_else(|e| panic!("stac.addCube failed: {e}"));
        assert_eq!(added["layers"], 1, "{added}");

        // Stored tile URLs stay clean https:// addresses (no rustgis-anonymous: prefix), while the
        // layer records anonymous intent so render/tile reads stay unsigned after reopen too.
        let tile = s.map().tiles.first().expect("cube tile layer added");
        assert!(tile.anonymous, "public s3:// cube tile layer must stay anonymous");
        assert_eq!(tile.url.split('#').next(), Some(expected_url.as_str()), "{}", tile.url);
        assert!(!s3::split_anonymous(&tile.url).1, "stored tile url must stay clean: {}", tile.url);
        assert_eq!(tile.time_urls.len(), 1);
        assert_eq!(tile.time_urls[0].1.split('#').next(), Some(expected_url.as_str()), "{:?}", tile.time_urls);
        assert!(tile.time_urls.iter().all(|(_, u)| !s3::split_anonymous(u).1), "{:?}", tile.time_urls);

        let saved = serde_json::to_string(&s.project).unwrap();
        let mut reopened = crate::Session::new(crate::Project::default());
        reopened.run("project.openText", &serde_json::json!({"text": saved})).unwrap();
        let tile = reopened.map().tiles.first().expect("reopened cube tile layer");
        assert!(tile.anonymous, "reopened cube tile layer must stay anonymous");
        assert_eq!(tile.url.split('#').next(), Some(expected_url.as_str()), "{}", tile.url);
        assert_eq!(tile.time_urls.len(), 1, "reopen must keep public s3:// time_urls");
        let spec = crate::render::tile_spec(tile);
        let prepared = s3::prepare(&spec.url).unwrap();
        assert!(!prepared.signed && prepared.anonymous, "render tile_spec must stay unsigned: {spec:?}");

        // Zoom To Tile Layer and map.setTiles band checks hit the same anonymous COG header cache
        // key without issuing a signed read.
        let zoom = reopened.run("map.zoomToTiles", &serde_json::json!({"index": 0})).unwrap();
        assert!(zoom.get("bounds").is_some(), "extent_of must find the cached anonymous header: {zoom}");
        let bad_band = reopened.run("map.setTiles", &serde_json::json!({"index": 0, "bands": [99]})).unwrap_err();
        assert!(
            bad_band.contains("has ") && bad_band.contains("bands"),
            "setTiles must validate against cached anonymous header: {bad_band}"
        );

        let add_cube_reads = std::mem::take(&mut *bucket_reads.lock().unwrap());
        assert!(!add_cube_reads.is_empty(), "stac.addCube must read bucket files during sample/probe");
        assert!(add_cube_reads.iter().all(|(_, signed)| !*signed), "addCube reads must be unsigned: {add_cube_reads:?}");

        // A tile mixing a public `s3://` date with a non-public HTTPS date is one layer reading each
        // as it is (#5922), or anonymous throughout when the cube is asked for so.
        let mixed_body = serde_json::json!({
            "type": "FeatureCollection",
            "features": [
                {
                    "type": "Feature",
                    "id": "m1",
                    "collection": "mixed",
                    "bbox": [10.0, 45.0, 11.0, 46.0],
                    "geometry": null,
                    "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["T1"]},
                    "assets": {"B04": {"href": format!("s3://{bucket}/pub.tif")}}
                },
                {
                    "type": "Feature",
                    "id": "m2",
                    "collection": "mixed",
                    "bbox": [10.0, 45.0, 11.0, 46.0],
                    "geometry": null,
                    "properties": {"datetime": "2024-06-02T00:00:00Z", "bdc:tiles": ["T1"]},
                    "assets": {"B04": {"href": format!("https://{bucket}.s3.us-east-1.amazonaws.com/priv.tif")}}
                }
            ]
        })
        .to_string();
        let mixed_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mixed_api = format!("http://{}/v1", mixed_listener.local_addr().unwrap());
        let mixed_server = std::thread::Builder::new()
            .spawn(move || {
                use std::io::{Read, Write};
                for _ in 0..2 {
                    let Ok((mut stream, _)) = mixed_listener.accept() else { break };
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        mixed_body.len(),
                        mixed_body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            })
            .unwrap();
        let mut mixed_session = crate::Session::new(crate::Project::default());
        let mixed = mixed_session
            .run(
                "stac.addCube",
                &serde_json::json!({
                    "url": mixed_api,
                    "collection": "mixed",
                    "asset": "B04",
                    "bbox": [10.0, 45.0, 11.0, 46.0],
                    "start": "2024-06-01",
                    "end": "2024-06-03"
                }),
            )
            .unwrap();
        assert_eq!(mixed["layers"], 1, "{mixed}");
        let text = serde_json::to_string(&mixed_session.project).unwrap();
        assert!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["requires"].as_array().unwrap().contains(&"tile-public-dates".into())
        );
        let mut again = crate::Session::new(crate::Project::default());
        again.run("project.openText", &serde_json::json!({"text": text})).unwrap();
        for s in [&mut mixed_session, &mut again] {
            for (date, file, signed) in [("2024-06-01", "/pub.tif", false), ("2024-06-02", "/priv.tif", true)] {
                s.run("time.set", &serde_json::json!({"date": date})).unwrap();
                let tile = &s.map().tiles[0];
                assert!(!tile.anonymous && tile.url.contains(file), "{date}: {}", tile.url);
                let prepared = s3::prepare(&crate::render::tile_spec(tile).url).unwrap();
                assert_eq!((prepared.signed, prepared.anonymous), (signed, !signed), "{file}");
                super::values_header(&crate::render::tile_spec(tile).url, &super::uncancelled()).unwrap();
            }
        }
        // Each date's file was read, as it is.
        let reads = std::mem::take(&mut *bucket_reads.lock().unwrap());
        for (file, signed) in [("/pub.tif", false), ("/priv.tif", true)] {
            let of: Vec<bool> = reads.iter().filter(|(u, _)| u.contains(file)).map(|(_, s)| *s).collect();
            assert!(!of.is_empty() && of.iter().all(|s| *s == signed), "{file}: {reads:?}");
        }
        let mixed_anon = mixed_session
            .run(
                "stac.addCube",
                &serde_json::json!({
                    "url": mixed_api,
                    "collection": "mixed",
                    "asset": "B04",
                    "bbox": [10.0, 45.0, 11.0, 46.0],
                    "start": "2024-06-01",
                    "end": "2024-06-03",
                    "anonymous": true
                }),
            )
            .unwrap();
        mixed_server.join().unwrap();
        assert_eq!(mixed_anon["layers"], 1, "{mixed_anon}");
        assert!(mixed_session.map().tiles[0].anonymous);
        // (The public date's file was read above, as this cube reads it.)
        mixed_session.run("time.set", &serde_json::json!({"date": "2024-06-02"})).unwrap();
        super::values_header(&crate::render::tile_spec(&mixed_session.map().tiles[0]).url, &super::uncancelled()).unwrap();
        let mixed_reads = std::mem::take(&mut *bucket_reads.lock().unwrap());
        assert!(!mixed_reads.is_empty());
        assert!(mixed_reads.iter().all(|(_, signed)| !*signed), "anonymous mixed cube reads must be unsigned: {mixed_reads:?}");

        // Analytical cube reads (blocking and callbacks, band and mask) must also stay unsigned.
        let trend_p = serde_json::json!({
            "url": api,
            "collection": "cube",
            "asset": "B04",
            "mask": {"asset": "SCL", "keep": [0, 1, 2, 3, 4, 5, 6]},
            "bbox": [10.0, 45.0, 11.0, 46.0],
            "start": "2024-06-01",
            "end": "2024-06-02"
        });
        let cube = Arc::new(super::stac_cube(&mut s, &trend_p).unwrap());
        assert!(cube.slice_of(0, 0).unwrap().is_some());
        assert!(cube.clear_share(0, &std::sync::atomic::AtomicBool::new(false)).unwrap().is_some());
        let blocking_reads = std::mem::take(&mut *bucket_reads.lock().unwrap());
        assert!(!blocking_reads.is_empty(), "blocking StacCube must read bucket files");
        assert!(blocking_reads.iter().all(|(_, signed)| !*signed), "blocking reads must be unsigned: {blocking_reads:?}");

        // Callback cube on fresh asset keys (avoiding cached COG headers from the blocking run)
        // must also issue every header and value read unsigned.
        let cb_api = "https://stac-cb.example.org/v1";
        let cb_search_body = serde_json::json!({
            "type": "FeatureCollection",
            "features": [{
                "type": "Feature",
                "id": "i2",
                "collection": "cube",
                "bbox": [10.0, 45.0, 11.0, 46.0],
                "geometry": null,
                "properties": {"datetime": "2024-06-01T00:00:00Z", "bdc:tiles": ["T1"]},
                "assets": {
                    "B04": {"href": format!("s3://{bucket}/cb-b04.tif")},
                    "SCL": {"href": format!("s3://{bucket}/cb-scl.tif")}
                }
            }]
        })
        .to_string()
        .into_bytes();
        let seen_cb = bucket_reads.clone();
        let cog_cb = cog.clone();
        cache::set_fetcher(move |url, done| {
            let (clean, _) = cache::split_download_limit(&url);
            let (base, range) = cache::split_range(clean);
            let (plain, _) = s3::split_anonymous(base);
            if plain.starts_with(cb_api) {
                done(Ok(cb_search_body.clone()));
                return;
            }
            if plain.contains(bucket) {
                let prepared = s3::prepare(base).unwrap();
                seen_cb.lock().unwrap().push((base.to_string(), prepared.signed));
                let slice = match range {
                    Some((a, b)) => {
                        let a = (a as usize).min(cog_cb.len());
                        let b = (b as usize).saturating_add(1).min(cog_cb.len());
                        cog_cb[a..b].to_vec()
                    }
                    None => cog_cb.as_ref().clone(),
                };
                done(Ok(slice));
                return;
            }
            done(Err(format!("unexpected test URL: {url}")));
        });
        let cb_p = serde_json::json!({
            "url": cb_api,
            "collection": "cube",
            "asset": "B04",
            "mask": {"asset": "SCL", "keep": [0, 1, 2, 3, 4, 5, 6]},
            "bbox": [10.0, 45.0, 11.0, 46.0],
            "start": "2024-06-01",
            "end": "2024-06-02"
        });
        let (tx, rx) = mpsc::channel();
        super::stac_cube_with_callbacks(
            &mut s,
            &cb_p,
            Arc::default(),
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        let (cb_cube, _) = rx.recv().unwrap().unwrap();
        let cb_cube = Arc::new(cb_cube);
        let (tx, rx) = mpsc::channel();
        cb_cube.read_slice_with_callbacks(
            0,
            0,
            None,
            Arc::default(),
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        assert!(rx.recv().unwrap().unwrap().is_some());
        let cb_reads = std::mem::take(&mut *bucket_reads.lock().unwrap());
        assert!(!cb_reads.is_empty(), "callback StacCube must read bucket files");
        assert!(cb_reads.iter().all(|(_, signed)| !*signed), "callback reads must be unsigned: {cb_reads:?}");

        let probes = probe_signed.lock().unwrap();
        assert!(probes.len() >= 2 && probes.iter().all(|signed| !*signed), "all probes must be unsigned: {probes:?}");
        drop(probes);
        *super::REGION_PROBE.lock().unwrap() = None;
        cache::clear_fetcher();
        s3::disconnect(bucket);
        server.join().unwrap();
    }

    /// A search's documents asked for through the read's gate and answered at once, each asking
    /// for the next from its answer as a search's pages do, are each given their answer once the
    /// gate is let go, so the next takes it again without waiting on itself (#3883). Once
    /// cancelled, nothing is asked for and the answer is "cancelled".
    #[test]
    fn a_search_document_answered_at_once_is_given_after_the_gate() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        fn chain(stop: Arc<super::Stop>, left: u8, asked: Arc<AtomicUsize>, out: mpsc::Sender<Result<Vec<u8>, String>>) {
            let heard = stop.clone();
            let counted = asked.clone();
            super::through_gate(
                &stop,
                Box::new(move |r| {
                    assert!(heard.gate.try_lock().is_ok(), "the gate is let go before the answer");
                    if left == 0 { out.send(r).unwrap() } else { chain(heard, left - 1, asked, out) }
                }),
                move |given| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    given(Ok(vec![left]));
                },
            );
        }
        let (stop, asked) = (Arc::new(super::Stop::default()), Arc::new(AtomicUsize::new(0)));
        let (tx, rx) = mpsc::channel();
        chain(stop.clone(), 3, asked.clone(), tx);
        assert_eq!(rx.try_recv(), Ok(Ok(vec![0])));
        assert_eq!(asked.load(Ordering::SeqCst), 4);
        stop.cancel();
        let (tx, rx) = mpsc::channel();
        super::through_gate(&stop, Box::new(move |r| tx.send(r).unwrap()), |_| panic!("asked for after the Cancel"));
        assert_eq!(rx.try_recv(), Ok(Err("cancelled".to_string())));
    }

    /// A search sorted by date warns when the API's items are not in that order, and only then.
    #[test]
    fn a_sort_the_api_ignored_is_warned_and_one_it_followed_is_not() {
        let features: Vec<_> = ["2024-06-03T00:00:00Z", "2024-06-02T00:00:00Z", "2024-06-01T00:00:00Z"]
            .iter()
            .enumerate()
            .map(
                |(n, d)| serde_json::json!({"type": "Feature", "id": format!("i{n}"), "bbox": [0, 0, 1, 1], "properties": {"datetime": d}}),
            )
            .collect();
        let body = serde_json::json!({"type": "FeatureCollection", "features": features}).to_string();
        let items = crate::render::rustgis_tiles::stac::parse_items(body.as_bytes(), "https://x.org/v1/search").unwrap().0;
        // Newest first, as answered: nothing to say. Asked oldest first: the API did not sort.
        assert_eq!(super::sort_ignored(&items, Some("-datetime")), None);
        assert_eq!(super::sort_ignored(&items, None), None);
        assert_eq!(super::sort_ignored(&items, Some("platform")), None);
        let note = super::sort_ignored(&items, Some(" datetime ")).unwrap();
        assert!(note.contains("sortby datetime was not followed") && note.contains("3 items"), "{note}");
        // A sort the items can't show is said so, and only then: not for one the items show, no
        // sort, or one item.
        let unknown = super::sort_unchecked(&items, Some(" platform ")).unwrap();
        assert!(unknown.contains("sortby platform could not be checked"), "{unknown}");
        assert_eq!(super::sort_unchecked(&items, Some("-datetime")), None);
        assert_eq!(super::sort_unchecked(&items, Some("datetime")), None, "ignored is the other note's to say");
        assert_eq!(super::sort_unchecked(&items, None), None);
        assert_eq!(super::sort_unchecked(&items[..1], Some("platform")), None);
    }

    /// A piece's rows: as many as fit, whole tiles of rows when one fits, at least one; none when
    /// a single row is too many. Piauí at ~1 km over 25 years of 16-day composites (645 × 984
    /// cells, 576 dates) takes about a sixth of the rows a piece.
    /// Steps for the reads with callbacks' own tests: `count` steps that need nothing, and what
    /// the last one and the finish do to the read's Cancel.
    struct Cancelling {
        stop: std::sync::Arc<super::Stop>,
        count: usize,
        /// The last step cancels, then fails as a read cut short would.
        fail: bool,
    }

    impl super::ReadSteps for Cancelling {
        type Out = u32;
        fn count(&self) -> usize {
            self.count
        }
        fn step(&mut self, k: usize, _: &mut dyn super::SliceReads) -> Result<(), super::Miss> {
            if self.fail && k + 1 == self.count {
                self.stop.cancel();
                return Err(super::Miss::Failed("a mask in another coordinate system than its band".into()));
            }
            Ok(())
        }
        fn finish(self) -> Result<u32, String> {
            // Cancelled as it finishes.
            self.stop.cancel();
            Ok(7)
        }
    }

    fn ended(steps: Cancelling) -> Result<u32, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = steps.stop.clone();
        super::read_with_callbacks(steps, stop, Box::new(move |r| tx.send(r).unwrap_or_default()));
        rx.try_recv().unwrap_or_else(|_| Err("it didn't end at once".into()))
    }

    /// A read with callbacks cancelled while it finishes, or failing after its Cancel (a step cut
    /// short), ends as cancelled, as its doc says, not with its result or the step's error (#3883).
    #[test]
    fn a_read_with_callbacks_cancelled_late_ends_as_cancelled() {
        let stop = std::sync::Arc::new(super::Stop::default());
        assert_eq!(ended(Cancelling { stop, count: 2, fail: false }).unwrap_err(), "cancelled", "cancelled as it finished");
        let stop = std::sync::Arc::new(super::Stop::default());
        assert_eq!(ended(Cancelling { stop, count: 2, fail: true }).unwrap_err(), "cancelled", "failing after the Cancel");
    }

    /// The Cancel and a request being made take one lock (#3883): a Cancel that comes while a
    /// request is being made returns once it is made, and none is made after it.
    #[test]
    fn a_cancel_waits_for_a_request_being_made_and_no_other_is_made() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};
        let stop = Arc::new(super::Stop::default());
        let made = Arc::new(AtomicBool::new(false));
        let (started, at_start) = mpsc::channel();
        let (go_on, release) = mpsc::channel::<()>();
        let (making, made_flag) = (stop.clone(), made.clone());
        let maker = std::thread::Builder::new()
            .spawn(move || {
                making.accept(|| {
                    started.send(()).unwrap();
                    release.recv().unwrap();
                    made_flag.store(true, Ordering::SeqCst);
                })
            })
            .unwrap();
        at_start.recv().unwrap();
        let (cancelling, seen) = (stop.clone(), made.clone());
        let canceller = std::thread::Builder::new()
            .spawn(move || {
                cancelling.cancel();
                seen.load(Ordering::SeqCst)
            })
            .unwrap();
        // The Cancel has come to the lock while the request is being made, and waits there: it
        // hasn't stopped the read by the time the request is let go on.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while stop.cancels.load(Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "the Cancel never came");
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: the canceller's thread starting
        }
        std::thread::sleep(std::time::Duration::from_millis(100)); // test-wait: time for a Cancel not held at the lock to stop the read
        assert!(!stop.is_stopped(), "the Cancel waits at the lock while a request is being made");
        go_on.send(()).unwrap();
        assert!(maker.join().unwrap(), "made before the Cancel");
        assert!(canceller.join().unwrap(), "the Cancel returned only once the request was made");
        assert!(!stop.accept(|| panic!("made after the Cancel")), "none made after it");
    }

    #[test]
    fn pieces_fit_a_block_in_whole_tiles() {
        assert_eq!(super::piece_rows(512, 512, 6, 256, 512 * 300 * 6), Some(256));
        assert_eq!(super::piece_rows(512, 512, 6, 256, 512 * 600 * 6), Some(512), "never more than the area's rows");
        assert_eq!(super::piece_rows(512, 512, 6, 256, 512 * 100 * 6), Some(100), "fewer than a tile's rows: as many as fit");
        assert_eq!(super::piece_rows(512, 512, 6, 256, 100), None);
        let rows = super::piece_rows(645, 984, 576, 512, crate::cmd::cube::MAX_VALUES).unwrap();
        assert!(rows < 984 && (rows.is_multiple_of(512) || rows < 512), "{rows}");
        assert_eq!(984u32.div_ceil(rows), 6);
    }

    /// Grids on one lattice of pixels line up by whole pixels (MODIS's tiles on its sinusoidal
    /// grid); another pixel size, or corners a fraction of a pixel apart, don't.
    #[test]
    fn files_line_up_on_one_grid() {
        let file = GeoTransform { origin_x: -5559752.598, origin_y: 0.0, pixel_width: 926.625433, pixel_height: -926.625433 };
        let grid = GeoTransform { origin_x: file.origin_x + 10.0 * 926.625433, origin_y: -3.0 * 926.625433, ..file };
        assert_eq!(super::offset_in(&grid, &file), Some((10, 3)));
        let above = GeoTransform { origin_y: 2.0 * 926.625433, ..grid };
        assert_eq!(super::offset_in(&above, &file), Some((10, -2)), "a grid above the file starts before its first row");
        assert_eq!(super::offset_in(&GeoTransform { origin_x: grid.origin_x + 400.0, ..grid }, &file), None);
        assert_eq!(super::offset_in(&GeoTransform { pixel_width: 463.3, ..grid }, &file), None);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod deferred_asset_tests {
    use super::*;

    /// `stac.addAsset` as the command line and MCP run it (#3752): an unsigned Azure asset is signed with
    /// the Planetary Computer's token only for the Planetary Computer's own item. A token is waiting in the
    /// cache for each address, so no request is made either way; the address added shows whether it was used.
    #[test]
    fn an_azure_asset_is_signed_only_for_an_item_of_the_planetary_computer() {
        let own = format!("{}/collections/c/items/scene", stac::PLANETARY_COMPUTER);
        for (links, account, signed) in [
            (json!([]), "othercatalog3752", false),
            (json!([{"rel": "self", "href": "https://stac.overturemaps.org/items/scene.json"}]), "overture3752", false),
            (json!([{"rel": "self", "href": own}]), "pccatalog3752", true),
        ] {
            let href = format!("https://{account}.blob.core.windows.net/release/data.geojson");
            stac::remember_token(&stac::sas_token_url(&href).unwrap(), "sig=cached3752");
            let mut s = Session::new(crate::Project::default());
            let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "scene",
                "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"datetime": "2025-01-01T00:00:00Z"},
                "links": links, "assets": {"data": {"href": href, "type": "application/geo+json", "roles": ["data"]}}});
            let pending = s.run_leaving_downloads("stac.addAsset", &json!({"asset": "data", "item": item})).unwrap();
            assert_eq!(pending["pending"], true, "{account}");
            let requests = s.take_url_requests();
            assert_eq!(requests.len(), 1, "{account}");
            let added = requests.first().and_then(|r| r.params()["url"].as_str().map(str::to_string));
            let expected = if signed { format!("{href}?sig=cached3752") } else { href };
            assert_eq!(added, Some(expected), "{account}");
        }
    }

    #[test]
    fn a_deferred_asset_download_keeps_its_connection_on_the_finished_layer() {
        let mut s = Session::new(crate::Project::default());
        let connection = s
            .run(
                "connection.new",
                &json!({
                    "kind": "stac", "name": "Public catalog", "auth": "none",
                    "address": "https://deferred757.example.org/stac"
                }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let pending = s
            .run_leaving_downloads(
                "stac.addAsset",
                &json!({
                    "connection": connection, "asset": "data", "name": "Downloaded asset", "as": "not-forwarded",
                    "item": {"type": "Feature", "stac_version": "1.0.0", "id": "scene",
                        "geometry": {"type": "Point", "coordinates": [1, 2]},
                        "properties": {"datetime": "2025-01-01T00:00:00Z"},
                        "links": [], "assets": {"data": {
                            "href": "https://deferred757.example.org/data.geojson",
                            "type": "application/geo+json", "roles": ["data"]
                        }}}
                }),
            )
            .unwrap();
        assert_eq!(pending["pending"], true);
        let mut requests = s.take_url_requests();
        assert_eq!(requests.len(), 1);
        let request = requests.remove(0);
        let mut params = request.params().clone();
        assert_eq!(params["fromDocument"], true);
        let download = s.download_started_for(&request).unwrap();
        // Should it fail as it lands, it is said as the command that asked for it.
        assert_eq!(s.download_asked(download).and_then(|(command, _)| command), Some("stac.addAsset"));
        assert!(
            s.download_landed(
                download,
                json!({
                    "type": "FeatureCollection", "features": [{
                        "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]},
                        "properties": {"name": "landed"}
                    }]
                })
                .to_string()
                .into_bytes()
            )
        );
        params["id"] = json!(download);
        let added = s.complete_download(download, &params).unwrap();
        let layer = s.map().layer(added["layer"].as_u64().unwrap() as u32).unwrap();
        assert_eq!(layer.connection, connection);
        assert_eq!(layer.name, "Downloaded asset");
        assert_eq!(layer.dataset.features.len(), 1);
    }
    #[test]
    fn refetched_assets_use_the_observed_item_origin_instead_of_its_hostname() {
        use crate::render::rustgis_tiles::{address::Origin, cache::Fetched};
        let requested = "https://catalog.corp.example/item.json";
        let bytes = json!({"type":"Feature","id":"scene","geometry":null,"properties":{},
            "assets":{"data":{"href":"http://10.0.0.5/scene.geojson","roles":["data"]}},"links":[]})
        .to_string()
        .into_bytes();
        let local = Origin::connected(requested, "10.0.0.5".parse().unwrap()).unwrap();
        let item = item_downloaded(Fetched { validators: Default::default(), bytes: bytes.clone(), origin: local }, requested).unwrap();
        assert_eq!(item.asset_href(Some("data")).unwrap().1, "http://10.0.0.5/scene.geojson");
        let public = Origin::connected("https://redirected.example/item.json", "93.184.216.34".parse().unwrap()).unwrap();
        let item = item_downloaded(Fetched { validators: Default::default(), bytes, origin: public }, requested).unwrap();
        assert!(item.asset_href(Some("data")).is_err());
    }

    /// An item read anonymously comes back from an address wrapped for it: its relative assets
    /// still resolve, against the plain address.
    #[test]
    fn an_anonymous_item_resolves_relative_assets() {
        use crate::render::rustgis_tiles::{address::Origin, cache::Fetched, s3};
        let requested = "https://catalog.example/a/item.json";
        let bytes = json!({"type":"Feature","id":"scene","geometry":null,"properties":{},
            "assets":{"data":{"href":"./scene.tif","roles":["data"]}},"links":[]})
        .to_string()
        .into_bytes();
        let origin =
            Origin::connected(requested, "93.184.216.34".parse().unwrap()).unwrap().retain_binding(&s3::anonymous(requested)).unwrap();
        assert!(s3::split_anonymous(origin.url()).1, "the origin is wrapped as the transport gives it");
        let item = item_downloaded(Fetched { validators: Default::default(), bytes, origin }, requested).unwrap();
        assert_eq!(item.asset_href(Some("data")).unwrap().1, "https://catalog.example/a/scene.tif");
    }

    #[test]
    fn partial_collection_listings_report_omissions_and_duplicates_stay_quiet() {
        let api = "https://public.example/catalog.json";
        let mut session = Session::new(crate::Project::default());
        for (count, refused) in [(1999, false), (2001, true)] {
            let mut links: Vec<Value> =
                (0..count).map(|i| json!({"rel":"child","href":format!("https://public.example/{i}.json")})).collect();
            links.extend([links[0].clone(), links[1].clone()]);
            if refused {
                links.push(json!({"rel":"child","href":"http://10.0.0.5/private.json"}));
                links.push(json!({"rel":"child","href":"ftp://files.example/catalog.json"}));
            }
            let text = json!({"type":"Catalog","id":"test","links":links}).to_string();
            let mark = session.notice_mark();
            let result = collections_json(&mut session, api, text.as_bytes()).unwrap();
            assert_eq!(result["count"], count.min(2000));
            assert_eq!(result.get("truncated").and_then(Value::as_bool).unwrap_or(false), refused);
            let notices = session.notices_since(mark);
            assert_eq!(notices.len(), if refused { 3 } else { 0 });
            if refused {
                assert!(notices.iter().any(|n| n.text.contains("1 catalog link was refused")));
                assert!(notices.iter().any(|n| n.text.contains("1 catalog link was left out because its address")));
                assert_eq!(notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedCatalogLink)).count(), 2);
                assert_eq!(notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedOverLimit)).count(), 1);
            }
        }
    }

    #[test]
    fn a_static_search_lands_catalog_link_losses_with_their_counts() {
        for (refused, skipped) in [(0, 0), (2, 3)] {
            let mut session = Session::new(crate::Project::default());
            let found = Found {
                footprints: Ok(None),
                out: json!({"count": 0, "items": []}),
                said: Vec::new(),
                links: CatalogLosses { refused, skipped, ..Default::default() },
            };
            let read =
                SearchRead { search: Search::default(), by_api: false, session_anonymous: false, area: None, found: Some(Ok(found)) };
            read.land(&mut session, &json!({"footprints": false})).unwrap();
            let notices = session.notices_since(0);
            if refused == 0 {
                assert!(notices.is_empty());
            } else {
                assert_eq!(notices.len(), 2);
                assert!(notices[0].text.contains("2 catalog links were refused"));
                assert!(notices[1].text.contains("3 catalog links were left out"));
                assert!(notices.iter().all(|n| n.loss() == Some(LossCode::DroppedCatalogLink)));
            }
        }
    }
}
