//! STAC Search: an API's collections, a search over the map's extent (or anywhere) with dates and
//! a cloud limit, the items found with their footprints, and an asset of one added by its web
//! address. Requests go off the frame through the tile cache's downloads (a thread natively,
//! fetch on the web). A Planetary Computer asset is signed first, with a token fetched the same
//! way. A `?stac=` link (an item's or a collection's address) opens the dialog on it.
//!
//! A static catalog (a `catalog.json` or `collection.json` rather than an API) is browsed: its
//! child catalogs and collections are picked from a list, and Find Items walks the tree from the
//! one picked, several documents at a time, filtering the items found here (see
//! `rustgis_tiles::stac::catalog`). Web Data's services are presets of the dialog ([`Preset`]).

use egui::vec2;
use rustgis_engine::render::rustgis_tiles::{
    address::{self, Origin, Reach},
    cache,
    stac::{
        self, Item,
        catalog::{self, Child, Walk},
    },
};
use serde_json::json;

use crate::{RustGisApp, Slot, i18n};
use rustgis_engine::cmd::stac_area::{Loaded, Prepared};
use rustgis_engine::data::Geometry;
use rustgis_engine::data::loss::{LossCode, Note};
use rustgis_engine::geom::Coord;

type Answer = Slot<Result<cache::Fetched, String>>;
type BytesAnswer = Slot<Result<Vec<u8>, String>>;

/// What is being fetched.
enum Asked {
    /// An API's collections, by the address as typed.
    Collections(String),
    /// A search, by its address (which the answer's links are resolved against), and the same
    /// search as a GET in the address when it went as a POST and fits in one: asked if the server
    /// refuses the POST.
    Search(String, Option<String>),
    /// A token for an asset that needs signing: the token service's address, the asset's, the
    /// layer's name, saved connection, supplying document origin and reach, captured when Add was
    /// requested.
    Token { token_url: String, href: String, name: String, connection: Option<String>, from: String, public: bool, opened: u64 },
    /// An item's or a collection's document (a `?stac=` link), by its address.
    Link { url: String, opened: u64 },
    /// A static catalog's document, for its children, by its address.
    Children(String),
}

/// Planet's imagery of disasters on Source Cooperative, a static catalog of events.
pub const PLANET: &str = "https://data.source.coop/planet/disasterdata/catalog.json";
/// The Portolan registry: a static catalog whose children are the publishers' catalogs.
pub const PORTOLAN: &str = "https://raw.githubusercontent.com/portolan-sdi/portolan-registry/refs/heads/main/exports/catalogs.json";
/// Vantor's (formerly Maxar's) open data: a static catalog of events.
pub const VANTOR: &str = "https://vantor-opendata.s3.amazonaws.com/events/catalog.json";

/// The STAC APIs and static catalogs the dialog offers by name: (label, address).
pub const APIS: [(&str, &str); 5] = [
    ("Earth Search", stac::EARTH_SEARCH),
    ("Planetary Computer", stac::PLANETARY_COMPUTER),
    ("Planet Open Data", PLANET),
    ("Portolan", PORTOLAN),
    ("Vantor Open Data", VANTOR),
];

/// A Web Data service that is STAC Search opened on one API or catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    Planet,
    Portolan,
    Sentinel2,
    Vantor,
    UsgsLidar,
}

impl Preset {
    pub const ALL: [Preset; 5] = [Preset::Planet, Preset::Portolan, Preset::Sentinel2, Preset::Vantor, Preset::UsgsLidar];

    /// Its command's suffix (`ui.stac.planet`…).
    pub fn id(self) -> &'static str {
        match self {
            Preset::Planet => "planet",
            Preset::Portolan => "portolan",
            Preset::Sentinel2 => "sentinel2",
            Preset::Vantor => "vantor",
            Preset::UsgsLidar => "usgsLidar",
        }
    }

    pub fn from_id(id: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(id))
    }

    /// The dialog's title.
    pub fn title(self) -> &'static str {
        match self {
            Preset::Planet => "Planet Open Data",
            Preset::Portolan => "Portolan",
            Preset::Sentinel2 => "Sentinel-2 Explorer",
            Preset::Vantor => "Vantor Open Data",
            Preset::UsgsLidar => "USGS LiDAR",
        }
    }

    /// What the dialog says about the service.
    fn hint(self) -> &'static str {
        match self {
            Preset::Planet => {
                "Planet's imagery of disasters (CC BY-NC), a static STAC catalog on Source Cooperative: pick an event, then Find Items."
            }
            Preset::Portolan => {
                "Open data catalogs registered with Portolan: pick a publisher's catalog, then Find Items for its collections."
            }
            Preset::Sentinel2 => {
                "Sentinel-2 scenes (Collection 1, Level-2A) from Earth Search, clearest first: add the true colour image (visual) or a band."
            }
            Preset::Vantor => "Vantor's open imagery of disasters: pick an event and a phase (before or after it), then Find Items.",
            Preset::UsgsLidar => {
                "USGS 3DEP LiDAR point clouds (COPC) from the Planetary Computer, where the map is: add a tile's data as a point cloud."
            }
        }
    }

    /// Its API's or catalog's address.
    fn address(self) -> &'static str {
        match self {
            Preset::Planet => PLANET,
            Preset::Portolan => PORTOLAN,
            Preset::Vantor => VANTOR,
            Preset::Sentinel2 => stac::EARTH_SEARCH,
            Preset::UsgsLidar => stac::PLANETARY_COMPUTER,
        }
    }
}

/// The dialog's choices and results.
pub struct State {
    /// Add as Time Series (#559): the band to follow the time slider with, and its range as typed.
    pub cube_asset: String,
    pub cube_range: String,
    /// How often the dialog was set up anew for a service ([`open_preset`]) or pointed at another
    /// API ([`drop_listing`]), so what an earlier one asked for isn't taken for this one's.
    setup: u64,
    pub api: String,
    /// The saved connection this dialog was opened on, by id (see `connectionui::picked`).
    pub connection: Option<String>,
    /// The API or catalog address whose collections or children last landed (what Save as Connection keeps).
    pub listed: String,
    /// Collections the API offers: id and title.
    pub collections: Vec<(String, String)>,
    pub collection: String,
    pub from: String,
    pub to: String,
    pub use_view: bool,
    /// The search area built so far: each shape drawn, the selected features, a file's features
    /// and the map's extent add a part. Merged by the search (the highest dimension present is
    /// kept), and widened by `buffer` in the Distance units when it is points or lines. While
    /// there is one it replaces "where the map is".
    pub parts: Vec<Geometry>,
    pub buffer: String,
    /// The shape being drawn on the map (`point`, `line`, `polygon` or `rectangle`).
    pub drawing: Option<&'static str>,
    /// Bumped when the area is cleared or the dialog is set up again: a late file picker answer
    /// for the old area is dropped.
    area_epoch: u64,
    /// The features being read and merged on a thread of their own (a file's, or the selection's
    /// copy), by what they come from; Cancel drops the answer.
    loading: Option<(String, Slot<Result<Loaded, String>>)>,
    /// A search whose area is being made (merged and widened) on a thread of its own, with the
    /// search to send once it lands; Clear drops it.
    preparing: Option<Preparing>,
    /// The kind of script (`stac.exportScript`'s `as`) the search being made is exported as, in
    /// place of being sent: set while its area is made, taken when it lands.
    exporting: Option<&'static str>,
    pub max_cloud: String,
    /// Whether the dates and the cloud limit are used in the search: off, the typed values stay
    /// in their boxes but are not sent (a collection without `eo:cloud_cover` finds nothing
    /// with a limit).
    pub use_dates: bool,
    pub use_cloud: bool,
    /// The order of an API's items (`eo:cloud_cover`…); empty for the API's own.
    pub sortby: String,
    /// The Web Data service the dialog was opened as.
    pub preset: Option<Preset>,
    /// A static catalog: the node Find Items walks from (empty for the catalog itself), its
    /// title, the nodes above it (title, address) and its children.
    pub node: String,
    pub node_title: String,
    pub trail: Vec<(String, String)>,
    node_reach: Option<Reach>,
    trail_reach: Vec<Option<Reach>>,
    pub children: Vec<Child>,
    /// `pre`, `post` or empty: an event's imagery before or after it.
    pub phase: String,
    /// A static catalog's walk, the documents being fetched for it, and the project generation
    /// (`Session::opened`) that started it (#2643).
    walk: Option<(Walk, Vec<(String, Answer)>, u64)>,
    pub items: Vec<Item>,
    /// The area the search whose items are listed asked for (none: anywhere, or items from a
    /// link), and the one the search under way asks for, which takes its place when its items land.
    searched_area: Option<[f64; 4]>,
    asked_area: Option<[f64; 4]>,
    /// The sort the search under way was sent with (the dropdown may change while it waits).
    asked_sort: Option<String>,
    /// Whether `sortby` is the one a preset set up and the user has not touched the dropdown
    /// since: only that sort goes with the preset (see [`drop_preset_sort`]).
    sort_is_default: bool,
    /// The asset chosen for each item.
    pub chosen: Vec<String>,
    /// The items ticked for download, by collection and id: only those in the list count.
    pub ticked: std::collections::BTreeSet<(String, String)>,
    /// The item whose properties are shown.
    pub details: Option<usize>,
    /// The JSON view of the item whose details are open: its own document, read or read from.
    json: Option<JsonView>,
    /// Whether `info` is a search's count (kept when a catalog's children land after it).
    counted: bool,
    /// Items' preview pictures, by address.
    thumbs: std::collections::HashMap<String, Thumb>,
    /// The footprints layer of the last search.
    footprints: Option<Footprints>,
    waiting: Option<(Asked, Answer)>,
    /// The project generation (`Session::opened`) that started `waiting`, so a listing asked
    /// before `project.new`/`project.open` never lands into the new project (#2643).
    waiting_opened: u64,
    /// Whether `api` came from a document's links (an opened item or collection) rather than from
    /// the user: a request body goes to such an address only on the internet.
    api_from_document: bool,
    pub error: Option<String>,
    pub info: Option<String>,
    /// The Index menu's Custom formula dialog, while it is open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) formula: Option<crate::stacformula::Dialog>,
    /// The formulas the user saved, read once (or why they can't be: they are then kept as they are).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) formulas: Option<Result<Vec<(String, String)>, String>>,
}

impl State {
    /// The typed dates (from, to), empty when the dates are switched off.
    fn dates(&self) -> (&str, &str) {
        if self.use_dates { (self.from.trim(), self.to.trim()) } else { ("", "") }
    }

    /// The cloud limit to send: none when it is switched off or left blank (any cloud cover), an
    /// error when what is typed is not a number from 0 to 100.
    fn cloud_limit(&self) -> Result<Option<f64>, String> {
        let typed = self.max_cloud.trim();
        if !self.use_cloud || typed.is_empty() {
            return Ok(None);
        }
        match typed.parse::<f64>() {
            Ok(c) if (0.0..=100.0).contains(&c) => Ok(Some(c)),
            _ => Err(tl!("The most cloud cover is a number from 0 to 100").to_string()),
        }
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            cube_asset: String::new(),
            cube_range: String::new(),
            setup: 0,
            api: stac::EARTH_SEARCH.to_string(),
            connection: None,
            listed: String::new(),
            collections: Vec::new(),
            collection: "sentinel-2-c1-l2a".into(),
            from: String::new(),
            to: String::new(),
            use_view: true,
            parts: Vec::new(),
            buffer: String::new(),
            drawing: None,
            area_epoch: 0,
            loading: None,
            preparing: None,
            exporting: None,
            max_cloud: "20".into(),
            use_dates: false,
            use_cloud: true,
            sortby: String::new(),
            preset: None,
            node: String::new(),
            node_title: String::new(),
            trail: Vec::new(),
            node_reach: None,
            trail_reach: Vec::new(),
            children: Vec::new(),
            phase: String::new(),
            walk: None,
            items: Vec::new(),
            searched_area: None,
            asked_area: None,
            asked_sort: None,
            sort_is_default: false,
            chosen: Vec::new(),
            ticked: Default::default(),
            details: None,
            json: None,
            counted: false,
            thumbs: Default::default(),
            footprints: None,
            waiting: None,
            waiting_opened: 0,
            api_from_document: false,
            error: None,
            info: None,
            #[cfg(not(target_arch = "wasm32"))]
            formula: None,
            #[cfg(not(target_arch = "wasm32"))]
            formulas: None,
        }
    }
}

fn fetch(url: &str, from_document: bool) -> Answer {
    let slot: Answer = Slot::default();
    let land = slot.clone();
    let done = Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r));
    if from_document {
        cache::download_public_with_origin(url, done);
    } else {
        cache::download_with_origin(url, done);
    }
    slot
}

/// Reads with the selected API's login only; a catalog's foreign links stay anonymous.
fn fetch_service(app: &mut RustGisApp, url: &str, from_document: bool) -> Answer {
    let from_document = from_document || app.ui.stac.api_from_document;
    let connection = selected_connection(app);
    let base = app.ui.stac.api.clone();
    match crate::serviceui::request_from(app, connection.as_deref(), &base, url) {
        Ok(url) => fetch(&url, from_document),
        Err(e) => Slot::new(std::sync::Mutex::new(Some(Err(crate::connectionui::translated(&e))))),
    }
}

/// Like [`fetch_service`], POSTing `body` (a search by shape).
fn post_service(app: &mut RustGisApp, url: &str, body: String) -> Answer {
    let connection = selected_connection(app);
    let base = app.ui.stac.api.clone();
    match crate::serviceui::request_from(app, connection.as_deref(), &base, url) {
        Ok(url) => {
            let slot: Answer = Slot::default();
            let land = slot.clone();
            let public = app.ui.stac.api_from_document;
            let done = Box::new(move |r| {
                *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            });
            cache::post_json_with_origin(&url, body, public, done);
            slot
        }
        Err(e) => Slot::new(std::sync::Mutex::new(Some(Err(crate::connectionui::translated(&e))))),
    }
}

/// Reads an item's own document off the frame, at most [`DOCUMENT_BYTES`] (an item is far below
/// it), and has it parsed and printed there too, so the window only takes the finished text. The
/// document must be this item (a `Feature` with its id), else it is refused with the reason. The
/// read can't be stopped once started: an abandoned one runs to its end and its answer is dropped.
fn fetch_document(app: &mut RustGisApp, url: &str, from_document: bool, id: &str, collection: &str) -> DocAnswer {
    // Read under the reach `start_json` checked the address under (the item's own), not widened
    // by whether the dialog's API came from a document.
    let connection = selected_connection(app);
    let base = app.ui.stac.api.clone();
    let url = match crate::serviceui::request_from(app, connection.as_deref(), &base, url) {
        Ok(url) => url,
        Err(e) => return Slot::new(std::sync::Mutex::new(Some(Err(crate::connectionui::translated(&e))))),
    };
    let slot: DocAnswer = Slot::default();
    let land = slot.clone();
    let (id, collection) = (id.to_string(), collection.to_string());
    let done = Box::new(move |r: Result<cache::Fetched, String>| {
        *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.and_then(|f| land_document(f, &id, &collection)));
    });
    let ceiling = if from_document { Reach::Public } else { Reach::Local };
    cache::download_limited_reaching_with_origin(&url, DOCUMENT_BYTES, None, ceiling, done);
    slot
}

/// A fetched document as the inspector shows it, if it is the item `id`.
fn land_document(f: cache::Fetched, id: &str, collection: &str) -> Result<Landed, String> {
    if f.bytes.len() > DOCUMENT_BYTES {
        return Err(i18n::fmt("larger than {n} MB", &[("n", &(DOCUMENT_BYTES >> 20).to_string())]));
    }
    let (text, drawn, doc) = raw_text(&f.bytes)?;
    let is = doc.get("type").and_then(|t| t.as_str()) == Some("Feature");
    let found = doc.get("id").and_then(|i| i.as_str());
    if !is {
        return Err(tl!("the address answered with a document that is not a single item (its type is not Feature)").to_string());
    }
    // The parser cuts an id at this length, so a cut id can't be compared with the document's own.
    if id.chars().count() >= stac::MAX_TEXT || collection.chars().count() >= stac::MAX_TEXT {
        return Err(tl!("the item's id or collection is too long to check against its document").to_string());
    }
    if found != Some(id) {
        return Err(match found {
            Some(f) => {
                let f = f.chars().take(100).collect::<String>();
                i18n::fmt("the address answered with a document that is not this item ({found})", &[("found", &f)])
            }
            None => tl!("the address answered with a document that is not this item (it has no id)").to_string(),
        });
    }
    // The same id can be in two collections: when both say which, they must agree.
    if let Some(theirs) =
        doc.get("collection").and_then(|c| c.as_str()).filter(|c| !c.is_empty() && !collection.is_empty() && *c != collection)
    {
        let theirs = theirs.chars().take(100).collect::<String>();
        return Err(i18n::fmt("the address answered with an item of another collection ({found})", &[("found", &theirs)]));
    }
    let rounded = rounded_numbers(&f.bytes);
    Ok(Landed { text, drawn, doc, rounded, source: (f.origin.url().to_string(), f.origin.reach()) })
}

/// How many bytes of `text` the pane draws: up to [`JSON_SHOWN_BYTES`], cut where a character ends.
fn shown_bytes(text: &str) -> usize {
    let mut drawn = text.len().min(JSON_SHOWN_BYTES);
    while !text.is_char_boundary(drawn) {
        drawn -= 1;
    }
    drawn
}

/// The most bytes read of an item's own document. An item is a few kilobytes, rarely a megabyte;
/// the limit is small because the document is held as text and as a parsed tree (a tree of
/// numbers is several times the bytes it came from) for as long as its card is open.
const DOCUMENT_BYTES: usize = 4 << 20;

/// The most of an item's JSON the pane draws: more is cut from the view (Copy still takes it all).
const JSON_SHOWN_BYTES: usize = 200_000;

/// The JSON view of one item (by its place in the list).
struct JsonView {
    /// Whether the JSON text is the tab shown (else the formatted page).
    text_tab: bool,
    item: usize,
    raw: Raw,
}

/// An item's own document, read and made ready off the frame.
struct Landed {
    text: String,
    drawn: usize,
    doc: serde_json::Value,
    /// How many numbers have more digits than reading keeps and are shown rounded.
    rounded: usize,
    /// The address it was read from and the reach it was read under.
    source: (String, Reach),
}

type DocAnswer = Slot<Result<Landed, String>>;

/// An item's own document, pretty-printed with its keys sorted (a repeated key keeps its last
/// value), for the JSON view.
enum Raw {
    /// Being read from the item's own address.
    Loading(DocAnswer),
    /// Ready: the whole text (what Copy takes), how much of it the pane draws, and a line saying
    /// what is not the catalog's whole document or why not (read failed, text cut).
    /// `source` is the address the document was read from, with the reach it was read under: its
    /// relative links resolve against the address, and its asset addresses are held to the reach.
    /// None when the pane shows what RustGIS read instead.
    /// `assets` are the formatted page's asset rows, made once as the document lands.
    Shown {
        text: String,
        drawn: usize,
        note: Option<String>,
        doc: serde_json::Value,
        source: Option<(String, Reach)>,
        assets: Vec<AssetRow>,
    },
}

/// One asset row of the formatted page, made once when the document lands: resolving and
/// checking an address as long as the document each frame would cost more than the row is worth.
#[derive(Debug, Clone, PartialEq)]
struct AssetRow {
    /// The asset's whole key, the row's identity.
    key: String,
    /// The key cut to a line, as shown.
    shown: String,
    /// Its title, type and roles, on one line.
    detail: String,
    /// The document's own address for it, a relative one resolved against the address the
    /// document was read from: what Add to map and Copy link take. None when it has none or it
    /// can't be resolved.
    href: Option<String>,
    /// Whether the document gave an address at all (one that couldn't be resolved is said).
    written: bool,
    /// The address offered to the browser: where the item may read it from and it needs no signing.
    web: Option<String>,
    /// The address cut to a line, as shown and on hover.
    cut: Option<String>,
}

/// The formatted page's asset rows of `doc` (up to [`FORMATTED_ROWS`]), read from `source` (or
/// what RustGIS read of `item` when None).
fn asset_rows(doc: &serde_json::Value, source: Option<(&str, Reach)>, item: &Item) -> Vec<AssetRow> {
    let Some(assets) = doc.get("assets").and_then(|a| a.as_object()) else { return Vec::new() };
    let base = source.map(|(b, _)| b);
    // Signed for the Planetary Computer's documents: the one the rows were read from, else the item's.
    let signs = base.map_or_else(|| item.signs_with_planetary_computer(), stac::is_planetary_computer);
    assets
        .iter()
        .take(FORMATTED_ROWS)
        .map(|(key, a)| {
            let part = |k: &str| a.get(k).filter(|v| !v.is_null()).map(short_value);
            let detail = [part("title"), part("type"), part("roles")].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            // As written when the document has no address of its own. A document read from an
            // address names its assets by it: one that can't be resolved (too long, or not an
            // address) has none, so no action is offered for it.
            let href = a.get("href").and_then(|h| h.as_str()).and_then(|h| match base {
                Some(b) => stac::resolve_document_href(b, h),
                None => Some(h.to_string()),
            });
            let web = href
                .as_deref()
                .filter(|h| document_asset_allowed(item, key, h, source).is_ok())
                // Judged, and linked, by the address itself: a login binding wraps it.
                .map(rustgis_engine::data::login_address::inner)
                .filter(|h| address::is_https(h) || h.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://")))
                .filter(|h| !stac::needs_signing(h, signs))
                .map(str::to_string);
            // Shown cut: laying out an address as long as the read cap each frame would cost more
            // than the row is worth.
            let cut = href.as_deref().map(|h| short_value(&serde_json::Value::String(h.chars().take(SHORT_VALUE_CHARS + 1).collect())));
            AssetRow {
                key: key.clone(),
                shown: short_value(&serde_json::Value::String(key.chars().take(SHORT_VALUE_CHARS + 1).collect())),
                detail,
                href,
                written: a.get("href").is_some(),
                web,
                cut,
            }
        })
        .collect()
}

/// An item's preview picture: being fetched, shown, or not to be had.
enum Thumb {
    Loading(BytesAnswer),
    Ready(egui::TextureHandle),
    Failed,
}

/// The most preview pictures kept (more are dropped and fetched again when shown).
const MAX_THUMBS: usize = 256;
/// The longest side of a preview picture, in pixels.
const THUMB_SIDE: u32 = 128;
/// The most bytes a preview picture may have.
const THUMB_BYTES: usize = 2 << 20;
/// The most preview pictures decoded in one frame (the rest wait for the next).
const THUMBS_PER_FRAME: usize = 4;

/// Lands preview pictures: decoded (bounded in size) and made textures.
fn poll_thumbs(app: &mut RustGisApp, ctx: &egui::Context) {
    let mut loading = false;
    let mut decoded = 0;
    for (url, t) in app.ui.stac.thumbs.iter_mut() {
        let Thumb::Loading(slot) = t else { continue };
        if decoded >= THUMBS_PER_FRAME {
            loading = true;
            break;
        }
        let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            loading = true;
            continue;
        };
        decoded += 1;
        *t = match r.and_then(|b| crate::mapview::decode_picture(&b)) {
            Ok(img) => {
                let (w, h) = (img.width().max(1), img.height().max(1));
                let k = (THUMB_SIDE as f32 / w.max(h) as f32).min(1.0);
                let (tw, th) = (((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
                let small = image::imageops::thumbnail(&img, tw, th);
                let color = egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], small.as_raw());
                Thumb::Ready(ctx.load_texture(format!("stac_thumb:{url}"), color, egui::TextureOptions::LINEAR))
            }
            Err(_) => Thumb::Failed,
        };
    }
    if loading {
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
    }
}

/// Starts fetching the preview pictures of the items found (those on the web an item may point
/// to, not ones that need signing).
fn want_thumbs(app: &mut RustGisApp) {
    let connection = selected_connection(app);
    let base = app.ui.stac.api.clone();
    let (session, st) = (&mut app.session, &mut app.ui.stac);
    if st.thumbs.len() > MAX_THUMBS {
        st.thumbs.clear();
    }
    let mut refused = 0usize;
    for item in st.items.iter().take(MAX_THUMBS / 2) {
        let Some(a) = item.thumbnail() else { continue };
        if st.thumbs.contains_key(&a.href) {
            continue;
        }
        let allowed = item.check_href(&a.href).is_ok();
        if !allowed {
            refused += 1;
        }
        let ok = !stac::needs_signing(&a.href, item.signs_with_planetary_computer()) && allowed;
        let address = if ok {
            use rustgis_engine::render::rustgis_tiles::logins;
            if logins::origin(&base).is_some_and(|origin| logins::origin(&a.href).as_deref() == Some(origin.as_str())) {
                rustgis_engine::service_logins::request(session, connection.as_deref(), &a.href).ok()
            } else {
                Some(logins::inner(&a.href).to_string())
            }
        } else {
            None
        };
        let public = item.origin_reach == Reach::Public;
        let picture = address.map(|address| {
            let slot: BytesAnswer = Slot::default();
            let land = slot.clone();
            let done = Box::new(move |r| *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(r));
            if public {
                cache::download_public_limited(&address, THUMB_BYTES, done);
            } else {
                cache::download_limited(&address, THUMB_BYTES, done);
            }
            Thumb::Loading(slot)
        });
        st.thumbs.insert(a.href.clone(), picture.unwrap_or(Thumb::Failed));
    }
    if refused > 0 {
        session.notify(i18n::fmt("{n} preview links were refused by the document's network reach", &[("n", &refused.to_string())]), false);
    }
}

/// Lands collections and search results.
pub fn poll(app: &mut RustGisApp, ctx: &egui::Context) {
    poll_thumbs(app, ctx);
    poll_walk(app, ctx);
    poll_loading(app, ctx);
    poll_preparing(app, ctx);
    poll_json(app, ctx);
    stop_stale_drawing(app);
    let pending = match &app.ui.stac.waiting {
        Some((Asked::Link { url, opened }, _)) => Some((*opened, url.clone())),
        Some((Asked::Token { href, opened, .. }, _)) => Some((*opened, href.clone())),
        _ => None,
    };
    if let Some((opened, address)) = pending {
        if !app.service_read_current(opened, &address, None) {
            app.ui.stac.waiting = None;
            app.ui.stac.info = None;
            return;
        }
    } else if app.ui.stac.waiting.is_some() && app.ui.stac.waiting_opened != app.session.opened {
        app.ui.stac.waiting = None;
        app.ui.stac.info = None;
        return;
    }
    let Some((_, slot)) = &app.ui.stac.waiting else { return };
    let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let Some((asked, _)) = app.ui.stac.waiting.take() else { return };
    // A server that refuses a POST search is asked again in the address, when the shape fits.
    if let Asked::Search(_, Some(get)) = &asked
        && r.is_err()
    {
        let get = get.clone();
        let slot = fetch_service(app, &get, false);
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search(get, None), slot));
        return;
    }
    let st = &mut app.ui.stac;
    st.error = None;
    let previous = st.info.take();
    match asked {
        Asked::Collections(api) => match r.and_then(|f| stac::parse_collections(&f.bytes)) {
            Ok(stac::CollectionListing { collections: c, skipped, omitted, unsent, more }) => {
                if skipped > 0 {
                    app.session.say(Note::loss(LossCode::DroppedCollection, collections_unnamed(skipped)));
                }
                if omitted > 0 {
                    app.session.say(Note::loss(LossCode::DroppedOverLimit, collections_omitted(omitted)));
                }
                if unsent > 0 || more {
                    app.session.say(Note::loss(LossCode::DroppedOverLimit, collections_unsent(unsent)));
                }
                st.info = Some(i18n::fmt("{n} collections", &[("n", &c.len().to_string())]));
                st.collections = c.into_iter().map(|c| (c.id, c.title)).collect();
                st.listed = api;
            }
            Err(e) => st.error = Some(e),
        },
        Asked::Search(url, _) => {
            match r.and_then(|f| {
                let origin = if f.origin.url().is_empty() { Origin::named(&url) } else { f.origin };
                Ok((
                    stac::parse_items_from_origin(&f.bytes, &origin)?,
                    stac::parse_matched(&f.bytes),
                    stac::has_next(&f.bytes),
                    stac::next_refused(&f.bytes, &origin),
                ))
            }) {
                Ok(((items, next), matched, has_next, refused)) => {
                    st.details = None;
                    st.json = None;
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        st.formula = None;
                    }
                    st.counted = true;
                    let received = items.len();
                    let dropped = set_items(st, items);
                    let n = st.items.len().to_string();
                    // Logical order until the line is whole: `fmt` puts a finished message in display
                    // form, so it runs once, over the count and the note together.
                    let count = match matched.filter(|m| !refused && *m as usize > received) {
                        Some(m) => {
                            i18n::fmt_raw("Showing {n} of {m} items (narrow the search for others)", &[("n", &n), ("m", &m.to_string())])
                        }
                        // A POST search's `next` link has no address to give, so `next` is none for it.
                        None if !refused && (next.is_some() || has_next) => {
                            i18n::fmt_raw("Showing {n} items (more match: narrow the search)", &[("n", &n)])
                        }
                        None => i18n::fmt_raw("Showing {n} items", &[("n", &n)]),
                    };
                    // An API that can't sort may ignore the sort instead of refusing it: say so.
                    // The sort that was sent, not the dropdown's value now.
                    let asked = st.asked_sort.as_deref();
                    st.info = Some(match sort_ignored_note(&st.items, asked).or_else(|| sort_unchecked_note(&st.items, asked)) {
                        Some(note) => i18n::fmt("{count}. {note}", &[("count", &count), ("note", &note)]),
                        None => i18n::fmt("{count}", &[("count", &count)]),
                    });
                    if refused {
                        let note =
                            tl!("The next page link was refused: it points where this search may not read, so only this page is loaded.");
                        st.info = Some(i18n::fmt("{count}. {note}", &[("count", st.info.as_deref().unwrap_or(&count)), ("note", note)]));
                    }
                    note_repeats(&mut st.info, dropped);
                    st.searched_area = st.asked_area;
                    show_footprints(app);
                }
                Err(e) => st.error = Some(e),
            }
        }
        Asked::Token { token_url, href, name, connection, from, public, .. } => {
            let signed = r.and_then(|f| stac::parse_sas(&f.bytes)).and_then(|token| {
                stac::remember_token(&token_url, &token);
                let signed = stac::sign(&href, &token);
                address::check_reach(&signed, rustgis_engine::cmd::layer::origin_ceiling(Some(&from), public))?;
                Ok(signed)
            });
            match signed {
                Ok(signed) => add_url_from(app, &signed, &name, connection.as_deref(), &from, public),
                Err(e) => app.ui.stac.error = Some(e),
            }
        }
        Asked::Link { url, .. } => landed_link(app, &url, r),
        Asked::Children(url) => match r.and_then(|f| Ok((f.origin.reach(), catalog::parse_children_noted(&f.bytes, &f.origin)?))) {
            Ok((reach, listing)) => {
                if listing.refused > 0 {
                    app.session.say(Note::loss(LossCode::DroppedCatalogLink, links_refused(listing.refused)));
                }
                if listing.skipped > 0 {
                    app.session.say(Note::loss(LossCode::DroppedCatalogLink, links_unusable(listing.skipped)));
                }
                if listing.omitted > 0 {
                    let note = if listing.omitted == 1 {
                        i18n::fmt("1 catalog link was left out because the listing limit was reached", &[])
                    } else {
                        i18n::fmt(
                            "{n} catalog links were left out because the listing limit was reached",
                            &[("n", &listing.omitted.to_string())],
                        )
                    };
                    app.session.say(Note::loss(LossCode::DroppedOverLimit, note));
                }
                let c = listing.links;
                st.node_reach = Some(reach);
                // A search's count (or a walk's progress), landed first, is kept.
                st.info = if st.walk.is_some() || (st.counted && !st.items.is_empty()) {
                    previous
                } else {
                    Some(if c.is_empty() {
                        tl!("No catalogs below this one: Find Items lists its items").to_string()
                    } else {
                        i18n::fmt("{n} catalogs and collections", &[("n", &c.len().to_string())])
                    })
                };
                st.children = c;
                if url == st.api.trim() {
                    st.listed = url.clone();
                }
            }
            Err(e) => {
                st.children.clear();
                st.error = Some(e);
            }
        },
    }
}

/// Drives a static catalog's walk: lands the documents fetched, asks for the next ones (a few at
/// a time) and, once it is over, shows the items found.
fn poll_walk(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some((mut walk, mut fetching, opened)) = app.ui.stac.walk.take() else { return };
    if opened != app.session.opened {
        app.ui.stac.info = None;
        return;
    }
    let mut i = 0;
    while let Some((url, slot)) = fetching.get(i) {
        let landed = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        match landed {
            Some(r) => {
                walk.land_fetched(url, r);
                fetching.swap_remove(i);
            }
            None => i += 1,
        }
    }
    let ancestor_public = app.ui.stac.trail_reach.iter().flatten().any(|r| *r == Reach::Public);
    while fetching.len() < catalog::AT_ONCE {
        let is_root = walk.reads == 0 && fetching.is_empty();
        let Some((url, parent_public)) = walk.next_request() else { break };
        let from_document = if is_root {
            app.ui.stac.api_from_document || ancestor_public
        } else {
            app.ui.stac.api_from_document || ancestor_public || walk.root_reach() == Some(Reach::Public) || parent_public
        };
        let slot = fetch_service(app, &url, from_document);
        fetching.push((url, slot));
    }
    if !walk.finished() {
        app.ui.stac.info = Some(i18n::fmt(
            "Reading the catalog: {n} documents read, {m} items found…",
            &[("n", &walk.reads.to_string()), ("m", &walk.items().len().to_string())],
        ));
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        app.ui.stac.walk = Some((walk, fetching, opened));
        return;
    }
    if walk.refused() > 0 {
        app.session.say(Note::loss(LossCode::DroppedCatalogLink, links_refused(walk.refused())));
    }
    if walk.skipped() > 0 {
        app.session.say(Note::loss(LossCode::DroppedCatalogLink, links_unusable(walk.skipped())));
    }
    let (complete, reads, failed, cut, refused, skipped, received) =
        (walk.complete(), walk.reads, walk.failed, walk.cut, walk.refused(), walk.skipped(), walk.items().len());
    let st = &mut app.ui.stac;
    st.details = None;
    st.json = None;
    // A Custom formula dialog belongs to a card of the list that was replaced.
    #[cfg(not(target_arch = "wasm32"))]
    {
        st.formula = None;
    }
    st.counted = true;
    let dropped = set_items(st, walk.into_items());
    let n = st.items.len().to_string();
    // Refused and skipped links have their own notices above: the stops they don't say come first.
    st.info = Some(if complete {
        i18n::fmt("Showing {n} items", &[("n", &n)])
    } else if reads >= catalog::MAX_READS {
        i18n::fmt(
            "Showing {n} items (stopped after reading {r} documents: pick a catalog further down)",
            &[("n", &n), ("r", &reads.to_string())],
        )
    } else if failed > 0 && received < 50 {
        i18n::fmt("Showing {n} items ({f} documents couldn't be read)", &[("n", &n), ("f", &failed.to_string())])
    } else if cut && received < 50 {
        i18n::fmt("Showing {n} items (some catalogs were too deep or too large to read: pick a catalog further down)", &[("n", &n)])
    } else if refused == 1 {
        i18n::fmt("Showing {n} items (1 catalog link was refused)", &[("n", &n)])
    } else if refused > 0 {
        i18n::fmt("Showing {n} items ({f} catalog links were refused)", &[("n", &n), ("f", &refused.to_string())])
    } else if skipped == 1 {
        i18n::fmt("Showing {n} items (1 catalog link was skipped)", &[("n", &n)])
    } else if skipped > 0 {
        i18n::fmt("Showing {n} items ({s} catalog links were skipped)", &[("n", &n), ("s", &skipped.to_string())])
    } else {
        i18n::fmt("Showing {n} items (more match: narrow the search)", &[("n", &n)])
    });
    note_repeats(&mut st.info, dropped);
    st.searched_area = st.asked_area;
    show_footprints(app);
}

/// Opens the dialog as a Web Data service (`ui.stac.<preset>`; `ui.stac` alone is STAC Search),
/// set up for it: a static catalog's children are fetched. `{"catalog": address}` browses to a
/// catalog or collection below it, `{"phase": "pre" | "post"}` sets the phase and
/// `{"search": true}` finds items at once.
pub fn open_preset(app: &mut RustGisApp, preset: Option<Preset>, p: &serde_json::Value) -> Result<(), String> {
    app.run("ui.dialog", serde_json::json!({"name": "stac"}))?;
    if let Some(preset) = preset
        && shown_preset(&app.ui.stac) != Some(preset)
    {
        // A fresh dialog, keeping the last footprints (removed when the next ones come).
        let footprints = app.ui.stac.footprints.take();
        let area_epoch = app.ui.stac.area_epoch.wrapping_add(1);
        let setup = app.ui.stac.setup.wrapping_add(1);
        app.ui.stac = State { footprints, preset: Some(preset), api: preset.address().to_string(), area_epoch, setup, ..State::default() };
        let st = &mut app.ui.stac;
        match preset {
            Preset::Planet | Preset::Portolan | Preset::Vantor => {
                (st.collection, st.max_cloud, st.use_view) = (String::new(), String::new(), false);
            }
            Preset::Sentinel2 => {
                st.collection = "sentinel-2-c1-l2a".into();
                (st.sortby, st.sort_is_default) = (PRESET_SORT.into(), true);
                st.from = days_ago(90);
                st.use_dates = true;
            }
            Preset::UsgsLidar => {
                st.collection = "3dep-lidar-copc".into();
                st.max_cloud = String::new();
            }
        }
        if catalog::is_static(&app.ui.stac.api) {
            browse(app, None);
        }
    } else if preset.is_none() {
        // A preset's own sort goes with the preset, unless a search is under way with it (its area
        // being made, or sent and not answered): `keeps_preset_sort` is the one rule for that, so
        // the dropdown and the next search follow it.
        app.ui.stac.preset = None;
        keep_preset_sort_for_its_api(&mut app.ui.stac);
    }
    // A catalog or collection below the static catalog's top, by its address.
    if let Some(url) = p.get("catalog").and_then(serde_json::Value::as_str).map(str::trim).filter(|u| !u.is_empty()) {
        rustgis_engine::render::rustgis_tiles::address::check(url, None)?;
        if !catalog::is_static(&app.ui.stac.api) {
            return Err("catalog is a static STAC catalog's catalog.json or collection.json".into());
        }
        browse(app, Some((catalog::label_of(url), url.to_string())));
    }
    if let Some(phase) = p.get("phase").and_then(serde_json::Value::as_str) {
        app.ui.stac.phase = match phase.trim().to_ascii_lowercase().as_str() {
            "pre" => "pre".into(),
            "post" => "post".into(),
            _ => String::new(),
        };
    }
    if p.get("search").and_then(serde_json::Value::as_bool) == Some(true) {
        find_items(app);
    }
    Ok(())
}

/// The day `n` days before today (UTC), as `YYYY-MM-DD`.
fn days_ago(n: u64) -> String {
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (now / 86_400).saturating_sub(n) as i64;
    let (y, m, d) = rustgis_engine::data::date::civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Adds an asset by its address, signing it first when it needs it (a token in hand is used; one
/// still to fetch is fetched off the frame, and the asset added when it lands).
fn add_signed(app: &mut RustGisApp, href: &str, name: &str, from: &str, public: bool) {
    let ceiling = rustgis_engine::cmd::layer::origin_ceiling(Some(from), public);
    if let Err(e) = address::check_reach(href, ceiling) {
        app.ui.stac.error = Some(e);
        return;
    }
    if !stac::needs_signing(href, stac::is_planetary_computer(from)) {
        return add_url(app, href, name, from, public);
    }
    match stac::sas_token_url(href) {
        Ok(token_url) => match stac::cached_token(&token_url) {
            Some(token) => {
                let signed = stac::sign(href, &token);
                if let Err(e) = address::check_reach(&signed, ceiling) {
                    app.ui.stac.error = Some(e);
                    return;
                }
                add_url(app, &signed, name, from, public);
            }
            None => {
                // One request is waited for at a time: signing must not drop a search under way.
                if app.ui.stac.waiting.is_some() || app.ui.stac.preparing.is_some() {
                    app.ui.stac.error = Some(tl!("Wait for the request under way to finish, then add the asset").to_string());
                    return;
                }
                if let Err(e) = address::check_reach(&token_url, ceiling) {
                    app.ui.stac.error = Some(e);
                    return;
                }
                let slot = fetch(&token_url, public);
                app.ui.stac.info = Some(tl!("Signing the asset (Planetary Computer)…").to_string());
                let connection = selected_connection(app);
                app.ui.stac.waiting = Some((
                    Asked::Token {
                        token_url,
                        href: href.to_string(),
                        name: name.to_string(),
                        connection,
                        from: from.to_string(),
                        public,
                        opened: app.session.opened,
                    },
                    slot,
                ));
            }
        },
        Err(e) => app.ui.stac.error = Some(e),
    }
}

fn add_url(app: &mut RustGisApp, href: &str, name: &str, from: &str, public: bool) {
    let connection = selected_connection(app);
    add_url_from(app, href, name, connection.as_deref(), from, public);
}

fn selected_connection(app: &RustGisApp) -> Option<String> {
    crate::connectionui::picked(&app.session.connections.connections, app.ui.stac.connection.as_deref(), &app.ui.stac.api)
        .map(|c| c.id.clone())
}

fn add_url_from(app: &mut RustGisApp, href: &str, name: &str, connection: Option<&str>, from: &str, public: bool) {
    let mut p = json!({"url": href, "name": name, "zoom": true, "from": from, "fromDocument": public});
    if let Some(connection) = connection {
        p["connection"] = json!(connection);
    }
    let reach = if public { Reach::Public } else { Reach::Local };
    let result = Origin::with_observed_reach(from, reach)
        .and_then(|origin| app.session.remember_document_asset(href, origin))
        .and_then(|()| app.run("ui.addUrl", p));
    if let Err(e) = result {
        app.ui.stac.error = Some(e);
    }
}

/// The web document an item's asset links were read from, taking observed document provenance over
/// self-reported links.
fn item_document_origin(app: &RustGisApp, item: &Item) -> String {
    item.origin
        .as_deref()
        .or(item.url.as_deref())
        .or_else(|| {
            let api = app.ui.stac.api.trim();
            (!api.is_empty()).then_some(api)
        })
        .unwrap_or("https://item.invalid/")
        .to_string()
}

/// Adds an item's asset (the one named, else the default) under the item's name.
fn add_item_asset(app: &mut RustGisApp, item: &Item, key: Option<&str>) {
    let from = item_document_origin(app, item);
    let public = item.origin_reach == Reach::Public;
    match item.asset_href(key) {
        Ok((key, href)) => add_signed(app, &href, &format!("{} {key}", item.id), &from, public),
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// Whether the asset `key` at `href`, an address a document gave, may be added: the checks
/// [`Item::asset_href`] makes, held to where the document was read and the reach it was read
/// under (`source`), or to the item's own when the pane shows only what RustGIS read.
fn document_asset_allowed(item: &Item, key: &str, href: &str, source: Option<(&str, Reach)>) -> Result<(), String> {
    match source {
        Some((base, reach)) => {
            item.check_asset_scheme(key, href)?;
            Origin::with_observed_reach(base, reach)?.check(href)
        }
        None => item.check_asset_href(key, href),
    }
}

/// The address and reach the open inspector's document was read under, if it was read.
fn document_source(app: &RustGisApp) -> Option<(String, Reach)> {
    match &app.ui.stac.json {
        Some(JsonView { raw: Raw::Shown { source, .. }, .. }) => source.clone(),
        _ => None,
    }
}

/// Adds the asset `key` at `href`, the address its document shows, under the item's name, after
/// the checks [`Item::asset_href`] makes, held to the document's own reach.
fn add_document_asset(app: &mut RustGisApp, item: &Item, key: &str, href: &str, source: Option<(String, Reach)>) {
    let allowed = document_asset_allowed(item, key, href, source.as_ref().map(|(b, r)| (b.as_str(), *r)));
    let (from, public) = match source {
        Some((base, reach)) => (base, reach == Reach::Public),
        None => (item_document_origin(app, item), item.origin_reach == Reach::Public),
    };
    match allowed {
        Ok(()) => add_signed(app, href, &format!("{} {}", item.id, key.chars().take(200).collect::<String>()), &from, public),
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// Opens the dialog on an item's or a collection's address (a `?stac=` link), fetching it off
/// the frame.
pub fn open_link(app: &mut RustGisApp, url: &str) -> Result<(), String> {
    let url = url.trim();
    address::check(url, None)?;
    app.run("ui.dialog", serde_json::json!({"name": "stac"}))?;
    let address = rustgis_engine::service_logins::request(&mut app.session, None, url)?;
    let slot = fetch(&address, false);
    app.ui.stac.error = None;
    app.ui.stac.info = Some(i18n::fmt("Opening {url}…", &[("url", url)]));
    app.ui.stac.waiting = Some((Asked::Link { url: url.to_string(), opened: app.session.opened }, slot));
    Ok(())
}

/// A linked document: an item is shown and its default asset added; a collection is chosen in the
/// dialog, with its API, ready to search.
fn landed_link(app: &mut RustGisApp, requested_url: &str, r: Result<cache::Fetched, String>) {
    let fetched = match r {
        Ok(f) => f,
        Err(e) => {
            app.ui.stac.error = Some(e);
            return;
        }
    };
    let effective_url = fetched.origin.url();
    let bytes = &fetched.bytes;
    let kind = serde_json::from_slice::<serde_json::Value>(bytes)
        .ok()
        .and_then(|v| Some((v.get("type")?.as_str()?.to_string(), v.get("id").and_then(|i| i.as_str()).map(str::to_string))));
    // The API: the address before `/collections/`, else the document's root (or parent) link.
    let api = stac::api_of(bytes, effective_url);
    // Without one, the dialog keeps its API, and says which it is.
    let unknown =
        |app: &RustGisApp| i18n::fmt("The link doesn't say its STAC API: Find Items searches {api}", &[("api", &app.ui.stac.api)]);
    match kind {
        Some((t, _)) if t == "Feature" => match stac::parse_item_from_origin(bytes, &fetched.origin) {
            Ok(mut item) => {
                item.url.get_or_insert_with(|| effective_url.to_string());
                app.ui.stac.collection = item.collection.clone();
                set_items(&mut app.ui.stac, vec![item.clone()]);
                app.ui.stac.details = None;
                app.ui.stac.json = None;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.ui.stac.formula = None;
                }
                app.ui.stac.searched_area = None;
                let found = api.is_some();
                if let Some(api) = api {
                    app.ui.stac.api = api;
                    app.ui.stac.api_from_document = true;
                }
                app.ui.stac.info = Some(i18n::fmt("Item {id}", &[("id", &item.id)]));
                if !found {
                    app.ui.stac.info = Some(format!("{} · {}", i18n::fmt("Item {id}", &[("id", &item.id)]), unknown(app)));
                }
                show_footprints(app);
                add_item_asset(app, &item, None);
            }
            Err(e) => app.ui.stac.error = Some(e),
        },
        Some((t, Some(id))) if t == "Collection" => {
            let found = api.is_some();
            if let Some(api) = api {
                app.ui.stac.api = api;
                app.ui.stac.api_from_document = true;
            }
            app.ui.stac.collection = id.chars().take(200).collect();
            app.ui.stac.info = Some(i18n::fmt("Collection {id}: choose dates and Find Items", &[("id", &app.ui.stac.collection)]));
            if !found {
                app.ui.stac.info = Some(format!("{} · {}", app.ui.stac.info.clone().unwrap_or_default(), unknown(app)));
            }
        }
        _ => {
            app.ui.stac.error = Some(i18n::fmt(
                "{url}: not a STAC item or collection",
                &[("url", &rustgis_engine::sources::address_in_message(requested_url))],
            ))
        }
    }
}

/// The footprints layer a search drew, by its live identity (`Layer::instance_id`): another map's
/// layer can have the same id, and so can one added after an undo.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Footprints(u64);

impl Footprints {
    /// The layer that `stac.addFootprints` answered with.
    pub(crate) fn drawn(app: &RustGisApp, answer: &serde_json::Value) -> Option<Self> {
        let id = answer["layer"].as_u64().and_then(|id| u32::try_from(id).ok())?;
        app.session.map().layer(id).map(|l| Self(l.instance_id()))
    }

    /// Its id in the map in view, while it is there.
    fn layer(self, app: &RustGisApp) -> Option<u32> {
        app.session.map().layers.iter().find(|l| l.instance_id() == self.0).map(|l| l.id)
    }

    /// Takes it off the map in view; does nothing when it isn't in it.
    pub(crate) fn remove(self, app: &mut RustGisApp) -> Result<(), String> {
        match self.layer(app) {
            Some(id) => app.run("layer.remove", json!({"layer": id})).map(|_| ()),
            None => Ok(()),
        }
    }
}

/// Replaces the last search's footprints with this one's, and frames them.
fn show_footprints(app: &mut RustGisApp) {
    if let Some(old) = app.ui.stac.footprints.take() {
        let _ = old.remove(app);
    }
    let fc = rustgis_engine::render::rustgis_tiles::stac::footprints_geojson(&app.ui.stac.items);
    let added = if fc["features"].as_array().is_none_or(Vec::is_empty) {
        Ok(None)
    } else {
        app.run("stac.addFootprints", json!({"footprints": fc, "name": "STAC footprints"})).map(|r| Footprints::drawn(app, &r))
    };
    match added {
        Ok(Some(drawn)) => {
            app.ui.stac.footprints = Some(drawn);
            if let Some(e) = drawn.layer(app).and_then(|id| app.session.map().layer(id)).map(|l| l.extent()) {
                app.session.zoom_to(&e);
            }
        }
        Ok(None) => {}
        Err(e) => app.ui.stac.error = Some(e),
    }
    app.map.invalidate();
}

/// Moves a static catalog's browsing to a node (`None`: the catalog itself) and fetches its
/// children.
fn browse(app: &mut RustGisApp, to: Option<(String, String)>) {
    let st = &mut app.ui.stac;
    // A walk of the last node is dropped: its items aren't this one's.
    st.walk = None;
    match to {
        Some((title, url)) => {
            let above = std::mem::replace(&mut st.node_title, title);
            let above_url = std::mem::replace(&mut st.node, url);
            let above_reach = st.node_reach.take();
            st.trail.push((above, above_url));
            st.trail_reach.push(above_reach);
        }
        None => {
            (st.node, st.node_title, st.node_reach) = (String::new(), String::new(), None);
            st.trail.clear();
            st.trail_reach.clear();
        }
    }
    fetch_children(app);
}

/// Goes back up a static catalog to the node at `depth` in the trail.
fn browse_up(app: &mut RustGisApp, depth: usize) {
    let st = &mut app.ui.stac;
    st.walk = None;
    let Some((title, url)) = st.trail.get(depth).cloned() else { return };
    let reach = st.trail_reach.get(depth).copied().flatten();
    st.trail.truncate(depth);
    st.trail_reach.truncate(depth);
    (st.node_title, st.node, st.node_reach) = (title, url, reach);
    fetch_children(app);
}

/// Fetches the children of the static catalog's node (or of the catalog itself).
fn fetch_children(app: &mut RustGisApp) {
    let st = &mut app.ui.stac;
    st.children.clear();
    st.error = None;
    let is_root = st.node.is_empty();
    let url = if is_root { st.api.trim().to_string() } else { st.node.clone() };
    let ancestor_public = st.trail_reach.iter().flatten().any(|r| *r == Reach::Public);
    let from_document = if is_root { st.api_from_document } else { st.api_from_document || ancestor_public };
    let ceiling = if from_document { Reach::Public } else { Reach::Local };
    if let Err(e) = address::check_reach(&url, ceiling) {
        st.error = Some(e);
        return;
    }
    st.info = Some(tl!("Reading the catalog…").to_string());
    st.counted = false;
    let slot = fetch_service(app, &url, from_document);
    app.ui.stac.waiting_opened = app.session.opened;
    app.ui.stac.waiting = Some((Asked::Children(url), slot));
}

/// The orders the dialog offers an API's items in: the sort field (`-` first for descending) and its label.
const SORTS: [(&str, &str); 4] =
    [("", "API's own order"), ("-datetime", "Newest first"), ("datetime", "Oldest first"), ("eo:cloud_cover", "Least cloud first")];

/// The sort the Sentinel-2 preset starts with.
const PRESET_SORT: &str = "eo:cloud_cover";

/// Drops the sort a preset set up, if the user has not picked one since: a sort the user chose
/// (even the same one) is theirs and stays.
fn drop_preset_sort(st: &mut State) {
    if std::mem::take(&mut st.sort_is_default) {
        st.sortby.clear();
    }
}

/// A preset's own sort goes only to the preset's API (another may reject it): dropped when the
/// dialog is on another API. Typing in the API field doesn't call this, so deleting a character
/// of the address and typing it back keeps the sort; it is judged when a search is sent and when
/// another API is picked.
fn keep_preset_sort_for_its_api(st: &mut State) {
    if !keeps_preset_sort(st) {
        drop_preset_sort(st);
    }
}

/// Whether a preset's own sort still stands: the dialog is on the preset's API, or a search is
/// having its area made and will go out with that sort, whatever the dialog is switched to
/// meanwhile. The dropdown, and what drops the sort, follow this one rule so they never disagree.
fn keeps_preset_sort(st: &State) -> bool {
    shown_preset(st).is_some() || st.preparing.is_some() || matches!(st.waiting, Some((Asked::Search(..), _)))
}

/// The sort a search sends: the one picked, none for the API's own order or a static catalog.
fn sort_of(st: &State, is_static: bool) -> Option<&str> {
    Some(st.sortby.trim()).filter(|b| !b.is_empty() && !is_static)
}

/// What to say when the items an API answered are visibly not in the order asked for: an API
/// without the sort extension may ignore a sort rather than refuse it. None when they are in
/// order or it can't be told.
fn sort_ignored_note(items: &[stac::Item], sortby: Option<&str>) -> Option<String> {
    (stac::sort_followed(items, sortby) == Some(false))
        .then(|| i18n::fmt_raw("The API did not sort them by {sort}: they are in its own order", &[("sort", sortby.unwrap_or("").trim())]))
}

/// What to say when a sort was asked for and the items can't show whether the API followed it
/// (dates that can't be compared, or a field that isn't compared): the order is the API's, and
/// not known to be the one asked for. None for a page of one, or no sort.
fn sort_unchecked_note(items: &[stac::Item], sortby: Option<&str>) -> Option<String> {
    stac::sort_unchecked(items, sortby).then(|| {
        i18n::fmt_raw("The order by {sort} could not be checked: it is the API's own order", &[("sort", sortby.unwrap_or("").trim())])
    })
}

/// The preset the dialog is showing, if it is still on its API or catalog.
fn shown_preset(st: &State) -> Option<Preset> {
    st.preset.filter(|p| st.api.trim().trim_end_matches('/') == p.address())
}

/// The dialog's title: the Web Data service's, or STAC Search.
pub fn title(app: &RustGisApp) -> &'static str {
    shown_preset(&app.ui.stac).map(Preset::title).unwrap_or("STAC Search")
}

/// Points the panel at another API, dropping what the last one listed and what is still on its
/// way from it (a catalog walk among them), wherever the switch comes from.
pub(crate) fn switch_api(st: &mut State, url: &str) {
    st.api = url.to_string();
    st.api_from_document = false;
    drop_listing(st);
    keep_preset_sort_for_its_api(st);
}

/// Appends a notice to `info` when [`set_items`] hid repeated `(collection, id)` results.
fn note_repeats(info: &mut Option<String>, dropped: usize) {
    if dropped == 0 {
        return;
    }
    let note = if dropped == 1 {
        tl!("1 repeated result was shown once").to_string()
    } else {
        i18n::fmt("{d} repeated results were shown once", &[("d", &dropped.to_string())])
    };
    *info = Some(match info.take() {
        Some(existing) => i18n::fmt("{existing}. {note}", &[("existing", &existing), ("note", &note)]),
        None => note,
    });
}

/// Lists `items` in place of what was listed, keeping the first downloadable copy of each
/// `(collection, id)`, or the first copy when none can be downloaded, so ticks and asset choices
/// never conflict. Each keeps its first slot and has its default asset chosen. Returns how many
/// repeats were omitted. The ticks go with the old list: another one's item of the same collection
/// and id wasn't ticked.
fn set_items(st: &mut State, items: Vec<stac::Item>) -> usize {
    st.ticked.clear();
    let received = items.len();
    let mut seen = std::collections::HashMap::new();
    let mut kept = Vec::new();
    for item in items {
        let key = (item.collection.clone(), item.id.clone());
        if let Some(&index) = seen.get(&key) {
            if !downloadable(&kept[index]) && downloadable(&item) {
                kept[index] = item;
            }
        } else {
            seen.insert(key, kept.len());
            kept.push(item);
        }
    }
    st.items = kept;
    st.chosen = st.items.iter().map(|i| i.pick(None).map(|a| a.key.clone()).unwrap_or_default()).collect();
    received - st.items.len()
}

/// Forgets what was listed for the last API or catalog, and what is still on its way from it: a
/// late answer would otherwise land under the new one. An asset being signed or a link being
/// opened was asked for already and goes on.
fn drop_listing(st: &mut State) {
    st.setup = st.setup.wrapping_add(1);
    st.collections.clear();
    set_items(st, Vec::new());
    // The open inspector belongs to a card of the list, and so does a read still going for it.
    (st.details, st.json) = (None, None);
    #[cfg(not(target_arch = "wasm32"))]
    {
        st.formula = None;
    }
    st.collection.clear();
    (st.node, st.node_title, st.node_reach) = (String::new(), String::new(), None);
    st.trail.clear();
    st.trail_reach.clear();
    st.children.clear();
    // What Save as Connection would keep: listed again before it is offered.
    st.listed.clear();
    if st.waiting.as_ref().is_some_and(|(a, _)| matches!(a, Asked::Collections(_) | Asked::Search(..) | Asked::Children(_))) {
        st.waiting = None;
    }
    st.walk = None;
    // Previews are read through the last API's login: another one shows its own, read afresh.
    st.thumbs.clear();
    // The last listing's status ("Showing 10 items") isn't the new API's; an asset being signed
    // or a link being opened keeps its own.
    if st.waiting.is_none() {
        st.info = None;
    }
}

/// Whether a search is being made, sent or walked: what it asked for is fixed by then, so the
/// buttons that ask again, and the sort that was sent, stay as they are until it is done.
fn busy(st: &State) -> bool {
    st.waiting.is_some() || st.walk.is_some() || st.preparing.is_some()
}

/// The dialog.
pub fn dialog(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let busy = busy(&app.ui.stac);
    let is_static = catalog::is_static(&app.ui.stac.api);
    let mut list = false;
    let mut search = false;
    let mut go_to: Option<(String, String)> = None;
    let mut go_up: Option<usize> = None;
    let mut api_changed = false;
    let mut area_ask: Option<AreaAsk> = None;
    let distance_unit = app.forms.distance_units.clone();
    if let Some(p) = shown_preset(&app.ui.stac) {
        ui.label(egui::RichText::new(tl!(p.hint())).weak());
    }
    let connections = crate::sourcespane::connections_snapshot(app);
    let current = crate::connectionui::picked(&connections, app.ui.stac.connection.as_deref(), &app.ui.stac.api);
    egui::Grid::new("stac").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let st = &mut app.ui.stac;
        ui.label(if is_static { tl!("STAC catalog") } else { tl!("STAC API") });
        ui.horizontal(|ui| {
            let named = APIS.iter().find(|(_, u)| *u == st.api.trim_end_matches('/')).map(|(l, _)| tl!(*l).to_string());
            egui::ComboBox::from_id_salt("stac_api")
                .selected_text(current.map(|c| c.name.clone()).or(named).unwrap_or_else(|| tl!("Other").to_string()))
                .width((ui.available_width() * 0.4).clamp(90.0, 150.0))
                .show_ui(ui, |ui| {
                    for (label, url) in APIS {
                        if ui.selectable_label(st.api == url, tl!(label)).clicked() && st.api != url {
                            switch_api(st, url);
                            api_changed = true;
                        }
                    }
                    if connections.iter().any(|c| c.kind == "stac") {
                        ui.separator();
                    }
                    for c in connections.iter().filter(|c| c.kind == "stac") {
                        let selected = current.is_some_and(|x| x.id == c.id);
                        if ui.selectable_label(selected, &c.name).on_hover_text(&c.address).clicked() && !selected {
                            switch_api(st, &c.address);
                            st.connection = Some(c.id.clone());
                            api_changed = true;
                        }
                    }
                })
                .response
                .on_hover_text(tl!("Catalog"));
            // A catalog typed in is browsed with Browse, from its top.
            if ui.add(egui::TextEdit::singleline(&mut st.api).desired_width(ui.available_width().max(80.0))).changed() {
                st.api_from_document = false;
                drop_listing(st);
            }
        });
        ui.end_row();
        if is_static {
            ui.label(tl!("Catalog"));
            ui.horizontal(|ui| {
                let shown = if st.node.is_empty() { tl!("all of it").to_string() } else { st.node_title.clone() };
                // Its text is cut to the room left beside Browse.
                let w = (ui.available_width() - 110.0).max(120.0);
                ui.allocate_ui(vec2(w, 30.0), |ui| {
                    egui::ComboBox::from_id_salt("stac_node")
                        .truncate()
                        .selected_text(shown)
                        .width(w)
                        .height(360.0)
                        .show_ui(ui, |ui| {
                            for (i, (title, _)) in st.trail.iter().enumerate() {
                                let title = if title.is_empty() { tl!("all of it").to_string() } else { title.clone() };
                                if ui.selectable_label(false, format!("↑ {title}")).clicked() {
                                    go_up = Some(i);
                                }
                            }
                            for c in &st.children {
                                if ui.selectable_label(false, &c.title).on_hover_text(&c.url).clicked() {
                                    go_to = Some((c.title.clone(), c.url.clone()));
                                }
                            }
                        })
                        .response
                        .on_hover_text(tl!("Catalog"));
                });
                list = ui.add_enabled(!busy, egui::Button::new(tl!("Browse"))).clicked();
            });
            ui.end_row();
        } else {
            ui.label(tl!("Collection"));
            ui.horizontal(|ui| {
                if st.collections.is_empty() {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.collection)
                            .hint_text(tl!("any"))
                            .desired_width((ui.available_width() - 110.0).max(100.0)),
                    );
                } else {
                    let shown = if st.collection.is_empty() { tl!("any").to_string() } else { st.collection.clone() };
                    let w = (ui.available_width() - 110.0).max(100.0);
                    ui.allocate_ui(vec2(w, 30.0), |ui| {
                        egui::ComboBox::from_id_salt("stac_collection")
                            .truncate()
                            .selected_text(shown)
                            .width(w)
                            .height(320.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut st.collection, String::new(), tl!("any"));
                                for (id, title) in &st.collections {
                                    let label = if title.is_empty() { id.clone() } else { format!("{id} — {title}") };
                                    ui.selectable_value(&mut st.collection, id.clone(), label);
                                }
                            })
                            .response
                            .on_hover_text(tl!("Collection"));
                    });
                }
                list = ui.add_enabled(!busy, egui::Button::new(tl!("Collections"))).clicked();
            });
            ui.end_row();
        }
        let dates_label = ui.checkbox(&mut st.use_dates, tl!("Dates")).on_hover_text(tl!("Search only items in these dates"));
        ui.add_enabled_ui(st.use_dates, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut st.from)
                        .hint_text("2024-06-01")
                        .desired_width(((ui.available_width() - 30.0) / 2.0).clamp(70.0, 110.0)),
                )
                .labelled_by(dates_label.id);
                let input_label = ui.label("–");
                ui.add(
                    egui::TextEdit::singleline(&mut st.to).hint_text("2024-06-30").desired_width(ui.available_width().clamp(70.0, 110.0)),
                )
                .labelled_by(input_label.id);
            })
        });
        ui.end_row();
        let cloud_label = ui
            .checkbox(&mut st.use_cloud, tl!("Most cloud cover (%)"))
            .on_hover_text(tl!("Turn off for collections without eo:cloud_cover"));
        ui.add_enabled(
            st.use_cloud,
            egui::TextEdit::singleline(&mut st.max_cloud).hint_text(tl!("any")).desired_width(ui.available_width().clamp(70.0, 110.0)),
        )
        .labelled_by(cloud_label.id);
        ui.end_row();
        if !is_static {
            // A static catalog is walked in its own order, so it has no sort.
            ui.label(tl!("Sort by"));
            let current = if st.sort_is_default && !keeps_preset_sort(st) { String::new() } else { st.sortby.trim().to_string() };
            let shown = SORTS.iter().find(|(v, _)| *v == current).map_or(current.clone(), |(_, l)| tl!(l).to_string());
            // Not while a search is being made: its sort is already chosen, and a pick now would
            // show in the dropdown without being the one sent.
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("stac_sortby").selected_text(shown).show_ui(ui, |ui| {
                    for (v, label) in SORTS {
                        if ui.selectable_value(&mut st.sortby, v.to_string(), tl!(label)).clicked() {
                            st.sort_is_default = false;
                        }
                    }
                });
            });
            ui.end_row();
        }
        if is_static && (st.preset == Some(Preset::Vantor) || !st.phase.is_empty()) {
            ui.label(tl!("Phase"));
            ui.horizontal(|ui| {
                for (v, label) in [("", "Any"), ("pre", "Before the event"), ("post", "After the event")] {
                    ui.radio_value(&mut st.phase, v.to_string(), tl!(label));
                }
            });
            ui.end_row();
        }
        ui.label("");
        ui.add_enabled(st.parts.is_empty(), egui::Checkbox::new(&mut st.use_view, tl!("Only where the map is")));
        ui.end_row();
        ui.label(tl!("Search area"));
        ui.vertical(|ui| area_buttons(ui, st, &mut area_ask));
        ui.end_row();
        let input_label = ui.label(i18n::fmt("Widen points and lines by ({unit})", &[("unit", i18n::t(&distance_unit))]));
        ui.add_enabled(
            !st.parts.is_empty(),
            egui::TextEdit::singleline(&mut st.buffer).hint_text("0").desired_width(ui.available_width().clamp(70.0, 110.0)),
        )
        .labelled_by(input_label.id);
        ui.end_row();
    });
    if let Some(ask) = area_ask {
        area_action(app, ask);
    }
    let st = &app.ui.stac;
    let keepable = !st.listed.is_empty()
        && st.listed == st.api.trim()
        && crate::connectionui::picked(&connections, st.connection.as_deref(), &st.listed).is_none();
    let mut keep = false;
    let mut script: Option<&'static str> = None;
    ui.horizontal(|ui| {
        let area_loading = app.ui.stac.loading.is_some();
        search = ui.add_enabled(!busy && !area_loading, egui::Button::new(tl!("Find Items"))).clicked();
        ui.add_enabled_ui(!busy && !area_loading, |ui| {
            ui.menu_button(tl!("Export script"), |ui| {
                for (kind, _) in SCRIPT_KINDS {
                    if ui.button(script_label(kind)).clicked() {
                        script = Some(*kind);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(tl!("Save this search as a script that makes the same request without RustGIS"));
        });
        if busy {
            ui.spinner();
        }
        if keepable {
            keep = crate::connectionui::keep_button(ui);
        }
    });
    // A listing dropped by the switch no longer holds the new catalog's browsing up.
    let busy_now = app.ui.stac.waiting.is_some() || app.ui.stac.walk.is_some();
    if api_changed && catalog::is_static(&app.ui.stac.api) && !busy_now {
        browse(app, None);
    } else if let Some(to) = go_to {
        browse(app, Some(to));
    } else if let Some(i) = go_up {
        browse_up(app, i);
    } else if list && is_static {
        fetch_children(app);
    } else if list {
        match stac::api(Some(app.ui.stac.api.as_str())) {
            Ok(api) => {
                let typed = app.ui.stac.api.trim().to_string();
                let slot = fetch_service(app, &stac::collections_url(&api), false);
                app.ui.stac.waiting_opened = app.session.opened;
                app.ui.stac.waiting = Some((Asked::Collections(typed), slot));
            }
            Err(e) => app.ui.stac.error = Some(e),
        }
    }
    if let Some(kind) = script {
        begin(app, Some(kind));
    }
    if search {
        find_items(app);
    }
    if keep {
        match crate::connectionui::keep(app, json!({"kind": "stac", "address": app.ui.stac.listed.clone()})) {
            Ok(id) => app.ui.stac.connection = Some(id),
            Err(e) => app.ui.stac.error = Some(e),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    cube_row(app, ui, busy);
    let t = crate::theme::Tokens::get(ui.ctx());
    if let Some(e) = &app.ui.stac.error {
        crate::diagnosticlog::error_line(ui, e, |text| text.color(t.red));
    }
    if let Some(i) = &app.ui.stac.info {
        ui.label(egui::RichText::new(i).weak());
    }
    results(app, ui);
}

/// Add as Time Series (opengeos/RustGIS#559): when an API's items span several dates, a band of
/// them as a data cube on the time slider (`stac.addCube`), with an optional fixed range.
#[cfg(not(target_arch = "wasm32"))]
fn cube_row(app: &mut RustGisApp, ui: &mut egui::Ui, busy: bool) {
    let st = &app.ui.stac;
    if catalog::is_static(&st.api) || st.collection.trim().is_empty() {
        return;
    }
    let mut days: Vec<&str> = st.items.iter().filter_map(|i| i.datetime.get(..10)).collect();
    days.sort_unstable();
    days.dedup();
    if days.len() < 2 {
        return;
    }
    let (first, last) = (days.first().map(|d| d.to_string()).unwrap_or_default(), days.last().map(|d| d.to_string()).unwrap_or_default());
    // The GeoTIFF bands any item has, in the order first met.
    let mut keys: Vec<String> = Vec::new();
    for a in st.items.iter().flat_map(|i| &i.assets).filter(|a| a.media_type.contains("tiff")) {
        if !keys.contains(&a.key) {
            keys.push(a.key.clone());
        }
    }
    if keys.is_empty() {
        return;
    }
    let connection = selected_connection(app);
    let st = &mut app.ui.stac;
    if !keys.contains(&st.cube_asset) {
        st.cube_asset = keys.first().cloned().unwrap_or_default();
    }
    let mut add = false;
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("stac_cube_asset")
            .selected_text(st.cube_asset.as_str())
            .width(110.0)
            .show_ui(ui, |ui| {
                for k in &keys {
                    ui.selectable_value(&mut st.cube_asset, k.clone(), k.as_str());
                }
            })
            .response
            .on_hover_text(tl!("Asset"));
        ui.add(egui::TextEdit::singleline(&mut st.cube_range).hint_text(tl!("range: 0, 0.9")).desired_width(90.0)).on_hover_text(tl!(
            "The values shown from black to white, the same for every date and tile (the band's own units). Empty: each file's own stretch."
        ));
        add = ui
            .add_enabled(!busy, egui::Button::new(tl!("Add as Time Series")))
            .on_hover_text(tl!("A tile layer per grid tile, each following the time slider through its dates."))
            .clicked();
    });
    if !add {
        return;
    }
    let p = match cube_params(st, first, last, connection) {
        Ok(p) => p,
        Err(e) => {
            st.error = Some(e);
            return;
        }
    };
    // Not as it lands: something else may have failed meanwhile.
    st.error = None;
    let setup = st.setup;
    if app.reads_off_frame {
        // An error starting it is told to the dialog too.
        let _ = crate::readjob::run_stac_cube(app, p, setup);
    } else {
        let result = app.run("stac.addCube", p);
        cube_landed(app, setup, crate::Landed::Ran(result));
    }
}

/// A time series asked for in the dialog as it was set up then ([`State::setup`]) landed, or didn't.
/// Set up anew for another service since, what was added isn't that one's to say; why it couldn't be
/// still is, naming the file.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn cube_landed(app: &mut RustGisApp, setup: u64, landed: crate::Landed) {
    let result = match landed {
        crate::Landed::Ran(result) => result,
        crate::Landed::NotRun(why) => Err(why),
    };
    match result {
        Ok(r) => {
            if app.ui.stac.setup == setup {
                app.ui.stac.info = Some(i18n::fmt(
                    "{layers} tiles, {dates} dates: the time slider steps through them",
                    &[("layers", &r["layers"].to_string()), ("dates", &r["dates"].to_string())],
                ));
            }
            app.map.invalidate();
        }
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// The `stac.addCube` parameters for the dialog as it stands: its API, collection, band, dates,
/// area, cloud limit and display range, and the connection picked for the API (so the cube's
/// requests use that login, not the origin's last-selected one). `first` and `last` are the
/// dates the items span, used where no date is typed.
#[cfg(not(target_arch = "wasm32"))]
fn cube_params(st: &State, first: String, last: String, connection: Option<String>) -> Result<serde_json::Value, String> {
    let (from, to) = st.dates();
    let mut p = json!({
        "url": st.api, "collection": st.collection.trim(), "asset": st.cube_asset,
        "start": if from.is_empty() { first } else { from.to_string() },
        "end": if to.is_empty() { last } else { to.to_string() },
    });
    if let Some(connection) = connection {
        p["connection"] = json!(connection);
    }
    // The area the search asked for, so the cube covers what it found (every page of it), not the
    // view now; a search anywhere, the area of the items listed.
    let area = st.searched_area.or_else(|| {
        st.items.iter().filter_map(|i| i.bbox).fold(None, |a: Option<[f64; 4]>, [w, s, e, n]| {
            Some(a.map_or([w, s, e, n], |[aw, as_, ae, an]| [aw.min(w), as_.min(s), ae.max(e), an.max(n)]))
        })
    });
    if let Some(b) = area {
        p["bbox"] = json!(b);
    }
    if let Some(c) = st.cloud_limit()? {
        p["maxCloud"] = json!(c);
    }
    let typed: Vec<&str> = st.cube_range.split([',', ';', ' ']).map(str::trim).filter(|v| !v.is_empty()).collect();
    let range: Vec<f64> = typed.iter().filter_map(|v| v.parse::<f64>().ok()).collect();
    match (typed.len(), range.len()) {
        (0, _) => {}
        (2, 2) => p["range"] = json!(range),
        _ => return Err(tl!("The range is two numbers, low and high (0, 0.9)").to_string()),
    }
    Ok(p)
}

/// What the Search area buttons asked for.
#[derive(Clone, Copy, PartialEq)]
enum AreaAsk {
    /// Draw this shape on the map (again: stop drawing it).
    Draw(&'static str),
    Selected,
    Extent,
    #[cfg(not(target_arch = "wasm32"))]
    File,
    Clear,
}

/// The most parts a search area holds.
const MAX_PARTS: usize = 1000;

/// The shapes drawn on the map, with their buttons' labels.
const DRAW: [(&str, &str); 4] = [("point", "Draw point"), ("line", "Draw line"), ("polygon", "Draw polygon"), ("rectangle", "Draw extent")];

/// The Search area's buttons and what it holds now.
fn area_buttons(ui: &mut egui::Ui, st: &mut State, ask: &mut Option<AreaAsk>) {
    let reading = st.loading.as_ref().map(|(what, _)| what.clone());
    ui.horizontal_wrapped(|ui| {
        for (shape, label) in DRAW {
            if ui.add(egui::Button::new(tl!(label)).selected(st.drawing == Some(shape))).clicked() {
                *ask = Some(AreaAsk::Draw(shape));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.add_enabled(reading.is_none(), egui::Button::new(tl!("Selected features"))).clicked() {
            *ask = Some(AreaAsk::Selected);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ui.add_enabled(reading.is_none(), egui::Button::new(tl!("Load file…"))).clicked() {
            *ask = Some(AreaAsk::File);
        }
        if ui.button(tl!("Current extent")).clicked() {
            *ask = Some(AreaAsk::Extent);
        }
        let any = !st.parts.is_empty() || st.drawing.is_some() || reading.is_some() || st.preparing.is_some();
        if ui.add_enabled(any, egui::Button::new(tl!("Clear"))).clicked() {
            *ask = Some(AreaAsk::Clear);
        }
    });
    if let Some(what) = reading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(i18n::fmt("Reading {what}…", &[("what", &what)]));
            if ui.button(tl!("Cancel")).clicked() {
                st.loading = None;
            }
        });
    } else if let Some(shape) = st.drawing {
        let hint = match shape {
            "point" => tl!("Click the map · Esc to stop"),
            "rectangle" => tl!("Drag a box on the map · Esc to stop"),
            _ => tl!("Click to add points · double-click to finish · Esc to stop"),
        };
        ui.label(egui::RichText::new(hint).weak());
    } else if !st.parts.is_empty() {
        ui.label(egui::RichText::new(summary(&st.parts)).weak());
    }
}

/// What a search area holds, by kind.
fn summary(parts: &[Geometry]) -> String {
    let count = |f: fn(&Geometry) -> bool| parts.iter().filter(|g| f(g)).count().to_string();
    i18n::fmt(
        "Search area: {points} point, {lines} line and {polygons} polygon part(s)",
        &[
            ("points", &count(|g| matches!(g, Geometry::Point(_) | Geometry::MultiPoint(_)))),
            ("lines", &count(|g| matches!(g, Geometry::Line(_)))),
            ("polygons", &count(|g| matches!(g, Geometry::Polygon(_)))),
        ],
    )
}

fn area_action(app: &mut RustGisApp, ask: AreaAsk) {
    app.ui.stac.error = None;
    match ask {
        AreaAsk::Draw(shape) => draw(app, shape),
        AreaAsk::Selected => add_selected(app),
        AreaAsk::Extent => add_extent(app),
        #[cfg(not(target_arch = "wasm32"))]
        AreaAsk::File => pick_file(app),
        AreaAsk::Clear => clear_area(app),
    }
}

/// Starts drawing `shape` on the map with the graphic tool of that shape (the drawn shape is taken
/// by [`take_drawn`] instead of becoming a graphic), or stops when it is the one being drawn.
fn draw(app: &mut RustGisApp, shape: &'static str) {
    if app.ui.stac.drawing == Some(shape) {
        stop_drawing(app);
        return;
    }
    let tool = match shape {
        "point" => "graphicPoint",
        "line" => "graphicLine",
        "polygon" => "graphicPolygon",
        _ => "graphicRectangle",
    };
    app.map.cancel_sketch();
    if app.run("tool.set", json!({"tool": tool})).is_ok() {
        app.ui.stac.drawing = Some(shape);
    }
}

fn stop_drawing(app: &mut RustGisApp) {
    app.ui.stac.drawing = None;
    app.map.cancel_sketch();
    let _ = app.run("tool.set", json!({"tool": "explore"}));
}

fn clear_area(app: &mut RustGisApp) {
    if app.ui.stac.drawing.is_some() {
        stop_drawing(app);
    }
    app.ui.stac.parts.clear();
    app.ui.stac.loading = None;
    app.ui.stac.preparing = None;
    app.ui.stac.exporting = None;
    app.ui.stac.area_epoch = app.ui.stac.area_epoch.wrapping_add(1);
}

/// Adds a part, within [`MAX_PARTS`] (said when it is full).
fn push_part(app: &mut RustGisApp, g: Geometry) {
    let st = &mut app.ui.stac;
    if st.parts.len() >= MAX_PARTS {
        st.error = Some(i18n::fmt("A search area holds at most {n} shapes: Clear it to start again", &[("n", &MAX_PARTS.to_string())]));
        return;
    }
    st.parts.push(g);
}

/// The selected features of the active layer, merged on a thread of their own.
fn add_selected(app: &mut RustGisApp) {
    match rustgis_engine::cmd::stac_area::selected_geometries(&app.session, &json!({})) {
        Ok((geometries, notes)) => {
            let what = tl!("the selected features").to_string();
            start_loading(app, what, move || rustgis_engine::cmd::stac_area::merge_loaded(&geometries, notes.into()));
        }
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// The map's extent as a polygon.
fn add_extent(app: &mut RustGisApp) {
    match rustgis_engine::cmd::stac::view(&app.session) {
        Ok(b) => push_part(app, rectangle(b)),
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// A box `[west, south, east, north]` as a polygon.
fn rectangle([w, s, e, n]: [f64; 4]) -> Geometry {
    Geometry::Polygon(vec![vec![vec![Coord::new(w, s), Coord::new(e, s), Coord::new(e, n), Coord::new(w, n), Coord::new(w, s)]]])
}

/// A file of features, read and merged on a thread of their own.
#[cfg(not(target_arch = "wasm32"))]
fn pick_file(app: &mut RustGisApp) {
    if app.ui.stac.loading.is_some() {
        app.ui.stac.error = Some(tl!("The search area is still loading: clear or cancel it first").to_string());
        return;
    }
    let opened = app.session.opened;
    let epoch = app.ui.stac.area_epoch;
    let slot: Slot<Result<Loaded, String>> = Slot::default();
    app.ui.stac.loading = Some((tl!("the chosen file").to_string(), slot.clone()));
    let reserved = slot;
    let _ = app.ask_open_file(None, &[], None, move |app, picked| {
        let still_ours = app.ui.stac.loading.as_ref().is_some_and(|(_, s)| std::sync::Arc::ptr_eq(s, &reserved));
        let Some(path) = picked else {
            if still_ours {
                app.ui.stac.loading = None;
            }
            return Ok(serde_json::Value::Null);
        };
        if app.session.opened != opened || app.ui.stac.area_epoch != epoch || !still_ours {
            if still_ours {
                app.ui.stac.loading = None;
            }
            crate::stale_pick(app, crate::tl!("the project or search area"));
            return Ok(serde_json::Value::Null);
        }
        let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
        start_loading_into(app, name, reserved, move || rustgis_engine::cmd::stac_area::load_file(&path));
        Ok(serde_json::Value::Null)
    });
}

/// Runs `job` on a thread of its own and takes its answer in [`poll_loading`]; in the browser, which
/// has one thread, here and now.
fn start_loading(app: &mut RustGisApp, what: String, job: impl FnOnce() -> Result<Loaded, String> + Send + 'static) {
    if cfg!(target_arch = "wasm32") {
        land(app, job());
        return;
    }
    start_loading_into(app, what, Slot::default(), job);
}

/// Starts `job` into a reserved result slot, keeping it as the area's one load.
fn start_loading_into(
    app: &mut RustGisApp,
    what: String,
    slot: Slot<Result<Loaded, String>>,
    job: impl FnOnce() -> Result<Loaded, String> + Send + 'static,
) {
    let out = slot.clone();
    let spawned = std::thread::Builder::new().name("stac-area".into()).spawn(move || {
        let answer = job();
        *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
    });
    match spawned {
        Ok(_) => app.ui.stac.loading = Some((what, slot)),
        Err(e) => {
            if app.ui.stac.loading.as_ref().is_some_and(|(_, s)| std::sync::Arc::ptr_eq(s, &slot)) {
                app.ui.stac.loading = None;
            }
            app.ui.stac.error = Some(i18n::fmt("Couldn't start reading: {e}", &[("e", &e.to_string())]));
        }
    }
}

/// What the thread made: its notices, then the part (or why there is none).
fn land(app: &mut RustGisApp, answer: Result<Loaded, String>) {
    match answer {
        Ok(loaded) => {
            for n in loaded.notices {
                // An ordinary note warns; a loss says its code too.
                match n.loss {
                    Some(_) => app.session.say(n),
                    None => app.session.warn(n.text),
                }
            }
            push_part(app, loaded.geometry);
        }
        Err(e) => app.ui.stac.error = Some(e),
    }
}

fn poll_loading(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some((_, slot)) = &app.ui.stac.loading else { return };
    let Some(answer) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    app.ui.stac.loading = None;
    land(app, answer);
    ctx.request_repaint();
}

/// Drawing the area stops when another tool is picked, or when the STAC pane is no longer shown
/// (the tool goes back to Explore, so a later shape isn't taken for an area nobody sees).
fn stop_stale_drawing(app: &mut RustGisApp) {
    if app.ui.stac.drawing.is_none() {
        return;
    }
    // Another graphic tool picked from the ribbon is not the shape being drawn here, so a later
    // shape of the drawn kind isn't taken for the area.
    let drawing = app.ui.stac.drawing;
    if !matches!(app.session.tool, rustgis_engine::Tool::Graphic(shape) if Some(shape) == drawing) {
        app.ui.stac.drawing = None;
    } else if app.ui.right != Some(crate::RightPane::WebData) || app.ui.web_data != "stac" {
        stop_drawing(app);
    }
}

/// A longitude within the globe and a latitude clamped to it: a click on a repeated copy of the
/// world is the same place.
fn on_globe(c: Coord) -> Coord {
    Coord::new((c.x + 180.0).rem_euclid(360.0) - 180.0, c.y.clamp(-90.0, 90.0))
}

/// Whether a drawn line (or a polygon, whose last point joins its first) goes over the 180°
/// meridian: two points that are near on the map but far apart once each is wrapped into -180 to
/// 180. Wrapped on its own, each vertex would send the shape the long way round the world.
fn crosses_dateline(raw: &[Coord], closed: bool) -> bool {
    let first = raw.first().into_iter().filter(|_| closed);
    let ends = raw.iter().chain(first).collect::<Vec<_>>();
    ends.windows(2).any(|w| (on_globe(*w[0]).x - on_globe(*w[1]).x).abs() > 180.0 && (w[0].x - w[1].x).abs() <= 180.0)
}

/// The box dragged from corner `a` to corner `b`, as longitudes on the (maybe repeated) world map.
/// A box that crosses the dateline is two boxes, one each side of it, rather than one that spans
/// the world the other way; one 360° wide or more is the whole globe.
fn box_between(a: Coord, b: Coord) -> Geometry {
    let (south, north) = (a.y.min(b.y).clamp(-90.0, 90.0), a.y.max(b.y).clamp(-90.0, 90.0));
    let width = (a.x - b.x).abs();
    if width >= 360.0 {
        return rectangle([-180.0, south, 180.0, north]);
    }
    let west = on_globe(Coord::new(a.x.min(b.x), 0.0)).x;
    let east = west + width;
    if east <= 180.0 {
        return rectangle([west, south, east, north]);
    }
    let (Geometry::Polygon(mut first), Geometry::Polygon(second)) =
        (rectangle([west, south, 180.0, north]), rectangle([-180.0, south, east - 360.0, north]))
    else {
        return rectangle([west, south, 180.0, north]);
    };
    first.extend(second);
    Geometry::Polygon(first)
}

/// Takes a shape drawn with a graphic tool while the area is being drawn: `None` when it isn't
/// (the graphic is added as usual), `Some(true)` when it was taken, `Some(false)` when it was too
/// small to be a shape (the tool stays for another try).
pub(crate) fn take_drawn(app: &mut RustGisApp, shape: &str, pts: &[Coord]) -> Option<bool> {
    if app.ui.stac.drawing.is_none_or(|d| d != shape) {
        return None;
    }
    let raw: Vec<Coord> = pts.iter().copied().filter(|c| c.is_finite()).collect();
    if matches!(shape, "line" | "polygon") && crosses_dateline(&raw, shape == "polygon") {
        app.ui.stac.error =
            Some(tl!("A line or polygon can't cross the 180° meridian: draw it in two parts, one on each side").to_string());
        return Some(false);
    }
    let pts: Vec<Coord> = raw.iter().copied().map(on_globe).collect();
    let geometry = match shape {
        "point" => pts.first().map(|c| Geometry::Point(*c)),
        "line" if pts.len() >= 2 => Some(Geometry::Line(vec![pts])),
        "polygon" if pts.len() >= 3 => {
            let mut ring = pts;
            ring.extend(ring.first().copied());
            Some(Geometry::Polygon(vec![vec![ring]]))
        }
        // The corners as dragged (not wrapped), so a box across the dateline keeps its width.
        "rectangle" => match (raw.first(), raw.get(1)) {
            (Some(a), Some(b)) if (a.x - b.x).abs() > 1e-9 && (a.y - b.y).abs() > 1e-9 => Some(box_between(*a, *b)),
            _ => None,
        },
        _ => None,
    };
    let Some(g) = geometry else { return Some(false) };
    push_part(app, g);
    // A kept tool stays on for the next shape, which joins the area too.
    if !app.session.keep_tool {
        app.ui.stac.drawing = None;
    }
    Some(true)
}

/// Draws the search area on the map while the STAC pane is open.
pub(crate) fn paint_area(app: &RustGisApp, p: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    if app.ui.stac.parts.is_empty() || app.ui.right != Some(crate::RightPane::WebData) || app.ui.web_data != "stac" {
        return;
    }
    let stroke = egui::Stroke::new(2.5, color);
    let line = |cs: &[Coord]| -> Vec<egui::Pos2> { cs.iter().filter_map(|c| crate::mapview::lonlat_to_screen(app, rect, *c)).collect() };
    for g in &app.ui.stac.parts {
        match g {
            Geometry::Point(c) => paint_dot(p, &line(&[*c]), color),
            Geometry::MultiPoint(cs) => paint_dot(p, &line(cs), color),
            Geometry::Line(parts) => {
                for part in parts {
                    p.add(egui::Shape::line(line(part), stroke));
                }
            }
            Geometry::Polygon(polygons) => {
                for ring in polygons.iter().flatten() {
                    p.add(egui::Shape::closed_line(line(ring), stroke));
                }
            }
        }
    }
}

fn paint_dot(p: &egui::Painter, at: &[egui::Pos2], color: egui::Color32) {
    for pos in at {
        p.circle_filled(*pos, 5.0, color);
        p.circle_stroke(*pos, 5.0, egui::Stroke::new(1.5, egui::Color32::WHITE));
    }
}

/// What the dialog's filters ask of a search, without the area: the collection, the dates and the
/// cloud limit that are switched on (a switched-off filter sends nothing, a ticked blank one
/// neither) and the sort. An error when the cloud limit typed is not a number from 0 to 100.
fn search_params(st: &State, is_static: bool) -> Result<serde_json::Value, String> {
    let datetime = match st.dates() {
        ("", "") => None,
        (a, "") => Some(format!("{a}/..")),
        ("", b) => Some(format!("../{b}")),
        (a, b) => Some(format!("{a}/{b}")),
    };
    let mut p = json!({"limit": 50});
    if !is_static {
        p["collections"] = json!(st.collection.trim());
    }
    if let Some(d) = datetime {
        p["datetime"] = json!(d);
    }
    if let Some(c) = st.cloud_limit()? {
        p["maxCloud"] = json!(c);
    }
    // The sort picked in the dialog (a preset starts with its own); a static catalog has none.
    if let Some(by) = sort_of(st, is_static) {
        p["sortby"] = json!(by);
    }
    Ok(p)
}

/// Finds items: an API's search, or a walk of a static catalog from the node picked.
fn find_items(app: &mut RustGisApp) {
    begin(app, None);
}

/// Starts the search the pane describes: sent as a search, or (`export`, a kind of script) written
/// as a script that makes it, with the same area.
fn begin(app: &mut RustGisApp, export: Option<&'static str>) {
    keep_preset_sort_for_its_api(&mut app.ui.stac);
    let st = &app.ui.stac;
    // A catalog's children still coming don't hold a search up.
    if st.walk.is_some() || st.preparing.is_some() || st.waiting.as_ref().is_some_and(|(a, _)| !matches!(a, Asked::Children(_))) {
        return;
    }
    // A file or selection still being read would be missing from the area searched, so wait for it.
    if st.loading.is_some() {
        app.ui.stac.error = Some(tl!("The search area is still loading: search when it has finished").to_string());
        return;
    }
    let is_static = catalog::is_static(&st.api);
    if export.is_some() && is_static {
        app.ui.stac.error = Some(tl!("This catalog has no search to export: Find Items walks it, so a script can't search it").to_string());
        return;
    }
    if export.is_some() && selected_connection(app).is_some() {
        app.ui.stac.error = Some(tl!("A script holds no login: pick no saved connection to export the search").to_string());
        return;
    }
    let st = &app.ui.stac;
    let mut p = match search_params(st, is_static) {
        Ok(p) => p,
        Err(e) => {
            app.ui.stac.error = Some(e);
            return;
        }
    };
    let buffer = st.buffer.trim().to_string();
    if !st.parts.is_empty() {
        // The area (merging, widening) takes as long as its shapes are many and detailed, so it is
        // made on a thread of its own and the search is sent with it when it lands.
        let metres = if buffer.is_empty() {
            Ok(0.0)
        } else {
            match buffer.parse::<f64>() {
                Ok(d) if d.is_finite() && d >= 0.0 => {
                    rustgis_engine::cmd::stac_area::buffer_metres(d, Some(app.forms.distance_units.as_str()))
                }
                _ => Err(tl!("The distance to widen by is a number, 0 or more").to_string()),
            }
        };
        let geometries = st.parts.clone();
        match metres {
            Ok(metres) => {
                app.ui.stac.exporting = export;
                start_preparing(app, geometries, metres, p, is_static);
            }
            Err(e) => app.ui.stac.error = Some(e),
        }
        return;
    }
    if st.use_view {
        p["bbox"] = json!("view");
    }
    match export {
        Some(kind) => export_script(app, p, kind),
        None => send_search(app, p, is_static),
    }
}

/// The kinds of script the pane exports a search as: `stac.exportScript`'s `as`, and the extension
/// of the file.
const SCRIPT_KINDS: &[(&str, &str)] =
    &[("python", "py"), ("notebook", "ipynb"), ("bash", "sh"), ("cmd", "cmd"), ("r", "R"), ("rust", "rs")];

/// What a menu row says of a kind of script.
fn script_label(kind: &str) -> String {
    match kind {
        "python" => tl!("Python (.py)"),
        "notebook" => tl!("Jupyter notebook (.ipynb)"),
        "bash" => tl!("Bash with curl (.sh)"),
        "cmd" => tl!("Windows cmd with curl (.cmd)"),
        "r" => tl!("R (.R)"),
        _ => tl!("Rust (.rs)"),
    }
    .to_string()
}

/// Writes the search `p` describes as a script of `kind` (the area, if any, is in `p` already):
/// downloaded in the browser, else saved where the user picks.
fn export_script(app: &mut RustGisApp, mut p: serde_json::Value, kind: &'static str) {
    p["as"] = json!(kind);
    p["url"] = json!(app.ui.stac.api.trim());
    app.ui.stac.error = None;
    match app.run("stac.exportScript", p) {
        Ok(v) => {
            let ext = SCRIPT_KINDS.iter().find(|(k, _)| *k == kind).map_or("txt", |(_, e)| e);
            let name = v["fileName"].as_str().unwrap_or("stac_search.txt").to_string();
            let Some(text) = v["text"].as_str() else {
                app.ui.stac.error = Some(tl!("The script came back without its text: nothing was saved").to_string());
                return;
            };
            let bytes = text.as_bytes().to_vec();
            if app.services.download.is_some() {
                app.download_bytes(&name, bytes);
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                if let Err(e) = app.ask_save(&name, &[ext], tl!("Script"), move |app, picked| {
                    let Some(path) = picked else { return Ok(serde_json::Value::Null) };
                    match rustgis_engine::data::io::write_atomic(std::path::Path::new(&path), &bytes) {
                        Ok(()) => app.session.notify(i18n::fmt("Saved {path}", &[("path", &path)]), false),
                        Err(e) => app.session.notify(e.to_string(), true),
                    }
                    Ok(serde_json::Value::Null)
                }) {
                    app.ui.stac.error = Some(crate::connectionui::translated(&e));
                }
                #[cfg(target_arch = "wasm32")]
                {
                    app.ui.stac.error = Some(tl!("This browser can't save the script: nothing was saved").to_string());
                    let _ = (ext, name, bytes);
                }
            }
        }
        Err(e) => app.ui.stac.error = Some(crate::connectionui::translated(&e)),
    }
}

/// An area being made for a search, and the search to send with it, built for `api` (the one
/// the dialog was on): the API picker stays usable meanwhile, and the search (its collection and
/// sort are that API's) must not go to another.
struct Preparing {
    slot: Slot<Result<Option<Prepared>, String>>,
    params: serde_json::Value,
    is_static: bool,
    api: String,
    /// Project generation (`Session::opened`) that started preparing the search area (#2643).
    opened: u64,
}

/// Makes the search area of `geometries` widened by `metres` on a thread of its own (here and now
/// in the browser, which has one), then sends the search `params` describes with it.
fn start_preparing(app: &mut RustGisApp, geometries: Vec<Geometry>, metres: f64, params: serde_json::Value, is_static: bool) {
    let job = move || rustgis_engine::cmd::stac_area::prepare(&geometries, metres);
    let api = app.ui.stac.api.trim().to_string();
    let opened = app.session.opened;
    if cfg!(target_arch = "wasm32") {
        land_prepared(app, job(), params, is_static, &api, opened);
        return;
    }
    let slot: Slot<Result<Option<Prepared>, String>> = Slot::default();
    let out = slot.clone();
    let spawned = std::thread::Builder::new().name("stac-search-area".into()).spawn(move || {
        let answer = job();
        *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
    });
    match spawned {
        Ok(_) => {
            app.ui.stac.error = None;
            app.ui.stac.info = Some(tl!("Making the search area…").to_string());
            app.ui.stac.preparing = Some(Preparing { slot, params, is_static, api, opened });
        }
        Err(e) => app.ui.stac.error = Some(i18n::fmt("Couldn't start the search: {e}", &[("e", &e.to_string())])),
    }
}

fn poll_preparing(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(preparing) = &app.ui.stac.preparing else { return };
    if preparing.opened != app.session.opened {
        app.ui.stac.preparing = None;
        if app.ui.stac.exporting.take().is_some() {
            app.ui.stac.error = Some(tl!("The project changed before the script was made: nothing was saved").to_string());
        }
        app.ui.stac.info = None;
        return;
    }
    let Some(answer) = preparing.slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let Some(preparing) = app.ui.stac.preparing.take() else { return };
    land_prepared(app, answer, preparing.params, preparing.is_static, &preparing.api, preparing.opened);
    ctx.request_repaint();
}

/// The area made: what it left out is said, and the search goes with it, to the API it was built
/// for (`api`): if the dialog is on another now, the search is dropped and that is said.
fn land_prepared(
    app: &mut RustGisApp,
    answer: Result<Option<Prepared>, String>,
    mut params: serde_json::Value,
    is_static: bool,
    api: &str,
    opened: u64,
) {
    let exporting = app.ui.stac.exporting.take();
    if exporting.is_some() {
        // The area is made (or not): the export no longer waits on it.
        app.ui.stac.info = None;
    }
    if opened != app.session.opened {
        app.ui.stac.info = None;
        return;
    }
    if app.ui.stac.api.trim() != api {
        app.ui.stac.error = None;
        app.ui.stac.info = Some(tl!("The API changed while the search area was being made: press Find Items to search it").to_string());
        return;
    }
    match answer {
        Ok(Some(prepared)) => {
            for n in prepared.notices {
                app.session.warn(n);
            }
            params["intersects"] = stac::area::to_geojson(&prepared.area.geometry);
            match exporting {
                Some(kind) => export_script(app, params, kind),
                None => send_search(app, params, is_static),
            }
        }
        Ok(None) => app.ui.stac.error = Some(tl!("The search area has no point, line or polygon to search with").to_string()),
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// Sends the search `p` describes: a walk of a static catalog, or an API's search.
fn send_search(app: &mut RustGisApp, p: serde_json::Value, is_static: bool) {
    // The shape of the selection (if asked) replaces the box; what merging leaves out is a notice.
    let search = rustgis_engine::cmd::stac::search_with_area(&mut app.session, &p).map(|(s, _)| s);
    // The area a cube is asked over: the shape's extent when it has one a cube can use, not a
    // point, a line along a parallel or a box split at the dateline (the items' extent then).
    let usable = |b: [f64; 4]| (b[2] > b[0] && b[3] > b[1] && b[2] - b[0] < 360.0).then_some(b);
    app.ui.stac.asked_area =
        search.as_ref().ok().and_then(|s| s.bbox.or_else(|| s.intersects.as_ref().and_then(|g| usable(stac::area::Shape::new(g).bbox()))));
    app.ui.stac.error = None;
    if is_static {
        let st = &app.ui.stac;
        let root = if st.node.is_empty() { st.api.trim().to_string() } else { st.node.clone() };
        let ancestor_public = !st.node.is_empty() && st.trail_reach.iter().flatten().any(|r| *r == Reach::Public);
        let ceiling = if st.api_from_document || ancestor_public { Reach::Public } else { Reach::Local };
        let walk = address::check_reach(&root, ceiling)
            .and(search)
            .and_then(|s| Ok(Walk::new(&root, catalog::Filter::from_search(&s, Some(st.phase.as_str()))?, s.limit)));
        match walk {
            Ok(w) => {
                app.ui.stac.info = Some(tl!("Reading the catalog…").to_string());
                app.ui.stac.walk = Some((w, Vec::new(), app.session.opened));
            }
            Err(e) => app.ui.stac.error = Some(e),
        }
        return;
    }
    // A shape goes in the body of a POST, which has no limit that matters; a box and the rest in
    // the address, as before.
    let api = stac::api(Some(app.ui.stac.api.as_str()));
    let request = api.and_then(|api| {
        let s = search?;
        if s.intersects.is_some() {
            // The same search as a GET, when its shape fits in an address.
            let get = stac::search_url(&api, &s).ok();
            Ok((stac::search_post_url(&api), Some(stac::search_body(&s)?.to_string()), get))
        } else {
            Ok((stac::search_url(&api, &s)?, None, None))
        }
    });
    match request {
        Ok((url, body, get)) => {
            let slot = match body {
                Some(body) => post_service(app, &url, body),
                None => fetch_service(app, &url, false),
            };
            app.ui.stac.asked_sort = p["sortby"].as_str().map(str::to_string);
            app.ui.stac.waiting_opened = app.session.opened;
            app.ui.stac.waiting = Some((Asked::Search(url, get), slot));
        }
        Err(e) => app.ui.stac.error = Some(e),
    }
}

/// The items found, as cards: the preview picture, the item's id, its collection, date and cloud
/// cover, and Zoom, the asset to add, Add and Details (its properties).
fn results(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if app.ui.stac.items.is_empty() {
        return;
    }
    want_thumbs(app);
    #[cfg(not(target_arch = "wasm32"))]
    if !PHONE {
        download_row(app, ui);
    }
    let (mut zoom, mut add, mut details) = (None, None, None);
    // The view picked on an open card (true: JSON), whether Copy was clicked, and whether Cancel.
    let (mut view, mut copy, mut cancel) = (None::<bool>, false, false);
    // The asset picked in an open card's Formatted tab: its item's place and its key.
    let mut asset: Option<(usize, String, String)> = None;
    // The band combination picked on a card: its item's place and the combination's id.
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut bands: Option<(usize, &'static str)> = None;
    // The spectral index picked on a card, the same way.
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut index: Option<(usize, &'static str)> = None;
    // A saved formula picked on a card (its item's place, name and formula), and the card whose
    // Custom formula… was chosen.
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let (mut formula, mut custom): (Option<(usize, String, String)>, Option<usize>) = (None, None);
    // Read once, before the cards borrow the state; an unreadable preference offers none.
    #[cfg(not(target_arch = "wasm32"))]
    let saved_formulas = crate::stacformula::saved(app);
    // A window starts from its last size: without a floor the list would get egui's 64 px back.
    let tall = (app.ui.stac.items.len() as f32 * 96.0 + if app.ui.stac.details.is_some() { 200.0 } else { 0.0 }).min(440.0);
    egui::ScrollArea::vertical().max_height(440.0).min_scrolled_height(tall).show(ui, |ui| {
        let st = &mut app.ui.stac;
        for (i, item) in st.items.iter().enumerate() {
            egui::Frame::group(ui.style()).inner_margin(6.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    match item.thumbnail().and_then(|a| st.thumbs.get(&a.href)) {
                        Some(Thumb::Ready(t)) => {
                            let size = t.resolution_vec2();
                            let k = 64.0 / size.x.max(size.y).max(1.0);
                            ui.add(egui::Image::new(t).fit_to_exact_size(size * k));
                        }
                        Some(Thumb::Loading(_)) => {
                            ui.add_sized([64.0, 64.0], egui::Spinner::new());
                        }
                        _ => {}
                    }
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            #[cfg(not(target_arch = "wasm32"))]
                            if !PHONE {
                                let key = (item.collection.clone(), item.id.clone());
                                let can = downloadable(item);
                                let mut on = can && st.ticked.contains(&key);
                                let tick = ui
                                    .add_enabled(can, egui::Checkbox::without_text(&mut on))
                                    .on_hover_text(tl!("Select for download"))
                                    .on_disabled_hover_text(tl!(
                                        "This item is on a private network and has no address to read it from again: add it instead"
                                    ));
                                let name = i18n::fmt("Select {id} for download", &[("id", &item.id)]);
                                tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, can, on, &name));
                                if tick.changed() {
                                    if on {
                                        st.ticked.insert(key);
                                    } else {
                                        st.ticked.remove(&key);
                                    }
                                }
                            }
                            ui.add(egui::Label::new(egui::RichText::new(&item.id).strong()).truncate());
                        });
                        let date = item.datetime.get(..10).unwrap_or(&item.datetime);
                        let cloud = item.cloud.map(|c| format!("☁ {c:.0}%"));
                        let line: Vec<&str> = [item.collection.as_str(), date, cloud.as_deref().unwrap_or("")]
                            .into_iter()
                            .filter(|s| !s.is_empty())
                            .collect();
                        if !line.is_empty() {
                            ui.add(egui::Label::new(egui::RichText::new(line.join(" · ")).weak().small()).truncate());
                        }
                        ui.horizontal_wrapped(|ui| {
                            if item.bbox.is_some() && ui.button(tl!("Zoom")).clicked() {
                                zoom = Some(i);
                            }
                            if let Some(key) = st.chosen.get_mut(i) {
                                egui::ComboBox::from_id_salt(("stac_asset", i))
                                    .selected_text(key.clone())
                                    .width(90.0)
                                    .show_ui(ui, |ui| {
                                        for a in &item.assets {
                                            let label =
                                                if a.title.is_empty() { a.key.clone() } else { format!("{} — {}", a.key, a.title) };
                                            ui.selectable_value(key, a.key.clone(), label);
                                        }
                                    })
                                    .response
                                    .on_hover_text(tl!("Asset"));
                            }
                            if ui.button(tl!("Add")).clicked() {
                                add = Some(i);
                            }
                            // The band combinations this item's files can make (the browser has no
                            // thread to read several files on).
                            #[cfg(not(target_arch = "wasm32"))]
                            {
                                // Read once for both menus: this runs every frame, for every card.
                                let all = stac::bands::bands(item);
                                // The commands get the item as JSON, without where it came from: an item from a local or
                                // private network would be refused there, so they are not offered for it.
                                let public = item.origin_reach == Reach::Public;
                                let offered = if public { combinations_offered(&all) } else { Vec::new() };
                                if !offered.is_empty() {
                                    ui.menu_button(tl!("Bands"), |ui| {
                                        for (id, name) in &offered {
                                            if ui.button(menu_name(name)).clicked() {
                                                bands = Some((i, *id));
                                                ui.close();
                                            }
                                        }
                                    })
                                    .response
                                    .on_hover_text(tl!("Add the item's bands as one image, for the part of the map in view"));
                                }
                                let indices = if public { indices_offered(&all) } else { Vec::new() };
                                if !public && !all.is_empty() {
                                    ui.weak(tl!("Bands: public items only")).on_hover_text(tl!(
                                        "This item is from a local or private network, whose files Bands and Index don't read yet"
                                    ));
                                }
                                // The user's saved formulas this item's bands can make, then Custom formula….
                                if public && !all.is_empty() {
                                    crate::widgets::menu_button(ui, tl!("Index"), egui::PopupCloseBehavior::CloseOnClick, |ui| {
                                        for (id, name) in &indices {
                                            if ui.button(menu_name(name)).clicked() {
                                                index = Some((i, *id));
                                                ui.close();
                                            }
                                        }
                                        // Parsed only while the menu is open, not for every card on every frame.
                                        let own = match &saved_formulas {
                                            Ok(saved) => crate::stacformula::offered(saved, &all),
                                            // Said where they are looked for, not only in the dialog.
                                            Err(why) => {
                                                if !indices.is_empty() {
                                                    ui.separator();
                                                }
                                                ui.weak(tl!("Saved formulas can't be read")).on_hover_text(why);
                                                Vec::new()
                                            }
                                        };
                                        if !indices.is_empty() && !own.is_empty() {
                                            ui.separator();
                                        }
                                        for (name, f) in &own {
                                            if ui.button(name).on_hover_text(f).clicked() {
                                                formula = Some((i, name.clone(), f.clone()));
                                                ui.close();
                                            }
                                        }
                                        if !indices.is_empty() || !own.is_empty() || saved_formulas.is_err() {
                                            ui.separator();
                                        }
                                        if ui.button(tl!("Custom formula…")).clicked() {
                                            custom = Some(i);
                                            ui.close();
                                        }
                                    })
                                    .on_hover_text(tl!("Add a spectral index of the item's bands, for the part of the map in view"));
                                }
                                // The item's bands were cut (too many to keep): a combination or index whose
                                // band is past the cut is missing from the menus, so say why where it is looked for.
                                // Worked out once per item (it looks at every asset), then kept for the frames after.
                                let note_id = ui.scope_id().with(("stac.cut_note", &item.collection, &item.id));
                                let cut = ui.data_mut(|d| d.get_temp_mut_or_insert_with(note_id, || stac::bands::cut_note(item)).clone());
                                if let Some(cut) = cut {
                                    ui.weak(tl!("Bands left out")).on_hover_text(cut);
                                }
                            }
                            if ui.add(egui::Button::new(tl!("Details")).selected(st.details == Some(i))).clicked() {
                                details = Some(i);
                            }
                        });
                    });
                });
                if st.details == Some(i)
                    && let Some(j) = st.json.as_ref().filter(|j| j.item == i)
                {
                    let did = inspector(ui, j);
                    view = view.or(did.tab);
                    (copy, cancel) = (copy || did.copy, cancel || did.cancel);
                    if let Some((key, href)) = did.add {
                        asset = Some((i, key, href));
                    }
                }
            });
        }
    });
    // The document an asset came from is kept before Details can close it in this same frame, so
    // the asset is still held to that document's reach.
    let from_document = asset.as_ref().and_then(|_| document_source(app));
    // Copy and Cancel act on the card they were pressed on, before Details can open another.
    if copy && let Some(JsonView { raw: Raw::Shown { text, .. }, .. }) = &app.ui.stac.json {
        ui.ctx().copy_text(text.clone());
    }
    if cancel {
        // Drops the read (a download can't be stopped once started: it runs to its end, at most
        // 4 MB, and its answer is not kept) and with it the card's details.
        app.ui.stac.json = None;
        app.ui.stac.details = None;
        details = None;
    }
    if let Some(i) = details {
        let open = app.ui.stac.details != Some(i);
        app.ui.stac.details = open.then_some(i);
        // Opening a card reads its item's own document (another card's view, or a read still
        // going, is dropped); closing it drops the view.
        app.ui.stac.json = None;
        if open {
            start_json(app, i);
        }
    }
    if let (Some(text_tab), Some(j)) = (view, app.ui.stac.json.as_mut()) {
        j.text_tab = text_tab;
    }
    if let Some((i, key, href)) = asset
        && let Some(item) = app.ui.stac.items.get(i).cloned()
    {
        add_document_asset(app, &item, &key, &href, from_document);
    }
    if let Some(e) = zoom.and_then(|i| app.ui.stac.items.get(i)).and_then(|i| i.bbox) {
        app.session.zoom_to(&rustgis_engine::geom::Extent::new(e[0], e[1], e[2], e[3]));
        app.map.invalidate();
    }
    if let Some((i, id)) = bands {
        let Some(item) = app.ui.stac.items.get(i).cloned() else { return };
        add_item_bands(app, &item, id);
    }
    if let Some((i, id)) = index {
        let Some(item) = app.ui.stac.items.get(i).cloned() else { return };
        add_item_index(app, &item, id);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some((i, name, f)) = formula {
            let Some(item) = app.ui.stac.items.get(i).cloned() else { return };
            crate::stacformula::add(app, &item, &name, &f);
        }
        if let Some(i) = custom
            && let Some(item) = app.ui.stac.items.get(i)
        {
            app.ui.stac.formula = Some(crate::stacformula::Dialog { item: i, id: item.id.clone(), ..Default::default() });
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (formula, custom);
    if let Some(i) = add {
        let Some(item) = app.ui.stac.items.get(i).cloned() else { return };
        let key = app.ui.stac.chosen.get(i).cloned().unwrap_or_default();
        add_item_asset(app, &item, Some(key.as_str()).filter(|k| !k.is_empty()));
    }
}

/// A phone has no folder to pick, so it offers no download.
#[cfg(not(target_arch = "wasm32"))]
const PHONE: bool = cfg!(any(target_os = "android", target_os = "ios"));

/// Whether an item can be downloaded: one from a local or private network is read again from its
/// address, so it needs one.
fn downloadable(item: &Item) -> bool {
    item.origin_reach == Reach::Public || item.url.is_some()
}

/// Select all, None and Download selected, above the results.
#[cfg(not(target_arch = "wasm32"))]
fn download_row(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let st = &mut app.ui.stac;
    let count = st.ticked.len();
    let clouds = ticked_point_clouds(st);
    let (mut go, mut as_list) = (false, None);
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Select all")).clicked() {
            st.ticked = st.items.iter().filter(|i| downloadable(i)).map(|i| (i.collection.clone(), i.id.clone())).collect();
        }
        if ui.add_enabled(count > 0, egui::Button::new(tl!("Select none"))).clicked() {
            st.ticked.clear();
        }
        let label = i18n::fmt("Download selected ({n})…", &[("n", &count.to_string())]);
        go =
            ui.add_enabled(count > 0, egui::Button::new(label)).on_hover_text(tl!("Save each selected item's asset to a folder")).clicked();
        let label = i18n::fmt("Download as mosaic ({n})…", &[("n", &count.to_string())]);
        if ui
            .add_enabled(count > 0, egui::Button::new(label))
            .on_hover_text(tl!(
                "Save the files with a mosaic.json list, then add their GeoTIFF tiles to the map as one raster layer, read at the detail a screen needs"
            ))
            .clicked()
        {
            as_list = Some(ListFor::Mosaic);
        }
        let label = i18n::fmt("Download as point cloud ({n})…", &[("n", &count.to_string())]);
        if ui
            .add_enabled(count > 0 && clouds == count, egui::Button::new(label))
            .on_hover_text(tl!(
                "Save the files with a points.vpc list (a virtual point cloud), then add their LAS, LAZ or COPC tiles to the map as one point cloud layer"
            ))
            .on_disabled_hover_text(tl!("Tick items whose chosen file is a LAS, LAZ or COPC point cloud, and only those"))
            .clicked()
        {
            as_list = Some(ListFor::PointCloud);
        }
    });
    if go || as_list.is_some() {
        let items = app.ui.stac.items.clone();
        let chosen = app.ui.stac.chosen.clone();
        let ticked = app.ui.stac.ticked.clone();
        let opened = app.session.opened;
        // The map the layer is asked for in, not one activated while the folder is chosen.
        let mosaic_for = crate::exportjob::MosaicFor::active(app);
        // The login of the connection picked now, not of one picked while the folder is chosen.
        let connection = selected_connection(app);
        let _ = app.ask_folder(None, move |app, picked| {
            let Some(folder) = picked else { return Ok(serde_json::Value::Null) };
            if app.session.opened != opened {
                crate::stale_pick(app, crate::tl!("the project"));
                return Ok(serde_json::Value::Null);
            }
            let params = download_params(&items, &chosen, &ticked, &folder, as_list, connection.as_deref());
            match app.run("stac.download", params) {
                Ok(answer) => {
                    app.ui.stac.error = None;
                    if let Some(kind) = as_list {
                        crate::exportjob::add_list_after_download(app, &answer, mosaic_for, kind);
                    }
                }
                Err(e) => app.ui.stac.error = Some(crate::connectionui::translated(&e)),
            }
            Ok(serde_json::Value::Null)
        });
    }
}

/// `stac.download`'s parameters for the ticked items, each with the asset chosen on its card. An
/// item from a local or private network goes by its address, to be read again: given whole, its
/// files would have to be public. Its id and collection go with the address, so that another item
/// found there isn't saved for it. The saved connection picked for the API, if any, goes too: its
/// login is sent for the items and files at its own address.
#[cfg(not(target_arch = "wasm32"))]
fn download_params(
    items: &[Item],
    chosen: &[String],
    ticked: &std::collections::BTreeSet<(String, String)>,
    folder: &str,
    list: Option<ListFor>,
    connection: Option<&str>,
) -> serde_json::Value {
    let mut seen = std::collections::HashSet::new();
    let items: Vec<_> = items
        .iter()
        .enumerate()
        .filter(|(_, i)| downloadable(i) && ticked.contains(&(i.collection.clone(), i.id.clone())) && seen.insert((&i.collection, &i.id)))
        .map(|(n, i)| {
            let mut given = match &i.url {
                Some(url) if i.origin_reach != Reach::Public => json!({"url": url, "id": i.id, "collection": i.collection}),
                _ => stac::item_json(i),
            };
            // A point cloud's count, which the list it is saved in shares its points by: the
            // item as given keeps only its date and cloud cover.
            if let Some(count) = i.properties.as_ref().and_then(|p| p.get("pc:count")).filter(|c| c.is_u64())
                && let Some(properties) = given.get_mut("properties").and_then(serde_json::Value::as_object_mut)
            {
                properties.insert("pc:count".into(), count.clone());
            }
            if let (Some(key), Some(map)) = (chosen.get(n).filter(|k| !k.is_empty()), given.as_object_mut()) {
                map.insert("asset".into(), json!(key));
            }
            given
        })
        .collect();
    let mut params = json!({"items": items, "folder": folder});
    if let Some(connection) = connection {
        params["connection"] = json!(connection);
    }
    if let Some(list) = list {
        params["list"] = json!(free_list_name(std::path::Path::new(folder), list));
    }
    params
}

/// The layer a download is asked to add from the list it saves beside its files.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListFor {
    /// GeoTIFF tiles as one raster layer (`stac.addMosaic`), from a `mosaic.json` list.
    Mosaic,
    /// LAS, LAZ or COPC tiles as one point cloud layer (`layer.addData`), from a `points.vpc` list.
    PointCloud,
}

/// The list a download saves for the mosaic it is asked to add, beside its files.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MOSAIC_LIST: &str = "mosaic.json";

/// The list a download saves for the point cloud it is asked to add, beside its files.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const POINTS_LIST: &str = "points.vpc";

/// The first of `mosaic.json`, `mosaic-2.json`, … (`points.vpc`, `points-2.vpc`, … for a point
/// cloud) that nothing in `folder` has: a saved project reads its list again when it opens, so a
/// later download must not replace it.
#[cfg(not(target_arch = "wasm32"))]
fn free_list_name(folder: &std::path::Path, list: ListFor) -> String {
    let (first, stem, end) = match list {
        ListFor::Mosaic => (MOSAIC_LIST, "mosaic", "json"),
        ListFor::PointCloud => (POINTS_LIST, "points", "vpc"),
    };
    // Counted on until a name is free, never back to one that is taken: a folder holds finitely
    // many files.
    let mut n: u64 = 1;
    loop {
        let name = if n == 1 { first.to_string() } else { format!("{stem}-{n}.{end}") };
        if folder.join(&name).symlink_metadata().is_err() {
            return name;
        }
        n = n.saturating_add(1);
    }
}

/// How many of the ticked items' chosen files are point clouds (LAS, LAZ or COPC).
#[cfg(not(target_arch = "wasm32"))]
fn ticked_point_clouds(st: &State) -> usize {
    let mut seen = std::collections::BTreeSet::new();
    st.items
        .iter()
        .enumerate()
        .filter(|(_, i)| {
            downloadable(i) && st.ticked.contains(&(i.collection.clone(), i.id.clone())) && seen.insert((&i.collection, &i.id))
        })
        .filter(|(n, i)| i.pick(st.chosen.get(*n).map(String::as_str)).is_ok_and(stac::Asset::is_point_cloud))
        .count()
}

/// The band combinations an item's files can make, as (id, name): only those whose three bands it
/// has ([`stac::bands::offered`]), given the item's bands ([`stac::bands::bands`]).
#[cfg(not(target_arch = "wasm32"))]
fn combinations_offered(bands: &[stac::bands::Band]) -> Vec<(&'static str, &'static str)> {
    stac::bands::offered(bands).into_iter().map(|c| (c.id, c.name)).collect()
}

/// A combination's or index's name (a literal in `stac::bands`) in the current language. Each is
/// written out as a `tl!` call here so the catalogs list it; a name not in the list (a new one
/// added there first) shows in English until it is.
#[cfg(not(target_arch = "wasm32"))]
fn menu_name(name: &str) -> &str {
    match name {
        "True color" => tl!("True color"),
        "Color infrared" => tl!("Color infrared"),
        "Shortwave infrared" => tl!("Shortwave infrared"),
        "False color urban" => tl!("False color urban"),
        "Agriculture" => tl!("Agriculture"),
        "Geology" => tl!("Geology"),
        "Bathymetric" => tl!("Bathymetric"),
        "NDVI (vegetation)" => tl!("NDVI (vegetation)"),
        "NDWI (water)" => tl!("NDWI (water)"),
        "SAVI (vegetation over soil)" => tl!("SAVI (vegetation over soil)"),
        "NBR (burn ratio)" => tl!("NBR (burn ratio)"),
        "NDBI (built-up)" => tl!("NDBI (built-up)"),
        "EVI (enhanced vegetation)" => tl!("EVI (enhanced vegetation)"),
        "CIgreen (chlorophyll)" => tl!("CIgreen (chlorophyll)"),
        "GEMI (global environment monitoring)" => tl!("GEMI (global environment monitoring)"),
        other => tl!(other),
    }
}

/// The spectral indices an item's files can make, as (id, name): only those whose bands it has
/// ([`stac::bands::available_indices`]), given the item's bands.
#[cfg(not(target_arch = "wasm32"))]
fn indices_offered(bands: &[stac::bands::Band]) -> Vec<(&'static str, &'static str)> {
    stac::bands::available_indices(bands).into_iter().map(|i| (i.id, i.name)).collect()
}

/// The Workflows section that shows a band combination's progress and Cancel while it is read: one
/// no extension owns, so it opens with the Imagery extension off too (its Indices section would not).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const BANDS_SECTION: &str = "rasterFunctions";

/// Adds an item's band combination as one image for the part of the map in view: `stac.addBands`
/// reads the three files' windows on a thread of its own, with progress and Cancel in the Workflows
/// pane, and the layer lands when they are read.
#[cfg(not(target_arch = "wasm32"))]
fn add_item_bands(app: &mut RustGisApp, item: &Item, combination: &str) {
    let p = json!({"item": stac::item_json(item), "combination": combination, "bbox": "view"});
    crate::analysispane::run_elsewhere(app, BANDS_SECTION, "stac.addBands", p);
}

/// Adds a spectral index of an item's bands as one image for the part of the map in view:
/// `stac.addIndex` reads the files' windows on a thread of its own, with progress and Cancel in the
/// Workflows pane, and the layer lands when they are read.
#[cfg(not(target_arch = "wasm32"))]
fn add_item_index(app: &mut RustGisApp, item: &Item, index: &str) {
    let p = json!({"item": stac::item_json(item), "index": index, "bbox": "view"});
    crate::analysispane::run_elsewhere(app, BANDS_SECTION, "stac.addIndex", p);
}

/// The browser makes no band combination yet (its menu isn't shown).
#[cfg(target_arch = "wasm32")]
fn add_item_bands(app: &mut RustGisApp, _item: &Item, _combination: &str) {
    app.ui.stac.error = Some(tl!("Band combinations are made on the desktop for now").to_string());
}

/// The browser makes no index yet (its menu isn't shown).
#[cfg(target_arch = "wasm32")]
fn add_item_index(app: &mut RustGisApp, _item: &Item, _index: &str) {
    app.ui.stac.error = Some(tl!("Indices are made on the desktop for now").to_string());
}

/// The catalog's document pretty-printed, and how many of its bytes the pane draws (a cut on a
/// character boundary). Not JSON is an error: it is not shown as the item.
fn raw_text(bytes: &[u8]) -> Result<(String, usize, serde_json::Value), String> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| {
        if e.to_string().contains("number out of range") {
            // Valid JSON, but a number no floating-point value holds (`1e400`).
            i18n::fmt("a number is too large to read ({e})", &[("e", &e.to_string())])
        } else if e.to_string().contains("recursion limit") {
            // Valid JSON, nested deeper than the reader follows (128 levels).
            i18n::fmt("the document is nested too deeply to read ({e})", &[("e", &e.to_string())])
        } else {
            i18n::fmt("not JSON: {e}", &[("e", &e.to_string())])
        }
    })?;
    let text = pretty_within(&value, PRETTY_BYTES)?;
    let drawn = shown_bytes(&text);
    Ok((text, drawn, value))
}

/// How many numbers in a document hold more than reading keeps. Reading takes a whole number
/// outside a 64-bit integer, and any number with more than 15 significant digits, as a
/// floating-point number, so the text shown has a rounded value for it (`1.2e22`, `0.1`); a double keeps 15 digits for certain.
fn rounded_numbers(bytes: &[u8]) -> usize {
    let (mut count, mut i, mut in_string) = (0, 0, false);
    while let Some(&b) = bytes.get(i) {
        if in_string {
            match b {
                b'\\' => i += 1,
                b'"' => in_string = false,
                _ => {}
            }
            i += 1;
        } else if b == b'"' {
            in_string = true;
            i += 1;
        } else if b == b'-' || b.is_ascii_digit() {
            // The whole token: sign, digits, fraction and exponent.
            let start = i;
            i += 1;
            while bytes.get(i).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
                i += 1;
            }
            let token = bytes.get(start..i).and_then(|t| std::str::from_utf8(t).ok()).unwrap_or("");
            if is_rounded(token) {
                count += 1;
            }
        } else {
            i += 1;
        }
    }
    count
}

/// Whether the number written as `token` is not kept exactly: a whole number outside `i64` and
/// `u64`, one with more than 15 significant digits in its mantissa, or a nonzero one smaller than
/// the smallest normal double (a subnormal such as `1.2345e-320` keeps fewer digits than were
/// written, and `1e-400` reads as zero).
fn is_rounded(token: &str) -> bool {
    let plain = token.trim_start_matches('-');
    let mantissa = plain.split(['e', 'E']).next().unwrap_or("");
    let written = !plain.contains(['.', 'e', 'E']);
    if written {
        return plain.len() > 1 && token.parse::<i64>().is_err() && token.parse::<u64>().is_err();
    }
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    // A nonzero number below the normal range keeps fewer digits (a subnormal) or none at all.
    let nonzero = !digits.trim_matches('0').is_empty();
    let underflows = nonzero && token.parse::<f64>().is_ok_and(|v| v.abs() < f64::MIN_POSITIVE);
    underflows || digits.trim_matches('0').len() > 15
}

/// The most bytes the pretty-printed document may take. Indentation can multiply a small document
/// (deeply nested arrays of numbers), so the printing stops here instead of at the end.
const PRETTY_BYTES: usize = 16 << 20;

/// `value` pretty-printed, or an error once the text passes `limit` bytes.
fn pretty_within(value: &serde_json::Value, limit: usize) -> Result<String, String> {
    struct Limited {
        out: Vec<u8>,
        limit: usize,
    }
    impl std::io::Write for Limited {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.out.len().saturating_add(buf.len()) > self.limit {
                return Err(std::io::Error::other("over the limit"));
            }
            self.out.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut w = Limited { out: Vec::new(), limit };
    let mut ser = serde_json::Serializer::with_formatter(&mut w, serde_json::ser::PrettyFormatter::new());
    serde::Serialize::serialize(value, &mut ser)
        .map_err(|_| i18n::fmt("the document is more than {n} MB once laid out", &[("n", &(limit >> 20).to_string())]))?;
    String::from_utf8(w.out).map_err(|e| e.to_string())
}

/// What the pane keeps of an item when it can't show the catalog's own document: its properties
/// (the first hundred plain ones, long text cut), assets and footprint as RustGIS read them.
fn trimmed_text(item: &Item) -> (String, usize, serde_json::Value) {
    let doc = stac::item_json_with(item, true);
    // Pretty-printed within the budget; past it, the compact form (no larger than the tree itself).
    let text = pretty_within(&doc, PRETTY_BYTES).unwrap_or_else(|_| serde_json::to_string(&doc).unwrap_or_default());
    let drawn = shown_bytes(&text);
    (text, drawn, doc)
}

/// The line saying a view is not the whole document: text cut from the view, then why the
/// document wasn't used.
fn raw_note(text: &str, drawn: usize, why: Option<String>) -> Option<String> {
    let cut = (drawn < text.len()).then(|| {
        i18n::fmt(
            "Showing the first {shown} of {total} bytes; Copy takes all of it",
            &[("shown", &drawn.to_string()), ("total", &text.len().to_string())],
        )
    });
    match (why, cut) {
        (Some(why), Some(cut)) => Some(i18n::fmt("{why} {cut}", &[("why", &why), ("cut", &cut)])),
        (why, cut) => why.or(cut),
    }
}

/// Opens the inspector of item `i`: the item's own document read from its address, off the frame;
/// or, when it has none (or may not be read from there), what RustGIS read of it, with the reason.
fn start_json(app: &mut RustGisApp, i: usize) {
    let Some(item) = app.ui.stac.items.get(i).cloned() else { return };
    let trimmed = |why: String| {
        let (text, drawn, doc) = trimmed_text(&item);
        let note = raw_note(&text, drawn, Some(why));
        let assets = asset_rows(&doc, None, &item);
        Raw::Shown { text, drawn, note, doc, source: None, assets }
    };
    let Some(url) = item.url.clone() else {
        let why = if item.url_too_long {
            tl!(
                "This item's own address is too long to read (over 2,000 characters), so this is what RustGIS read of it: the first 100 plain properties, long text cut."
            )
        } else {
            tl!(
                "This item has no address of its own to read, so this is what RustGIS read of it: the first 100 plain properties, long text cut."
            )
        };
        app.ui.stac.json = Some(JsonView { item: i, text_tab: false, raw: trimmed(why.to_string()) });
        return;
    };
    // The address is the document's own claim: it is read under the reach the item was found with.
    let public = item.origin_reach == Reach::Public;
    let from = item_document_origin(app, &item);
    let ceiling = rustgis_engine::cmd::layer::origin_ceiling(Some(&from), public);
    let raw = match address::check_reach(&url, ceiling) {
        Ok(()) => Raw::Loading(fetch_document(app, &url, public, &item.id, &item.collection)),
        Err(e) => trimmed(i18n::fmt(
            "{url} was not read: {e}. This is what RustGIS read of the item instead: the first 100 plain properties, long text cut.",
            &[("url", &rustgis_engine::sources::address_in_message(&url)), ("e", &e)],
        )),
    };
    app.ui.stac.json = Some(JsonView { item: i, text_tab: false, raw });
}

/// Lands an item's own document in the inspector.
fn poll_json(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(JsonView { item: i, text_tab, raw: Raw::Loading(slot) }) = &app.ui.stac.json else { return };
    let (i, text_tab) = (*i, *text_tab);
    let Some(r) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let Some(item) = app.ui.stac.items.get(i).cloned() else {
        app.ui.stac.json = None;
        return;
    };
    let raw = match r {
        Ok(Landed { text, drawn, doc, rounded, source }) => {
            let why = match rounded {
                0 => None,
                1 => Some(tl!("1 number has more digits than are kept and is shown rounded.").to_string()),
                n => Some(i18n::fmt("{n} numbers have more digits than are kept and are shown rounded.", &[("n", &n.to_string())])),
            };
            let note = raw_note(&text, drawn, why);
            let assets = asset_rows(&doc, Some((source.0.as_str(), source.1)), &item);
            Raw::Shown { text, drawn, note, doc, source: Some(source), assets }
        }
        Err(e) => {
            let (text, drawn, doc) = trimmed_text(&item);
            let why = i18n::fmt(
                "The item's own document was not read: {e}. This is what RustGIS read of it instead: the first 100 plain properties, long text cut.",
                &[("e", &e)],
            );
            let note = raw_note(&text, drawn, Some(why));
            let assets = asset_rows(&doc, None, &item);
            Raw::Shown { text, drawn, note, doc, source: None, assets }
        }
    };
    app.ui.stac.json = Some(JsonView { item: i, text_tab, raw });
}

/// What was clicked in an inspector.
#[derive(Default)]
struct Inspected {
    /// A tab: true for the JSON text.
    tab: Option<bool>,
    copy: bool,
    /// The key and the shown address of an asset to add to the map.
    add: Option<(String, String)>,
    cancel: bool,
}

/// The inspector under an open card: the Formatted and JSON tabs, then the tab shown, or a
/// spinner and Cancel while the document is read.
fn inspector(ui: &mut egui::Ui, view: &JsonView) -> Inspected {
    let mut did = Inspected::default();
    ui.horizontal(|ui| {
        if ui.add(egui::Button::new(tl!("Formatted")).selected(!view.text_tab)).clicked() {
            did.tab = Some(false);
        }
        if ui.add(egui::Button::new(tl!("JSON")).selected(view.text_tab)).clicked() {
            did.tab = Some(true);
        }
        if view.text_tab && matches!(view.raw, Raw::Shown { .. }) {
            did.copy = ui.button(tl!("Copy JSON")).clicked();
        }
    });
    match &view.raw {
        Raw::Loading(_) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Reading the item…"));
                did.cancel = ui.button(tl!("Cancel")).clicked();
            });
        }
        Raw::Shown { text, drawn, note, doc, source, assets } => {
            if let Some(note) = note {
                ui.label(egui::RichText::new(note).small().weak());
            }
            if view.text_tab {
                if source.is_some() {
                    // The document is read into a tree of sorted keys, so it is not shown as written.
                    ui.label(
                        egui::RichText::new(tl!("Keys are listed in alphabetical order, and a repeated key keeps its last value."))
                            .small()
                            .weak(),
                    );
                }
                egui::ScrollArea::both().id_salt(("stac_json", view.item)).max_height(260.0).show(ui, |ui| {
                    let mut shown = text.get(..*drawn).unwrap_or_default();
                    ui.add(egui::TextEdit::multiline(&mut shown).code_editor().desired_width(f32::INFINITY).interactive(true));
                });
            } else {
                did.add = formatted(ui, view.item, doc, assets);
            }
        }
    }
    did
}

/// The most rows a section of the formatted page draws; the rest is said, not dropped.
const FORMATTED_ROWS: usize = 200;

/// Takes bytes up to a limit and then refuses more, so printing a large value stops at the limit
/// (the page draws every frame, and a value can be as large as the document).
struct Bounded(Vec<u8>);

impl std::io::Write for Bounded {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Four bytes a character at most: the first 160 characters are within it.
        let room = (4 * SHORT_VALUE_CHARS).saturating_sub(self.0.len());
        self.0.extend_from_slice(buf.get(..room.min(buf.len())).unwrap_or_default());
        if buf.len() > room { Err(std::io::Error::other("full")) } else { Ok(buf.len()) }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The most characters of a value the formatted page shows on a line.
const SHORT_VALUE_CHARS: usize = 160;

/// A value as one short line: text as it is, anything else as JSON, cut at 160 characters. Work
/// is bounded by the cut, not by the value's size.
fn short_value(v: &serde_json::Value) -> String {
    let (text, whole): (String, bool) = match v {
        serde_json::Value::String(s) => (s.chars().take(SHORT_VALUE_CHARS + 1).collect(), true),
        other => {
            let mut out = Bounded(Vec::new());
            let whole = serde_json::to_writer(&mut out, other).is_ok();
            (String::from_utf8_lossy(&out.0).chars().take(SHORT_VALUE_CHARS + 1).collect(), whole)
        }
    };
    // Past the line, or cut by the limit on the way: ends in an ellipsis.
    if whole && text.chars().count() <= SHORT_VALUE_CHARS {
        return text;
    }
    let mut short: String = text.chars().take(SHORT_VALUE_CHARS).collect();
    short.push('…');
    short
}

/// The line under a section cut at [`FORMATTED_ROWS`]: how many rows more the document has.
fn more_not_shown(n: usize) -> String {
    if n == 1 {
        tl!("1 more is not shown: see JSON").to_string()
    } else {
        i18n::fmt("{n} more are not shown: see JSON", &[("n", &n.to_string())])
    }
}

/// A titled section of two-column rows (a label and a value): the rows given, and how many more
/// the document had.
fn section(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, title: &str, rows: Vec<(String, String)>, total: usize) {
    if rows.is_empty() {
        return;
    }
    ui.add_space(4.0);
    ui.label(egui::RichText::new(title).strong());
    egui::Grid::new(id).num_columns(2).striped(true).spacing(vec2(10.0, 2.0)).show(ui, |ui| {
        for (k, v) in &rows {
            ui.label(egui::RichText::new(k).small());
            ui.add(egui::Label::new(egui::RichText::new(v).small().weak()).wrap());
            ui.end_row();
        }
    });
    if total > rows.len() {
        ui.label(egui::RichText::new(more_not_shown(total - rows.len())).small().weak());
    }
}

/// An item's document laid out as a page: what it is, its properties, its assets (`rows`, made as
/// it landed) and its links. Only what the document holds is drawn; a section it lacks is left out.
fn formatted(ui: &mut egui::Ui, id: usize, doc: &serde_json::Value, rows: &[AssetRow]) -> Option<(String, String)> {
    let field = |k: &str| doc.get(k).filter(|v| !v.is_null()).map(short_value);
    let head: Vec<(String, String)> = [
        (tl!("ID"), field("id")),
        (tl!("Collection"), field("collection")),
        (tl!("Extent"), field("bbox")),
        (tl!("Footprint"), doc.get("geometry").and_then(|g| g.get("type")).map(short_value)),
        (tl!("Extensions"), field("stac_extensions")),
    ]
    .into_iter()
    .filter_map(|(k, v)| Some((k.to_string(), v?)))
    .collect();
    let n = head.len();
    section(ui, ("stac_head", id), tl!("Item"), head, n);
    if let Some(props) = doc.get("properties").and_then(|p| p.as_object()) {
        let rows = props
            .iter()
            .take(FORMATTED_ROWS)
            .map(|(k, v)| (short_value(&serde_json::Value::String(k.chars().take(SHORT_VALUE_CHARS + 1).collect())), short_value(v)))
            .collect();
        section(ui, ("stac_props", id), tl!("Properties"), rows, props.len());
    }
    let mut add = None;
    if let Some(assets) = doc.get("assets").and_then(|a| a.as_object()) {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(tl!("Assets")).strong());
        for row in rows {
            let AssetRow { key, shown, detail, href, written, web, cut } = row;
            ui.push_id(("stac_asset", id, key), |ui| {
                ui.label(egui::RichText::new(shown).small().strong());
                if !detail.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(detail).small().weak()).wrap());
                }
                // Hovers show the cut form too. Copy link takes the whole address.
                if let Some(c) = cut {
                    ui.add(egui::Label::new(egui::RichText::new(c).small().weak()).truncate()).on_hover_text(c);
                }
                ui.horizontal(|ui| {
                    // The address added is the one shown in this row; a row with none has nothing to add.
                    let button = egui::Button::new(tl!("Add to map")).small();
                    if ui.add_enabled(href.is_some(), button).on_hover_text(tl!("Add this asset to the map")).clicked()
                        && let Some(h) = href
                    {
                        add = Some((key.clone(), h.clone()));
                    }
                    if let Some(h) = web {
                        ui.hyperlink_to(egui::RichText::new(tl!("Download")).small(), h).on_hover_text(cut.as_deref().unwrap_or_default());
                    }
                    if href.is_none() && *written {
                        // Never silent: say why the row has no actions.
                        ui.label(
                            egui::RichText::new(tl!("No address: it can't be read or resolved against the document's address"))
                                .small()
                                .weak(),
                        );
                    }
                    if let Some(h) = href
                        && ui.add(egui::Button::new(tl!("Copy link")).small()).on_hover_text(cut.as_deref().unwrap_or_default()).clicked()
                    {
                        // A login binding is not part of the address.
                        ui.ctx().copy_text(rustgis_engine::data::login_address::inner(h).to_string());
                    }
                });
            });
        }
        if assets.len() > FORMATTED_ROWS {
            ui.label(egui::RichText::new(more_not_shown(assets.len() - FORMATTED_ROWS)).small().weak());
        }
    }
    if let Some(links) = doc.get("links").and_then(|l| l.as_array()) {
        let rows = links
            .iter()
            .take(FORMATTED_ROWS)
            .map(|l| (l.get("rel").map(short_value).unwrap_or_default(), l.get("href").map(short_value).unwrap_or_default()))
            .collect();
        section(ui, ("stac_links", id), tl!("Links"), rows, links.len());
    }
    add
}

/// The notice of `n` catalog links refused by the document's network reach, one or several.
fn links_refused(n: usize) -> String {
    if n == 1 {
        i18n::fmt("1 catalog link was refused by the document's network reach", &[])
    } else {
        i18n::fmt("{n} catalog links were refused by the document's network reach", &[("n", &n.to_string())])
    }
}

/// The notice of `n` collections of an API left out for having no id, one or several.
fn collections_unnamed(n: usize) -> String {
    if n == 1 {
        i18n::fmt("1 collection was left out because it has no id", &[])
    } else {
        i18n::fmt("{n} collections were left out because they have no id", &[("n", &n.to_string())])
    }
}

/// The notice of `n` collections of an API left out past the listing limit, one or several.
fn collections_omitted(n: usize) -> String {
    if n == 1 {
        i18n::fmt("1 collection was left out because the listing limit was reached", &[])
    } else {
        i18n::fmt("{n} collections were left out because the listing limit was reached", &[("n", &n.to_string())])
    }
}

/// The notice of `n` collections an API says it has and didn't send, one or several, or 0 when it has more
/// without saying how many.
fn collections_unsent(n: usize) -> String {
    match n {
        0 => i18n::fmt(
            "Some collections were left out because the server sent only the first page of its list, without saying how many there are",
            &[],
        ),
        1 => i18n::fmt("1 collection was left out because the server sent only the first page of its list", &[]),
        _ => i18n::fmt("{n} collections were left out because the server sent only the first page of its list", &[("n", &n.to_string())]),
    }
}

/// The notice of `n` catalog links left out for an address that can't be used, one or several.
fn links_unusable(n: usize) -> String {
    if n == 1 {
        i18n::fmt("1 catalog link was left out because its address is missing, invalid or not HTTP(S)", &[])
    } else {
        i18n::fmt("{n} catalog links were left out because their addresses are missing, invalid or not HTTP(S)", &[("n", &n.to_string())])
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::RustGisApp;

    /// The Export script menu writes the search the pane describes (its collection, dates, cloud
    /// limit and the map's view as the area) as a script, which the browser downloads.
    #[test]
    fn export_script_writes_the_search_the_pane_describes() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.api = "https://example.test/stac/v1".into();
        app.ui.stac.collection = "sentinel-2-l2a".into();
        app.ui.stac.use_view = true;
        let view = rustgis_engine::cmd::stac::view(&app.session).unwrap();
        let downloads = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = downloads.clone();
        app.services.download = Some(Box::new(move |name, bytes| {
            output.lock().unwrap().push((name.to_string(), bytes));
            Ok(())
        }));
        for (kind, ext) in SCRIPT_KINDS {
            begin(&mut app, Some(kind));
            assert!(app.ui.stac.error.is_none(), "{kind}: {:?}", app.ui.stac.error);
            let got = downloads.lock().unwrap().pop().unwrap_or_else(|| panic!("{kind}: nothing was downloaded"));
            assert!(got.0.ends_with(&format!(".{ext}")), "{kind}: {}", got.0);
            let text = String::from_utf8(got.1.to_vec()).unwrap();
            assert!(text.contains("sentinel-2-l2a") && text.contains("https://example.test/stac/v1"), "{kind}: {text}");
            // The area is the map's view: its west and north edges, as the body writes numbers.
            let [west, _, _, north] = view;
            for edge in [west, north] {
                assert!(text.contains(&serde_json::json!(edge).to_string()), "{kind}: the view's edge {edge} is in the script: {text}");
            }
        }
    }

    /// A catalog that is walked has no search to make a script of, and a saved connection's login
    /// can't go in one: each says so and writes nothing.
    #[test]
    fn export_script_says_when_it_cant() {
        let mut app = RustGisApp::with_sample();
        let downloads = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = downloads.clone();
        app.services.download = Some(Box::new(move |name, bytes| {
            output.lock().unwrap().push((name.to_string(), bytes));
            Ok(())
        }));
        app.ui.stac.api = "https://example.test/catalog.json".into();
        begin(&mut app, Some("python"));
        assert!(app.ui.stac.error.as_deref().is_some_and(|e| e.contains("no search to export")), "{:?}", app.ui.stac.error);
        assert!(downloads.lock().unwrap().is_empty());
    }

    /// Checks that `draw`, a pane's drawing of its footprints named `name`, takes off its last
    /// ones and nothing else: not a layer that has their id in another map or project, nor one
    /// added after an undo of them (#5696).
    pub(crate) fn draws_over_its_own_footprints_only(name: &str, draw: impl Fn(&mut RustGisApp)) {
        let names = |app: &RustGisApp| app.session.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        let drawn = |app: &RustGisApp| app.session.map().layers.iter().find(|l| l.name == name).unwrap().id;
        let add_mine = |app: &mut RustGisApp, id: u32| {
            let fc = json!({"type": "FeatureCollection", "features": [
                {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}}]});
            let added = app.run("stac.addFootprints", json!({"footprints": fc, "name": "Mine"})).unwrap();
            assert_eq!(added["layer"], id, "the id the footprints had");
        };
        let sorted = |app: &RustGisApp| {
            let mut names = names(app);
            names.sort();
            names
        };
        let both = {
            let mut both = vec!["Mine".to_string(), name.to_string()];
            both.sort();
            both
        };
        let empty = || rustgis_engine::Session::new(rustgis_engine::Project::default());

        let mut app = RustGisApp::new(empty());
        draw(&mut app);
        draw(&mut app);
        assert_eq!(names(&app), [name], "the last search's are replaced");

        // Undone to the first search's, which are then removed: the next layer gets the second's id.
        let id = drawn(&app);
        app.run("edit.undo", json!({})).unwrap();
        app.run("edit.undo", json!({})).unwrap();
        let first = drawn(&app);
        assert_ne!(first, id);
        app.run("layer.remove", json!({"layer": first})).unwrap();
        assert!(names(&app).is_empty());
        add_mine(&mut app, id);
        draw(&mut app);
        assert_eq!(sorted(&app), both, "after an undo");

        let mut app = RustGisApp::new(empty());
        draw(&mut app);
        let (first, id) = (app.session.map().name.clone(), drawn(&app));
        app.run("map.new", json!({"name": "Other"})).unwrap();
        add_mine(&mut app, id);
        draw(&mut app);
        assert_eq!(sorted(&app), both, "in another map");
        app.run("map.activate", json!({"name": first})).unwrap();
        assert_eq!(names(&app), [name], "the first map keeps its own");

        let mut app = RustGisApp::new(empty());
        draw(&mut app);
        let id = drawn(&app);
        app.run("project.new", json!({"name": "Fresh"})).unwrap();
        add_mine(&mut app, id);
        draw(&mut app);
        assert_eq!(sorted(&app), both, "in another project");
    }

    #[test]
    fn a_search_draws_over_its_own_footprints_only() {
        draws_over_its_own_footprints_only("STAC footprints", |app| {
            let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "a", "bbox": [0, 0, 1, 1], "links": [], "assets": {},
                "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]},
                "properties": {"datetime": "2025-01-01T00:00:00Z"}});
            let found = json!({"type": "FeatureCollection", "features": [item]}).to_string();
            app.ui.stac.items = rustgis_engine::render::rustgis_tiles::stac::parse_items(found.as_bytes(), "https://x.org").unwrap().0;
            show_footprints(app);
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn started_mosaic_download() -> (RustGisApp, tempfile::TempDir) {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        use std::io::{Read, Write};

        let tile = Raster::new(
            "tile",
            2,
            2,
            vec![vec![1.0f32; 4]],
            GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let tif = geotiff::write(&tile, 0).unwrap();
        let item = serde_json::json!({"type": "Feature", "stac_version": "1.0.0", "id": "tile", "geometry": null,
            "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
            "assets": {"data": {"href": "./tile.tif", "type": "image/tiff; application=geotiff", "roles": ["data"]}}})
        .to_string()
        .into_bytes();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::Builder::new()
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut request = [0u8; 2048];
                    let read = stream.read(&mut request).unwrap_or(0);
                    let path = String::from_utf8_lossy(&request[..read]).split_whitespace().nth(1).unwrap_or("/").to_string();
                    let body = match path.as_str() {
                        "/tile.json" => Some(&item),
                        "/tile.tif" => Some(&tif),
                        _ => None,
                    };
                    if let Some(body) = body {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(body);
                    } else {
                        let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            })
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let answer = app
            .run(
                "stac.download",
                serde_json::json!({"items": [{"url": format!("{base}/tile.json")}], "folder": folder.path(), "list": MOSAIC_LIST}),
            )
            .unwrap();
        let to = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_mosaic_after_download(&mut app, &answer, to);
        (app, folder)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn wait_for_download_worker(app: &RustGisApp) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !crate::exportjob::worker_finished(app) {
            assert!(std::time::Instant::now() < end, "the download worker never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the download worker publishes completion to its polled slot
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn land_raster_job(app: &mut RustGisApp) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::analysispane::land_job(app) {
            assert!(std::time::Instant::now() < end, "the raster job never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the raster worker publishes completion to its polled slot
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_pending_mosaic(app: &mut RustGisApp) -> bool {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            let keep = crate::exportjob::land(app);
            if !keep || app.workflow.job.is_some() {
                return keep;
            }
            assert!(std::time::Instant::now() < end, "the pending mosaic check never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the list-check worker publishes its result to its polled slot
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_as_mosaic_late_cancel_stops_the_add() {
        let (mut app, folder) = started_mosaic_download();
        wait_for_download_worker(&app);
        crate::exportjob::cancel_running(&app);

        assert!(!crate::exportjob::land(&mut app));
        let list = folder.path().join(MOSAIC_LIST).display().to_string();
        assert!(folder.path().join(MOSAIC_LIST).is_file());
        assert!(app.workflow.job.is_none(), "a cancelled request must not start its mosaic");
        assert!(
            app.session.notices.iter().any(|notice| !notice.error && notice.text.contains(&list) && notice.text.contains("stac.addMosaic")),
            "late Cancel must say where the saved mosaic can be added: {:?}",
            app.session.notices.last()
        );
    }

    /// A download that finished after its project was closed has written its files: its list is said.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_as_mosaic_names_its_list_when_its_project_was_replaced() {
        let (mut app, folder) = started_mosaic_download();
        wait_for_download_worker(&app);
        app.run("project.new", serde_json::json!({})).unwrap();

        assert!(!crate::exportjob::land(&mut app));
        let list = folder.path().join(MOSAIC_LIST);
        assert!(list.is_file());
        assert!(app.workflow.job.is_none(), "the mosaic must not enter the other project");
        assert_eq!(plain_notices(&app, "stac.addMosaic", &list.display().to_string()), 1, "{:?}", app.session.notices);
    }

    /// The map's raster layers by name.
    #[cfg(not(target_arch = "wasm32"))]
    fn rasters_of(app: &RustGisApp, map: &str) -> Vec<String> {
        let map = app.session.project.maps.iter().find(|m| m.name == map).unwrap();
        map.layers.iter().filter(|l| l.raster.is_some()).map(|l| l.name.clone()).collect()
    }

    /// How many plain notices say `text` of the list `path`.
    #[cfg(not(target_arch = "wasm32"))]
    fn plain_notices(app: &RustGisApp, text: &str, path: &str) -> usize {
        app.session.notices.iter().filter(|n| !n.error && n.text.contains(text) && n.text.contains(path)).count()
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_as_mosaic_waits_for_the_map_it_was_asked_for_in() {
        let (mut app, folder) = started_mosaic_download();
        let asked_in = app.session.map().name.clone();
        wait_for_download_worker(&app);
        app.run("map.new", serde_json::json!({"name": "Other"})).unwrap();

        assert!(!crate::exportjob::land(&mut app), "waiting for a map asks for no frames");
        assert!(!crate::exportjob::land(&mut app));
        let list = folder.path().join(MOSAIC_LIST).display().to_string();
        assert!(app.workflow.job.is_none(), "the mosaic must not enter the other map");
        assert_eq!(plain_notices(&app, "will be added when the map", &list), 1, "said once");

        app.run("map.activate", serde_json::json!({"name": &asked_in})).unwrap();
        assert!(start_pending_mosaic(&mut app), "a started mosaic asks for frames until it lands");
        land_raster_job(&mut app);
        assert_eq!(rasters_of(&app, &asked_in), ["mosaic"]);
        assert_eq!(rasters_of(&app, "Other"), Vec::<String>::new());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_as_mosaic_survives_opening_another_stac_preset() {
        let (mut app, _folder) = started_mosaic_download();
        open_preset(&mut app, Some(Preset::Sentinel2), &serde_json::Value::Null).unwrap();
        wait_for_download_worker(&app);

        assert!(start_pending_mosaic(&mut app), "a started mosaic asks for frames until it lands");
        assert!(app.workflow.job.is_some(), "replacing the STAC pane state must not drop the export job's request");
        land_raster_job(&mut app);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn download_as_mosaic_retries_after_the_raster_slot_frees() {
        let (mut app, _folder) = started_mosaic_download();
        wait_for_download_worker(&app);
        app.run("raster.rasterize", serde_json::json!({"layer": "Countries", "field": "name", "cellSize": 5})).unwrap();

        assert!(crate::exportjob::land(&mut app), "the mosaic request stays pending while the raster slot is busy");
        assert!(app.export_job.is_none(), "the completed download must release the export slot");
        assert!(crate::exportjob::save_is_idle(&app), "the pending mosaic must not block Save");
        assert!(crate::exportjob::idle(&app).is_ok(), "the pending mosaic must not block another export");
        land_raster_job(&mut app);
        assert!(start_pending_mosaic(&mut app), "a started mosaic asks for frames until it lands");
        assert!(app.export_job.is_none() && app.workflow.job.is_some(), "the saved mosaic request starts when the slot is free");
        assert!(app.workflow.result.is_some(), "the finished run's answer still shows while the mosaic is read");
        land_raster_job(&mut app);
        assert!(!crate::exportjob::land(&mut app));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn synchronous_download_answer_runs_the_add_and_reports_a_start_failure() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = false;
        let list = folder.path().join(MOSAIC_LIST).display().to_string();
        let answer = serde_json::json!({"list": &list});
        app.ui.stac.error = Some("another STAC action failed".into());
        let mark = app.session.notice_mark();

        let to = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_mosaic_after_download(&mut app, &answer, to);

        assert!(app.export_job.is_none() && app.workflow.job.is_none());
        assert_eq!(app.ui.stac.error.as_deref(), Some("another STAC action failed"), "the poller must not change the pane's error");
        assert!(
            app.session.notices_since(mark).iter().any(|notice| notice.error && notice.text.contains(&list)),
            "the add failure's reason must be a notice: {:?}",
            app.session.notices_since(mark)
        );
        assert!(
            app.session.notices.iter().any(|notice| !notice.error && notice.text.contains(&list) && notice.text.contains("stac.addMosaic")),
            "the add failure must also say where the saved list can be added: {:?}",
            app.session.notices.last()
        );
    }

    /// A synchronous answer without the promised list says why no mosaic was started.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mosaic_request_without_a_saved_list_is_said() {
        let mut app = RustGisApp::with_sample();
        let to = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"folder": "somewhere"}), to);
        assert!(app.session.notices.iter().any(|notice| !notice.error && notice.text.contains("did not save a mosaic list")));
    }

    /// A mosaic that waited only for its map preserves the Workflows pane's earlier answer and
    /// says its earlier error before starting clears that pane for the mosaic.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mosaic_waiting_only_for_its_map_preserves_workflow_output() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let asked_in = app.session.map().name.clone();
        let to = crate::exportjob::MosaicFor::active(&app);
        app.run("map.new", serde_json::json!({"name": "Other"})).unwrap();
        crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"list": "missing-mosaic.json"}), to);

        let kept = serde_json::json!({"kept": "earlier answer"});
        app.workflow.result = Some(kept.clone());
        app.workflow.error = Some("Earlier workflow failed".into());
        let mark = app.session.notice_mark();
        app.run("map.activate", serde_json::json!({"name": asked_in})).unwrap();

        assert!(crate::exportjob::land(&mut app));
        assert_eq!(app.workflow.result, Some(kept), "the earlier answer remains while the mosaic runs");
        assert!(
            app.session.notices_since(mark).iter().any(|notice| notice.error && notice.text == "Earlier workflow failed"),
            "the earlier error must not disappear: {:?}",
            app.session.notices_since(mark)
        );
    }

    /// A mosaic waiting for another map doesn't hold back one asked for in the active map, and the
    /// run a mosaic waited for still says why it failed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_waiting_mosaic_hides_neither_another_mosaic_nor_a_failed_run() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let first = crate::exportjob::MosaicFor::active(&app);
        app.run("map.new", serde_json::json!({"name": "Other"})).unwrap();
        crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"list": "first.json"}), first);
        assert!(app.workflow.job.is_none(), "the first waits for its map");
        let second = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"list": "second.json"}), second);
        assert!(app.workflow.job.is_some(), "the second starts in the active map");
        assert_eq!(plain_notices(&app, "the mosaic was not added", ""), 0);

        // A third waits for the second's run, which fails: there is no such list.
        crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"list": "third.json"}), second);
        land_raster_job(&mut app);
        let error = app.workflow.error.clone().expect("no such list");
        assert!(error.contains("second.json"), "{error}");
        crate::exportjob::land(&mut app);
        assert!(app.workflow.job.is_some(), "the third starts once the slot is free");
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("second.json")), "the failure is still said");
    }

    /// A mosaic waiting behind a raster job whose project is replaced, or whose map is deleted, is
    /// not added anywhere, and the list it was saved with is named.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_pending_mosaic_with_nowhere_to_go_names_its_list() {
        for replaced in [true, false] {
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            let asked_in = app.session.map().name.clone();
            app.run("raster.rasterize", serde_json::json!({"layer": "Countries", "field": "name", "cellSize": 5})).unwrap();
            let to = crate::exportjob::MosaicFor::active(&app);
            crate::exportjob::add_mosaic_after_download(&mut app, &serde_json::json!({"list": "saved-mosaic.json"}), to);
            assert!(crate::exportjob::land(&mut app), "the mosaic is pending behind the raster job");

            if replaced {
                app.run("project.new", serde_json::Value::Null).unwrap();
            } else {
                app.run("map.new", serde_json::json!({"name": "Other"})).unwrap();
                app.run("map.remove", serde_json::json!({"name": &asked_in})).unwrap();
            }

            assert!(!crate::exportjob::land(&mut app));
            assert!(!crate::exportjob::land(&mut app));
            assert_eq!(plain_notices(&app, "the mosaic was not added", "saved-mosaic.json"), 1, "replaced: {replaced}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_new_list_starts_with_nothing_ticked() {
        let mut app = RustGisApp::with_sample();
        let st = &mut app.ui.stac;
        let item = json_test_item(false);
        let key = (item.collection.clone(), item.id.clone());
        set_items(st, vec![item.clone()]);
        st.ticked.insert(key.clone());
        set_items(st, vec![item.clone()]);
        assert!(st.ticked.is_empty(), "{:?}", st.ticked);
        st.ticked.insert(key);
        drop_listing(st);
        assert!(st.ticked.is_empty() && st.items.is_empty(), "{:?}", st.ticked);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn only_the_ticked_items_are_downloaded_each_with_its_chosen_asset() {
        let public = json_test_item(true);
        let mut local = public.clone();
        local.id = "local".into();
        local.origin_reach = Reach::Local;
        local.url = Some("http://10.0.0.5/local.json".into());
        let mut unticked = public.clone();
        unticked.id = "not this one".into();
        let ticked = [&public, &local].iter().map(|i| (i.collection.clone(), i.id.clone())).collect();
        let chosen = ["visual".to_string(), String::new(), "data".to_string()];
        let all = [public.clone(), local.clone(), unticked.clone()];
        let p = download_params(&all, &chosen, &ticked, "tiles", None, None);
        assert_eq!(p["folder"], "tiles");
        assert!(p.get("list").is_none(), "no list unless a mosaic is asked for: {p}");
        assert!(p.get("connection").is_none(), "no connection unless one is picked: {p}");
        // The connection picked for the API goes with it, so its login is sent.
        assert_eq!(download_params(&all, &chosen, &ticked, "tiles", None, Some("c1"))["connection"], "c1");
        assert_eq!(download_params(&all, &chosen, &ticked, "tiles", Some(ListFor::Mosaic), None)["list"], MOSAIC_LIST);
        assert_eq!(download_params(&all, &chosen, &ticked, "tiles", Some(ListFor::PointCloud), None)["list"], POINTS_LIST);
        let items = p["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{p}");
        assert_eq!((items[0]["id"].as_str(), items[0]["asset"].as_str()), (Some(public.id.as_str()), Some("visual")), "{p}");
        assert_eq!(items[1], serde_json::json!({"url": "http://10.0.0.5/local.json", "id": "local", "collection": local.collection}));
        // A repeated item is included once, and `set_items` displays one card per `(collection, id)`
        // even when duplicates differ in assets, reporting how many repeats it hid.
        let p_dup = download_params(&[public.clone(), public.clone(), local.clone(), unticked], &chosen, &ticked, "tiles", None, None);
        assert_eq!(p_dup["items"].as_array().unwrap().len(), 2, "{p_dup}");
        let mut alt = public.clone();
        let mut red = alt.assets[0].clone();
        red.key = "red".into();
        alt.assets.push(red);
        let mut st = State::default();
        assert_eq!(set_items(&mut st, vec![public.clone(), alt]), 1);
        assert_eq!(st.items.len(), 1);
        assert_eq!(st.chosen, ["visual"]);
        assert_eq!(set_items(&mut st, vec![public.clone(), local]), 0);
        // A local item with no address of its own can't be read again, so it can't be ticked.
        let mut nameless = json_test_item(true);
        nameless.origin_reach = Reach::Local;
        nameless.url = None;
        assert!(!downloadable(&nameless) && downloadable(&public));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn repeated_items_prefer_the_first_downloadable_copy_in_the_first_slot() {
        let mut local = json_test_item(false);
        local.origin_reach = Reach::Local;
        local.url = None;
        let public = json_test_item(true);
        let mut other = json_test_item(true);
        other.id = "scene-2".into();
        let mut st = State::default();

        assert_eq!(set_items(&mut st, vec![local.clone(), public, other]), 1);
        assert_eq!(st.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["scene-1", "scene-2"]);
        assert_eq!(st.items[0].origin_reach, Reach::Public);
        assert_eq!(st.items[0].url.as_deref(), Some("https://stac.example/api/collections/c/items/scene-1"));

        let mut later_local = local.clone();
        later_local.assets[0].href = "https://stac.example/later.tif".into();
        assert_eq!(set_items(&mut st, vec![local, later_local]), 1);
        assert_eq!(st.items.len(), 1);
        assert_eq!(st.items[0].assets[0].href, "https://stac.example/a.tif");
        assert_eq!(st.items[0].origin_reach, Reach::Local);
        assert_eq!(st.items[0].url, None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_second_mosaic_in_a_folder_gets_a_list_of_its_own() {
        let folder = std::env::temp_dir().join(format!("rustgis-stac-free-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let none = std::collections::BTreeSet::new();
        let list = || download_params(&[], &[], &none, folder.to_str().unwrap(), Some(ListFor::Mosaic), None)["list"].clone();
        assert_eq!(list(), "mosaic.json");
        std::fs::write(folder.join("mosaic.json"), "the first").unwrap();
        assert_eq!(list(), "mosaic-2.json");
        std::fs::write(folder.join("mosaic-2.json"), "the second").unwrap();
        assert_eq!(list(), "mosaic-3.json");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// Download as point cloud: only for point clouds, and each item's count is kept for its list.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_point_cloud_download_takes_only_point_clouds_and_keeps_their_counts() {
        let raw = json!({
            "type": "Feature", "id": "tile-1", "collection": "lidar", "bbox": [0.0, 0.0, 1.0, 1.0],
            "properties": {"datetime": "2025-01-01T00:00:00Z", "pc:count": 7},
            "assets": {"data": {"href": "https://stac.example/tile-1.copc.laz", "type": "application/vnd.laszip+copc", "roles": ["data"]}},
        });
        let cloud = stac::parse_item_from_origin(raw.to_string().as_bytes(), &Origin::named("https://stac.example/api/search")).unwrap();
        let picture = json_test_item(false);
        let key = |i: &Item| (i.collection.clone(), i.id.clone());
        // The count goes with an item given whole, which keeps only its date otherwise.
        let ticked = [key(&cloud)].into_iter().collect();
        let p = download_params(std::slice::from_ref(&cloud), &[], &ticked, "tiles", Some(ListFor::PointCloud), None);
        assert_eq!(p["items"][0]["properties"]["pc:count"], 7, "{p}");
        // The button counts the ticked point clouds: with a picture ticked too, not all are.
        let mut st = State { items: vec![cloud.clone(), picture.clone()], ticked, ..State::default() };
        assert_eq!(ticked_point_clouds(&st), 1);
        st.ticked.insert(key(&picture));
        assert_eq!((ticked_point_clouds(&st), st.ticked.len()), (1, 2));
    }

    /// A taken list name is never given again, for a point cloud's list too.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_second_point_cloud_in_a_folder_gets_a_list_of_its_own() {
        let folder = std::env::temp_dir().join(format!("rustgis-stac-free-points-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let none = std::collections::BTreeSet::new();
        let list = || download_params(&[], &[], &none, folder.to_str().unwrap(), Some(ListFor::PointCloud), None)["list"].clone();
        assert_eq!(list(), POINTS_LIST);
        for n in ["points.vpc", "points-2.vpc", "points-3.vpc"] {
            std::fs::write(folder.join(n), "taken").unwrap();
        }
        assert_eq!(list(), "points-4.vpc");
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The button and Command Search run the download through the app: on a thread, with progress
    /// and Cancel, not holding the window.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_download_runs_off_the_window() {
        let mut app = RustGisApp::with_sample();
        // As in the running app, which works off the window.
        app.reads_off_frame = true;
        let folder = std::env::temp_dir().join(format!("rustgis-ui-stac-download-{}", std::process::id()));
        let params = serde_json::json!({"items": [{"url": "http://127.0.0.1:9/item.json"}], "folder": folder});
        let started = app.run("stac.download", params).unwrap();
        assert!(started["started"].is_string() && app.export_job.is_some(), "{started}");
    }

    /// Download selected with the mosaic box ticked saves a list with the files and, once they have
    /// landed, adds them as one layer, each step off the window (#4543).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_download_asked_for_a_mosaic_adds_it_once_the_files_have_landed() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        use std::io::{Read, Write};
        // Two 4 × 4 tiles side by side, and an item for each, served from this computer.
        let mut files = Vec::new();
        for (id, x, value) in [("a", 0.0, 1.0f32), ("b", 4.0, 2.0)] {
            let gt = GeoTransform { origin_x: x, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
            let tile = Raster::new(id, 4, 4, vec![vec![value; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            files.push((format!("/{id}.tif"), geotiff::write(&tile, 0).unwrap()));
            let item = serde_json::json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff; application=geotiff", "roles": ["data"]}}});
            files.push((format!("/{id}.json"), item.to_string().into_bytes()));
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::Builder::new()
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { continue };
                    let mut buf = [0u8; 4096];
                    let read = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..read]);
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    match files.iter().find(|(p, _)| *p == path) {
                        Some((_, body)) => {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = s.write_all(body);
                        }
                        None => {
                            let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                }
            })
            .unwrap();
        let folder = std::env::temp_dir().join(format!("rustgis-ui-stac-mosaic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let items: Vec<_> = ["a", "b"].iter().map(|id| serde_json::json!({"url": format!("{base}/{id}.json")})).collect();
        let params = serde_json::json!({"items": items, "folder": folder, "list": MOSAIC_LIST});
        let answer = app.run("stac.download", params).unwrap();
        let to = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_mosaic_after_download(&mut app, &answer, to);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::exportjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the download never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the download worker publishes completion to the frame's polled slot
        }
        // The files and the list are there, and the mosaic is started as a step of its own.
        assert!(folder.join(MOSAIC_LIST).is_file() && app.ui.stac.error.is_none(), "{:?}", app.ui.stac.error);
        assert!(app.workflow.job.is_some(), "the mosaic runs off the window");
        while crate::analysispane::land_job(&mut app) {
            assert!(std::time::Instant::now() < end, "the mosaic never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the raster worker publishes completion to the frame's polled slot
        }
        let layer =
            app.session.map().layer_by_name("mosaic").and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture").cloned());
        let _ = std::fs::remove_dir_all(&folder);
        let layer =
            layer.unwrap_or_else(|| panic!("no mosaic layer: {:?}", app.session.notices.iter().map(|n| &n.text).collect::<Vec<_>>()));
        assert_eq!((layer.width, layer.height), (8, 4));
    }

    /// Download as point cloud saves a `points.vpc` list with the files and, once they have landed,
    /// adds the tiles as one LiDAR layer, read off the window (#4494).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_download_asked_for_a_point_cloud_adds_it_once_the_files_have_landed() {
        use std::io::{Read, Write};
        // A LAS 1.2 file of point format 0 holding these points (x, y, z, class).
        fn las(points: &[(f64, f64, f64, u8)]) -> Vec<u8> {
            let mut b = vec![0u8; 227];
            b[0..4].copy_from_slice(b"LASF");
            (b[24], b[25]) = (1, 2);
            b[94..96].copy_from_slice(&227u16.to_le_bytes());
            b[96..100].copy_from_slice(&227u32.to_le_bytes());
            b[105..107].copy_from_slice(&20u16.to_le_bytes());
            b[107..111].copy_from_slice(&(points.len() as u32).to_le_bytes());
            for k in 0..3 {
                b[131 + k * 8..139 + k * 8].copy_from_slice(&1e-6f64.to_le_bytes());
            }
            for (at, v) in [(179, 11.0f64), (187, 10.0), (195, 51.0), (203, 50.0), (211, 400.0), (219, 300.0)] {
                b[at..at + 8].copy_from_slice(&v.to_le_bytes());
            }
            for p in points {
                let mut r = [0u8; 20];
                for (k, v) in [p.0, p.1, p.2].iter().enumerate() {
                    r[k * 4..k * 4 + 4].copy_from_slice(&((v / 1e-6).round() as i32).to_le_bytes());
                }
                (r[14], r[15]) = (0x09, p.3);
                b.extend_from_slice(&r);
            }
            b
        }
        // Two tiles of a COPC-style collection, each item's file under its `pointcloud` asset.
        let mut files = Vec::new();
        for (id, points) in [("a", vec![(10.0, 50.5, 300.0, 2), (10.1, 50.5, 310.0, 6)]), ("b", vec![(10.5, 50.5, 320.0, 2)])] {
            files.push((format!("/{id}.las"), las(&points)));
            let item = serde_json::json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                "properties": {"datetime": "2025-01-01T00:00:00Z", "pc:count": points.len()}, "links": [],
                "assets": {"pointcloud": {"href": format!("./{id}.las"), "type": "application/vnd.las", "roles": ["data"]}}});
            files.push((format!("/{id}.json"), item.to_string().into_bytes()));
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::Builder::new()
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut s) = stream else { continue };
                    let mut buf = [0u8; 4096];
                    let read = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..read]);
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    match files.iter().find(|(p, _)| *p == path) {
                        Some((_, body)) => {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                            let _ = s.write_all(body);
                        }
                        None => {
                            let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                }
            })
            .unwrap();
        let folder = std::env::temp_dir().join(format!("rustgis-ui-stac-points-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let items: Vec<_> = ["a", "b"].iter().map(|id| serde_json::json!({"url": format!("{base}/{id}.json")})).collect();
        let none = std::collections::BTreeSet::new();
        let list = download_params(&[], &[], &none, folder.to_str().unwrap(), Some(ListFor::PointCloud), None)["list"].clone();
        assert_eq!(list, POINTS_LIST);
        let answer = app.run("stac.download", serde_json::json!({"items": items, "folder": folder, "list": list})).unwrap();
        let to = crate::exportjob::MosaicFor::active(&app);
        crate::exportjob::add_list_after_download(&mut app, &answer, to, ListFor::PointCloud);
        // Opening another preset while the download runs must not drop the pending point cloud.
        open_preset(&mut app, Some(Preset::Sentinel2), &serde_json::Value::Null).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::exportjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the download never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the download worker publishes completion to the frame's polled slot
        }
        assert!(folder.join(POINTS_LIST).is_file() && app.ui.stac.error.is_none(), "{:?}", app.ui.stac.error);
        // The list is read off the window, then lands as one layer of both tiles' points.
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the point cloud never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the read worker publishes completion to the frame's polled slot
        }
        let features = app.session.map().layer_by_name("points").and_then(|l| l.feature_count());
        let notices: Vec<_> = app.session.notices.iter().map(|n| n.text.clone()).collect();
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(features, Some(3), "expected both tiles' 3 points: {notices:?}");
    }

    #[test]
    fn switched_off_dates_and_cloud_limit_are_not_sent() {
        let mut st = State { from: "2024-06-01".into(), to: "2024-06-30".into(), ..State::default() };
        // A fresh dialog leaves the dates out and sends the cloud limit.
        assert_eq!((st.dates(), st.cloud_limit()), (("", ""), Ok(Some(20.0))));
        (st.use_dates, st.use_cloud) = (true, true);
        assert_eq!((st.dates(), st.cloud_limit()), (("2024-06-01", "2024-06-30"), Ok(Some(20.0))));
        (st.use_dates, st.use_cloud) = (false, false);
        // The typed values stay in their boxes, but none goes with the search.
        assert_eq!((st.dates(), st.cloud_limit()), (("", ""), Ok(None)));
        assert_eq!((st.from.as_str(), st.max_cloud.as_str()), ("2024-06-01", "20"));
        // Switched off, even a value that is not a number is left alone.
        st.max_cloud = "2O".into();
        assert_eq!(st.cloud_limit(), Ok(None));
    }

    #[test]
    fn a_ticked_blank_box_sends_nothing_and_a_bad_cloud_limit_is_refused() {
        let mut st = State { use_dates: true, use_cloud: true, ..State::default() };
        // Ticked and blank: no filter (any cloud cover, any date).
        (st.from, st.to, st.max_cloud) = (String::new(), "  ".into(), " ".into());
        assert_eq!((st.dates(), st.cloud_limit()), (("", ""), Ok(None)));
        // A number from 0 to 100 goes, spaces around it don't matter.
        for (typed, limit) in [("0", 0.0), (" 7.5 ", 7.5), ("100", 100.0)] {
            st.max_cloud = typed.into();
            assert_eq!(st.cloud_limit(), Ok(Some(limit)), "{typed}");
        }
        // Anything else is an error, not a search without the limit.
        for typed in ["2O", "-5", "100.1", "500", "NaN", "inf", "20%"] {
            st.max_cloud = typed.into();
            assert!(st.cloud_limit().is_err(), "{typed}");
        }
        // The search is not sent with it, and the cube refuses it too.
        let mut app = RustGisApp::with_sample();
        app.ui.stac.max_cloud = "2O".into();
        find_items(&mut app);
        let said = app.ui.stac.error.clone().unwrap_or_default();
        assert!(said.contains("0 to 100"), "{said}");
        assert!(app.ui.stac.waiting.is_none() && app.ui.stac.preparing.is_none());
        #[cfg(not(target_arch = "wasm32"))]
        assert!(cube_params(&app.ui.stac, "2024-01-01".into(), "2024-02-01".into(), None).is_err());
    }

    /// The request a search is sent with carries only the filters that are switched on and filled.
    #[test]
    fn the_search_request_carries_only_the_filters_that_are_on_and_filled() {
        let mut st = State { from: "2024-06-01".into(), to: "2024-06-30".into(), ..State::default() };
        // As the dialog opens: no dates, the cloud limit.
        let p = search_params(&st, false).unwrap_or_default();
        assert_eq!((p.get("datetime"), p.get("maxCloud")), (None, Some(&json!(20.0))));
        // Both on: the range and the limit.
        (st.use_dates, st.use_cloud) = (true, true);
        let p = search_params(&st, false).unwrap_or_default();
        assert_eq!((p.get("datetime"), p.get("maxCloud")), (Some(&json!("2024-06-01/2024-06-30")), Some(&json!(20.0))));
        // Both off: neither, though both are still typed.
        (st.use_dates, st.use_cloud) = (false, false);
        let p = search_params(&st, false).unwrap_or_default();
        assert_eq!((p.get("datetime"), p.get("maxCloud")), (None, None));
        // On and blank: neither.
        (st.use_dates, st.use_cloud) = (true, true);
        (st.from, st.to, st.max_cloud) = (String::new(), String::new(), String::new());
        let p = search_params(&st, false).unwrap_or_default();
        assert_eq!((p.get("datetime"), p.get("maxCloud")), (None, None));
        // A limit that is not a number refuses the request.
        st.max_cloud = "2O".into();
        assert!(search_params(&st, false).is_err());
        // Switched off, the same text is not looked at.
        st.use_cloud = false;
        assert!(search_params(&st, false).is_ok());
    }

    #[test]
    fn opening_a_stac_api_from_the_tree_drops_the_last_apis_catalog_walk() {
        let mut app = RustGisApp::with_sample();
        let old = "https://old-walk757.example.org/catalog.json";
        app.ui.stac.api = old.into();
        app.ui.stac.walk = Some((Walk::new(old, catalog::Filter::default(), 10), Vec::new(), app.session.opened));
        app.ui.stac.thumbs.insert("https://new-walk757.example.org/preview.png".into(), Thumb::Failed);
        let source = rustgis_engine::sources::Source {
            kind: "stac".into(),
            name: "New API".into(),
            address: "https://new-walk757.example.org/stac".into(),
            extra: json!({"api": "https://new-walk757.example.org/stac"}),
        };
        crate::sourcespane::open(&mut app, &source).unwrap();
        assert!(app.ui.stac.walk.is_none(), "the old catalog's documents must not land in the new listing");
        assert_eq!(app.ui.stac.api, "https://new-walk757.example.org/stac");
        assert!(app.ui.stac.thumbs.is_empty(), "a preview read through the last API's login isn't shown for the next");
    }

    #[test]
    fn a_deferred_token_add_keeps_its_original_connection_when_selection_changes() {
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        let api = "http://127.0.0.1:9/stac";
        let one = app.run("connection.new", json!({"kind":"stac", "name":"One", "address":api})).unwrap();
        let two = app.run("connection.new", json!({"kind":"stac", "name":"Two", "address":api})).unwrap();
        app.ui.stac.api = api.into();
        app.ui.stac.connection = one["id"].as_str().map(str::to_string);
        let asked = Asked::Token {
            opened: app.session.opened,
            token_url: "http://127.0.0.1:9/token".into(),
            href: "http://127.0.0.1:9/points.geojson".into(),
            name: "Original asset".into(),
            connection: selected_connection(&app),
            from: api.into(),
            public: false,
        };
        let slot = Slot::default();
        *slot.lock().unwrap() = Some(Ok(cache::Fetched {
            validators: Default::default(),
            bytes: br#"{"token":"sig=snapshot"}"#.to_vec(),
            origin: Origin::named("http://127.0.0.1:9/token"),
        }));
        app.ui.stac.waiting = Some((asked, slot));
        app.ui.stac.connection = two["id"].as_str().map(str::to_string);
        poll(&mut app, &egui::Context::default());
        let params = &app.ui.downloads.last().unwrap().params;
        assert_eq!(params["connection"], one["id"], "token completion must not re-read the picker");
        assert_ne!(params["connection"], two["id"]);
    }

    #[test]
    fn item_link_and_token_responses_cannot_add_to_a_replacement_project() {
        let _turn = crate::fetching::turn();
        for (case, (token, ready)) in [(false, false), (false, true), (true, false), (true, true)].into_iter().enumerate() {
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let sent = seen.clone();
            cache::set_fetcher(move |url, done| {
                sent.lock().unwrap().push(url);
                done(Err("unexpected stale asset request".into()));
            });
            let mut app = RustGisApp::with_sample();
            let opened = app.session.opened;
            let from = format!("https://late-project{case}.corp.example/item.json");
            let href = if token {
                format!("https://late-project{case}.blob.core.windows.net/assets/points.geojson")
            } else {
                format!("http://10.0.0.5/late-project{case}.geojson")
            };
            let token_url = token.then(|| stac::sas_token_url(&href).unwrap());
            let asked = match &token_url {
                Some(url) => Asked::Token {
                    token_url: url.clone(),
                    href: href.clone(),
                    name: "Old asset".into(),
                    connection: None,
                    from: from.clone(),
                    public: true,
                    opened,
                },
                None => Asked::Link { url: from.clone(), opened },
            };
            let bytes = if token {
                br#"{"token":"sig=late-project-synthetic"}"#.to_vec()
            } else {
                json!({"type":"Feature","id":"old","geometry":null,"properties":{},
                    "assets":{"data":{"href":href,"type":"application/geo+json","roles":["data"]}},"links":[]})
                .to_string()
                .into_bytes()
            };
            let origin = Origin::connected(&from, "10.0.0.5".parse().unwrap()).unwrap();
            let answer: Answer = Slot::default();
            if ready {
                *answer.lock().unwrap() =
                    Some(Ok(cache::Fetched { validators: Default::default(), bytes: bytes.clone(), origin: origin.clone() }));
            }
            app.ui.stac.waiting = Some((asked, answer.clone()));
            app.session.run("project.new", &json!({})).unwrap();
            let layers = app.session.map().layers.len();
            let mark = app.session.notice_mark();
            let ctx = egui::Context::default();
            poll(&mut app, &ctx);
            assert!(app.ui.stac.waiting.is_none());
            if !ready {
                *answer.lock().unwrap() = Some(Ok(cache::Fetched { validators: Default::default(), bytes, origin }));
            }
            poll(&mut app, &ctx);
            assert!(seen.lock().unwrap().is_empty());
            assert!(app.ui.downloads.is_empty() && app.ui.cog_probes.is_empty());
            assert_eq!(app.session.map().layers.len(), layers);
            let params = json!({"url":href,"from":from,"fromDocument":false});
            assert!(rustgis_engine::cmd::layer::request_origin_for(&app.session, &params).unwrap().1);
            if let Some(url) = token_url {
                assert!(stac::cached_token(&url).is_none());
            }
            assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.text.contains("project was closed")).count(), 1);
        }
    }

    /// The cube's request names the connection picked for the API, so it never falls back to the
    /// origin's last-selected login (possibly another connection's).
    #[test]
    fn the_time_series_request_names_the_picked_connection() {
        let st = State { api: "https://stac.example.org".into(), collection: "c".into(), ..State::default() };
        let p = cube_params(&st, "2024-01-01".into(), "2024-02-01".into(), Some("picked".into())).unwrap();
        assert_eq!(p["connection"], "picked");
        assert!(cube_params(&st, "a".into(), "b".into(), None).unwrap().get("connection").is_none());
    }

    #[test]
    fn the_sort_picked_is_sent_to_an_api_only() {
        let mut st = State::default();
        assert_eq!(sort_of(&st, false), None);
        for (v, _) in SORTS.iter().filter(|(v, _)| !v.is_empty()) {
            st.sortby = format!(" {v} ");
            assert_eq!(sort_of(&st, false), Some(*v));
            assert_eq!(sort_of(&st, true), None);
        }
        // Newest first is a field the search can sort on.
        assert!(SORTS.iter().any(|(v, _)| *v == "-datetime") && SORTS.iter().any(|(v, _)| *v == "datetime"));
        // An API that ignored the sort is said so (and only then): the items tell.
        let page = |dates: [&str; 3]| {
            let f: Vec<_> = dates
                .iter()
                .enumerate()
                .map(|(n, d)| json!({"type": "Feature", "id": format!("i{n}"), "bbox": [0, 0, 1, 1], "properties": {"datetime": d}}))
                .collect();
            stac::parse_items(json!({"type": "FeatureCollection", "features": f}).to_string().as_bytes(), "https://x.org/search").unwrap().0
        };
        let sorted = page(["2024-06-03T00:00:00Z", "2024-06-02T00:00:00Z", "2024-06-01T00:00:00Z"]);
        assert_eq!(sort_ignored_note(&sorted, Some("-datetime")), None);
        assert_eq!(sort_ignored_note(&sorted, None), None);
        assert!(sort_ignored_note(&sorted, Some("datetime")).is_some_and(|n| n.contains("datetime")));
        // A sort the items can't show is said so, and only then: not for one the items show, no
        // sort, or a page of one.
        assert!(sort_unchecked_note(&sorted, Some("platform")).is_some_and(|n| n.contains("platform")));
        assert_eq!(sort_unchecked_note(&sorted, Some("-datetime")), None);
        assert_eq!(sort_unchecked_note(&sorted, Some("datetime")), None, "ignored is the other note's to say");
        assert_eq!(sort_unchecked_note(&sorted, None), None);
        assert_eq!(sort_unchecked_note(&sorted[..1], Some("platform")), None);
    }

    #[test]
    fn opening_stac_search_while_an_area_is_made_keeps_the_presets_sort() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), (PRESET_SORT, true));
        // The search is being made with the preset's sort, and the ribbon's STAC Search is opened.
        let api = app.ui.stac.api.clone();
        app.ui.stac.preparing = Some(Preparing {
            slot: Slot::default(),
            params: json!({"sortby": PRESET_SORT}),
            is_static: false,
            api,
            opened: app.session.opened,
        });
        open_preset(&mut app, None, &serde_json::Value::Null).unwrap();
        assert!(app.ui.stac.preset.is_none());
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), (PRESET_SORT, true), "it goes out with that sort");
        assert!(keeps_preset_sort(&app.ui.stac), "and the dropdown keeps reading it");
        keep_preset_sort_for_its_api(&mut app.ui.stac);
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
        // Once the area has landed the preset is gone, and so is its sort.
        app.ui.stac.preparing = None;
        assert!(!keeps_preset_sort(&app.ui.stac));
        keep_preset_sort_for_its_api(&mut app.ui.stac);
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), ("", false));
    }

    /// An item with a file a colour band, at an address that never resolves (`.invalid`).
    fn scene(bands: &[&str]) -> Item {
        let assets: serde_json::Map<String, serde_json::Value> = bands
            .iter()
            .map(|b| {
                let a = json!({"href": format!("https://scene.invalid/{b}.tif"), "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "eo:bands": [{"common_name": b}]});
                (b.to_string(), a)
            })
            .collect();
        let feature = json!({"type": "Feature", "id": "scene", "bbox": [0, 0, 1, 1], "properties": {"datetime": "2024-06-01T00:00:00Z"}, "assets": assets});
        stac::item_from_json(&feature, None).unwrap()
    }

    #[test]
    fn a_card_offers_the_band_combinations_its_item_can_make_and_adds_one_in_the_background() {
        let mut app = RustGisApp::with_sample();
        assert_eq!(combinations_offered(&stac::bands::bands(&scene(&["red", "green", "blue"]))), [("trueColor", "True color")]);
        let infrared = combinations_offered(&stac::bands::bands(&scene(&["red", "green", "blue", "nir"])));
        assert_eq!(infrared.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ["trueColor", "colorInfrared"]);
        assert!(combinations_offered(&stac::bands::bands(&scene(&["red"]))).is_empty(), "no three bands, no menu");
        // Picking one starts the command on a thread, without holding the window, whether or not the
        // Imagery extension is on: its progress is shown in a section no extension owns.
        assert!(crate::analysispane::section_extension(BANDS_SECTION).is_none());
        app.run("extension.disable", json!({"id": "imagery"})).unwrap();
        assert!(crate::analysispane::section_blocked(&app.session, "indices").is_some(), "the Indices section is what was refused");
        let layers = app.session.map().layers.len();
        add_item_bands(&mut app, &scene(&["red", "green", "blue"]), "trueColor");
        assert!(app.workflow.job.is_some() && app.workflow.error.is_none(), "{:?}", app.workflow.error);
        // The files are never found: it ends as an error, and no layer is added.
        // A failed lookup of a name that never resolves can take a runner long to give up: the cap (about a
        // minute) only guards against a hang.
        for _ in 0..6000 {
            if !crate::analysispane::land_job(&mut app) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the read runs on a thread of its own and lands through land_job, which gives no signal to wait on
        }
        assert!(app.workflow.job.is_none());
        assert!(app.workflow.error.is_some(), "the read's failure is said");
        assert_eq!(app.session.map().layers.len(), layers);
    }

    #[test]
    fn a_card_offers_the_indices_its_item_can_make_and_adds_one_in_the_background() {
        let mut app = RustGisApp::with_sample();
        assert!(indices_offered(&stac::bands::bands(&scene(&["red", "green", "blue"]))).is_empty(), "no near infrared, no index");
        let some = indices_offered(&stac::bands::bands(&scene(&["red", "nir"])));
        assert_eq!(some.iter().map(|(id, _)| *id).collect::<Vec<_>>(), ["ndvi", "savi", "gemi"]);
        let layers = app.session.map().layers.len();
        add_item_index(&mut app, &scene(&["red", "nir"]), "ndvi");
        assert!(app.workflow.job.is_some() && app.workflow.error.is_none(), "{:?}", app.workflow.error);
        // The files are never found: it ends as an error, and no layer is added.
        // A failed lookup of a name that never resolves can take a runner long to give up: the cap (about a
        // minute) only guards against a hang.
        for _ in 0..6000 {
            if !crate::analysispane::land_job(&mut app) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the read runs on a thread of its own and lands through land_job, which gives no signal to wait on
        }
        assert!(app.workflow.job.is_none() && app.workflow.error.is_some(), "the read's failure is said");
        assert_eq!(app.session.map().layers.len(), layers);
    }

    #[test]
    fn opening_stac_search_while_a_search_is_in_flight_keeps_the_presets_sort() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        // The search went out with the preset's sort and is not answered yet.
        app.ui.stac.waiting = Some((Asked::Search("https://x.org/search".into(), None), Slot::default()));
        open_preset(&mut app, None, &serde_json::Value::Null).unwrap();
        assert!(app.ui.stac.preset.is_none());
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), (PRESET_SORT, true), "it went out with that sort");
        assert!(keeps_preset_sort(&app.ui.stac), "and the dropdown keeps reading it");
        // Answered: the preset is gone, and so is its sort.
        app.ui.stac.waiting = None;
        keep_preset_sort_for_its_api(&mut app.ui.stac);
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), ("", false));
        // Any other wait (a listing of collections) isn't a search with that sort.
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        app.ui.stac.waiting = Some((Asked::Collections("https://x.org".into()), Slot::default()));
        open_preset(&mut app, None, &serde_json::Value::Null).unwrap();
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), ("", false));
    }

    #[test]
    fn a_presets_sort_stays_with_the_presets_api() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
        // Staying on the preset's API keeps it; leaving for another drops it.
        let api = app.ui.stac.api.clone();
        switch_api(&mut app.ui.stac, &api);
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert_eq!(app.ui.stac.sortby, "");
        // A sort the user picked on another API is theirs: it stays when the API changes again.
        app.ui.stac.sortby = "-datetime".into();
        switch_api(&mut app.ui.stac, "https://other.example.org/stac/v1");
        assert_eq!(app.ui.stac.sortby, "-datetime");
        // The same sort picked by hand on the preset is the user's: it stays (a click in the
        // dropdown clears `sort_is_default`).
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        (app.ui.stac.sortby, app.ui.stac.sort_is_default) = (PRESET_SORT.into(), false);
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
        // A sort picked on the USGS LiDAR preset (which sets none) stays too.
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.usgsLidar", serde_json::Value::Null).unwrap();
        app.ui.stac.sortby = PRESET_SORT.into();
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
    }

    /// A search whose area was being made when another API was picked is not sent to that API
    /// (its collection and sort were the first one's): it is dropped, and the pane says so.
    #[test]
    fn an_area_made_for_one_api_is_not_searched_on_another() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        let made_for = app.ui.stac.api.clone();
        let params = json!({"limit": 50, "collections": "sentinel-2-c1-l2a", "sortby": PRESET_SORT});
        let area = rustgis_engine::cmd::stac_area::prepare(&[rectangle([5.0, 45.0, 6.0, 46.0])], 0.0).unwrap();
        // Another API was picked while the area was being made: nothing is sent, and it is said.
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        let opened = app.session.opened;
        land_prepared(&mut app, Ok(area), params, false, &made_for, opened);
        assert!(app.ui.stac.waiting.is_none(), "the search went to the other API");
        assert!(app.ui.stac.error.is_none());
        assert!(app.ui.stac.info.as_deref().is_some_and(|i| i.contains("API changed")), "{:?}", app.ui.stac.info);
    }

    /// Typing in the API field doesn't touch the sort: deleting a character of the preset's
    /// address and typing it back keeps the preset's default. It is dropped when a search is sent
    /// (or another API is picked) while the dialog is on another API.
    #[test]
    fn editing_the_address_and_retyping_it_keeps_the_presets_sort() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        let address = app.ui.stac.api.clone();
        // What the text field does on each keystroke: change the text and drop the listing.
        app.ui.stac.api.pop();
        drop_listing(&mut app.ui.stac);
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), (PRESET_SORT, true));
        app.ui.stac.api = address;
        drop_listing(&mut app.ui.stac);
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), (PRESET_SORT, true));
        assert_eq!(shown_preset(&app.ui.stac), Some(Preset::Sentinel2));
        // Left on another address, the check made when a search is sent drops it.
        app.ui.stac.api = "https://example.org/stac/v1".into();
        keep_preset_sort_for_its_api(&mut app.ui.stac);
        assert_eq!((app.ui.stac.sortby.as_str(), app.ui.stac.sort_is_default), ("", false));
    }

    /// Reopening STAC Search from the ribbon (no preset) takes the preset's default sort with it,
    /// so it can't go on to another API typed in afterwards.
    #[test]
    fn reopening_the_dialog_without_a_preset_drops_the_presets_sort() {
        let mut app = RustGisApp::with_sample();
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        assert_eq!(app.ui.stac.sortby, PRESET_SORT);
        app.run("ui.stac", serde_json::Value::Null).unwrap();
        assert_eq!(app.ui.stac.sortby, "");
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert_eq!(app.ui.stac.sortby, "");
    }

    #[test]
    fn presets_open_the_dialog_set_up() {
        for p in Preset::ALL {
            assert_eq!(Preset::from_id(p.id()), Some(p));
        }
        assert_eq!(Preset::from_id("nope"), None);
        // The dialog opens on Collection 1: the legacy `sentinel-2-l2a` declares an offset that many of its files lack.
        assert_eq!(State::default().collection, "sentinel-2-c1-l2a");
        let d = days_ago(0);
        assert!(d.len() == 10 && d.starts_with("20"), "{d}");
        let mut app = RustGisApp::with_sample();
        assert!(app.run("ui.stac.nope", json!({})).is_err());
        // An API's preset fetches nothing until Find Items.
        app.run("ui.stac.sentinel2", serde_json::Value::Null).unwrap();
        assert_eq!(app.ui.web_data, "stac");
        assert_eq!((app.ui.stac.collection.as_str(), app.ui.stac.sortby.as_str()), ("sentinel-2-c1-l2a", "eo:cloud_cover"));
        assert_eq!(title(&app), "Sentinel-2 Explorer");
        assert!(app.ui.stac.waiting.is_none() && app.ui.stac.use_view);
        app.run("ui.stac.usgsLidar", json!({})).unwrap();
        assert_eq!((app.ui.stac.api.as_str(), app.ui.stac.collection.as_str()), (stac::PLANETARY_COMPUTER, "3dep-lidar-copc"));
        // Typing another address leaves the service: plain STAC Search again.
        app.ui.stac.api = "https://example.org/stac/v1".into();
        assert_eq!(title(&app), "STAC Search");
        app.run("ui.stac", json!({})).unwrap();
        assert_eq!(app.ui.stac.preset, None);
        // A static catalog's search walks it; bad dates are refused before anything is read.
        app.ui.stac.api = VANTOR.into();
        (app.ui.stac.from, app.ui.stac.use_dates) = ("soon".into(), true);
        find_items(&mut app);
        assert!(app.ui.stac.walk.is_none() && app.ui.stac.error.is_some());
    }

    /// An answer asked of one API that lands after another was picked isn't shown under it; a
    /// link being opened goes on.
    #[test]
    fn a_late_answer_from_the_previous_api_is_dropped() {
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        let late: Answer = Slot::default();
        app.ui.stac.api = "https://one.example/stac".into();
        app.ui.stac.waiting = Some((Asked::Collections("https://one.example/stac".into()), late.clone()));
        switch_api(&mut app.ui.stac, "https://two.example/stac");
        assert!(app.ui.stac.waiting.is_none());
        *late.lock().unwrap() = Some(Ok(cache::Fetched {
            validators: Default::default(),
            bytes: br#"{"collections":[{"id":"old","title":"Old"}]}"#.to_vec(),
            origin: Origin::named("https://one.example/stac"),
        }));
        poll(&mut app, &ctx);
        assert!(app.ui.stac.collections.is_empty());
        assert_eq!(app.ui.stac.api, "https://two.example/stac");

        // Listed, then away and back: Save as Connection waits for a listing of its own, and
        // the last listing's status goes with it.
        app.ui.stac.listed = "https://two.example/stac".into();
        app.ui.stac.info = Some("Showing 10 items".into());
        switch_api(&mut app.ui.stac, "https://one.example/stac");
        switch_api(&mut app.ui.stac, "https://two.example/stac");
        assert!(app.ui.stac.listed.is_empty());
        assert_eq!(app.ui.stac.info, None);

        app.ui.stac.waiting =
            Some((Asked::Link { url: "https://two.example/item.json".into(), opened: app.session.opened }, Slot::default()));
        switch_api(&mut app.ui.stac, "https://three.example/stac");
        assert!(matches!(app.ui.stac.waiting, Some((Asked::Link { .. }, _))), "a link already asked for goes on");
    }

    /// A static catalog picked while a listing of the last API is pending is browsed at once:
    /// the dropped listing doesn't hold it up.
    #[test]
    fn a_catalog_picked_during_a_pending_listing_is_browsed() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        // Nothing listens on port 9 of the loopback address: the browse is refused, harmlessly.
        app.run("connection.new", json!({"kind":"stac","name":"Local catalog","address":"http://127.0.0.1:9/catalog.json"})).unwrap();
        app.ui.stac.api = "https://one.example/stac".into();
        app.ui.stac.waiting = Some((Asked::Collections("https://one.example/stac".into()), Slot::default()));
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| dialog(app, ui), app);
        h.step();
        h.step();
        h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Other")).unwrap().click();
        // The list opens on the frame after the click.
        h.step();
        h.step();
        h.get_by_label("Local catalog").click();
        h.step();
        assert_eq!(h.state().ui.stac.api, "http://127.0.0.1:9/catalog.json");
        assert!(matches!(&h.state().ui.stac.waiting, Some((Asked::Children(url), _)) if url == "http://127.0.0.1:9/catalog.json"));
    }

    fn at(x: f64, y: f64) -> Coord {
        Coord::new(x, y)
    }

    #[test]
    fn a_drawn_shape_joins_the_search_area_and_not_a_graphics_layer() {
        let mut app = RustGisApp::with_sample();
        let layers = app.session.map().layers.len();
        // Nothing is being drawn for the area: the graphic is the usual one.
        assert_eq!(take_drawn(&mut app, "polygon", &[at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0)]), None);
        draw(&mut app, "polygon");
        assert_eq!(app.ui.stac.drawing, Some("polygon"));
        assert!(matches!(app.session.tool, rustgis_engine::Tool::Graphic("polygon")));
        // Another shape's graphic is not taken while polygons are drawn.
        assert_eq!(take_drawn(&mut app, "line", &[at(0.0, 0.0), at(1.0, 1.0)]), None);
        assert_eq!(take_drawn(&mut app, "polygon", &[at(0.0, 0.0), at(1.0, 0.0), at(1.0, 1.0)]), Some(true));
        assert!(
            matches!(app.ui.stac.parts.as_slice(), [Geometry::Polygon(p)] if p.first().and_then(|r| r.first()).is_some_and(|ring| ring.len() == 4))
        );
        assert_eq!(app.ui.stac.drawing, None);
        assert_eq!(app.session.map().layers.len(), layers, "no graphics layer was made");
    }

    #[test]
    fn each_shape_is_drawn_from_its_own_points() {
        let mut app = RustGisApp::with_sample();
        for (shape, pts, kind) in [
            ("point", vec![at(5.0, 6.0)], "point"),
            ("line", vec![at(0.0, 0.0), at(1.0, 1.0)], "line"),
            ("rectangle", vec![at(3.0, 4.0), at(1.0, 2.0)], "polygon"),
        ] {
            draw(&mut app, shape);
            assert_eq!(take_drawn(&mut app, shape, &pts), Some(true), "{shape}");
            let made = app.ui.stac.parts.last();
            assert!(
                match kind {
                    "point" => matches!(made, Some(Geometry::Point(c)) if *c == at(5.0, 6.0)),
                    "line" => matches!(made, Some(Geometry::Line(l)) if l.first().is_some_and(|part| part.len() == 2)),
                    _ => made == Some(&rectangle([1.0, 2.0, 3.0, 4.0])),
                },
                "{shape}: {made:?}"
            );
        }
        assert_eq!(app.ui.stac.parts.len(), 3);
    }

    #[test]
    fn a_shape_too_small_to_search_with_keeps_the_tool_for_another_try() {
        let mut app = RustGisApp::with_sample();
        for (shape, pts) in [
            ("rectangle", vec![at(2.0, 2.0), at(2.0, 2.0)]),
            ("rectangle", vec![at(2.0, 2.0)]),
            ("line", vec![at(0.0, 0.0)]),
            ("polygon", vec![at(0.0, 0.0), at(1.0, 1.0)]),
            ("point", vec![]),
            ("line", vec![at(f64::NAN, 0.0), at(1.0, f64::INFINITY)]),
        ] {
            draw(&mut app, shape);
            assert_eq!(take_drawn(&mut app, shape, &pts), Some(false), "{shape} {pts:?}");
            assert_eq!(app.ui.stac.drawing, Some(shape));
            assert!(app.ui.stac.parts.is_empty());
            clear_area(&mut app);
        }
    }

    #[test]
    fn a_click_on_a_repeated_world_is_the_same_place_on_the_globe() {
        let mut app = RustGisApp::with_sample();
        draw(&mut app, "point");
        assert_eq!(take_drawn(&mut app, "point", &[at(190.0, 95.0)]), Some(true));
        assert!(matches!(app.ui.stac.parts.as_slice(), [Geometry::Point(c)] if (c.x + 170.0).abs() < 1e-9 && c.y == 90.0));
    }

    #[test]
    fn a_search_waits_for_an_area_that_is_still_loading() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.api = "https://example.org/stac/v1".into();
        app.ui.stac.parts.push(rectangle([0.0, 0.0, 1.0, 1.0]));
        let slot: Slot<Result<Loaded, String>> = Slot::default();
        app.ui.stac.loading = Some(("pts.geojson".into(), slot));
        find_items(&mut app);
        assert!(app.ui.stac.waiting.is_none(), "nothing is sent while the area loads");
        let said = app.ui.stac.error.clone().unwrap_or_default();
        assert!(said.contains("still loading"), "{said}");
        // Once it has landed, the same search starts (its area made first, off the frame), and the
        // message is gone.
        app.ui.stac.loading = None;
        app.ui.stac.error = None;
        find_items(&mut app);
        wait_for_the_area(&mut app);
        assert!(app.ui.stac.waiting.is_some() && app.ui.stac.error.is_none());
    }

    #[test]
    fn clear_empties_the_area_and_stops_drawing() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.parts.push(rectangle([0.0, 0.0, 1.0, 1.0]));
        draw(&mut app, "line");
        clear_area(&mut app);
        assert!(app.ui.stac.parts.is_empty() && app.ui.stac.drawing.is_none() && app.ui.stac.loading.is_none());
        assert!(matches!(app.session.tool, rustgis_engine::Tool::Explore));
        // Drawing again with the same button stops it.
        draw(&mut app, "line");
        draw(&mut app, "line");
        assert!(app.ui.stac.drawing.is_none() && matches!(app.session.tool, rustgis_engine::Tool::Explore));
    }

    #[test]
    fn picking_another_tool_stops_drawing_the_area() {
        let mut app = RustGisApp::with_sample();
        draw(&mut app, "point");
        app.run("tool.set", json!({"tool": "explore"})).unwrap();
        stop_stale_drawing(&mut app);
        assert_eq!(app.ui.stac.drawing, None);
    }

    #[test]
    fn closing_the_pane_stops_drawing_the_area_and_returns_to_explore() {
        let mut app = RustGisApp::with_sample();
        app.ui.right = Some(crate::RightPane::WebData);
        app.ui.web_data = "stac";
        draw(&mut app, "line");
        stop_stale_drawing(&mut app);
        assert_eq!(app.ui.stac.drawing, Some("line"), "the pane is shown");
        app.ui.right = None;
        stop_stale_drawing(&mut app);
        assert_eq!(app.ui.stac.drawing, None);
        assert!(matches!(app.session.tool, rustgis_engine::Tool::Explore));
    }

    #[test]
    fn a_kept_tool_goes_on_adding_shapes_to_the_area() {
        let mut app = RustGisApp::with_sample();
        app.session.keep_tool = true;
        draw(&mut app, "point");
        for x in [1.0, 2.0] {
            assert_eq!(take_drawn(&mut app, "point", &[at(x, 0.0)]), Some(true));
            assert_eq!(app.ui.stac.drawing, Some("point"));
        }
        assert_eq!(app.ui.stac.parts.len(), 2);
        app.session.keep_tool = false;
        assert_eq!(take_drawn(&mut app, "point", &[at(3.0, 0.0)]), Some(true));
        assert_eq!(app.ui.stac.drawing, None);
    }

    #[test]
    fn a_search_area_holds_a_bounded_number_of_parts_and_says_so() {
        let mut app = RustGisApp::with_sample();
        for i in 0..MAX_PARTS {
            push_part(&mut app, Geometry::Point(at(f64::from(i as u32 % 100), 0.0)));
        }
        assert_eq!(app.ui.stac.parts.len(), MAX_PARTS);
        assert!(app.ui.stac.error.is_none());
        push_part(&mut app, Geometry::Point(at(0.0, 0.0)));
        assert_eq!(app.ui.stac.parts.len(), MAX_PARTS);
        assert!(app.ui.stac.error.is_some());
    }

    #[test]
    fn a_buffer_that_is_not_a_number_stops_the_search_before_it_asks() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.parts.push(Geometry::Point(at(10.0, 45.0)));
        for bad in ["far", "NaN", "inf", "-5"] {
            app.ui.stac.buffer = bad.into();
            app.ui.stac.error = None;
            find_items(&mut app);
            assert!(app.ui.stac.error.is_some(), "{bad}");
            assert!(app.ui.stac.waiting.is_none(), "{bad}: nothing was asked of the server");
        }
    }

    #[test]
    fn selected_features_are_merged_on_a_thread_and_landed_with_their_notices() {
        let mut app = RustGisApp::with_sample();
        // Nothing selected: said, and nothing is started.
        add_selected(&mut app);
        assert!(app.ui.stac.error.is_some() && app.ui.stac.loading.is_none());
        app.ui.stac.error = None;
        // A mixed answer lands its notices, then its part.
        let answer = rustgis_engine::cmd::stac_area::merge_loaded(
            &[rectangle([0.0, 0.0, 1.0, 1.0]), Geometry::Point(at(5.0, 5.0))],
            Default::default(),
        );
        let before = app.session.notice_mark();
        land(&mut app, answer);
        assert_eq!(app.ui.stac.parts.len(), 1);
        assert!(app.session.notices_since(before).iter().any(|n| n.text.contains("lower dimension")));
        // A failed one lands its error and adds nothing.
        land(&mut app, Err("no such file".into()));
        assert_eq!(app.ui.stac.parts.len(), 1);
        assert_eq!(app.ui.stac.error.as_deref(), Some("no such file"));
    }

    #[test]
    fn a_refused_post_search_is_asked_again_in_the_address_when_it_fits() {
        let ctx = egui::Context::default();
        // A refused POST with a GET to fall back on asks it, once, and shows no error yet.
        let refused: Answer = Slot::new(std::sync::Mutex::new(Some(Err("HTTP 405".to_string()))));
        let mut app = RustGisApp::with_sample();
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting =
            Some((Asked::Search("http://127.0.0.1/search".into(), Some("http://127.0.0.1/search?limit=1".into())), refused));
        poll(&mut app, &ctx);
        assert!(app.ui.stac.error.is_none());
        assert!(matches!(&app.ui.stac.waiting, Some((Asked::Search(u, None), _)) if u == "http://127.0.0.1/search?limit=1"));
        // With no GET to try (a shape too long for an address), the refusal is shown.
        let refused: Answer = Slot::new(std::sync::Mutex::new(Some(Err("HTTP 405".to_string()))));
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search("http://127.0.0.1/search".into(), None), refused));
        poll(&mut app, &ctx);
        assert_eq!(app.ui.stac.error.as_deref(), Some("HTTP 405"));
        assert!(app.ui.stac.waiting.is_none());
    }

    #[test]
    fn a_post_search_with_a_next_link_says_more_match() {
        let ctx = egui::Context::default();
        let answer = |body: &str| -> Answer {
            Slot::new(std::sync::Mutex::new(Some(Ok(cache::Fetched {
                validators: Default::default(),
                bytes: body.as_bytes().to_vec(),
                origin: Origin::named("http://127.0.0.1/search"),
            }))))
        };
        // A POST `next` link has no address, so the parser gives none; the pane still says so.
        let post_next = r#"{"type":"FeatureCollection","features":[],"links":[{"rel":"next","method":"POST","href":"http://127.0.0.1/search","body":{"token":"x"}}]}"#;
        let mut app = RustGisApp::with_sample();
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search("http://127.0.0.1/search".into(), None), answer(post_next)));
        poll(&mut app, &ctx);
        let said = app.ui.stac.info.clone().unwrap_or_default();
        assert!(said.contains("more match"), "{said}");
        // No next link and no count: nothing more is claimed.
        let all = r#"{"type":"FeatureCollection","features":[],"links":[]}"#;
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search("http://127.0.0.1/search".into(), None), answer(all)));
        poll(&mut app, &ctx);
        let said = app.ui.stac.info.clone().unwrap_or_default();
        assert!(!said.contains("more match"), "{said}");
    }

    #[test]
    fn a_next_link_the_reach_refuses_is_said_rather_than_read_as_more_matches() {
        let ctx = egui::Context::default();
        // A public document's next page on the local network is dropped by the parser: the pane says
        // so, and does not ask the user to narrow a search whose next page it won't load.
        let page = r#"{"type":"FeatureCollection","features":[],"links":[{"rel":"next","href":"http://127.0.0.1/search?page=2"}]}"#;
        let answer: Answer = Slot::new(std::sync::Mutex::new(Some(Ok(cache::Fetched {
            validators: Default::default(),
            bytes: page.as_bytes().to_vec(),
            origin: Origin::named("https://example.com/search"),
        }))));
        let mut app = RustGisApp::with_sample();
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search("https://example.com/search".into(), None), answer));
        poll(&mut app, &ctx);
        let said = app.ui.stac.info.clone().unwrap_or_default();
        assert!(said.contains("refused"), "{said}");
        assert!(!said.contains("more match"), "{said}");
    }

    #[test]
    fn another_graphic_tool_stops_the_drawing_of_the_area() {
        let mut app = RustGisApp::with_sample();
        draw(&mut app, "polygon");
        assert_eq!(app.ui.stac.drawing, Some("polygon"));
        // The ribbon picks the line graphic: the polygon drawn next isn't the area's.
        app.run("tool.set", json!({"tool": "graphicLine"})).unwrap();
        stop_stale_drawing(&mut app);
        assert_eq!(app.ui.stac.drawing, None);
        let polygon = [Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0)];
        assert_eq!(take_drawn(&mut app, "polygon", &polygon), None);
        assert!(app.ui.stac.parts.is_empty());
    }

    /// Polls the pane until the area of a shape search has been made on its thread.
    fn wait_for_the_area(app: &mut RustGisApp) {
        let ctx = egui::Context::default();
        for _ in 0..500 {
            if app.ui.stac.preparing.is_none() {
                return;
            }
            poll_preparing(app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for area preparation
        }
        panic!("the search area was not made in five seconds");
    }

    #[test]
    fn a_shape_search_makes_its_area_off_the_frame_and_then_sends() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.api = "http://127.0.0.1:1/stac".into();
        app.ui.stac.collection = "c".into();
        app.ui.stac.parts.push(rectangle([7.0, 46.0, 8.0, 47.0]));
        find_items(&mut app);
        // The click returned with the area still being made, and nothing sent yet.
        assert!(app.ui.stac.preparing.is_some() && app.ui.stac.waiting.is_none() && app.ui.stac.error.is_none());
        // A second click while it is made does nothing.
        find_items(&mut app);
        wait_for_the_area(&mut app);
        assert!(app.ui.stac.waiting.is_some() || app.ui.stac.error.is_some(), "the search went out");
        assert_eq!(app.ui.stac.asked_area, Some([7.0, 46.0, 8.0, 47.0]));
        // A point has no extent a cube could use: the items' extent is used then, as before.
        app.ui.stac.waiting = None;
        app.ui.stac.parts = vec![Geometry::Point(Coord::new(7.5, 46.5))];
        find_items(&mut app);
        wait_for_the_area(&mut app);
        assert_eq!(app.ui.stac.asked_area, None);
        // Clear drops an area still being made.
        app.ui.stac.waiting = None;
        find_items(&mut app);
        clear_area(&mut app);
        assert!(app.ui.stac.preparing.is_none() && app.ui.stac.parts.is_empty());
    }

    #[test]
    fn the_sort_is_fixed_while_the_area_is_made_and_the_search_goes_out_with_it() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.api = "http://127.0.0.1:1/stac".into();
        app.ui.stac.collection = "c".into();
        app.ui.stac.sortby = "-datetime".into();
        app.ui.stac.parts.push(rectangle([7.0, 46.0, 8.0, 47.0]));
        assert!(!busy(&app.ui.stac), "nothing is under way before Find Items");
        find_items(&mut app);
        // The dialog is busy while the area is made: the Sort by dropdown is off then, as Find
        // Items is, so a pick can't show in it without being the one sent.
        assert!(app.ui.stac.preparing.is_some() && busy(&app.ui.stac));
        wait_for_the_area(&mut app);
        assert_eq!(app.ui.stac.asked_sort.as_deref(), Some("-datetime"));
        assert!(busy(&app.ui.stac) || app.ui.stac.error.is_some(), "the search is under way until it is answered");
    }

    #[test]
    fn a_line_or_polygon_across_the_dateline_is_refused_with_a_reason() {
        let mut app = RustGisApp::with_sample();
        draw(&mut app, "line");
        let across = [Coord::new(179.0, 0.0), Coord::new(181.0, 0.0)];
        assert_eq!(take_drawn(&mut app, "line", &across), Some(false));
        assert!(app.ui.stac.parts.is_empty());
        let said = app.ui.stac.error.clone().unwrap_or_default();
        assert!(said.contains("180°"), "{said}");
        // A polygon with a side over the meridian is refused too.
        app.ui.stac.error = None;
        draw(&mut app, "polygon");
        let polygon = [Coord::new(179.0, 0.0), Coord::new(179.0, 5.0), Coord::new(181.0, 5.0)];
        assert_eq!(take_drawn(&mut app, "polygon", &polygon), Some(false));
        // A line wholly on one side, or wholly on the next copy of the world, is taken.
        app.ui.stac.error = None;
        for line in [[Coord::new(10.0, 0.0), Coord::new(20.0, 0.0)], [Coord::new(190.0, 0.0), Coord::new(200.0, 0.0)]] {
            draw(&mut app, "line");
            assert_eq!(take_drawn(&mut app, "line", &line), Some(true), "{line:?}");
        }
        assert!(app.ui.stac.error.is_none());
    }

    #[test]
    fn a_box_dragged_across_the_dateline_is_two_boxes() {
        let (a, b) = (Coord::new(179.0, 10.0), Coord::new(181.0, 20.0));
        let Geometry::Polygon(two) = box_between(a, b) else { panic!("a polygon") };
        assert_eq!(two.len(), 2, "one box each side of the dateline");
        let xs = |p: &Vec<Vec<Coord>>| p.iter().flatten().map(|c| c.x).fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
        assert_eq!(xs(&two[0]), (179.0, 180.0));
        assert_eq!(xs(&two[1]), (-180.0, -179.0));
        // Dragged from the other side, or on a repeated copy of the world, it is the same.
        let Geometry::Polygon(again) = box_between(Coord::new(-181.0, 10.0), Coord::new(-179.0, 20.0)) else { panic!("a polygon") };
        assert_eq!(again.len(), 2, "-181 to -179 is 179 to 181 on the next copy of the world");
        assert_eq!(xs(&again[0]), (179.0, 180.0));
        assert_eq!(xs(&again[1]), (-180.0, -179.0));
    }

    #[test]
    fn a_box_within_the_world_stays_one_box_and_a_wide_one_is_the_globe() {
        let Geometry::Polygon(one) = box_between(Coord::new(10.0, 0.0), Coord::new(20.0, 5.0)) else { panic!("a polygon") };
        assert_eq!(one.len(), 1);
        let Geometry::Polygon(globe) = box_between(Coord::new(-200.0, -10.0), Coord::new(200.0, 10.0)) else { panic!("a polygon") };
        assert_eq!(globe.len(), 1);
        let xs: Vec<f64> = globe[0].iter().flatten().map(|c| c.x).collect();
        assert!(xs.iter().all(|x| (-180.0..=180.0).contains(x)), "{xs:?}");
    }

    #[test]
    fn an_api_a_document_named_is_not_one_the_user_named() {
        let mut app = RustGisApp::with_sample();
        assert!(!app.ui.stac.api_from_document);
        app.ui.stac.api_from_document = true;
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert!(!app.ui.stac.api_from_document, "picking an API is the user's choice");
    }

    #[test]
    fn stac_document_assets_and_links_enforce_public_reach() {
        let _turn = crate::fetching::turn();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, rustgis_engine::render::rustgis_tiles::address::Reach)>>> =
            std::sync::Arc::default();
        let log = seen.clone();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let clean = cache::split_download_limit(&url).0.split("#rustgis-range=").next().unwrap_or(&url).to_string();
            log.lock().unwrap().push((clean.clone(), ceiling));
            let origin = rustgis_engine::render::rustgis_tiles::address::Origin::named(&clean);
            done(Ok(cache::Fetched {
                validators: Default::default(),
                bytes: br#"{"type":"FeatureCollection","features":[]}"#.to_vec(),
                origin,
            }));
        });

        let mut app = RustGisApp::with_sample();
        let doc = "https://example.com/stac/item.json";
        for bad in [
            "http://127.0.0.1:8080/internal.geojson",
            "http://localhost:8080/internal.geojson",
            "http://169.254.169.254/latest/meta-data",
            "http://10.0.0.1/internal.tif",
        ] {
            let raw = json!({
                "type": "Feature",
                "id": "scene-1",
                "bbox": [0.0, 0.0, 1.0, 1.0],
                "properties": {"datetime": "2025-01-01T00:00:00Z"},
                "links": [{"rel": "self", "href": "http://127.0.0.1:8080/spoofed-self.json"}],
                "assets": {"data": {"href": bad, "type": "application/geo+json", "roles": ["data"]}}
            });
            app.ui.stac.error = None;
            landed_link(
                &mut app,
                doc,
                Ok(cache::Fetched { validators: Default::default(), bytes: raw.to_string().into_bytes(), origin: Origin::named(doc) }),
            );
            let err = app.ui.stac.error.as_deref().unwrap_or("");
            assert!(
                err.contains("local network") || err.contains("never fetched"),
                "{bad} must be refused by address policy when linked from {doc}, got: {err:?}"
            );
            assert!(app.ui.downloads.is_empty() && app.ui.cog_probes.is_empty(), "{bad} must not start a download or probe");
        }
        assert!(seen.lock().unwrap().is_empty(), "refused private asset links must never reach the transport");

        let public_item = json!({
            "type": "Feature",
            "id": "scene-ok",
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "properties": {"datetime": "2025-01-01T00:00:00Z"},
            "assets": {"data": {"href": "https://example.com/data/places.geojson", "type": "application/geo+json", "roles": ["data"]}}
        });
        app.ui.stac.error = None;
        landed_link(
            &mut app,
            doc,
            Ok(cache::Fetched { validators: Default::default(), bytes: public_item.to_string().into_bytes(), origin: Origin::named(doc) }),
        );
        assert_eq!(app.ui.stac.error, None);
        assert_eq!(app.ui.downloads.last().map(|d| d.params["from"].as_str()), Some(Some(doc)));
        assert_eq!(app.ui.downloads.last().and_then(|d| d.params["fromDocument"].as_bool()), Some(true));
        assert_eq!(
            seen.lock().unwrap().last().cloned(),
            Some(("https://example.com/data/places.geojson".into(), rustgis_engine::render::rustgis_tiles::address::Reach::Public))
        );
    }

    #[test]
    fn local_origin_stac_item_fetches_local_thumbnail_with_local_reach() {
        let _turn = crate::fetching::turn();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Reach)>>> = std::sync::Arc::default();
        let log = seen.clone();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let clean = cache::split_download_limit(&url).0.to_string();
            log.lock().unwrap().push((clean.clone(), ceiling));
            done(Ok(cache::Fetched { validators: Default::default(), bytes: vec![0x89, b'P', b'N', b'G'], origin: Origin::named(&clean) }));
        });

        let mut app = RustGisApp::with_sample();
        let local_doc = "http://localhost:8080/stac/item.json";
        let local_thumb = "http://localhost:8080/stac/preview.png";
        let raw = json!({
            "type": "Feature",
            "id": "local-scene",
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "properties": {"datetime": "2025-01-01T00:00:00Z"},
            "assets": {
                "thumbnail": {"href": local_thumb, "type": "image/png", "roles": ["thumbnail"]}
            }
        });
        let item = stac::parse_item_from_origin(raw.to_string().as_bytes(), &Origin::named(local_doc)).unwrap();
        assert_eq!(item.origin_reach, Reach::Local);
        app.ui.stac.api = "http://localhost:8080/stac".into();
        app.ui.stac.items = vec![item];
        want_thumbs(&mut app);
        assert!(matches!(app.ui.stac.thumbs.get(local_thumb), Some(Thumb::Loading(_))));
        assert_eq!(seen.lock().unwrap().as_slice(), &[(local_thumb.to_string(), Reach::Local)]);
    }

    #[test]
    fn local_stac_link_redirecting_to_public_host_rejects_local_assets() {
        let _turn = crate::fetching::turn();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Reach)>>> = std::sync::Arc::default();
        let log = seen.clone();
        let redirected_doc = "https://public-redirect.example/stac/item.json";
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            let clean = cache::split_download_limit(&url).0.to_string();
            log.lock().unwrap().push((clean.clone(), ceiling));
            let body = json!({
                "type": "Feature",
                "id": "redirected-scene",
                "bbox": [0.0, 0.0, 1.0, 1.0],
                "properties": {"datetime": "2025-01-01T00:00:00Z"},
                "assets": {
                    "data": {"href": "http://127.0.0.1:8080/internal.geojson", "type": "application/geo+json", "roles": ["data"]},
                    "thumbnail": {"href": "http://127.0.0.1:8080/preview.png", "type": "image/png", "roles": ["thumbnail"]}
                }
            });
            done(Ok(cache::Fetched {
                validators: Default::default(),
                bytes: body.to_string().into_bytes(),
                origin: Origin::named(redirected_doc),
            }));
        });

        let mut app = RustGisApp::with_sample();
        open_link(&mut app, "http://127.0.0.1:8080/stac-redirect").unwrap();
        poll(&mut app, &egui::Context::default());

        assert_eq!(seen.lock().unwrap().as_slice(), &[("http://127.0.0.1:8080/stac-redirect".to_string(), Reach::Local)]);
        assert_eq!(app.ui.stac.items.first().map(|i| i.origin_reach), Some(Reach::Public));
        assert_eq!(app.ui.stac.items.first().and_then(|i| i.origin.as_deref()), Some(redirected_doc));
        let err = app.ui.stac.error.as_deref().unwrap_or("");
        assert!(err.contains("local network"), "redirected public STAC item must reject loopback assets, got: {err:?}");
        assert!(app.ui.downloads.is_empty());

        seen.lock().unwrap().clear();
        want_thumbs(&mut app);
        assert!(matches!(app.ui.stac.thumbs.get("http://127.0.0.1:8080/preview.png"), Some(Thumb::Failed)));
        assert!(seen.lock().unwrap().is_empty(), "redirected public STAC item must not fetch loopback thumbnails");
    }

    #[test]
    fn static_catalog_walk_uses_user_reach_for_root_and_observed_reach_for_descendants() {
        let _turn = crate::fetching::turn();
        let seen: std::sync::Arc<std::sync::Mutex<Vec<(String, Reach)>>> = std::sync::Arc::default();

        // Case 1: User-selected internal hostname whose DNS resolves to a private IP (Reach::Local).
        // The initial root request uses Reach::Local, and once it lands with Reach::Local its local
        // child/item links also use Reach::Local.
        {
            let log = seen.clone();
            cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
                let clean = cache::split_download_limit(&url).0.to_string();
                log.lock().unwrap().push((clean.clone(), ceiling));
                let body = if clean.ends_with("/catalog.json") {
                    json!({
                        "type": "Catalog",
                        "id": "corp",
                        "links": [{"rel": "item", "href": "http://10.0.0.5/stac/item.json"}]
                    })
                } else {
                    json!({
                        "type": "Feature",
                        "id": "corp-item",
                        "bbox": [0.0, 0.0, 1.0, 1.0],
                        "properties": {"datetime": "2025-01-01T00:00:00Z"},
                        "assets": {"data": {"href": "http://10.0.0.5/stac/scene.geojson", "type": "application/geo+json"}}
                    })
                };
                let origin = Origin::connected(&clean, "10.0.0.5".parse().unwrap()).unwrap().narrow_reach(ceiling);
                done(Ok(cache::Fetched { validators: Default::default(), bytes: body.to_string().into_bytes(), origin }));
            });

            let mut app = RustGisApp::with_sample();
            app.ui.stac.api = "https://catalog.corp.example.com/catalog.json".into();
            app.ui.stac.use_view = false;
            app.ui.stac.max_cloud.clear();
            find_items(&mut app);
            let ctx = egui::Context::default();
            poll(&mut app, &ctx);
            poll(&mut app, &ctx);
            poll(&mut app, &ctx);

            assert_eq!(
                seen.lock().unwrap().as_slice(),
                &[
                    ("https://catalog.corp.example.com/catalog.json".into(), Reach::Local),
                    ("http://10.0.0.5/stac/item.json".into(), Reach::Local),
                ]
            );
            assert_eq!(app.ui.stac.items.len(), 1);
            assert_eq!(app.ui.stac.items[0].origin_reach, Reach::Local);
        }

        // Case 2: User-selected root resolves to a public peer (Reach::Public).
        // The initial root request still uses Reach::Local (user-named), and once it lands with
        // Reach::Public its descendant links switch to Reach::Public.
        seen.lock().unwrap().clear();
        {
            let log = seen.clone();
            cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
                let clean = cache::split_download_limit(&url).0.to_string();
                log.lock().unwrap().push((clean.clone(), ceiling));
                let body = if clean.ends_with("/catalog.json") {
                    json!({
                        "type": "Catalog",
                        "id": "pub",
                        "links": [{"rel": "item", "href": "https://public.example.com/stac/item.json"}]
                    })
                } else {
                    json!({
                        "type": "Feature",
                        "id": "pub-item",
                        "bbox": [0.0, 0.0, 1.0, 1.0],
                        "properties": {"datetime": "2025-01-01T00:00:00Z"},
                        "assets": {"data": {"href": "https://public.example.com/stac/scene.geojson", "type": "application/geo+json"}}
                    })
                };
                let origin = Origin::connected(&clean, "93.184.216.34".parse().unwrap()).unwrap().narrow_reach(ceiling);
                done(Ok(cache::Fetched { validators: Default::default(), bytes: body.to_string().into_bytes(), origin }));
            });

            let mut app = RustGisApp::with_sample();
            app.ui.stac.api = "https://public.example.com/catalog.json".into();
            app.ui.stac.use_view = false;
            app.ui.stac.max_cloud.clear();
            find_items(&mut app);
            let ctx = egui::Context::default();
            poll(&mut app, &ctx);
            poll(&mut app, &ctx);
            poll(&mut app, &ctx);

            assert_eq!(
                seen.lock().unwrap().as_slice(),
                &[
                    ("https://public.example.com/catalog.json".into(), Reach::Local),
                    ("https://public.example.com/stac/item.json".into(), Reach::Public),
                ]
            );
            assert_eq!(app.ui.stac.items.len(), 1);
            assert_eq!(app.ui.stac.items[0].origin_reach, Reach::Public);
        }
    }
    #[test]
    fn a_refused_next_link_is_reported_without_claiming_more_match() {
        let mut app = RustGisApp::with_sample();
        let body =
            br#"{"type":"FeatureCollection","features":[],"numberMatched":100,"links":[{"rel":"next","href":"http://127.0.0.1/private"}]}"#;
        let answer = Slot::new(std::sync::Mutex::new(Some(Ok(cache::Fetched {
            validators: Default::default(),
            bytes: body.to_vec(),
            origin: Origin::named("https://public.example/search"),
        }))));
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Search("http://127.0.0.1/start".into(), None), answer));
        poll(&mut app, &egui::Context::default());
        let said = app.ui.stac.info.as_deref().unwrap();
        assert!(said.contains("next page link was refused"), "{said}");
        assert!(!said.contains("more match") && !said.contains("narrow the search"), "{said}");
    }
    #[test]
    fn observed_local_hostname_assets_reach_the_downloader() {
        let _turn = crate::fetching::turn();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        cache::set_fetcher_with_origin(move |url, ceiling, done, _| {
            log.lock().unwrap().push((url, ceiling));
            done(Err("fixture stops after admission".into()));
        });
        let mut app = RustGisApp::with_sample();
        let raw = json!({"type":"Feature","id":"intranet","geometry":null,"properties":{},"assets":{
            "data":{"href":"http://10.0.0.5/scene.geojson","type":"application/geo+json","roles":["data"]}
        }});
        let origin = Origin::connected("https://catalog.corp.example/item.json", "10.0.0.5".parse().unwrap()).unwrap();
        let item = stac::parse_item_from_origin(raw.to_string().as_bytes(), &origin).unwrap();
        add_item_asset(&mut app, &item, None);
        assert!(app.ui.stac.error.is_none(), "{:?}", app.ui.stac.error);
        assert!(seen.lock().unwrap().iter().any(|(url, reach)| url.contains("10.0.0.5/scene.geojson") && *reach == Reach::Local));
    }

    #[test]
    fn walk_notices_report_skipped_links_once_and_clean_walks_stay_quiet() {
        for skipped in [false, true] {
            let mut app = RustGisApp::with_sample();
            let links = if skipped {
                json!([
                    {"rel":"child","href":"ftp://files.example/catalog.json"}, {"rel":"item","href":""}
                ])
            } else {
                json!([])
            };
            let body = json!({"type":"Catalog","id":"test","links":links}).to_string();
            let mut walk = catalog::Walk::new("https://public.example/catalog.json", catalog::Filter::default(), 50);
            let url = walk.next_url().unwrap();
            walk.land(&url, Ok(body.into_bytes()));
            app.ui.stac.walk = Some((walk, Vec::new(), app.session.opened));
            let mark = app.session.notice_mark();
            let ctx = egui::Context::default();
            poll_walk(&mut app, &ctx);
            assert_eq!(app.session.notices_since(mark).len(), usize::from(skipped));
            if skipped {
                assert!(app.session.notices_since(mark)[0].text.contains("2 catalog links were left out"));
                assert_eq!(app.session.notices_since(mark)[0].loss(), Some(LossCode::DroppedCatalogLink));
                assert!(app.ui.stac.info.as_deref().unwrap().contains("2 catalog links were skipped"));
            }
            let mark = app.session.notice_mark();
            poll_walk(&mut app, &ctx);
            assert!(app.session.notices_since(mark).is_empty());
        }
    }
    #[test]
    fn catalog_child_notices_count_refusals_and_stay_quiet_for_clean_documents() {
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        for (href, refused) in [("http://10.0.0.5/catalog.json", true), ("https://public.example/child.json", false)] {
            let body = json!({"type":"Catalog","id":"test","links":[{"rel":"child","href":href}]});
            let answer = Slot::new(std::sync::Mutex::new(Some(Ok(cache::Fetched {
                validators: Default::default(),
                bytes: body.to_string().into_bytes(),
                origin: Origin::named("https://public.example/catalog.json"),
            }))));
            let mark = app.session.notice_mark();
            app.ui.stac.waiting_opened = app.session.opened;
            app.ui.stac.waiting = Some((Asked::Children("https://public.example/catalog.json".into()), answer));
            poll(&mut app, &ctx);
            let notices = app.session.notices_since(mark);
            assert_eq!(notices.len(), usize::from(refused));
            if refused {
                assert!(notices[0].text.contains("1 catalog link was refused"), "{}", notices[0].text);
            }
        }
    }

    #[test]
    fn preview_notices_report_refused_links_once_and_allow_local_documents() {
        let _turn = crate::fetching::turn();
        cache::set_fetcher(|_, done| done(Err("fixture stops after admission".into())));
        for (from, refused) in [("https://public.example/item.json", true), ("http://localhost/item.json", false)] {
            let mut app = RustGisApp::with_sample();
            let body = json!({"type":"Feature","id":"test","properties":{},"assets":{
                "thumbnail":{"href":"http://10.0.0.5/preview.png","type":"image/png","roles":["thumbnail"]}
            }});
            app.ui.stac.items = vec![stac::parse_item_from_origin(body.to_string().as_bytes(), &Origin::named(from)).unwrap()];
            let mark = app.session.notice_mark();
            want_thumbs(&mut app);
            let notices = app.session.notices_since(mark);
            assert_eq!(notices.len(), usize::from(refused));
            if refused {
                assert!(notices[0].text.contains("1 preview links were refused"));
            }
            let mark = app.session.notice_mark();
            want_thumbs(&mut app);
            assert!(app.session.notices_since(mark).is_empty());
        }
    }
    #[test]
    fn partial_catalog_children_remain_visible_with_counted_limit_and_reach_notices() {
        let mut app = RustGisApp::with_sample();
        let mut links: Vec<_> = (0..2001).map(|i| json!({"rel":"child","href":format!("https://public.example/{i}.json")})).collect();
        links.push(json!({"rel":"child","href":"http://10.0.0.5/private.json"}));
        links.push(json!({"rel":"child","href":"ftp://files.example/catalog.json"}));
        let text = json!({"type":"Catalog","id":"test","links":links}).to_string();
        let from = "https://public.example/catalog.json";
        let answer = Slot::new(std::sync::Mutex::new(Some(Ok(cache::Fetched {
            validators: Default::default(),
            bytes: text.into_bytes(),
            origin: Origin::named(from),
        }))));
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Children(from.into()), answer));
        let mark = app.session.notice_mark();
        poll(&mut app, &egui::Context::default());
        assert!(app.ui.stac.error.is_none());
        assert_eq!(app.ui.stac.children.len(), 2000);
        let notices = app.session.notices_since(mark);
        assert_eq!(notices.len(), 3);
        for (text, code) in [
            ("1 catalog link was refused", LossCode::DroppedCatalogLink),
            ("1 catalog link was left out because its address", LossCode::DroppedCatalogLink),
            ("1 catalog link was left out because the listing limit was reached", LossCode::DroppedOverLimit),
        ] {
            assert!(notices.iter().any(|n| n.text.contains(text) && n.loss() == Some(code)), "{text}");
        }
    }

    /// A public item, as a search of `https://stac.example/api` found it: with its own address when `own`.
    fn json_test_item(own: bool) -> Item {
        let mut raw = json!({
            "type": "Feature", "id": "scene-1", "collection": "c", "bbox": [0.0, 0.0, 1.0, 1.0],
            "properties": {"datetime": "2025-01-01T00:00:00Z"},
            "assets": {"visual": {"href": "https://stac.example/a.tif", "type": "image/tiff; application=geotiff; profile=cloud-optimized"}},
        });
        if own {
            raw["links"] = json!([{"rel": "self", "href": "https://stac.example/api/collections/c/items/scene-1"}]);
        }
        let item = stac::parse_item_from_origin(raw.to_string().as_bytes(), &Origin::named("https://stac.example/api/search")).unwrap();
        assert_eq!(item.origin_reach, Reach::Public);
        item
    }

    #[test]
    fn an_items_json_is_pretty_cut_on_a_character_boundary_and_not_json_is_refused() {
        let (text, drawn, _) = raw_text(br#"{"a":1}"#).unwrap();
        assert!(drawn == text.len() && text.contains("\"a\": 1"));
        assert_eq!(raw_note(&text, drawn, None), None, "a whole document has no note");
        // More than the pane draws: cut where a character ends, and said, with Copy taking it all.
        let long = json!({"k": "é".repeat(JSON_SHOWN_BYTES)});
        let (text, drawn, _) = raw_text(long.to_string().as_bytes()).unwrap();
        assert!(drawn < text.len() && drawn <= JSON_SHOWN_BYTES && text.is_char_boundary(drawn));
        let note = raw_note(&text, drawn, Some("why.".into())).unwrap();
        assert!(note.starts_with("why.") && note.contains("Showing the first"), "{note}");
        assert!(raw_text(b"<html>not a document</html>").unwrap_err().contains("not JSON"));
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        let said = raw_text(deep.as_bytes()).unwrap_err();
        assert!(said.contains("nested too deeply") && !said.contains("not JSON"), "{said}");
    }

    #[test]
    fn json_without_an_own_address_shows_what_was_read_and_says_so_without_a_request() {
        let _turn = crate::fetching::turn();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        cache::set_fetcher(move |_, _| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let mut app = RustGisApp::with_sample();
        app.ui.stac.items = vec![json_test_item(false)];
        start_json(&mut app, 0);
        let Some(JsonView { raw: Raw::Shown { text, note, .. }, .. }) = &app.ui.stac.json else { panic!("shown at once") };
        assert!(text.contains("scene-1"));
        assert!(note.as_deref().unwrap_or("").contains("no address of its own"), "{note:?}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
        // An address too long to keep is said to be too long, not missing.
        app.ui.stac.items[0].url_too_long = true;
        start_json(&mut app, 0);
        let Some(JsonView { raw: Raw::Shown { note, .. }, .. }) = &app.ui.stac.json else { panic!("shown at once") };
        assert!(
            note.as_deref().unwrap_or("").contains("too long to read") && !note.as_deref().unwrap_or("").contains("no address"),
            "{note:?}"
        );
    }

    #[test]
    fn json_reads_the_items_own_document_and_a_failed_read_falls_back_with_the_reason() {
        let _turn = crate::fetching::turn();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        let own = "https://stac.example/api/collections/c/items/scene-1";
        cache::set_fetcher(move |url, done| {
            log.lock().unwrap().push(url.clone());
            // What RustGIS drops from an item: its links, here, past the self link.
            let doc = json!({"type": "Feature", "id": "scene-1", "links": [{"rel": "alternate", "href": "https://stac.example/page"}]});
            done(Ok(doc.to_string().into_bytes()));
        });
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        app.ui.stac.items = vec![json_test_item(true)];
        start_json(&mut app, 0);
        assert!(matches!(app.ui.stac.json, Some(JsonView { raw: Raw::Loading(_), .. })));
        poll_json(&mut app, &ctx);
        let Some(JsonView { raw: Raw::Shown { text, note, .. }, .. }) = &app.ui.stac.json else { panic!("landed") };
        assert!(text.contains("\"alternate\""), "the catalog's own document, not the trimmed copy: {text}");
        assert_eq!(note, &None);
        let asked = seen.lock().unwrap().clone();
        assert!(asked.len() == 1 && asked[0].ends_with(own), "{asked:?}");

        // A read that fails (or isn't JSON) shows what RustGIS has, and why.
        for failure in [Err("the server said no".to_string()), Ok(b"<html></html>".to_vec())] {
            let said = failure.clone();
            cache::set_fetcher(move |_, done| done(said.clone()));
            start_json(&mut app, 0);
            poll_json(&mut app, &ctx);
            let Some(JsonView { raw: Raw::Shown { text, note, .. }, .. }) = &app.ui.stac.json else { panic!("landed") };
            assert!(text.contains("scene-1") && !text.contains("alternate"));
            let note = note.as_deref().unwrap_or("");
            assert!(note.contains("was not read") && note.contains("what RustGIS read"), "{note}");
        }
    }

    #[test]
    fn details_opens_the_formatted_page_of_the_items_own_document_and_the_json_tab_shows_its_text() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        cache::set_fetcher(|_, done| {
            // More properties than the page draws, and a link RustGIS drops from an item.
            let props: serde_json::Map<String, serde_json::Value> = (0..250).map(|n| (format!("p{n:03}"), json!(n))).collect();
            let doc = json!({
                "type": "Feature", "id": "scene-1", "collection": "c", "properties": props,
                "links": [{"rel": "alternate", "href": "https://stac.example/page"}],
            });
            done(Ok(doc.to_string().into_bytes()));
        });
        let mut app = RustGisApp::with_sample();
        app.ui.stac.chosen = vec![String::new()];
        app.ui.stac.items = vec![json_test_item(true)];
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(|ui, app: &mut RustGisApp| results(app, ui), app);
        h.step();
        assert!(h.query_by_label("Formatted").is_none(), "nothing is read until Details is opened");
        h.get_by_label("Details").click();
        h.step();
        let ctx = h.ctx.clone();
        poll_json(h.state_mut(), &ctx);
        h.step();
        h.step();
        h.get_by_label("alternate");
        h.get_by_label("50 more are not shown: see JSON");
        assert!(h.state().ui.stac.json.as_ref().is_some_and(|j| !j.text_tab));
        h.get_by_label("JSON").click();
        h.step();
        assert!(h.state().ui.stac.json.as_ref().is_some_and(|j| j.text_tab));
        h.step();
        h.get_by_label("Copy JSON");
    }

    #[test]
    fn an_assets_row_adds_it_to_the_map_and_offers_a_download_only_for_a_web_address() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        cache::set_fetcher(|_, done| {
            let doc = json!({
                "type": "Feature", "id": "scene-1", "collection": "c",
                "assets": {
                    "visual": {"href": "https://stac.example/a.tif", "type": "image/tiff"},
                    "bucket": {"href": "s3://stac-bucket/b.tif"},
                },
            });
            done(Ok(doc.to_string().into_bytes()));
        });
        let mut app = RustGisApp::with_sample();
        app.ui.stac.chosen = vec![String::new()];
        app.ui.stac.items = vec![json_test_item(true)];
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(|ui, app: &mut RustGisApp| results(app, ui), app);
        h.step();
        h.get_by_label("Details").click();
        h.step();
        let ctx = h.ctx.clone();
        poll_json(h.state_mut(), &ctx);
        h.step();
        h.step();
        // Both assets can be added and copied; only the https one is a download link.
        assert_eq!(h.get_all_by_label("Add to map").count(), 2);
        assert_eq!(h.get_all_by_label("Copy link").count(), 2);
        assert_eq!(h.get_all_by_label("Download").count(), 1);
        // The document's keys come out in order: bucket, then visual.
        let visual = h.get_all_by_label("Add to map").nth(1).unwrap();
        visual.click();
        h.step();
        h.step();
        let said = h.state().ui.stac.error.clone();
        assert!(said.is_none(), "{said:?}");
        // The https asset was read (the s3 one wasn't asked for).
        let notices = h.state().session.notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        assert!(notices.iter().any(|n| n.contains("Reading https://stac.example/a.tif")), "{notices:?}");
    }

    /// The asset rows are made once as the document lands: a relative address resolved against
    /// where it was read, and the Planetary Computer's Azure file, which needs signing, offered to the map but not as a download.
    #[test]
    fn a_landed_documents_asset_rows_are_resolved_once() {
        let item = json_test_item(true);
        let doc = json!({
            "type": "Feature", "id": "scene-1", "collection": "c",
            "assets": {
                "relative": {"href": "./b.tif", "title": "B"},
                "signed": {"href": "https://acct.blob.core.windows.net/c/a.tif"},
            },
        });
        let base = "https://stac.example/api/collections/c/items/scene-1";
        let rows = asset_rows(&doc, Some((base, Reach::Public)), &item);
        assert_eq!(rows.len(), 2);
        let relative = &rows[0];
        assert_eq!(relative.key, "relative");
        assert_eq!(relative.detail, "B");
        assert_eq!(relative.href.as_deref(), Some("https://stac.example/api/collections/c/items/b.tif"));
        assert_eq!(relative.web, relative.href);
        assert_eq!(relative.cut, relative.href);
        let signed = &rows[1];
        assert_eq!(signed.href.as_deref(), Some("https://acct.blob.core.windows.net/c/a.tif"));
        assert_eq!(signed.web, signed.href, "another API's Azure file reads as it is: a download link");
        // The Planetary Computer's own needs signing first (#3752).
        let pc = format!("{}/collections/c/items/scene-1", stac::PLANETARY_COMPUTER);
        let rows = asset_rows(&doc, Some((&pc, Reach::Public)), &item);
        assert_eq!(rows[1].href.as_deref(), Some("https://acct.blob.core.windows.net/c/a.tif"));
        assert_eq!(rows[1].web, None, "it needs signing first");
        // A document with no assets has no rows.
        assert!(asset_rows(&json!({"type": "Feature"}), None, &item).is_empty());
    }

    #[test]
    fn one_row_more_is_said_in_the_singular() {
        assert_eq!(more_not_shown(1), "1 more is not shown: see JSON");
        assert_eq!(more_not_shown(50), "50 more are not shown: see JSON");
    }

    #[test]
    fn a_document_that_is_not_this_item_or_is_over_the_cap_falls_back_with_the_reason() {
        let _turn = crate::fetching::turn();
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        app.ui.stac.items = vec![json_test_item(true)];
        // Another item, a collection, and a document with no id: none is this item's own.
        for (doc, said) in [
            (json!({"type": "Feature", "id": "other"}), "not this item (other)"),
            (json!({"type": "Collection", "id": "scene-1"}), "not a single item"),
            (json!({"type": "Feature"}), "it has no id"),
            (json!({"type": "Feature", "id": "scene-1", "collection": "elsewhere"}), "another collection (elsewhere)"),
        ] {
            cache::set_fetcher(move |_, done| done(Ok(doc.to_string().into_bytes())));
            start_json(&mut app, 0);
            poll_json(&mut app, &ctx);
            let Some(JsonView { raw: Raw::Shown { note, source, .. }, .. }) = &app.ui.stac.json else { panic!("landed") };
            let note = note.as_deref().unwrap_or("");
            assert!(note.contains(said) && source.is_none(), "{note}");
        }
        // More than the cap: said, and the trimmed copy shown, not the document.
        cache::set_fetcher(|_, done| done(Ok(vec![b' '; DOCUMENT_BYTES + 1])));
        start_json(&mut app, 0);
        poll_json(&mut app, &ctx);
        let Some(JsonView { raw: Raw::Shown { note, source, .. }, .. }) = &app.ui.stac.json else { panic!("landed") };
        assert!(note.as_deref().unwrap_or("").contains("larger than 4 MB") && source.is_none(), "{note:?}");
    }

    #[test]
    fn whole_numbers_too_large_for_an_integer_are_counted() {
        let doc = br#"{"a": 12345678901234567890123, "b": [9223372036854775807, -9223372036854775808, 18446744073709551615],
            "c": 1.5e300, "d": "99999999999999999999999", "e": -123456789012345678901234, "f": 0}"#;
        assert_eq!(rounded_numbers(doc), 2, "only whole numbers outside i64 and u64 count");
        assert_eq!(rounded_numbers(br#"{"a": 1, "b": "text \" 99999999999999999999999"}"#), 0);
        // A decimal is one token: its fraction digits are not a whole number of their own, and
        // it counts only when it has more digits than an f64 keeps.
        assert_eq!(rounded_numbers(b"[0.5, 1.5e300, 0.1000000000000000000, 123456789.12345]"), 0);
        assert_eq!(rounded_numbers(b"[0.12345678901234567890123, 0.1234567890123456]"), 2);
        assert_eq!(rounded_numbers(b"[0.123456789012345]"), 0, "15 digits are kept");
        assert_eq!(rounded_numbers(b"[1e-400, 0.0, 0e5, 0.000]"), 1, "only the nonzero number that reads as zero counts");
        // A subnormal keeps fewer digits than were written; the smallest normals don't.
        assert!(is_rounded("1.2345e-320"));
        assert!(is_rounded("-1.2345e-320"));
        assert!(is_rounded("1e-400"));
        assert!(!is_rounded("2.3e-308"));
        assert!(!is_rounded("0.0"));
        assert_eq!(rounded_numbers(b"[0.1000000000000000055511151231257827, 1.2345678901234567890e5]"), 2);
        // Valid JSON with a number no float holds is named, not called "not JSON".
        let err = raw_text(br#"{"a": 1e400}"#).unwrap_err();
        assert!(err.contains("too large to read") && !err.contains("not JSON"), "{err}");
    }

    #[test]
    fn a_document_that_grows_when_laid_out_is_refused_instead_of_printed() {
        // Nested arrays of zeros are small as written and huge once each element has its own line.
        let depth = 60;
        let leaf = format!("[{}]", ["0"; 200].join(","));
        let mut text = leaf;
        for _ in 0..depth {
            text = format!("[{}]", [text.as_str(); 2].join(","));
            if text.len() > 1 << 20 {
                break;
            }
        }
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let err = pretty_within(&value, 1 << 20).unwrap_err();
        assert!(err.contains("more than 1 MB"), "{err}");
        let small = serde_json::json!({"id": "a", "n": [1, 2]});
        assert!(pretty_within(&small, 1 << 20).unwrap().contains("\"id\": \"a\""));
    }

    #[test]
    fn a_value_is_cut_at_a_line_without_printing_all_of_it() {
        let line = SHORT_VALUE_CHARS;
        let exact = "é".repeat(line);
        assert_eq!(short_value(&json!(exact)), exact, "a value that fits is shown as it is");
        assert_eq!(short_value(&json!(format!("{exact}x"))), format!("{exact}…"));
        // A nested value far larger than the line: a line of it, and the cut said.
        let big = json!({"k": (0..100_000).collect::<Vec<u32>>()});
        let short = short_value(&big);
        assert!(short.chars().count() == line + 1 && short.ends_with('…') && short.starts_with("{\"k\":[0,1,2"), "{short}");
        assert_eq!(short_value(&json!([1, 2])), "[1,2]");
    }

    #[test]
    fn an_assets_address_from_a_document_is_held_to_the_documents_reach_and_a_relative_one_is_named() {
        let item = json_test_item(true);
        let public = Some(("https://stac.example/api/items/scene-1", Reach::Public));
        assert!(document_asset_allowed(&item, "k", "https://stac.example/a.tif", public).is_ok());
        // A document read from the public web may not point at the user's own machine.
        for local in ["http://localhost/a.tif", "http://127.0.0.1:8080/a.tif", "http://192.168.1.5/a.tif"] {
            assert!(document_asset_allowed(&item, "k", local, public).is_err(), "{local}");
        }
        let said = document_asset_allowed(&item, "k", "./extra.tif", public).unwrap_err();
        assert!(said.contains("relative address"), "{said}");
        let said = document_asset_allowed(&item, "k", "ftp://x/a.tif", public).unwrap_err();
        assert!(said.contains("a ftp:// address"), "{said}");
        for (href, named) in [("data:text/plain;base64,AAAA", "a data: address"), ("mailto:a@b.c", "a mailto: address")] {
            let said = document_asset_allowed(&item, "k", href, public).unwrap_err();
            assert!(said.contains(named) && !said.contains("relative"), "{said}");
        }
    }

    #[test]
    fn an_asset_added_as_details_closes_keeps_the_documents_reach() {
        let item = json_test_item(true);
        let mut app = RustGisApp::with_sample();
        // The document was public; the view that held it is gone (Details closed this frame).
        assert!(document_source(&app).is_none());
        let public = Some(("https://stac.example/api/items/scene-1".to_string(), Reach::Public));
        add_document_asset(&mut app, &item, "k", "http://127.0.0.1:8080/a.tif", public);
        assert!(app.ui.stac.error.is_some(), "a loopback address from a public document is refused");
    }
    #[test]
    fn an_assets_row_acts_on_the_address_the_documents_row_shows_even_when_the_search_item_has_none() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        cache::set_fetcher(|_, done| {
            // `extra` is only in the document (a relative address); `visual` is at another
            // address than the search item gave it.
            let doc = json!({
                "type": "Feature", "id": "scene-1", "collection": "c",
                "assets": {
                    "extra": {"href": "./extra.tif", "type": "image/tiff"},
                    "visual": {"href": "https://stac.example/doc/visual.tif", "type": "image/tiff"},
                },
            });
            done(Ok(doc.to_string().into_bytes()));
        });
        let mut app = RustGisApp::with_sample();
        app.ui.stac.chosen = vec![String::new()];
        app.ui.stac.items = vec![json_test_item(true)];
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 900.0))
            .build_ui_state(|ui, app: &mut RustGisApp| results(app, ui), app);
        h.step();
        h.get_by_label("Details").click();
        h.step();
        let ctx = h.ctx.clone();
        poll_json(h.state_mut(), &ctx);
        h.step();
        h.step();
        // Both rows offer a download, though the search item has no `extra` asset.
        assert_eq!(h.get_all_by_label("Download").count(), 2);
        // The keys come out in order: extra, then visual.
        h.get_all_by_label("Add to map").next().unwrap().click();
        h.step();
        h.step();
        h.get_all_by_label("Add to map").nth(1).unwrap().click();
        h.step();
        h.step();
        let said = h.state().ui.stac.error.clone();
        assert!(said.is_none(), "{said:?}");
        let notices = h.state().session.notices.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        let read = |url: &str| notices.iter().any(|n| n.contains(&format!("Reading {url}")));
        assert!(read("https://stac.example/api/collections/c/items/extra.tif"), "{notices:?}");
        assert!(read("https://stac.example/doc/visual.tif"), "{notices:?}");
        assert!(!read("https://stac.example/a.tif"), "the search item's address was used: {notices:?}");
    }

    /// A pending STAC catalog listing asked before `project.new` is discarded instead of landing
    /// in the new project's panel and notices (#2643).
    #[test]
    fn stac_listing_from_previous_project_is_dropped_on_project_switch() {
        let mut app = RustGisApp::with_sample();
        let slot = Slot::default();
        let body = json!({"collections": [{"id": "c1", "title": "Collection One"}]}).to_string().into_bytes();
        *slot.lock().unwrap() = Some(Ok(cache::Fetched {
            bytes: body,
            validators: Default::default(),
            origin: Origin::named("https://stac.example/collections"),
        }));
        app.ui.stac.waiting_opened = app.session.opened;
        app.ui.stac.waiting = Some((Asked::Collections("https://stac.example".into()), slot));
        app.session.run("project.new", &json!({})).unwrap();
        let ctx = egui::Context::default();
        poll(&mut app, &ctx);
        assert!(app.ui.stac.waiting.is_none());
        assert!(app.ui.stac.collections.is_empty(), "stale listing must not populate the new project's STAC panel");
    }

    /// A listing says the collections without an id and those past its limit and those the
    /// server didn't send, and a whole one nothing (#6560).
    #[test]
    fn a_stac_listing_says_the_collections_it_leaves_out() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        let next = json!([{"rel": "next", "href": "https://stac.example/collections?page=2"}]);
        let (unnamed_code, limit) = (Some(LossCode::DroppedCollection), Some(LossCode::DroppedOverLimit));
        for (count, unnamed, rest, expected) in [
            (0, 0, json!({}), vec![]),
            (2000, 0, json!({"numberMatched": 2000}), vec![]),
            (
                2001,
                1,
                json!({}),
                vec![
                    ("1 collection was left out because it has no id", unnamed_code),
                    ("1 collection was left out because the listing limit was reached", limit),
                ],
            ),
            (
                2500,
                2,
                json!({}),
                vec![
                    ("2 collections were left out because they have no id", unnamed_code),
                    ("500 collections were left out because the listing limit was reached", limit),
                ],
            ),
            (
                10,
                0,
                json!({"numberMatched": 443, "links": next}),
                vec![("433 collections were left out because the server sent only the first page of its list", limit)],
            ),
            (
                10,
                0,
                json!({"numberMatched": 11}),
                vec![("1 collection was left out because the server sent only the first page of its list", limit)],
            ),
            (
                20,
                0,
                json!({"links": next}),
                vec![(
                    "Some collections were left out because the server sent only the first page of its list, without saying how many there are",
                    limit,
                )],
            ),
        ] {
            let mut entries: Vec<_> = (0..count).map(|i| json!({"id": format!("c{i}")})).collect();
            entries.extend(vec![json!({"title": "no id"}); unnamed]);
            let mut answer = rest.clone();
            answer["collections"] = json!(entries);
            let answer = answer.to_string().into_bytes();
            // The map asks for its basemap too.
            cache::set_fetcher(move |url, done| {
                done(if url.contains("stac.example/collections") { Ok(answer.clone()) } else { Err("not in this test".into()) });
            });
            let mut app = RustGisApp::with_sample();
            app.run("ui.dialog", json!({"name": "stac"})).unwrap();
            app.ui.stac.api = "https://stac.example".into();
            let mark = app.session.notice_mark();
            // The pane's boxes for the API and the collection have no name of their own.
            let mut h = egui_kittest::Harness::builder()
                .with_accessibility_check(false)
                .with_size(egui::vec2(1200.0, 900.0))
                .with_max_steps(64)
                .build_ui_state(
                    |ui, app: &mut RustGisApp| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    },
                    app,
                );
            h.run_steps(6);
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Collections").click();
            h.run_steps(4);
            let app = h.state();
            assert_eq!(app.ui.stac.collections.len(), count.min(2000));
            let notices = app.session.notices_since(mark);
            let said: Vec<_> = notices.iter().filter(|n| n.text.contains("collection")).map(|n| (n.text.to_string(), n.loss())).collect();
            let expected: Vec<_> = expected.into_iter().map(|(text, code)| (text.to_string(), code)).collect();
            assert_eq!(said, expected, "{count} {unnamed} {rest}");
        }
    }

    /// Static-catalog walks and search-area preparations from a previous project are dropped on
    /// `project.new` instead of populating or starting searches in the replacement project (#2643).
    #[test]
    fn stac_walk_and_preparing_from_previous_project_are_dropped_on_project_switch() {
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        let old_opened = app.session.opened;
        // Finished static catalog walk ready to land items.
        let item_json = json!({
            "type": "Feature",
            "id": "old-item",
            "bbox": [0.0, 0.0, 1.0, 1.0],
            "geometry": {"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]]},
            "properties": {"datetime": "2024-01-01T00:00:00Z"},
            "assets": {}
        })
        .to_string();
        let cat_json =
            json!({"type": "Catalog", "id": "cat", "links": [{"rel": "item", "href": "https://public.example/item.json"}]}).to_string();
        let mut walk = catalog::Walk::new("https://public.example/catalog.json", catalog::Filter::default(), 10);
        let root_url = walk.next_url().unwrap();
        walk.land(&root_url, Ok(cat_json.into_bytes()));
        let item_url = walk.next_url().unwrap();
        walk.land(&item_url, Ok(item_json.into_bytes()));
        app.ui.stac.walk = Some((walk, Vec::new(), old_opened));
        // Prepared search area ready to send a search on the same API.
        let prep_slot: Slot<Result<Option<Prepared>, String>> = Slot::default();
        *prep_slot.lock().unwrap() = Some(Ok(None));
        app.ui.stac.preparing =
            Some(Preparing { slot: prep_slot, params: json!({}), is_static: false, api: app.ui.stac.api.clone(), opened: old_opened });
        app.session.run("project.new", &json!({})).unwrap();
        poll(&mut app, &ctx);
        assert!(app.ui.stac.walk.is_none(), "stale walk must be dropped");
        assert!(app.ui.stac.items.is_empty(), "stale walk items must not populate new project");
        assert!(app.ui.stac.preparing.is_none(), "stale preparing search must be dropped");
        assert!(app.ui.stac.error.is_none(), "stale preparing error must not surface in new project");
        assert!(app.ui.stac.waiting.is_none(), "stale preparing must not launch a new search");
    }

    /// A time series asked for before the dialog was set up for another service says nothing of
    /// what it added in that one, in whichever order the two land; a failure is still said.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cube_asked_for_in_an_earlier_setup_is_not_this_ones() {
        let added = |n: u64| crate::Landed::Ran(Ok(serde_json::json!({"layers": n, "dates": 2})));
        let mut app = RustGisApp::with_sample();
        open_preset(&mut app, Some(Preset::Planet), &serde_json::json!({})).unwrap();
        let earlier = app.ui.stac.setup;
        open_preset(&mut app, Some(Preset::Vantor), &serde_json::json!({})).unwrap();
        let now = app.ui.stac.setup;
        app.ui.stac.info = None;
        cube_landed(&mut app, earlier, added(7));
        assert_eq!(app.ui.stac.info, None);
        cube_landed(&mut app, now, added(3));
        assert!(app.ui.stac.info.as_deref().is_some_and(|i| i.starts_with('3')), "{:?}", app.ui.stac.info);
        // Another API picked or typed in the same dialog is another setup too.
        switch_api(&mut app.ui.stac, "https://example.org/stac/v1");
        assert_eq!(app.ui.stac.info, None);
        cube_landed(&mut app, now, added(7));
        assert_eq!(app.ui.stac.info, None);
        cube_landed(&mut app, earlier, crate::Landed::Ran(Err("a.tif: no answer".into())));
        assert_eq!(app.ui.stac.error.as_deref(), Some("a.tif: no answer"));
    }
}
