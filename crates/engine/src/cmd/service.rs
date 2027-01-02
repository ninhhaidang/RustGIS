//! Web map and feature services: connect to a WMS, WMTS, WFS, WCS, OGC API Features or ArcGIS
//! REST service, list what it offers (from its capabilities), and add a layer — map layers as
//! tile layers, feature types and collections as data downloaded as GeoJSON (an ArcGIS layer in
//! protocol buffer pages when it lists them; the whole layer, or the features crossing an area),
//! coverages as rasters
//! (a GeoTIFF of the view from GetCoverage). And search a catalogue (CSW) for records and the
//! services and files they link to.
//!
//! The app fetches the capabilities and features in the background and passes the capabilities
//! here as `"text"`; the command line, MCP and the desktop assistant let these commands fetch
//! (waiting for the answer).

use rustgis_data::ogc::{Coverage, Offer, Service, SliderSteps};
use serde_json::{Value, json};

use super::ps;
#[cfg(target_arch = "wasm32")]
use super::reads::{no_read as prepare_listing, no_read as prepare_add};
#[cfg(not(target_arch = "wasm32"))]
use super::server_wait;
use crate::render::rustgis_tiles::{address::Reach, cache};
use crate::{CmdResult, CommandSpec as C, Session};

#[path = "service_group.rs"]
pub(crate) mod group;

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "service_wait_tests.rs"]
mod wait_tests;

/// The total feature response bytes accepted by a grouped import or refresh.
pub const MAX_GROUP_BYTES: usize = 64 << 20;

const DOCUMENT_ROLES: &[crate::ParamRole] = &[
    crate::ParamRole { key: "text", role: crate::Role::Opaque },
    crate::ParamRole { key: "documents", role: crate::Role::Opaque },
    crate::ParamRole { key: "describe", role: crate::Role::Opaque },
];

#[cfg(not(target_arch = "wasm32"))]
fn prepare_listing(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    listing_ahead(s, p).map(Into::into)
}

#[cfg(not(target_arch = "wasm32"))]
fn prepare_add(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    adding_ahead(s, p).map(Into::into)
}

/// Opens the login the requests send, as their preparation would, before the accounts they are
/// bound to are recorded.
#[cfg(not(target_arch = "wasm32"))]
fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
    let owned = without_token(p)?;
    crate::service_logins::request_params(s, owned.as_ref().unwrap_or(p)).map(drop)
}

/// `service.add`'s: a mask it can't draw is refused before a login is opened, as it refuses it.
#[cfg(not(target_arch = "wasm32"))]
fn open_add_login(s: &mut Session, p: &Value) -> Result<(), String> {
    service_mask(s, p)?;
    open_login(s, p)
}

#[cfg(target_arch = "wasm32")]
use super::reads::{no_open as open_login, no_open as open_add_login};

pub fn commands() -> Vec<C> {
    let mut commands = vec![
        C::new("service.layers", "Service Layers", "Home › Add", layers).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).view()
            .read_ahead("List Service Layers", true, prepare_listing)
            .opens(open_login)
            .params(
            r#"{"url": "a WMS, WMTS or WFS address (GetCapabilities is added), an OGC API collections address or landing page (its dataset tiles, supported styles and linked collections), or an ArcGIS FeatureServer, MapServer, ImageServer or VectorTileServer, or an ArcGIS services directory or folder (its folders and services, each listed by its own url)", "type"?: "wms"|"wmts"|"wfs"|"ogcapi"|"arcgis" (guessed from the address), "text"?: "the capabilities document, when already fetched", "documents"?: [{"url": "a discovered document address", "text": "its fetched JSON"}], "connection"?: "the saved web-service connection id whose login the requests use", "filter"?: "words a layer's title or name must all contain, in any case: every layer read is searched, not only those a listing shows, and the first 2000 that match are listed; what a listing says in a notice, a search says only in its notes", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → layers with source_url (with filter, total: the layers read, and matched: how many match), and next when supplied documents need another fetch"#,
        ),
        C::new("service.add", "Add Service Layer", "Home › Add", add).inputs(add_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network))
            .read_ahead("Add Service Layer", true, prepare_add)
            .opens(open_add_login)
            .params(
            r#"{"url": "as service.layers", "type"?, "layer": "the layer's name (service.layers lists them)", "name"?: text, "time"?: "a time-enabled WMS or WMTS layer: by default (or \"slider\", true) it follows the time slider, turned on with the layer's times when it is off; or one of its dates (2024-06-01), or \"default\" (false): its service's default", "text"?: "the capabilities document, when already fetched", "documents"?: "additional fetched documents, as service.layers", "source_url"?: "the listed layer's source_url", "describe"?: "a WCS coverage's DescribeCoverage document, when already fetched", "tiles"?: "an OGC API layer's tile template, when already read from its tileset (the app's)", "bbox"?: [west, south, east, north] | "view" | "full": a WCS coverage's area (the view by default); for a WFS, OGC API or ArcGIS feature layer, only the features that cross it (the whole layer, "full", by default), "where"?: "an ArcGIS feature layer's SQL where clause (1=1 when absent); combined with bbox and kept by every page; rejected clauses give an error", "connection"?: "the id of the saved web-service connection it comes from (connection.browse gives it): the layer records it, and is read with its login", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials), "scaled"?: bool (a raster answer, a GeoTIFF or a WCS coverage: its bands' scale and offset applied, so its values are in the units the file says they mean, true by default; false keeps the values as stored), "mask"?: "a polygon layer's name: a layer added as map tiles, such as a WMS, WMTS, OGC API map tiles or map service layer, is added already masked, as map.setTiles's mask; refused for any other layer; null or \"\" for none"}"#,
        ),
        C::new("service.coverage", "WCS Coverage Request", "Home › Add", coverage).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).view().params(
            r#"{"url": "a WCS address", "type"?: "wcs", "layer": "the coverage's name", "text"?: "the capabilities document, when already fetched", "documents"?: "additional fetched documents, as service.layers", "source_url"?: "the listed coverage's source_url", "describe"?: "its DescribeCoverage answer, when already fetched", "bbox"?: [west, south, east, north] | "view" (the default) | "full", "connection"?: "the saved web-service connection id whose login the request uses", "anonymous"?: boolean (never use a saved login for the coverage or its description)} → the GetCoverage address of a GeoTIFF (layer.addUrl adds it), its area in longitude/latitude, and "coverageCrs": the coverage's own system when it is asked in it (as layer.addUrl takes it, for an answer that doesn't say its system)"#,
        ),
        C::new("catalog.search", "Search Catalogue", "Home › Add", catalog_search).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).view().params(
            r#"{"url": "a catalogue's CSW address", "query"?: "words anywhere in the records", "bbox"?: [west, south, east, north] | "view" (none by default; one across the antimeridian isn't asked for, which a note says), "start"?: "the first record's position (a page's next)", "bboxCrs"?: "CRS84" | "none" (how the area's coordinate system is named to the catalogue; by default CRS84, and none when the catalogue answers that with an exception to a request RustGIS makes (a supplied text isn't asked again); the answer's bboxCrs says which was read, to give with its next page), "text"?: "the GetRecords answer, when already fetched", "connection"?: "as service.layers", "anonymous"?: bool (read without any saved login, S3 connection or implicit credentials)} → records with their service and download links (service.add or layer.addUrl add them; a link with "fromDocument": true came from a catalogue read from the internet: give layer.addUrl that too)"#,
        ),
    ];
    commands.extend(group::commands());
    commands.into_iter().map(|command| command.roles(DOCUMENT_ROLES)).collect()
}

fn url_of(p: &Value) -> Result<&str, String> {
    let url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
    let lower = crate::render::rustgis_tiles::logins::inner(url).to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(crate::sources::message_with_address(url, "a service is given by its http:// or https:// address"));
    }
    Ok(url)
}

fn same_address(a: &str, b: &str) -> bool {
    crate::render::rustgis_tiles::logins::inner(a) == crate::render::rustgis_tiles::logins::inner(b)
}

/// `p` with its ArcGIS service address's `?token=…` taken out and kept for the session (it then
/// goes, as the request's credential, to every request to that server: the service's layers, tiles and feature
/// pages), so the address the layer keeps has no token in it. `None` when there is none.
pub(crate) fn without_token(p: &Value) -> Result<Option<Value>, String> {
    use crate::render::rustgis_tiles::arcgis_auth;
    let Some(url) = ps(p, "url").map(str::trim) else { return Ok(None) };
    let has_token = url.split_once('?').is_some_and(|(_, q)| {
        q.split('&').any(|kv| kv.split('=').next().is_some_and(|k| rustgis_data::address::normalized_name(k).as_deref() == Some("token")))
    });
    // ArcGIS REST addresses only: another kind of service's `token` stays in its address.
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let arcgis = match ps(p, "type") {
        Some("arcgis") => true,
        None | Some("auto") => path.contains("/rest/services") || path.contains("/sharing/rest"),
        Some(_) => false,
    };
    if !has_token || !arcgis || arcgis_auth::server_root(url).is_none() {
        return Ok(None);
    }
    let before = arcgis_auth::authorization(url);
    let mut owned = p.clone();
    owned["url"] = json!(arcgis_auth::adopt_url_token(url)?);
    // What was cached unauthorized (refused tiles) is asked for again with the new token.
    if arcgis_auth::authorization(url) != before {
        crate::render::rustgis_tiles::cache::sign_out();
    }
    Ok(Some(owned))
}

/// One layer's exact capabilities document and the origin history used to reach it. The address
/// is shared by the document's layers: nothing bounds its length, and a document has up to
/// 100,000 of them, the most `rustgis_data::ogc` reads (#1519).
struct CapabilitySource {
    address: std::sync::Arc<str>,
    crossed_origin: bool,
    /// The document was read from the internet: what it lists is fetched from there too, never
    /// from this computer or the local network, whatever its names resolve to.
    public: bool,
}

/// Capability discovery is shared by supplied-document GUI requests and native commands.
/// Sources stay alongside layers so a landing page and a collection may use the same name.
#[derive(Default)]
struct Discovery {
    service: Service,
    sources: Vec<CapabilitySource>,
    next: Option<String>,
    error: Option<String>,
    excluded_layers: bool,
    /// A document left collections out (past its listing limit, or unreadable items links).
    incomplete: bool,
    /// How many layers were read, before a filter kept those matching it ([`discover_matching`]).
    read: usize,
}

impl Discovery {
    /// Keeps usable offers and counts work abandoned by a terminal failure; an unusable
    /// result includes those counts in its error, surviving a mutating command's rollback.
    fn failed(mut self, s: &mut Session, error: String, dataset: Option<&rustgis_data::ogc::DatasetDiscovery>) -> Result<Self, String> {
        if let Some(dataset) = dataset {
            self.service.notes.extend(dataset.stopped_notes());
        }
        if self.service.layers.is_empty() {
            notify_withheld(s, self.service.withheld_addresses);
            // An unusable result is an error; keep its counted omissions in that error too.
            // Ordinary notices would be withdrawn when a mutating add rolls back.
            if self.service.notes.is_empty() { Err(error) } else { Err(format!("{error}; {}", self.service.notes.join("; "))) }
        } else {
            self.error = Some(error.clone());
            self.service.notes.push(error);
            self.next = None;
            Ok(self)
        }
    }

    /// Keeps accumulated dataset notices when traversal completes, waits, or fails.
    fn dataset_notes(&mut self, dataset: Option<&rustgis_data::ogc::DatasetDiscovery>) {
        if let Some(dataset) = dataset {
            self.service.notes.extend(dataset.notes());
        }
    }
}

const MAX_SERVICE_DOCUMENTS: usize = 32;
/// Linked dataset metadata is retained by the app for replay. Its total stays bounded as
/// well as its document count. The 32-document count is shared by all discovery kinds;
/// this byte budget applies only to the linked dataset documents.
pub(crate) const MAX_DATASET_BYTES: usize = if cfg!(test) { 64 << 10 } else { 64 << 20 };
/// A notice for legend pictures the layer cannot keep because of their addresses.
const LEGENDS_LEFT_OUT_NOTICE: &str = "{n} legend picture(s) the service listed were left out: their addresses are too long or do not use HTTP or HTTPS, or the pictures aren't PNG or JPEG";

/// Most bytes of document addresses a listing repeats: each listed layer's `source_url` is its
/// document's address, which nothing bounds (a landing page links to any collections address).
/// The budget [`rustgis_data::ogc::MAX_COPIED_ADDRESS_BYTES`] gives a document's own addresses;
/// the engine's tests list 8 MiB, as the data crate's do (its `cfg!(test)` is off for them).
const MAX_LISTED_ADDRESS_BYTES: usize = if cfg!(test) { 8 << 20 } else { rustgis_data::ogc::MAX_COPIED_ADDRESS_BYTES };

/// Whether what this `service.add` would wait for is left off the frame: it is a plugin command's,
/// run by the desktop app, which runs the command again when it has come (#1319).
fn leaves_waits(s: &Session) -> bool {
    cfg!(not(target_arch = "wasm32")) && s.leave_downloads && s.call_requests.is_some()
}

/// What a `service.add` waiting for the document at `url` answers: its command runs again.
fn waiting_for(s: &mut Session, url: &str) -> CmdResult {
    s.request_only = true;
    // (Without its keys: a saved login's may be in it, and the plugin gave only the service.)
    Ok(json!({"pending": true, "url": crate::sources::redact(url)}))
}

fn capabilities(s: &mut Session, p: &Value) -> Result<Discovery, String> {
    discover(s, p, false, None)
}

/// Reads a service's documents, fetching what `p` doesn't give: waiting for them, or with `left`,
/// off the frame ([`Session::left_document`]), when a document not in yet is its `next`. Long
/// document addresses list fewer layers ([`MAX_LISTED_ADDRESS_BYTES`]), said in a note.
fn discover(s: &mut Session, p: &Value, left: bool, explicit_map: Option<(&str, Option<&str>)>) -> Result<Discovery, String> {
    discover_matching(s, p, left, &[], explicit_map)
}

/// [`discover`], keeping only the layers whose title or name contains each of `words` (lower
/// case), when there are any: every layer read is searched, and the first
/// [`rustgis_data::ogc::MAX_LISTED_LAYERS`] matches are listed (#1577).
fn discover_matching(
    s: &mut Session,
    p: &Value,
    left: bool,
    words: &[String],
    explicit_map: Option<(&str, Option<&str>)>,
) -> Result<Discovery, String> {
    let mut found = read_documents(s, p, left, explicit_map)?;
    found.read = found.service.layers.len();
    if !words.is_empty() {
        let keep: Vec<bool> = found
            .service
            .layers
            .iter()
            .map(|l| {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                Ok(matches_words(l, words))
            })
            .collect::<Result<_, String>>()?;
        let mut kept = keep.iter();
        found.service.layers.retain(|_| kept.next().copied().unwrap_or(false));
        let mut kept = keep.iter();
        found.sources.retain(|_| kept.next().copied().unwrap_or(false));
        let max = rustgis_data::ogc::MAX_LISTED_LAYERS;
        found.service.listed = (found.service.layers.len() > max).then_some(max);
    }
    let listed = found.service.listed.unwrap_or(usize::MAX).min(found.sources.len());
    let mut bytes = 0usize;
    let cut = found.sources[..listed].iter().position(|source| {
        bytes = bytes.saturating_add(source.address.len());
        bytes > MAX_LISTED_ADDRESS_BYTES
    });
    // (At least one, whatever its address.)
    if let Some((cut, long)) = cut.map(|cut| (cut.max(1), found.sources[cut].address.len())).filter(|&(cut, _)| cut < listed) {
        found.service.listed = Some(cut);
        // A service group takes every layer read, not those listed: it can't take part of this.
        found.incomplete = true;
        found.service.notes.push(format!(
            "each listed layer repeats its document's address, {long} bytes long here, and RustGIS lists at most {} MiB of them (at least one layer)",
            MAX_LISTED_ADDRESS_BYTES >> 20
        ));
    }
    Ok(found)
}

/// Whether a layer's title or name contains each of `words` (lower case): Add From Service's
/// filter, which matched the listed layers in the dialog before #1577.
fn matches_words(layer: &rustgis_data::ogc::ServiceLayer, words: &[String]) -> bool {
    let (title, name) = (layer.title.to_lowercase(), layer.name.to_lowercase());
    words.iter().all(|w| title.contains(w.as_str()) || name.contains(w.as_str()))
}

/// How discovery fetches a document while the command waits: its address and the widest network
/// reach the fetch may connect to, giving the bytes and where they actually came from.
type FetchDocument<'a> = &'a mut dyn FnMut(&str, Reach) -> Result<cache::Fetched, String>;

/// Replays the same bounded discovery traversal for blocking, deferred and supplied documents.
/// Cancel is checked between documents; parsing a single bounded JSON document cannot stop
/// partway through serde's read.
fn read_documents(s: &mut Session, p: &Value, left: bool, explicit_map: Option<(&str, Option<&str>)>) -> Result<Discovery, String> {
    #[cfg_attr(target_arch = "wasm32", expect(unused_variables, reason = "blocking fetches are desktop only"))]
    let anonymous = s.web_logins.is_anonymous() || super::b(p, "anonymous") == Some(true);
    let mut fetch = |url: &str, ceiling: Reach| {
        #[cfg(not(target_arch = "wasm32"))]
        let url = crate::service_logins::fetch_url(anonymous, url);
        fetch_document(&url, ceiling)
    };
    read_documents_with(s, p, left, explicit_map, &mut fetch)
}

/// [`read_documents`] with its fetch given, so the reach each document is fetched within can be
/// tested. A document a service links to is fetched within the reach of the document that linked
/// it, as its fetch observed it (a name that looks public may resolve to this computer); one the
/// app supplied or reads off the frame is restricted to the internet when the document linking it
/// was read from there ([`cache::restrict_to_public`]), so the app's fetch honours it too.
fn read_documents_with(
    s: &mut Session,
    p: &Value,
    left: bool,
    explicit_map: Option<(&str, Option<&str>)>,
    fetch: FetchDocument<'_>,
) -> Result<Discovery, String> {
    let original = url_of(p)?;
    // The service's own address is the caller's choice, unless a document read from the internet
    // named it (a catalogue's record: [`cache::ceiling_for`] holds it there) or a plugin did
    // (plugins reach only the internet: [`Session::named_reach`]).
    let named = s.named_reach(original)?;
    let mut address =
        crate::render::rustgis_tiles::logins::inherit(original, &rustgis_data::ogc::capabilities_url(original, ps(p, "type")));
    let supplied = ps(p, "text");
    let documents = p.get("documents").map(|v| v.as_array().ok_or("documents must be an array")).transpose()?;
    if let Some(docs) = documents {
        if supplied.is_none() || docs.len() >= MAX_SERVICE_DOCUMENTS {
            return Err("documents requires text and at most 31 additional documents".into());
        }
        for doc in docs {
            if ps(doc, "url").is_none() || ps(doc, "text").is_none() {
                return Err("each supplied document requires url and text".into());
            }
        }
    }
    let mut result = Discovery::default();
    let mut seen = std::collections::HashSet::new();
    let mut parent = original.to_string();
    let mut histories = std::collections::HashMap::new();
    let mut dataset = None::<rustgis_data::ogc::DatasetDiscovery>;
    let mut dataset_document = false;
    let mut dataset_bytes = 0usize;
    // The reach of each document read, by its address without a login: what it passes on to the
    // documents it links to and the layers it lists.
    let mut reaches = std::collections::HashMap::<String, Reach>::new();
    loop {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let crossed_origin = histories.get(&parent).copied().unwrap_or(false) || crosses_origin(&parent, &address);
        // The service's own address is read within `named`; a linked one inherits its document's
        // reach (a document not recorded, which can't happen, reaches only the internet). Either is
        // judged by that reach, never by how the document's address is spelled: a public-looking
        // name may connect on the local network, and its local links are then the service's own.
        let inherited = if seen.is_empty() {
            named
        } else {
            reaches.get(crate::render::rustgis_tiles::logins::inner(&parent)).copied().unwrap_or(Reach::Public)
        };
        let ceiling = inherited.narrow(cache::ceiling_for(&address));
        // A document the app supplies was recorded by its fetch if it came from the internet; one
        // supplied by anything else (the Assistant, MCP, a plugin) says nothing trustworthy about
        // where it was read, so what it names is taken as named on the internet. Its address
        // itself is the caller's choice, as `named` holds it.
        let read_within = if seen.is_empty() && supplied.is_some() && !s.policy_user() { ceiling.narrow(Reach::Public) } else { ceiling };
        let rejected = match crate::render::rustgis_tiles::address::check_reach(&address, ceiling) {
            Ok(()) => false,
            Err(_) if dataset_document => true,
            Err(e) => return result.failed(s, e, dataset.as_ref()),
        };
        let repeated = seen.contains(&address);
        if repeated && !dataset_document {
            return result.failed(s, "the service's discovery links form a loop".into(), dataset.as_ref());
        }
        if seen.len() >= MAX_SERVICE_DOCUMENTS {
            return result.failed(s, "the service discovery exceeds 32 documents".into(), dataset.as_ref());
        }
        // `reach`: where the document was read, which the addresses it names are judged by.
        let mut parse = |bytes: &[u8], reach: Reach| {
            if dataset_document {
                dataset_bytes = dataset_bytes.saturating_add(bytes.len());
                if dataset_bytes > MAX_DATASET_BYTES {
                    return Err(format!("the dataset discovery exceeds its {MAX_DATASET_BYTES}-byte metadata budget"));
                }
                dataset
                    .as_mut()
                    .ok_or_else(|| "missing dataset discovery plan".to_string())?
                    .read(bytes, |template, _| crate::render::rustgis_tiles::address::check_reach(template, reach).is_ok())
            } else {
                rustgis_data::ogc::parse(&address, bytes)
            }
        };
        // The app fetches a document that is supplied or read off the frame, so it is told the
        // reach through the address's record.
        if ceiling == Reach::Public && (supplied.is_some() || left) && !rejected && !repeated {
            cache::restrict_to_public(&address);
        }
        let mut observed = None;
        let parsed = if rejected {
            Ok(dataset.as_mut().ok_or_else(|| "missing dataset discovery plan".to_string())?.reject_address())
        } else if repeated {
            Ok(dataset.as_mut().ok_or_else(|| "missing dataset discovery plan".to_string())?.reject_repeated())
        } else if let Some(root) = supplied {
            let text = if seen.is_empty() {
                Some(root)
            } else {
                documents
                    .and_then(|docs| docs.iter().find(|d| ps(d, "url").is_some_and(|u| same_address(u, &address))))
                    .and_then(|d| ps(d, "text"))
            };
            let Some(text) = text else {
                result.next = Some(address);
                result.dataset_notes(dataset.as_ref());
                return Ok(result);
            };
            parse(text.as_bytes(), read_within)
        } else if left {
            // A refusal here ends the discovery as the loop's other failures do: the layers found
            // so far are kept, and what the dataset discovery left out is said. Named by the
            // document refused, as a parse error is.
            let read = match s.left_document(&address) {
                Ok(read) => read,
                Err(e) => return result.failed(s, crate::sources::message_with_address(&address, &e), dataset.as_ref()),
            };
            let Some(read) = read else {
                result.next = Some(address);
                result.dataset_notes(dataset.as_ref());
                return Ok(result);
            };
            read.and_then(|bytes| parse(&bytes, ceiling))
        } else {
            fetch(&address, ceiling)
                .map(|fetched| {
                    observed = Some(fetched.origin.reach());
                    // The app knows a listed layer's document only by its address, so one read
                    // from the internet is recorded there, as one the app reads is.
                    if observed == Some(Reach::Public) {
                        cache::restrict_to_public(&address);
                    }
                    (fetched.bytes, fetched.origin.reach())
                })
                .map_err(|e| crate::sources::message_with_address(original, &e))
                .and_then(|(bytes, reach)| parse(&bytes, reach))
        };
        // Natively, where the fetch connected; otherwise what the app's fetch was held to.
        let reach = observed.unwrap_or(read_within);
        let parsed = parsed.map_err(|e| crate::sources::message_with_address(&address, &e));
        let mut service = match parsed {
            Ok(s) => {
                let before = s.layers.len();
                result.incomplete |= s.incomplete;
                let vetted = vet(s, reach, dataset_document, &reaches);
                result.excluded_layers |= vetted.layers.len() != before;
                vetted
            }
            Err(e) => return result.failed(s, e, dataset.as_ref()),
        };
        if let Some(plan) = service.dataset.take() {
            result.incomplete |= !plan.notes().is_empty();
            let hint =
                explicit_map.filter(|(_, source)| source.is_none_or(|source| same_address(source, &address))).map(|(tiles, _)| tiles);
            let explicit = if let Some(template) = hint {
                let template = match checked_template(reach, template) {
                    Ok(template) => template,
                    Err(error) => {
                        result.service.withheld_addresses = result.service.withheld_addresses.saturating_add(service.withheld_addresses);
                        return result.failed(s, error, Some(&plan));
                    }
                };
                plan.explicit_map(&service.title, &template)
            } else {
                None
            };
            if let Some(layer) = explicit {
                let notes = plan.notes();
                result.incomplete |= !notes.is_empty();
                service.notes.extend(notes);
                service.layers.push(layer);
            } else {
                dataset = Some(plan);
            }
        }
        // A repeated dataset document is not read again: it keeps the crossed-origin record and
        // the reach of its read, which the documents it links to inherit, wherever the repeat
        // falls among them.
        if !repeated {
            histories.insert(address.clone(), crossed_origin);
            reaches.insert(crate::render::rustgis_tiles::logins::inner(&address).to_string(), reach);
        }
        seen.insert(address.clone());
        if result.service.kind.is_empty() {
            result.service.kind = service.kind.clone();
            result.service.title = service.title.clone();
        }
        if let Some(listed) = service.listed {
            result.service.listed = Some(result.service.layers.len() + listed);
        }
        // Parsers bound each document's collections/layers; visited documents bound the merge.
        // Distinct offers may share a name (including generated tile names and collection ids).
        let shared: std::sync::Arc<str> = address.as_str().into();
        for layer in service.layers {
            // TileJSON completion can emit a stylesheet read earlier. Keep that document's
            // address and sticky origin history so its saved login is neither lost nor restored.
            let source = if dataset_document
                && let Offer::Style { url } = &layer.offer
                && let Some(&style_crossed) = histories.get(url)
            {
                // Every document in `histories` has its reach recorded with it; were one missing,
                // the stylesheet would be held to the internet, the narrower choice.
                let public = reaches.get(crate::render::rustgis_tiles::logins::inner(url)).is_none_or(|r| *r == Reach::Public);
                CapabilitySource { address: url.as_str().into(), crossed_origin: style_crossed, public }
            } else {
                CapabilitySource { address: shared.clone(), crossed_origin, public: reach == Reach::Public }
            };
            result.service.layers.push(layer);
            result.sources.push(source);
        }
        result.service.withheld_addresses = result.service.withheld_addresses.saturating_add(service.withheld_addresses);
        result.service.past_read_limit = result.service.past_read_limit.take().or(service.past_read_limit);
        result.service.notes.extend(service.notes);
        let features = result.service.layers.iter().any(|l| matches!(l.offer, Offer::Features { .. }));
        let tiles =
            result.service.layers.iter().any(|l| matches!(l.offer, Offer::Tiles { .. } | Offer::VectorTiles { .. } | Offer::Style { .. }));
        if result.service.kind.starts_with("OGC API") && (features || tiles || dataset.is_none()) {
            result.service.kind = match (features, tiles) {
                (true, true) => "OGC API Features and Tiles",
                (_, true) => "OGC API Tiles",
                _ => "OGC API Features",
            }
            .into();
        }
        if let Some(next) = service.collections_url {
            parent = address;
            address = crate::render::rustgis_tiles::logins::inherit(&parent, &next);
            dataset_document = false;
        } else if let Some((from, next)) = dataset.as_ref().and_then(|d| d.next()) {
            parent = from.to_string();
            address = crate::render::rustgis_tiles::logins::inherit(&parent, next);
            dataset_document = true;
        } else {
            result.dataset_notes(dataset.as_ref());
            return Ok(result);
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn fetch_document(_: &str, _: Reach) -> Result<cache::Fetched, String> {
    Err("in the web app, use Home › Add › Add Data › From Service".into())
}

/// Downloads a capabilities or dataset document within `ceiling`, keeping where it came from.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_document(url: &str, ceiling: Reach) -> Result<cache::Fetched, String> {
    cache::download_blocking_with_origin_within(url, cache::MAX_DOWNLOAD, cache::BLOCKING_TIMEOUT, &[], ceiling)
        .map_err(cache::large_file_hint)
}

/// Leaves out the layers whose addresses a document on the web may not send RustGIS to: the
/// capabilities are hostile input, and their endpoints and links must not reach into the local
/// network (unless the service itself is there) or a forbidden address. `reach` is where the
/// capabilities were read, as their fetch observed it: a service at a public-looking name that
/// connected on the local network keeps its local layers.
///
/// In a dataset document (`completing`), a stylesheet read earlier in the same discovery (a
/// TileJSON completing it names it again) is judged by the reach it was itself read at (`read`, by
/// address without a login), not by the completing document's.
fn vet(mut svc: Service, reach: Reach, completing: bool, read: &std::collections::HashMap<String, Reach>) -> Service {
    let before = svc.layers.len();
    svc.layers.retain(|l| {
        let u = match &l.offer {
            Offer::Tiles { template } | Offer::VectorTiles { template, .. } => template,
            Offer::Features { url } | Offer::Style { url } | Offer::Service { url } => url,
            Offer::Coverage(Coverage { endpoint, .. }) => endpoint,
        };
        let reach = match &l.offer {
            Offer::Style { url } if completing => read.get(crate::render::rustgis_tiles::logins::inner(url)).copied().unwrap_or(reach),
            _ => reach,
        };
        crate::render::rustgis_tiles::address::check_reach(u, reach).is_ok()
    });
    let dropped = before - svc.layers.len();
    if dropped > 0 {
        svc.notes.push(format!("{dropped} layers point to addresses RustGIS won't fetch for a service on the web and are left out"));
    }
    svc
}

/// A service's GeoJSON answer to `url` made ready to read: in the projected system `url` asks it
/// in, named and east first, else latitude-first coordinates turned round, judged against the
/// layer's longitude/latitude `bounds` from its capabilities (see
/// [`place_answer`](rustgis_data::ogc::place_answer); none: left as they come), and a cut-off
/// answer and a system assumed pointed out.
pub fn features_answer(s: &mut Session, name: &str, url: &str, bytes: Vec<u8>, bounds: Option<[f64; 4]>) -> Vec<u8> {
    let (bytes, cut) = placed_answer(s, url, bytes, bounds);
    if let Some(note) = cut {
        say_cut(s, format!("{name}: {note}"));
    }
    bytes
}

/// Says that a service's features are only partly read, as the loss it is.
pub(crate) fn say_cut(s: &mut Session, text: String) {
    s.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedOverLimit, text));
}

/// [`features_answer`] with the cut-off note handed back unsaid, for a command that reads several
/// answers and says the kind once.
pub(crate) fn placed_answer(s: &mut Session, url: &str, bytes: Vec<u8>, bounds: Option<[f64; 4]>) -> (Vec<u8>, Option<String>) {
    let cut = rustgis_data::ogc::answer_cut(url, &bytes);
    let (bytes, assumed, unturned) = rustgis_data::ogc::place_answer(bytes, url, bounds);
    // Once per kind with a count over the command (a service group reads many answers).
    for assumed in [assumed, unturned].into_iter().flatten() {
        s.notify_counted(assumed.loss(), assumed.template(), 1);
    }
    (bytes, cut)
}

/// The layers an add's result `r` names (`layer`, `layers`) marked as read from the service
/// address `url`, not the file name their download was read under: Add From Service then knows
/// them as added, to remove.
pub(crate) fn mark_service_source(s: &mut Session, r: &Value, url: &str) {
    let ids = added_layers(r);
    let anonymous = s.web_logins.is_anonymous();
    for id in ids {
        if let Some(l) = s.map_mut().layer_mut(id) {
            l.dataset.source = Some(url.to_string());
            if anonymous {
                l.anonymous = true;
                if let Some(rl) = l.raster.as_mut() {
                    rl.anonymous = true;
                }
                l.connection.clear();
            }
        }
    }
}

/// The layers an add's result `r` names (`layer`, `layers`).
fn added_layers(r: &Value) -> Vec<u32> {
    r.get("layers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(r.get("layer"))
        .filter_map(Value::as_u64)
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

/// Gives the layers an add's result `r` names the symbology their ArcGIS service's description
/// sets (`drawing`, its `drawingInfo`), and says, by the layer's `name`, what of it RustGIS draws
/// otherwise (#2080), as an `approximated.service-style` loss.
pub(crate) fn apply_drawing_info(s: &mut Session, r: &Value, name: &str, drawing: &Value) {
    let mut notes = rustgis_map::arcgis_style::Notes::default();
    // A new image is checked as `layer.marker` checks one: decoded once for the run, in its
    // store, before it is kept.
    let readable = |b64: &str| rustgis_render::picture_marker_check(b64).map(|_| ()).map_err(rustgis_render::MarkerRefusal::whose);
    for id in added_layers(r) {
        if let Some(l) = s.map_mut().layer_mut(id) {
            rustgis_map::arcgis_style::apply(l, drawing, &readable, &mut notes);
        }
    }
    // What was drawn otherwise is a loss (a size past RustGIS's largest drawn at it, a hatch
    // drawn solid…), coded so that a strict run, Python and MCP see it; what is drawn as ArcGIS
    // draws it (values a renderer with no default symbol doesn't list, not drawn) is only said (#4456).
    let losses = notes.losses();
    if !losses.is_empty() {
        let text = format!("{name}: the service's symbology came in, except: {losses}");
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedServiceStyle, text.into());
    }
    let as_arcgis = notes.as_arcgis();
    if !as_arcgis.is_empty() {
        s.notify(format!("{name}: the service's symbology came in, with {as_arcgis}"), false);
    }
}

/// A layer's longitude/latitude bounds as a listing or a parameter gives them (`[west, south,
/// east, north]`), for [`features_answer`]: none when absent or null.
pub(crate) fn bounds_of(v: Option<&Value>) -> Result<Option<[f64; 4]>, String> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(None) };
    let b: [f64; 4] = serde::Deserialize::deserialize(v).map_err(|_| "bounds must be [west, south, east, north]")?;
    if !rustgis_map::tiles::valid_bounds(&b) {
        return Err("bounds must be a finite, ordered geographic rectangle".into());
    }
    Ok(Some(b))
}

/// A service's features at `url`, with the pages that follow (its `next` links, or an ArcGIS
/// layer's pages, its description read first, see [`begin`](rustgis_data::ogc::begin)): at most
/// `max` bytes of features. The description waits at most
/// [`DESCRIPTION_TIMEOUT`](rustgis_data::ogc::DESCRIPTION_TIMEOUT) and takes at most
/// [`DESCRIPTION_MAX`](rustgis_data::ogc::DESCRIPTION_MAX) bytes. Feature requests share
/// [`BLOCKING_TIMEOUT`](crate::render::rustgis_tiles::cache::BLOCKING_TIMEOUT). An ArcGIS
/// description before the features has its own deadline (75 s at most in total, or 2 minutes when
/// a busy server had it wait for the description). A WFS description
/// after a rejected offset shares the running feature deadline. A page is fetched only where
/// the page before it may point. With `public`, only internet addresses are fetched.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_features(s: &mut Session, name: &str, url: &str, max: usize, public: bool) -> Result<Vec<u8>, String> {
    // Its features alone: what they are used for (a task's input, an export) has no layer to draw
    // with the service's symbology, so how the description says it is drawn, or why it couldn't
    // be read (`.1`), is dropped.
    match download_layer(s, name, url, max, false, public)?.0 {
        Downloaded::Bytes(bytes) => Ok(bytes),
        // Not given without protocol buffer pages.
        Downloaded::Read(..) => Err(crate::sources::message_with_address(url, "the pages were read as protocol buffers")),
    }
}

/// Whether a fetch's error `e` is the server's refusal, an HTTP status of 400 to 599, the
/// address it may be prefixed with (`<address>: http status: 400`) set aside.
#[cfg(not(target_arch = "wasm32"))]
fn server_refused(e: &str) -> bool {
    refusal_status(e).is_some()
}

/// The HTTP status of 400 to 599 a fetch's error `e` is, the address it may be prefixed with set
/// aside: what is said of a refusal, never the error's text, which may hold the address.
#[cfg(not(target_arch = "wasm32"))]
fn refusal_status(e: &str) -> Option<u16> {
    std::iter::once(e)
        .chain(e.match_indices(": ").filter_map(|(at, sep)| e.get(at + sep.len()..)))
        .find_map(cache::http_status)
        .filter(|status| (400..=599).contains(status))
}

/// Whether `bytes` are an OWS or WFS 1.0 exception report (not GML, which a server ignoring the
/// JSON output format would send): told by the name of its root element, past a byte order mark,
/// white space, the XML declaration, comments and a DOCTYPE, within its first 64 KB. A scan of the
/// prolog rather than the XML parser: the answer may be a large feature collection, which this
/// looks at without parsing it whole.
pub(crate) fn is_exception_report(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(bytes.get(..64 << 10).unwrap_or(bytes));
    let mut rest = head.trim_start_matches('\u{feff}').trim_start();
    loop {
        let skipped = if rest.starts_with("<?") {
            rest.find("?>").map(|at| at + 2)
        } else if rest.starts_with("<!--") {
            rest.find("-->").map(|at| at + 3)
        } else if rest.starts_with("<!") {
            // A DOCTYPE, past its internal subset (`[ … ]`) when it has one.
            let close = match (rest.find('['), rest.find('>')) {
                (Some(open), Some(end)) if open < end => rest.get(open..).and_then(|t| t.find(']')).map(|at| open + at),
                _ => Some(0),
            };
            close.and_then(|from| rest.get(from..)?.find('>').map(|at| from + at + 1))
        } else {
            break;
        };
        let Some(at) = skipped else { return false };
        rest = rest.get(at..).unwrap_or_default().trim_start();
    }
    let Some(tag) = rest.strip_prefix('<') else { return false };
    let name = tag.split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or_default();
    let local = name.rsplit(':').next().unwrap_or_default();
    matches!(local, "ExceptionReport" | "ServiceExceptionReport")
}

/// Downloads a service feature layer's bytes/pages (with WFS EPSG:4326 fallback on server refusal)
/// without mutating a project's maps. Used both synchronously and on `service.add`'s worker thread.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_service_layer(
    s: &mut Session,
    name: &str,
    url: &str,
    public: bool,
    anonymous: bool,
) -> Result<(String, Downloaded, Drawing), String> {
    let fetch = |s: &mut Session, url: &str| {
        download_layer_with(s, name, url, cache::MAX_DOWNLOAD, true, |url, max, timeout, ceiling| {
            let ceiling = if public { ceiling.narrow(Reach::Public) } else { ceiling };
            let fetch_url = crate::service_logins::fetch_url(anonymous, url);
            cache::download_blocking_with_origin_within(&fetch_url, max, timeout, &[], ceiling)
        })
    };
    let first = fetch(s, url);
    // A WFS type asked in its own system that the server refuses (an error, or an exception
    // report where features were expected) is asked once more in EPSG:4326, as before RustGIS
    // asked types in their own system, and that is said.
    // Only the server's own refusal: an HTTP error status, or an exception report. A cancel, a
    // timeout, an answer past the download cap or an address refused here would fail again (or
    // was asked to stop), so it isn't asked a second time.
    let refused = |r: &Result<(Downloaded, Drawing), String>| match r {
        Err(e) => server_refused(e),
        Ok((Downloaded::Bytes(b), _)) => is_exception_report(b),
        Ok(_) => false,
    };
    let fallback = rustgis_data::ogc::wfs_lonlat_fallback(url).filter(|_| refused(&first));
    match fallback {
        Some(lonlat) => {
            // Its status only: the error's text may hold the address.
            let why = match &first {
                // Only a refusal reaches here (`refused`), so it has a status.
                Err(e) => format!("HTTP {}", refusal_status(e).unwrap_or_default()),
                Ok(_) => "an exception report".into(),
            };
            // Failing too, both are said.
            let (downloaded, drawing) =
                fetch(s, &lonlat).map_err(|e| format!("{e} (asked in its own system first, it answered with {why})"))?;
            let asked = rustgis_data::ogc::asked_system(url).map(|c| c.label()).unwrap_or_default();
            // The answer may refuse the system or something else: what it was is said, not why.
            s.notify(
                format!(
                    "{name}: asked in its own system ({asked}), the server answered with {why}; its features were asked for in EPSG:4326 instead"
                ),
                false,
            );
            Ok((lonlat, downloaded, drawing))
        }
        None => {
            let (downloaded, drawing) = first?;
            Ok((url.to_string(), downloaded, drawing))
        }
    }
}

/// Installs an already-downloaded service feature payload into `s` without any network I/O.
#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::too_many_arguments, reason = "installs a pre-fetched service layer with its bounds, zoom and filename resolver")]
fn install_service_layer(
    s: &mut Session,
    p: &Value,
    name: &str,
    url: &str,
    downloaded: Downloaded,
    drawing: Drawing,
    bounds: Option<[f64; 4]>,
    zoom: Option<bool>,
    file: impl FnOnce(&[u8]) -> Result<String, String>,
) -> CmdResult {
    let r = match downloaded {
        Downloaded::Bytes(bytes) => {
            let bytes = features_answer(s, name, url, bytes, bounds);
            let file = file(&bytes)?;
            super::raster::add_named_bytes(s, p, file, bytes, zoom)?
        }
        // Read in protocol buffer pages: their positions as the service's system places them, so
        // there are no axes to check.
        Downloaded::Read(read) => {
            // As the bytes of any file but a GeoParquet are: refused rather than left unread.
            super::layer::columns_heard(p, "").map_err(|e| format!("{name}: {e}"))?;
            super::layer::add_read(s, p, *read, zoom)?
        }
    };
    mark_service_source(s, &r, url);
    match &drawing {
        Some(Ok(drawing)) => apply_drawing_info(s, &r, name, drawing),
        // Why the service's symbology couldn't be read (#2152): all of it left out, the loss
        // `apply_drawing_info` codes for a part (#4456).
        Some(Err(note)) => {
            s.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ApproximatedServiceStyle, format!("{name}: {note}")))
        }
        None => {}
    }
    Ok(r)
}

#[cfg(not(target_arch = "wasm32"))]
#[expect(clippy::too_many_arguments, reason = "downloads and installs a service layer with its bounds, reach and filename resolver")]
pub(crate) fn add_service_layer(
    s: &mut Session,
    p: &Value,
    name: &str,
    url: &str,
    bounds: Option<[f64; 4]>,
    public: bool,
    zoom: Option<bool>,
    file: impl FnOnce(&[u8]) -> Result<String, String>,
) -> CmdResult {
    let anonymous = s.web_logins.is_anonymous() || super::b(p, "anonymous") == Some(true);
    let (resolved_url, downloaded, drawing) = fetch_service_layer(s, name, url, public, anonymous)?;
    install_service_layer(s, p, name, &resolved_url, downloaded, drawing, bounds, zoom, file)
}

/// How an ArcGIS layer's description says it is drawn (its `drawingInfo`), or a note saying why
/// it couldn't be read; none when there is nothing to say.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Drawing = Option<Result<Value, String>>;

/// A service's features as [`download_features`] downloads them.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) enum Downloaded {
    /// Its answer, as it came (or its pages joined).
    Bytes(Vec<u8>),
    /// An ArcGIS layer's protocol buffer pages, read and joined (see
    /// [`begin_with_pbf`](rustgis_data::ogc::begin_with_pbf)).
    Read(crate::LandedRead),
}

/// A service's features at `url`, as [`download_features`] downloads them; with `pbf`, an ArcGIS
/// layer whose description lists protocol buffers is read in them, in pages. With them, how an
/// ArcGIS layer's description says it is drawn (its `drawingInfo`), or a note saying why it
/// couldn't be read (#2152), when there is something to say.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download_layer(
    s: &mut Session,
    name: &str,
    url: &str,
    max: usize,
    pbf: bool,
    public: bool,
) -> Result<(Downloaded, Drawing), String> {
    download_layer_with(s, name, url, max, pbf, |url, max, timeout, ceiling| {
        let ceiling = if public { ceiling.narrow(Reach::Public) } else { ceiling };
        cache::download_blocking_with_origin_within(url, max, timeout, &[], ceiling)
    })
}

/// Drives pagination with an origin-aware transport; kept separate to test DNS provenance.
/// A page or description refused with a 429 or 503 that says when to come back is asked for once
/// more then, when the wait is short and fits in what the command has left of its own.
#[cfg(not(target_arch = "wasm32"))]
fn download_layer_with(
    s: &mut Session,
    name: &str,
    url: &str,
    max: usize,
    pbf: bool,
    mut fetch: impl FnMut(
        &str,
        usize,
        std::time::Duration,
        crate::render::rustgis_tiles::address::Reach,
    ) -> Result<crate::render::rustgis_tiles::cache::Fetched, String>,
) -> Result<(Downloaded, Drawing), String> {
    use crate::render::rustgis_tiles::address;
    use rustgis_data::ogc::{DESCRIPTION_MAX, DESCRIPTION_TIMEOUT, Step, begin, begin_with_pbf, max_paged_features};
    let mut until = std::time::Instant::now() + command_wait();
    let mut left = max;
    let mut step = if pbf { begin_with_pbf(url, max_paged_features()) } else { begin(url, max_paged_features()) };
    // A query asking for a window of its own says so before anything is fetched: it has no
    // description to say how it is drawn.
    let mut drawing = match &mut step {
        Step::Fetch(pages) => pages.take_drawing_info(),
        _ => None,
    };
    let mut previous: Option<address::Origin> = None;
    // The features read when a fetch made after the layer's description ran out of the command's
    // wait (#4169): a read that ends there was cut short by it.
    let mut timed_out = None;
    // Run on the window's own thread, which draws nothing meanwhile, a refusal stands as it is.
    let may_wait = !s.on_window_thread;
    // Whether a wait a busy server asked for used some of the command's: a read that then runs out
    // of it, at that page or any later one, keeps what was read, with the notice, as one ended by
    // that refusal does.
    let mut waited = false;
    let (downloaded, notes) = loop {
        let pages = match step {
            Step::Done(bytes, notes) => break (Downloaded::Bytes(bytes), notes),
            Step::Decoded(dataset, report, note) => {
                break (Downloaded::Read(Box::new((*dataset, *report))), note.into_iter().collect());
            }
            // A first answer that timed out says how to add a large layer instead.
            Step::Failed(e) => return Err(crate::sources::message_with_address(url, &cache::large_file_hint(e))),
            Step::Fetch(pages) => pages,
        };
        let describing = pages.describing();
        let before_features = describing && pages.read() == 0;
        let allowed = previous.as_ref().map_or_else(|| address::check(pages.next_url(), None), |origin| origin.check(pages.next_url()));
        // Whether this fetch has all the wait the command has left (not a page's or a description's
        // shorter one): its timeout is then the command's. Not set for an address refused before
        // any fetch, whatever its text says.
        let mut whole_wait = false;
        let answer = allowed.and_then(|()| {
            // A description has a small budget of its own.
            let budget = if describing { left.min(DESCRIPTION_MAX) } else { left };
            let ceiling = previous.as_ref().map_or(address::Reach::Local, |origin| origin.reach()).narrow(cache::ceiling_for(url));
            let mut ask = || {
                let left_to_wait = until.saturating_duration_since(std::time::Instant::now());
                // A description gets a short wait. When that wait ends first, WFS keeps the rows
                // already read and other services proceed without the schema; when the command's
                // does, the read is refused below.
                let wait = if describing {
                    left_to_wait.min(DESCRIPTION_TIMEOUT)
                } else {
                    pages.page_timeout().map_or(left_to_wait, |timeout| left_to_wait.min(timeout))
                };
                whole_wait = wait == left_to_wait;
                // Said as a timeout, so its error says how to add the layer instead.
                if wait.is_zero() {
                    return Err(rustgis_data::diagnostics::fetch_reason::PAGES_TIMED_OUT.into());
                }
                fetch(pages.next_url(), budget, wait, ceiling)
            };
            let mut fetched = ask();
            if let Err(refused) = &fetched
                && let Some(pause) = server_wait::short_wait(refused).filter(|_| may_wait)
                && pause < until.saturating_duration_since(std::time::Instant::now())
            {
                server_wait::wait_out(pause)?;
                waited = true;
                fetched = ask();
            }
            let fetched = fetched?;
            previous = Some(fetched.origin);
            let page = fetched.bytes;
            if page.len() > left {
                return Err("the pages are larger than RustGIS downloads".into());
            }
            // The description isn't the features: it leaves them the whole budget.
            if !describing {
                left -= page.len();
            }
            Ok(page)
        });
        // Cancelled, during a wait above or not: the pages read so far aren't landed as a layer.
        server_wait::stopped()?;
        // A WFS's request for its total (`RESULTTYPE=hits`) included: it is what tells a read the
        // server capped from a whole one.
        if !before_features {
            timed_out = answer.as_ref().err().filter(|e| whole_wait && !waited && timed_out_error(e)).map(|_| pages.read());
        }
        step = (*pages).land(answer);
        // A description before the features leaves their full budget. A WFS description
        // fetched after a rejected offset shares the existing deadline.
        if before_features {
            until = std::time::Instant::now() + command_wait();
            waited = false;
            if let Step::Fetch(pages) = &mut step {
                drawing = pages.take_drawing_info();
            }
        }
    };
    cache::check_still(&cache::current_still())?;
    // Ended by a fetch the wait ran out on: its features aren't used as if they were whole (#4169).
    if let Some(read) = timed_out {
        return Err(rustgis_data::error::ErrorCode::NetworkTimeout.message(crate::sources::message_with_address(url, &cut_by_wait(read))));
    }
    // A definite cut or dimension drop carries its loss code from `ogc`, so `--strict`, Python
    // and MCP see each one; "may be incomplete" and plain diagnostics stay plain notices (#4599).
    for note in notes {
        s.say(note.prefixed(name));
    }
    Ok((downloaded, drawing))
}

/// How long a command waits for a service's features ([`cache::BLOCKING_TIMEOUT`]); a test may
/// set a shorter wait on its own thread.
#[cfg(not(target_arch = "wasm32"))]
fn command_wait() -> std::time::Duration {
    #[cfg(test)]
    if let Some(wait) = TEST_WAIT.with(std::cell::Cell::get) {
        return wait;
    }
    cache::BLOCKING_TIMEOUT
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// A shorter [`command_wait`] for the tests on this thread.
    static TEST_WAIT: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };
}

/// Whether a fetch's error `e` is a timeout: the wait run out before it was asked for
/// ([`PAGES_TIMED_OUT`](rustgis_data::diagnostics::fetch_reason::PAGES_TIMED_OUT), "the pages
/// timed out"), or its answer not in time (the transport's "timeout: global", an I/O "timed
/// out"). A refusal (an HTTP status, the address it may be prefixed with set aside, or an address
/// refused for where it reaches) isn't one, whatever its text says, nor is another failure whose
/// address has "timeout" in it.
#[cfg(not(target_arch = "wasm32"))]
fn timed_out_error(e: &str) -> bool {
    refusal_status(e).is_none()
        && !crate::render::rustgis_tiles::address::is_refusal(e)
        && (e.contains("timeout: ") || e.contains("timed out"))
}

/// Why the features of a layer whose reading the wait cut short, after `read` features, aren't
/// used (#4169).
#[cfg(not(target_arch = "wasm32"))]
fn cut_by_wait(read: usize) -> String {
    let wait = command_wait().as_secs();
    let when = if read > 0 { format!("after {read} were read") } else { "before they were all read".into() };
    format!("its features timed out {when}, within the {wait} seconds a command waits for them, so none are used")
}

/// A tile template given for a service's layer: a web address with `{z}`, `{x}` and `{y}`, that
/// a document read within `reach` (as its fetch observed it) may point to.
fn checked_template(reach: Reach, t: &str) -> Result<String, String> {
    let t = t.trim();
    if !(t.contains("{z}") && t.contains("{x}") && t.contains("{y}")) || t.len() > 2000 {
        return Err(crate::sources::message_with_address(t, "not a tile template"));
    }
    crate::render::rustgis_tiles::address::check_reach(t, reach)?;
    // The resolver already chose the destination's login, including its absence after a
    // foreign hop. The original service is only the address-policy context here.
    Ok(t.to_string())
}

#[derive(Default)]
struct AdvertisedTemplate {
    template: Option<String>,
    crossed_origin: bool,
    /// Why the standard tile address is used instead, when a template was looked for and not
    /// found: the notice to give.
    fallback: Option<String>,
    /// A document on the way was read from the internet: the template is fetched only from there.
    public: bool,
}

/// Compares canonical origins without treating a runtime login wrapper as part of the origin.
fn crosses_origin(from: &str, to: &str) -> bool {
    crate::render::rustgis_tiles::logins::origin(from) != crate::render::rustgis_tiles::logins::origin(to)
}

/// The tile template an OGC API tileset list advertises (its WebMercatorQuad tileset's), read now
/// (the list, then the tileset when the list doesn't carry it). Failed discovery still keeps
/// any foreign hop: a fallback must not recover the original connection either. Each document is
/// fetched within the reach of the one before it, the service's document first (`public`: it was
/// read from the internet), as their fetches observed it.
#[cfg(not(target_arch = "wasm32"))]
fn advertised_template(source: &str, list: &str, vector: bool, withheld: &mut u32, public: bool, anonymous: bool) -> AdvertisedTemplate {
    let reach = if public { Reach::Public } else { Reach::Local };
    advertised_template_with(source, list, vector, withheld, reach, |doc, reach| {
        let fetch_doc = crate::service_logins::fetch_url(anonymous, doc);
        let fetched = cache::download_blocking_with_origin_within(&fetch_doc, cache::MAX_DOWNLOAD, cache::BLOCKING_TIMEOUT, &[], reach)
            .map_err(cache::large_file_hint)?;
        Ok((fetched.bytes, fetched.origin.reach()))
    })
}

/// Resolves at most two advertised documents while retaining every foreign hop, even on failure.
#[cfg(not(target_arch = "wasm32"))]
fn advertised_template_with(
    source: &str,
    list: &str,
    vector: bool,
    withheld: &mut u32,
    reach: Reach,
    mut read: impl FnMut(&str, Reach) -> Result<(Vec<u8>, Reach), String>,
) -> AdvertisedTemplate {
    let read =
        |doc: &str, reach| Ok::<_, std::convert::Infallible>(read(doc, reach).map_err(|e| crate::sources::message_with_address(doc, &e)));
    match walk_template(source, list, vector, withheld, reach, read) {
        Ok(out) => out,
        Err(never) => match never {},
    }
}

/// The walk [`advertised_template_with`] and [`left_template`] share: at most two documents from
/// `list`, each read by `read` within the reach of the document before it (the service's, `reach`,
/// first), giving its body and the reach it was read at, or why it couldn't be read (`Err` stops
/// the walk), keeping every foreign hop and counting the addresses whose query was withheld. Each
/// address a document names is judged by where that document was read, never by how its address
/// is spelled, and `public` says the walk ended at the internet. A fallback to the standard tile
/// address comes back as the notice to give, in `fallback`.
fn walk_template<B: AsRef<[u8]>, E>(
    source: &str,
    list: &str,
    vector: bool,
    withheld: &mut u32,
    reach: Reach,
    mut read: impl FnMut(&str, Reach) -> Result<Result<(B, Reach), String>, E>,
) -> Result<AdvertisedTemplate, E> {
    use rustgis_data::ogc::{TilesStep, resolve_tiles};
    let mut out =
        AdvertisedTemplate { template: None, crossed_origin: crosses_origin(source, list), fallback: None, public: reach == Reach::Public };
    let mut reach = reach;
    let mut doc = list.to_string();
    for _ in 0..2 {
        let shown = crate::sources::address_in_message(&doc);
        if let Err(e) = crate::render::rustgis_tiles::address::check_reach(&doc, reach.narrow(cache::ceiling_for(&doc))) {
            let e = crate::sources::message_with_address(&doc, &e);
            out.fallback = Some(format!("{shown}: this tile set document was refused, so the standard tile address is used: {e}"));
            return Ok(out);
        }
        let body = match read(&doc, reach.narrow(cache::ceiling_for(&doc)))? {
            Ok((body, read_at)) => {
                reach = reach.narrow(read_at);
                out.public = reach == Reach::Public;
                body
            }
            Err(e) => {
                out.fallback = Some(format!("{shown}: its tile sets couldn't be read, so the standard tile address is used: {e}"));
                return Ok(out);
            }
        };
        let Some(resolved) = resolve_tiles(list, &doc, body.as_ref(), vector) else {
            out.fallback = Some(format!("{shown}: it names no tiles of this layer, so the standard tile address is used"));
            return Ok(out);
        };
        *withheld = withheld.saturating_add(resolved.withheld_addresses);
        match resolved.step {
            TilesStep::Template(t) => {
                out.crossed_origin |= crosses_origin(&doc, &t);
                match checked_template(reach, &t) {
                    Ok(t) => out.template = Some(t),
                    // (Its error names the template, which may carry keys.)
                    Err(e) => {
                        let e = crate::sources::message_with_address(&t, &e);
                        out.fallback = Some(format!("{shown}: its tile template was refused, so the standard tile address is used: {e}"));
                    }
                }
                return Ok(out);
            }
            TilesStep::Next(next) => {
                out.crossed_origin |= crosses_origin(&doc, &next);
                // Resolve against the document actually fetched, never the original login.
                doc = next;
            }
        }
    }
    out.fallback = Some(format!(
        "{}: its tile sets lead on past two documents, so the standard tile address is used",
        crate::sources::address_in_message(list)
    ));
    Ok(out)
}

/// What [`left_template`] has: the template, or the document it waits for.
enum LeftTemplate {
    Read(AdvertisedTemplate),
    Waiting(String),
}

/// Why [`left_template`]'s walk stopped before it had a template or a fallback.
enum LeftStop {
    /// The document it waits for.
    Waiting(String),
    /// The command fails.
    Failed(String),
}

/// [`advertised_template`] read off the frame. It keeps every foreign hop and counts the addresses
/// whose query was withheld, as that does. A document that can't be asked for now (too many being
/// read) fails the command, as it does for the capabilities: it wasn't read, so it doesn't fall
/// back to the standard tile address. Every fallback to that address is said. With `public` (the
/// service's document was read from the internet), the app reads the documents from there only;
/// so it does after a document it read from there ([`cache::ceiling_for`] records it), and the
/// template is then fetched from there too.
fn left_template(
    s: &mut Session,
    source: &str,
    list: &str,
    vector: bool,
    withheld: &mut u32,
    public: bool,
) -> Result<LeftTemplate, String> {
    let reach = if public { Reach::Public } else { Reach::Local };
    let walked = walk_template(source, list, vector, withheld, reach, |doc: &str, within| {
        if within == Reach::Public {
            cache::restrict_to_public(doc);
        }
        match s.left_document(doc) {
            Err(e) => Err(LeftStop::Failed(e)),
            Ok(None) => Err(LeftStop::Waiting(doc.to_string())),
            // The app's read records one from the internet ([`cache::ceiling_for`]).
            Ok(Some(read)) => Ok(read.map(|bytes| (bytes, cache::ceiling_for(doc)))),
        }
    });
    match walked {
        Ok(mut out) => {
            if let Some(text) = out.fallback.take() {
                s.notify(text, false);
            }
            Ok(LeftTemplate::Read(out))
        }
        Err(LeftStop::Waiting(doc)) => Ok(LeftTemplate::Waiting(doc)),
        Err(LeftStop::Failed(e)) => Err(e),
    }
}

/// In the browser nothing waits: the app reads the template itself and passes it as `"tiles"`.
#[cfg(target_arch = "wasm32")]
fn advertised_template(source: &str, list: &str, _: bool, _: &mut u32, _: bool, _: bool) -> AdvertisedTemplate {
    AdvertisedTemplate { template: None, crossed_origin: crosses_origin(source, list), fallback: None, public: false }
}

/// Adds a template resolved off the command thread through the ordinary admitted command.
/// `crossed_origin` is sticky runtime provenance, not a test for an absent login: a saved public
/// connection on a same-origin chain must remain available for a later login.
pub fn add_resolved_tiles(s: &mut Session, p: &Value, template: &str, crossed_origin: bool) -> CmdResult {
    let mut p = p.clone();
    let params = p.as_object_mut().ok_or("service parameters must be an object")?;
    params.insert("tiles".into(), json!(if crossed_origin { crate::render::rustgis_tiles::logins::inner(template) } else { template }));
    if !crossed_origin {
        return s.run("service.add", &p);
    }
    params.remove("connection");
    match crate::service_logins::anonymously(s, true, |s| s.run("service.add", &p)) {
        Ok(r) => r,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Native discovery happens inside `service.add`, whose outer hook still holds its original
/// connection. Narrow the actual tile creation and tag its anonymous provenance before that
/// hook can consider login adoption. No second command admission or default User scope.
fn add_tiles(s: &mut Session, p: &Value, crossed_origin: bool) -> CmdResult {
    if !crossed_origin {
        return super::tiles::add(s, p);
    }
    let mut p = p.clone();
    if let Some(params) = p.as_object_mut() {
        params.remove("connection");
    }
    let result = crate::service_logins::anonymously(s, true, |s| {
        let before = crate::service_logins::before(s, "map.addTiles", &p)?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| super::tiles::add(s, &p)));
        if let Some(before) = before {
            crate::service_logins::tag(s, &p, before, result.as_ref().ok().and_then(|r| r.as_ref().ok()).unwrap_or(&Value::Null))?;
        }
        match result {
            Ok(r) => r,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    });
    match result {
        Ok(r) => r,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Of a layer's times, those `service.layers` lists from each end of a long list.
const SHOWN_TIMES: usize = 12;

/// A service as the app and other callers see it.
pub fn service_json(svc: &Service) -> Value {
    let layers: Vec<Value> = svc
        .layers
        .iter()
        .map(|l| {
            let offer = match &l.offer {
                Offer::Tiles { template } => json!({"type": "tiles", "url": template}),
                Offer::Features { url } => json!({"type": "features", "url": url}),
                Offer::Style { url } => json!({"type": "style", "url": url}),
                Offer::VectorTiles { template, layers } => json!({"type": "vectorTiles", "url": template, "layers": layers}),
                Offer::Coverage(c) => json!({"type": "coverage", "url": c.endpoint, "describe": rustgis_data::ogc::describe_coverage_url(c), "version": c.version}),
                Offer::Service { url } => json!({"type": "service", "url": url}),
            };
            let mut layer = json!({"name": l.name, "title": l.title, "bbox": l.bbox, "offer": offer, "tilesets": l.tilesets});
            if let Some((min, max)) = l.zooms {
                layer["minZoom"] = json!(min);
                layer["maxZoom"] = json!(max);
            }
            // A layer that lists one time is listed as a plain map: there is no other to pick.
            if let Some(t) = l.time.as_ref().filter(|t| t.changes()) {
                // The first and last few of a long list, and how many (the slider takes them all).
                let values: Vec<&String> = match t.values.len() {
                    n if n > 2 * SHOWN_TIMES => t.values.iter().take(SHOWN_TIMES).chain(t.values.iter().skip(n - SHOWN_TIMES)).collect(),
                    _ => t.values.iter().collect(),
                };
                layer["time"] = json!({"default": t.default, "values": values, "count": t.values.len(), "multiple": t.multiple});
            }
            layer
        })
        .collect();
    let mut notes = svc.notes.clone();
    if svc.withheld_addresses > 0 {
        notes.push(rustgis_data::ogc::QUERY_WITHHELD_NOTICE.replace("{n}", &svc.withheld_addresses.to_string()));
    }
    json!({"kind": svc.kind, "title": svc.title, "count": layers.len(), "layers": layers, "notes": notes})
}

/// A prepared discovery, ordinary notices and counted losses that must survive rollback.
#[cfg(not(target_arch = "wasm32"))]
type DiscoveryRead = (Result<Discovery, String>, Vec<crate::Notice>, Vec<crate::LossNotice>);

/// Holds the worker's counted losses in their structured channel until the admitted command
/// lands. Replaying them as ordinary notices would withdraw them on a mutating error.
#[cfg(not(target_arch = "wasm32"))]
fn discovery_read(read: impl FnOnce(&mut Session) -> Result<Discovery, String>) -> DiscoveryRead {
    let mut copy = Session::new(crate::Project::default());
    let mut result = Err("service discovery did not run".into());
    let mut losses = Vec::new();
    let guard = copy.guarded("Discover Service", false, |s| {
        result = read(s);
        losses = std::mem::take(&mut s.loss_notices);
        Ok(Value::Null)
    });
    (guard.and(result), copy.take_said(crate::notice_text::NoticeText::term("Discover Service")), losses)
}

/// Binds the initiating login before bounded discovery runs on the worker. Supplied documents
/// keep their incremental replay; URL-only listings fetch their documents on that worker.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn listing_ahead(s: &mut Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    let owned = without_token(p)?;
    let p = owned.as_ref().unwrap_or(p);
    let p = crate::service_logins::request_params(s, p)?.into_owned();
    let words = filter_words(&p)?;
    Ok(Some(super::reads::ahead("List Service Layers", "service.layers".into(), move || {
        discovery_read(|s| discover_matching(s, &p, false, &words, None))
    })))
}

/// A pre-fetched feature layer payload downloaded on `service.add`'s worker thread so
/// `add_discovered` installs it without blocking the desktop UI thread.
#[cfg(not(target_arch = "wasm32"))]
struct PreparedFeatureDownload {
    url: String,
    downloaded: Downloaded,
    drawing: Drawing,
    /// The area captured when the download was prepared (`bbox: "view"` is read then).
    area: Option<[f64; 4]>,
}

/// Prepared `service.add` work: discovery plus any pre-fetched feature layer payload, with its
/// notices and counted losses.
#[cfg(not(target_arch = "wasm32"))]
struct PreparedAdd {
    discovery: Result<Discovery, String>,
    features: Option<Result<PreparedFeatureDownload, String>>,
    notices: Vec<crate::Notice>,
    losses: Vec<crate::LossNotice>,
}

/// Finds the layer matching `want` (and optional `source_url`) in `found`.
fn find_discovered_layer<'a>(
    found: &'a Discovery,
    p: &Value,
    want: &str,
) -> Option<(&'a rustgis_data::ogc::ServiceLayer, &'a CapabilitySource)> {
    let candidates = || {
        found
            .service
            .layers
            .iter()
            .zip(&found.sources)
            .filter(|(_, source)| ps(p, "source_url").is_none_or(|s| same_address(s, &source.address)))
    };
    candidates()
        .find(|(l, _)| l.name == want)
        .or_else(|| candidates().find(|(l, _)| l.name.eq_ignore_ascii_case(want) || l.title.eq_ignore_ascii_case(want)))
}

/// Prepares supplied or URL-only discovery and (for discovered feature layers) the feature payload
/// download off the desktop UI thread under the initiating login. A call `add` would refuse for
/// its address, missing layer, invalid bbox or mask is refused here, before any fetch; a feature
/// layer given a mask, which `add` refuses once its service is read, isn't downloaded (#2530).
/// Cancel is looked at between documents and pages: one HTTP download, up to
/// [`BLOCKING_TIMEOUT`](crate::render::rustgis_tiles::cache::BLOCKING_TIMEOUT), is a long step
/// without a check.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn adding_ahead(s: &mut Session, p: &Value) -> Result<Option<super::reads::ReadWork>, String> {
    if !s.policy_user() {
        return Ok(None);
    }
    let masked = service_mask(s, p)?;
    let owned = without_token(p)?;
    let p = owned.as_ref().unwrap_or(p);
    let p = crate::service_logins::request_params(s, p)?.into_owned();
    url_of(&p)?;
    let want = ps(&p, "layer").map(str::trim).filter(|l| !l.is_empty()).ok_or("layer is required")?.to_string();
    let area = features_area(s, &p)?;
    let leaving = leaves_waits(s);
    let session_anonymous = s.web_logins.is_anonymous();
    Ok(Some(super::reads::ahead("Add Service Layer", "service.add".into(), move || {
        let mut copy = Session::new(crate::Project::default());
        copy.web_logins.set_anonymous(session_anonymous);
        let mut discovery = Err("service discovery did not run".into());
        let mut features = None;
        let mut losses = Vec::new();
        let guard = copy.guarded("Add Service Layer", false, |tmp| {
            let explicit_map = ps(&p, "tiles").filter(|_| want == "map").map(|t| (t, ps(&p, "source_url")));
            discovery = discover(tmp, &p, false, explicit_map);
            if !leaving
                && !masked
                && let Ok(found) = &discovery
                && let Some((layer, source)) = find_discovered_layer(found, &p, &want)
                && let Offer::Features { url: items } = &layer.offer
            {
                let where_clause = match p.get("where") {
                    None | Some(Value::Null) => Ok(None),
                    Some(Value::String(clause)) if !clause.trim().is_empty() => Ok(Some(clause.as_str())),
                    Some(_) => Err("where must be a non-empty service SQL clause".to_string()),
                };
                if let Ok(where_clause) = where_clause {
                    let filtered = where_clause
                        .map(|clause| {
                            rustgis_data::ogc::features_where(items.as_str(), clause)
                                .ok_or("where is only supported for ArcGIS feature layers")
                        })
                        .transpose();
                    if let Ok(filtered) = filtered {
                        let where_hint = where_clause.is_none() && rustgis_data::ogc::features_where(items.as_str(), "1=1").is_some();
                        let items = filtered.as_deref().unwrap_or(items.as_str());
                        let asked = area.and_then(|a| rustgis_data::ogc::features_in_area(items, a));
                        let given = p.get("bbox").is_some_and(|b| !b.is_null() && *b != "full");
                        let from = asked.as_deref().unwrap_or(items);
                        let crossed = source.crossed_origin || crosses_origin(&source.address, from);
                        let from = if crossed { crate::render::rustgis_tiles::logins::inner(from) } else { from };
                        let anonymous = crossed || session_anonymous || super::b(&p, "anonymous") == Some(true);
                        let name = ps(&p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&layer.title).to_string();
                        features = Some(
                            fetch_service_layer(tmp, &name, from, source.public, anonymous)
                                .map(|(url, downloaded, drawing)| PreparedFeatureDownload { url, downloaded, drawing, area })
                                .map_err(|e| slow_whole_layer(e, given, where_hint)),
                        );
                    }
                }
            }
            losses = std::mem::take(&mut tmp.loss_notices);
            Ok(Value::Null)
        });
        PreparedAdd {
            discovery: guard.and(discovery),
            features,
            notices: copy.take_said(crate::notice_text::NoticeText::term("Add Service Layer")),
            losses,
        }
    })))
}

/// Takes only `service.add`'s admitted discovery and optional pre-fetched feature payload.
#[cfg(not(target_arch = "wasm32"))]
fn prepared_add(s: &mut Session) -> Option<(Result<Discovery, String>, Option<Result<PreparedFeatureDownload, String>>)> {
    super::reads::take::<PreparedAdd>(s, "service.add").map(|prepared| {
        for loss in prepared.losses {
            s.notify_counted(loss.code, loss.template, loss.count);
        }
        for notice in prepared.notices {
            s.relay_notice(notice);
        }
        (prepared.discovery, prepared.features)
    })
}

/// Takes only this command's admitted discovery and forwards its error-path notices.
#[cfg(not(target_arch = "wasm32"))]
fn prepared_discovery(s: &mut Session, command: &str) -> Option<Result<Discovery, String>> {
    super::reads::take::<DiscoveryRead>(s, command).map(|(result, notices, losses)| {
        for loss in losses {
            s.notify_counted(loss.code, loss.template, loss.count);
        }
        for notice in notices {
            s.relay_notice(notice);
        }
        result
    })
}

/// Normalizes the filter once for both synchronous and prepared discovery.
fn filter_words(p: &Value) -> Result<Vec<String>, String> {
    Ok(match p.get("filter") {
        None | Some(Value::Null) => Vec::new(),
        // Each word once: a repeated one would be looked for again in every layer it's in.
        Some(Value::String(f)) => {
            let mut words: Vec<String> = f.split_whitespace().map(str::to_lowercase).collect();
            words.sort_unstable();
            words.dedup();
            words
        }
        Some(_) => return Err("filter must be text: the words a layer's title or name must all contain".into()),
    })
}

/// Lists bounded capabilities, consuming the desktop's prepared parse when present. Supplied
/// documents replay identically on the browser; omission notices survive either path.
pub(crate) fn layers(s: &mut Session, p: &Value) -> CmdResult {
    let owned = without_token(p)?;
    let p = owned.as_ref().unwrap_or(p);
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let words = filter_words(p)?;
    #[cfg(not(target_arch = "wasm32"))]
    let mut found = match prepared_discovery(s, "service.layers") {
        Some(result) => result?,
        None => discover_matching(s, p, false, &words, None)?,
    };
    #[cfg(target_arch = "wasm32")]
    let mut found = discover_matching(s, p, false, &words, None)?;
    // A search reads again what a listing read (Add From Service's, once per pause in typing),
    // so the listing's notice isn't repeated; the answer's notes still say it (#1577).
    if words.is_empty() {
        notify_withheld(s, found.service.withheld_addresses);
    }
    let searched = !words.is_empty();
    // The layers read, or with a filter those matching it.
    let found_layers = found.service.layers.len();
    let of = if searched { format!("{found_layers} matching layers") } else { layer_count(&found.service) };
    let mut cut = None;
    if let Some(listed) = found.service.listed.filter(|&listed| listed < found_layers) {
        found.service.layers.truncate(listed);
        let note = format!("only the first {listed} of {of} are listed; service.add takes any of them by name");
        found.service.notes.push(note.clone());
        cut = Some(note);
    }
    let mut out = service_json(&found.service);
    // How many there are, for a window that says it its own way: `listedNote` says the list
    // stops (Add From Service searches past it with `filter`), and `atLeast` that the document
    // has more than were read.
    let past_limit = found.service.past_read_limit.is_some();
    if cut.is_some() || past_limit || searched {
        out["total"] = json!(found.read);
    }
    // (With a filter, `total` counts every layer read, and `matched` those matching it.)
    if searched {
        out["matched"] = json!(found_layers);
    }
    if past_limit {
        out["atLeast"] = json!(true);
    }
    if let Some(note) = cut {
        out["listedNote"] = json!(note);
    }
    if let Some(layers) = out.get_mut("layers").and_then(Value::as_array_mut) {
        for (layer, source) in layers.iter_mut().zip(found.sources) {
            layer_source(layer, source);
        }
    }
    if let Some(next) = found.next {
        out["next"] = json!(next);
    }
    if !s.policy_user() {
        crate::sources::redact_url_fields(&mut out);
    }
    Ok(out)
}

/// How many layers a service has, for a note: those read, when the document goes past the limit.
fn layer_count(service: &Service) -> String {
    let total = service.layers.len();
    if service.past_read_limit.is_some() { format!("the {total} layers read") } else { format!("{total} layers") }
}

/// The error for a name the document doesn't give. It may also be past what is read of the
/// document, which can't be told from a mistyped name, so that is said beside it.
fn not_listed(url: &str, what: &str, want: &str, service: &Service) -> String {
    let total = service.layers.len();
    let past_limit = service.past_read_limit.as_deref();
    let listing = match (service.listed.filter(|&listed| listed < total), past_limit) {
        (Some(listed), _) => format!("service.layers lists the first {listed} of {}", layer_count(service)),
        (None, Some(_)) => "service.layers lists those read".to_string(),
        (None, None) => "service.layers lists them".to_string(),
    };
    match past_limit {
        Some(why) => crate::sources::message_with_address(url, &format!("no {what} '{want}' ({listing}; {why})")),
        None => crate::sources::message_with_address(url, &format!("no {what} '{want}' ({listing})")),
    }
}

/// Publishes the selected document and its already-resolved feature login provenance.
fn layer_source(layer: &mut Value, source: CapabilitySource) {
    let foreign_features = layer.get("offer").is_some_and(|offer| {
        offer.get("type").and_then(Value::as_str) == Some("features")
            && ps(offer, "url").is_some_and(|url| crosses_origin(&source.address, url))
    });
    layer["source_url"] = json!(&*source.address);
    if source.crossed_origin || foreign_features {
        layer["anonymous"] = json!(true);
        if let Some(url) = layer.get_mut("offer").and_then(|o| o.get_mut("url"))
            && let Some(value) = url.as_str()
        {
            *url = json!(crate::render::rustgis_tiles::logins::inner(value));
        }
    }
}

/// Counts destinations, not pairs; clean discovery emits no credential-forwarding notice.
fn notify_withheld(s: &mut Session, count: u32) {
    s.notify_counted(None, rustgis_data::ogc::QUERY_WITHHELD_NOTICE, count);
}

/// Refuses a mask (#2530) given to a service layer that isn't added as map tiles.
pub const MASK_NOT_TILES: &str =
    "mask is only supported for a layer added as map tiles, such as a WMS, WMTS, OGC API map tiles or map service layer";

/// Checks a service layer's `mask` (#2530) as map.setTiles checks it, before the service is read,
/// and says whether one is given. A WFS or WCS layer is never added as map tiles: one asked for by
/// that type is refused a mask here; one found to be so is refused when its service is read.
fn service_mask(s: &Session, p: &Value) -> Result<bool, String> {
    let masked = super::effects::tile_mask(s.map(), p)?.flatten().is_some();
    if masked && ps(p, "type").map(str::trim).is_some_and(|t| t.eq_ignore_ascii_case("wfs") || t.eq_ignore_ascii_case("wcs")) {
        return Err(MASK_NOT_TILES.into());
    }
    Ok(masked)
}

/// Binds Add Service Layer's call: its `layer` is the service's, kept with its address as any
/// loader's dataset is, and its `mask`'s polygon layer is bound as map.addTiles binds it (#2530).
fn add_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::tiles::add_inputs(input, p)?;
    inputs.state = json!({"dataset": p.get("layer")});
    Ok(inputs)
}

/// Adds one of a service's layers: map layers as tiles (an overlay), a style as a style, features
/// downloaded. The desktop discovers the service's documents, supplied or fetched, off the frame
/// before this command selects and applies its layer; CLI and browser calls discover synchronously.
pub(crate) fn add(s: &mut Session, p: &Value) -> CmdResult {
    // A refused mask (#2530) is refused before the service is read or anything added.
    service_mask(s, p)?;
    let owned = without_token(p)?;
    let p = owned.as_ref().unwrap_or(p);
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let url = url_of(p)?.to_string();
    let want = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()).ok_or("layer is required")?;
    let leaving = leaves_waits(s);
    let reads_off_frame = leaving && ps(p, "text").is_none();
    let explicit_map = ps(p, "tiles").filter(|_| want == "map").map(|tiles| (tiles, ps(p, "source_url")));
    #[cfg(not(target_arch = "wasm32"))]
    let (found, prefetched_features) = match prepared_add(s) {
        Some((result, features)) => (result?, features),
        None => (discover(s, p, reads_off_frame, explicit_map)?, None),
    };
    #[cfg(target_arch = "wasm32")]
    let found = discover(s, p, reads_off_frame, explicit_map)?;
    let mut withheld = found.service.withheld_addresses;
    let result = match found.next.as_deref().filter(|_| reads_off_frame) {
        Some(next) => waiting_for(s, next),
        None => add_discovered(
            s,
            p,
            &url,
            want,
            &found,
            &mut withheld,
            leaving,
            #[cfg(not(target_arch = "wasm32"))]
            prefetched_features,
        ),
    };
    notify_withheld(s, withheld);
    result
}

/// Adds from an already-read listing, accumulating resolver losses for `add`'s single notice
/// epilogue. Validation and execution errors return unchanged through that epilogue too. With
/// `leaving`, what it would wait for is left off the frame ([`leaves_waits`]).
fn add_discovered(
    s: &mut Session,
    p: &Value,
    url: &str,
    want: &str,
    found: &Discovery,
    withheld: &mut u32,
    leaving: bool,
    #[cfg(not(target_arch = "wasm32"))] prefetched_features: Option<Result<PreparedFeatureDownload, String>>,
) -> CmdResult {
    let (layer, source) = find_discovered_layer(found, p, want).ok_or_else(|| {
        // A layer the listing left out, and why (a collection of 3D Tiles, say).
        let quoted = format!("'{}'", want.to_lowercase());
        let left_out = |n: &&String| n.contains(rustgis_data::ogc::LEFT_OUT_3D) && n.to_lowercase().contains(&quoted);
        match (found.service.notes.iter().find(left_out), &found.error) {
            (Some(why), _) => crate::sources::message_with_address(url, &format!("no layer '{want}': {why}")),
            // Discovery stopped before reaching it: the refusal that stopped it, not just "no layer".
            (None, Some(error)) => format!("no layer '{want}' among those found before the discovery stopped: {error}"),
            (None, None) => not_listed(url, "layer", want, &found.service),
        }
    })?;
    let capability_crossed = source.crossed_origin;
    // What a document read from the internet lists is fetched only from there (#1560).
    let public = source.public;
    let source = &*source.address;
    // A time-enabled layer follows the time slider, at each of its steps, unless a time is asked
    // for: one of its times (the layer named with it), or "default" (`false`), the service's.
    // (`"time": true`, the slider, as for a Zarr variable, `layer.addZarr`'s.)
    // A year given as a number is that time; an empty one, as before, the service's default.
    let given: Option<String> = match p.get("time") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(true)) => Some("slider".into()),
        Some(Value::Bool(false)) => Some("default".into()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::String(t)) if t.trim().is_empty() => Some("default".into()),
        Some(Value::String(t)) => Some(t.trim().to_string()),
        Some(_) => return Err(format!("{}: time is a date, \"slider\" or \"default\"", layer.title)),
    };
    let asked = given.as_deref();
    let pinned = asked.is_some_and(|a| a.eq_ignore_ascii_case("default"));
    let slider = match (&layer.time, asked) {
        (Some(t), Some(a)) if a.eq_ignore_ascii_case("slider") => Some(t.slider().ok_or_else(|| match t.changes() {
            _ if t.values.is_empty() && t.cut > 0 => format!(
                "{}: its {} times are left out, past the {} RustGIS keeps for one document's layers, so there is nothing for the time slider to step through",
                layer.title,
                t.cut,
                rustgis_data::ogc::MAX_DOCUMENT_TIME_VALUES
            ),
            true => format!("{}: its times aren't dates the time slider can step to (give one of them as time)", layer.title),
            false => format!(
                "{}: it lists only one time, {}: nothing for the time slider to step through",
                layer.title,
                t.values.first().unwrap_or(&t.default)
            ),
        })?),
        (None, Some(a)) if a.eq_ignore_ascii_case("slider") => {
            return Err(format!("{}: the layer has no time to follow the time slider with", layer.title));
        }
        // None asked: on the slider when its times are dates it steps to, at its default if not.
        (Some(t), None) => t.slider(),
        _ => None,
    };
    let asked = asked.filter(|_| slider.is_none() && !pinned);
    let time = match (&layer.time, asked) {
        // A WMS layer's: a list of times or an interval when it takes several (WMS 1.3.0 Annex C).
        (Some(l), Some(t)) if l.multiple => Some(rustgis_data::ogc::checked_wms_time(t)?),
        (Some(_), Some(t)) => Some(rustgis_data::ogc::checked_time(t)?),
        (Some(_), None) if slider.is_some() => None,
        (Some(t), None) => Some(t.default.clone()),
        (None, Some(_)) => return Err(format!("{}: the layer has no time to pick (leave time out)", layer.title)),
        (None, None) => None,
    };
    // A mask is a map tile layer's (#2530): refused for another kind first, so that on a drawing's
    // map a feature layer isn't told about tiles.
    if service_mask(s, p)? {
        if !matches!(layer.offer, Offer::Tiles { .. }) {
            return Err(MASK_NOT_TILES.into());
        }
        super::tiles::added_mask(s, p)?;
    }
    // (A layer far down a document may have lost its times to the document's cap.)
    if let Some(t) = layer.time.as_ref().filter(|t| t.cut > 0) {
        s.notify(
            format!(
                "{}: {} of its times are left out: RustGIS keeps at most {} for a layer and {} for one document's layers",
                layer.title,
                t.cut,
                rustgis_data::ogc::MAX_TIME_VALUES,
                rustgis_data::ogc::MAX_DOCUMENT_TIME_VALUES
            ),
            false,
        );
    }
    let where_clause = match p.get("where") {
        None | Some(Value::Null) => None,
        Some(Value::String(clause)) if !clause.trim().is_empty() => Some(clause.as_str()),
        Some(_) => return Err("where must be a non-empty service SQL clause".into()),
    };
    if where_clause.is_some() && !matches!(layer.offer, Offer::Features { .. }) {
        return Err("where is only supported for ArcGIS feature layers".into());
    }
    let title = match (&time, asked) {
        (Some(t), Some(_)) => format!("{} {t}", layer.title),
        _ => layer.title.clone(),
    };
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&title).to_string();
    // The first layer added to an empty map is framed; a later one leaves the view where it is,
    // as removing a layer does (an area asked for has its own rule, below).
    let empty_before = super::map_is_empty(s);
    let zoom = |s: &mut Session| {
        if empty_before && let Some([w, so, e, n]) = layer.bbox {
            s.zoom_to(&rustgis_geom::Extent::new(w, so, e, n));
        }
    };
    // An OGC API layer's tiles: the template its tileset advertises (given, or read now), else
    // the usual path.
    let advertised = match (&layer.tilesets, ps(p, "tiles")) {
        // The app read it, and recorded a template from a document on the internet as such.
        (Some(list), Some(t)) => AdvertisedTemplate {
            // Judged by where the app read its documents (recorded from the internet, or not).
            template: Some(checked_template(
                (if public { Reach::Public } else { Reach::Local }).narrow(cache::ceiling_for(list)).narrow(cache::ceiling_for(t)),
                t,
            )?),
            crossed_origin: crosses_origin(source, list) || crosses_origin(list, t),
            fallback: None,
            // Held to the internet when the template or the list naming it was read from there.
            public: cache::ceiling_for(t) == Reach::Public || cache::ceiling_for(list) == Reach::Public,
        },
        (Some(list), None) if leaving => {
            match left_template(s, source, list, matches!(layer.offer, Offer::VectorTiles { .. }), withheld, public)? {
                LeftTemplate::Read(advertised) => advertised,
                LeftTemplate::Waiting(doc) => return waiting_for(s, &doc),
            }
        }
        (Some(list), None) => {
            let anonymous = s.web_logins.is_anonymous() || super::b(p, "anonymous") == Some(true);
            let advertised =
                advertised_template(source, list, matches!(layer.offer, Offer::VectorTiles { .. }), withheld, public, anonymous);
            if let Some(note) = &advertised.fallback {
                s.notify(note.clone(), false);
            }
            advertised
        }
        _ => AdvertisedTemplate::default(),
    };
    let public = public || advertised.public;
    // The layer's own requests are made later, by the map: the restriction goes with them.
    let restrict = |url: &str| {
        if public {
            cache::restrict_to_public(url);
        }
    };
    match &layer.offer {
        Offer::Tiles { template } => {
            let template = advertised.template.as_deref().unwrap_or(template.as_str());
            let crossed_origin = capability_crossed || advertised.crossed_origin || crosses_origin(source, template);
            let template = match (&time, &slider) {
                // Its time written as the layer writes its times, filled at each step.
                (_, Some(st)) => template.replace("{Time}", &format!("{{date:{}}}", st.format)),
                (Some(t), None) => rustgis_data::ogc::with_time(template, t),
                (None, None) => template.to_string(),
            };
            restrict(&template);
            // With its legends, as its service gives them (none: no key, as before).
            let mut add = json!({"url": template, "kind": "raster", "name": name, "overlay": true, "bounds": layer.bbox, "connection":p.get("connection"), "mask": p.get("mask")});
            // A layer its service draws on request (a WMS, an ArcGIS map service) is asked for
            // as one picture of the view, so its symbols and labels aren't cut at tile edges
            // (#1162); `map.setTiles` turns it back to tiles.
            if rustgis_map::tiles::drawn_on_request(&template) {
                add["singleImage"] = json!(true);
            }
            // The zooms its service draws it at (a WMS layer's scale hints, a WMTS layer's matrices):
            // closer in, its finest tiles are stretched rather than asked for.
            if let Some((min, max)) = layer.zooms {
                add["minZoom"] = json!(min);
                add["maxZoom"] = json!(max);
            }
            // The time slider, when it is off, turned on with the layer's steps (one that is on
            // keeps its own); it starts at the layer's default.
            let fresh = s.map().time.is_none();
            if let Some(st) = slider.as_ref().filter(|_| fresh) {
                match &st.steps {
                    SliderSteps::Dates(dates) => add["dates"] = json!(dates),
                    SliderSteps::Every { start, end, unit, interval } => {
                        add["start"] = json!(start);
                        add["end"] = json!(end);
                        add["unit"] = json!(unit.code());
                        add["interval"] = json!(interval);
                    }
                }
            }
            // Count pictures left out because their addresses fail the layer's checks.
            let legends = rustgis_map::tiles::checked_legends(layer.legends.iter().cloned());
            // Fetched later by the Layers pane and the print layout, each within its own record.
            for legend in &legends {
                restrict(&legend.url);
            }
            let offered = layer.legends.len().min(rustgis_data::ogc::MAX_LEGENDS);
            s.notify_counted(
                Some(rustgis_data::loss::LossCode::DroppedLegend),
                LEGENDS_LEFT_OUT_NOTICE,
                // Those its address checks refused, and those the service offered that RustGIS
                // can't show (another format, or an `ftp:` address).
                u32::try_from(offered.saturating_sub(legends.len()).saturating_add(layer.legends_left_out)).unwrap_or(u32::MAX),
            );
            if !legends.is_empty() {
                add["legend"] = json!(legends);
            }
            let mut r = add_tiles(s, &add, crossed_origin)?;
            // A WMS layer's GetFeatureInfo request, for identify.
            let added = r["index"].as_u64().and_then(|i| usize::try_from(i).ok());
            if let Some(t) = added.and_then(|i| s.map_mut().tiles.get_mut(i)) {
                t.feature_info = layer.feature_info.clone();
                // Learned from a document read from the internet: asked only there.
                t.feature_info_public = public;
                if t.anonymous
                    && let Some(info) = &mut t.feature_info
                {
                    info.url = crate::render::rustgis_tiles::logins::inner(&info.url).to_string();
                }
            }
            if let Some(at) = slider.as_ref().filter(|_| fresh).and_then(|st| st.at) {
                super::time::set(s, &json!({"date": at}))?;
                // Its address at the step the slider went to.
                if let Some(t) = added.and_then(|i| s.map().tiles.get(i)) {
                    r["url"] = json!(crate::sources::redact(&t.url));
                }
            }
            // A slider already on keeps its steps: the service may have no map for some of them.
            let current = s.map().time.as_ref().map(|t| t.current);
            if let (Some(st), Some(now), false) = (&slider, current, fresh)
                && !st.has(now)
            {
                s.notify(
                    format!(
                        "{name}: follows the time slider's steps, and its service lists other times, so it may draw nothing at some of them"
                    ),
                    false,
                );
            }
            zoom(s);
            Ok(r)
        }
        Offer::VectorTiles { template, layers } => {
            let template = advertised.template.as_deref().unwrap_or(template.as_str());
            let crossed_origin = capability_crossed || advertised.crossed_origin || crosses_origin(source, template);
            restrict(template);
            // A service may name more than a tile layer keeps, or names it can't keep.
            let named: Vec<&String> =
                layers.iter().filter(|n| rustgis_map::tiles::valid_named_layer(n)).take(rustgis_map::tiles::MAX_NAMED_LAYERS).collect();
            let r = add_tiles(
                s,
                &json!({"url": template, "kind": "vector", "name": name, "layers": named, "overlay": true, "bounds": layer.bbox, "connection":p.get("connection")}),
                crossed_origin,
            )?;
            s.notify_counted(
                Some(rustgis_data::loss::LossCode::DroppedTileSourceLayers),
                "{n} source layer names of a vector tile service were left out: a tile layer keeps at most 64, each non-blank, of at most 200 bytes and without control characters",
                u32::try_from(layers.len() - named.len()).unwrap_or(u32::MAX),
            );
            zoom(s);
            Ok(r)
        }
        // A style draws the whole look of the map, so it goes in as a basemap, under the layers,
        // and does not count as content (see `super::map_is_empty`): adding a layer after it frames
        // the map again. Documented in docs/user-guide/data-formats.md.
        Offer::Style { url: style } => {
            restrict(style.as_str());
            let r = add_tiles(
                s,
                &json!({"url": style, "kind": "style", "name": name, "bounds": layer.bbox, "connection":p.get("connection")}),
                capability_crossed || crosses_origin(source, style.as_str()),
            )?;
            zoom(s);
            Ok(r)
        }
        Offer::Service { url: open } => Err(crate::sources::message_with_address(
            url,
            &format!(
                "'{want}' is a folder or service the directory lists: list its layers (service.layers with url {})",
                crate::sources::address_in_message(open.as_str())
            ),
        )),
        Offer::Coverage(c) => {
            let anonymous = capability_crossed
                || crosses_origin(source, &c.endpoint)
                || s.web_logins.is_anonymous()
                || super::b(p, "anonymous") == Some(true);
            let (get, _, _, asked) = match ps(p, "describe") {
                // A plugin's command: its description read off the frame, as its documents are.
                None if leaving => {
                    let c = coverage_for(c, anonymous);
                    let described = describe_address(&c);
                    restrict(&described);
                    let Some(read) = s.left_document(&described).map_err(|e| format!("{}: {e}", c.id))? else {
                        return waiting_for(s, &described);
                    };
                    let bytes = read.map_err(|e| format!("{}: {e}", c.id))?;
                    let info = rustgis_data::ogc::parse_describe(&c, &bytes)?;
                    // Recorded by the read if it came from the internet, as in `coverage_request`.
                    let public = public || cache::ceiling_for(&described) == Reach::Public;
                    let (get, area, asked) = coverage_request_from(s, p, &c, &info, public)?;
                    (get, area, described, asked)
                }
                _ => coverage_request(s, p, c, anonymous, public)?,
            };
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (get, asked);
                Err(crate::sources::message_with_address(
                    &url,
                    "in the web app, Home › Add › Add Data › From Service downloads the coverage",
                ))
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                // The system it is asked in, when its own: an answer that doesn't say it is read in it.
                let asked_code = asked.map(|c| c.code());
                crate::service_logins::anonymously(s, anonymous, |s| {
                    if leaving {
                        // (Whole: a coverage's address may end in .tif, and it is read as a raster.)
                        let mut q = json!({"url": get, "name": name, "coverage": true, "whole": true, "fromDocument": public});
                        if let Some(code) = &asked_code {
                            q["coverageCrs"] = json!(code);
                        }
                        // In the units asked for: its bands' scales applied unless `"scaled": false`.
                        if let Some(scaled) = p.get("scaled").filter(|v| !v.is_null()) {
                            q["scaled"] = scaled.clone();
                        }
                        return super::layer::add_url(s, &q);
                    }
                    let fetch_get = crate::service_logins::fetch_url(anonymous, &get);
                    let bytes = crate::render::rustgis_tiles::cache::download_blocking(&fetch_get)
                        .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, &name))?;
                    coverage_check(&name, &bytes)?;
                    let mut named = json!({"name": name});
                    if let Some(scaled) = p.get("scaled").filter(|v| !v.is_null()) {
                        named["scaled"] = scaled.clone();
                    }
                    let r = super::raster::add_coverage_bytes(s, &named, format!("{name}.tif"), bytes, asked)?;
                    mark_service_source(s, &r, &get);
                    Ok(r)
                })
                .unwrap_or_else(|e| std::panic::resume_unwind(e))
            }
        }
        Offer::Features { url: items } => {
            let filtered = where_clause
                .map(|clause| {
                    rustgis_data::ogc::features_where(items.as_str(), clause).ok_or("where is only supported for ArcGIS feature layers")
                })
                .transpose()?;
            // An ArcGIS layer read whole and too slow is pointed to `"where"` too.
            let where_hint = where_clause.is_none() && rustgis_data::ogc::features_where(items.as_str(), "1=1").is_some();
            let items = filtered.as_deref().unwrap_or(items.as_str());
            #[cfg(not(target_arch = "wasm32"))]
            let prefetched = (!leaving).then_some(prefetched_features).flatten().transpose()?;
            #[cfg(not(target_arch = "wasm32"))]
            let area = match &prefetched {
                Some(done) => done.area,
                None => features_area(s, p)?,
            };
            #[cfg(target_arch = "wasm32")]
            let area = features_area(s, p)?;
            let asked = area.and_then(|a| rustgis_data::ogc::features_in_area(items, a));
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (items, asked, where_hint);
                Err(crate::sources::message_with_address(
                    &url,
                    "in the web app, Home › Add › Add Data › From Service downloads the features",
                ))
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                // An area asked for, whether or not the request could carry it: a slow whole layer
                // then says so, and doesn't suggest the `bbox` already given.
                let given = p.get("bbox").is_some_and(|b| !b.is_null() && *b != "full");
                let from = asked.as_deref().unwrap_or(items);
                let crossed = capability_crossed || crosses_origin(source, from);
                let from = if crossed { crate::render::rustgis_tiles::logins::inner(from) } else { from };
                let anonymous = crossed || s.web_logins.is_anonymous() || super::b(p, "anonymous") == Some(true);
                crate::service_logins::anonymously(s, anonymous, |s| {
                    // An area request keeps the view until the requested box is applied below.
                    let keep_view = asked.is_some().then_some(false);
                    // A plugin's command: downloaded off the frame as Add From Service does, added,
                    // and its command run again, which is answered here and goes on (#1319).
                    let left = leaving.then(|| {
                        let mut q = json!({"url": from, "name": name, "service": true, "fromDocument": public});
                        if let Some(bounds) = layer.bbox {
                            q["bounds"] = json!(bounds);
                        }
                        if let Some(zoom) = keep_view {
                            q["zoom"] = json!(zoom);
                        }
                        q
                    });
                    // (By the run that has its answer: a run that waits is undone, and this goes with it.)
                    if given && asked.is_none() && left.as_ref().is_none_or(|q| s.rerun_has(q)) {
                        let why = if area.is_none() { "an area across the antimeridian" } else { "its request can't carry an area" };
                        s.notify(format!("{name}: {why}, so the whole layer is asked for"), false);
                    }
                    let mut r = if let Some(q) = left {
                        let r = super::layer::add_url(s, &q).map_err(|e| slow_whole_layer(e, given, where_hint))?;
                        if r.get("pending").is_some() {
                            return Ok(r);
                        }
                        r
                    } else if let Some(PreparedFeatureDownload { url: resolved_url, downloaded, drawing, .. }) = prefetched {
                        let file = |_: &[u8]| Ok(format!("{name}.geojson"));
                        install_service_layer(
                            s,
                            &json!({"name": name}),
                            &name,
                            &resolved_url,
                            downloaded,
                            drawing,
                            layer.bbox,
                            keep_view,
                            file,
                        )?
                    } else {
                        let file = |_: &[u8]| Ok(format!("{name}.geojson"));
                        add_service_layer(s, &json!({"name": name}), &name, from, layer.bbox, public, keep_view, file)
                            .map_err(|e| slow_whole_layer(e, given, where_hint))?
                    };
                    // Over an area, the features crossing it: the view stays, or goes to a box given
                    // (the whole layer's bounds would show a country to fill one state).
                    match (asked.is_some(), area, p.get("bbox")) {
                        (true, Some([w, so, e, n]), Some(Value::Array(_))) => {
                            s.zoom_to(&rustgis_geom::Extent::new(w, so, e, n));
                        }
                        (true, ..) => {}
                        _ => zoom(s),
                    }
                    if let (Some(_), Some(out)) = (&asked, r.as_object_mut()) {
                        out.insert("area".into(), json!(area));
                    }
                    Ok(r)
                })
                .unwrap_or_else(|e| std::panic::resume_unwind(e))
            }
        }
    }
}

/// The area a service's features are asked for over: a `bbox` given (`[west, south, east,
/// north]`, or `"view"`, the map's), else none, for the whole layer (`"full"` says so). A box
/// across the antimeridian asks for the whole layer too, as `catalog.search` does.
fn features_area(s: &Session, p: &Value) -> Result<Option<[f64; 4]>, String> {
    match p.get("bbox") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(f)) if f == "full" => Ok(None),
        Some(_) => Ok(Some(super::catalogs::area(s, p)?).filter(|a| a[0] <= a[2])),
    }
}

/// A whole layer too slow to download while a command waits: the error says an area can be asked
/// for instead, unless one was (`area_given`), and, for an ArcGIS layer read without one
/// (`where_hint`), a `"where"` clause.
#[cfg(not(target_arch = "wasm32"))]
fn slow_whole_layer(e: String, area_given: bool, where_hint: bool) -> String {
    const AREA: &str = "in an area only, with \"bbox\": [west, south, east, north] or \"view\"";
    const CLAUSE: &str = "a \"where\" clause matches (SQL in the layer's field names)";
    if !timed_out_error(&e) {
        return e;
    }
    match (!area_given, where_hint) {
        (true, false) => format!("{e}; or ask for the features {AREA}"),
        (true, true) => format!("{e}; or ask for the features {AREA}, or for only those {CLAUSE}"),
        (false, true) => format!("{e}; or ask for only the features {CLAUSE}"),
        (false, false) => e,
    }
}

/// The area a coverage is asked for over: `bbox` given, `"full"` (its bounds), or the map's view
/// (the default); within its bounds when they are known.
fn coverage_area(s: &Session, p: &Value, info: &rustgis_data::ogc::CoverageInfo, id: &str) -> Result<[f64; 4], String> {
    let area = match p.get("bbox") {
        Some(Value::String(f)) if f == "full" => {
            info.bbox.ok_or_else(|| format!("{id}: its bounds aren't known; give bbox or use the view"))?
        }
        _ => super::catalogs::area(s, p)?,
    };
    if area[0] > area[2] {
        return Err(format!("{id}: an area across the antimeridian; give it one side at a time"));
    }
    rustgis_data::ogc::coverage_area(info, area).ok_or_else(|| format!("{id}: the coverage has no data in the area"))
}

/// A coverage's GetCoverage address and the area it covers: its description from `"describe"`, or
/// fetched (waiting for it).
/// With `public` (a coverage a document read from the internet lists), its description and its
/// GetCoverage address are fetched only from the internet, here or by the app.
/// The system it asks the coverage in comes with it when that is the coverage's own.
fn coverage_request(
    s: &Session,
    p: &Value,
    c: &Coverage,
    anonymous: bool,
    public: bool,
) -> Result<(String, [f64; 4], String, Option<rustgis_data::raster::Crs>), String> {
    let c = coverage_for(c, anonymous);
    let c = c.as_ref();
    let describe = describe_address(c);
    if public {
        cache::restrict_to_public(&describe);
    }
    let info = match ps(p, "describe") {
        Some(text) => rustgis_data::ogc::parse_describe(c, text.as_bytes())?,
        None => fetch_describe(c, &describe, anonymous)?,
    };
    // A description read from the internet (here, or by the app, which records it) holds the
    // GetCoverage request built from it there too, however the endpoint's name resolves then.
    let public = public || cache::ceiling_for(&describe) == Reach::Public;
    let (get, area, asked) = coverage_request_from(s, p, c, &info, public)?;
    Ok((get, area, describe, asked))
}

/// A coverage as it is asked for: with no saved login when `anonymous`.
fn coverage_for(c: &Coverage, anonymous: bool) -> std::borrow::Cow<'_, Coverage> {
    if anonymous {
        let mut plain = c.clone();
        plain.endpoint = crate::render::rustgis_tiles::logins::inner(&c.endpoint).to_string();
        std::borrow::Cow::Owned(plain)
    } else {
        std::borrow::Cow::Borrowed(c)
    }
}

/// A coverage's DescribeCoverage address.
fn describe_address(c: &Coverage) -> String {
    crate::render::rustgis_tiles::logins::inherit(&c.endpoint, &rustgis_data::ogc::describe_coverage_url(c))
}

/// [`coverage_request`] with its description read.
fn coverage_request_from(
    s: &Session,
    p: &Value,
    c: &Coverage,
    info: &rustgis_data::ogc::CoverageInfo,
    public: bool,
) -> Result<(String, [f64; 4], Option<rustgis_data::raster::Crs>), String> {
    let area = coverage_area(s, p, info, &c.id)?;
    let (get, asked) = rustgis_data::ogc::get_coverage(c, info, area);
    let get = crate::render::rustgis_tiles::logins::inherit(&c.endpoint, &get);
    crate::render::rustgis_tiles::address::check(&get, Some(&c.endpoint))?;
    if public {
        cache::restrict_to_public(&get);
    }
    Ok((get, area, asked))
}

/// Reads a coverage's description, recording one that came from the internet
/// ([`cache::restrict_to_public`]) so the GetCoverage request built from it goes only there.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_describe(c: &Coverage, describe: &str, anonymous: bool) -> Result<rustgis_data::ogc::CoverageInfo, String> {
    let fetch_url = crate::service_logins::fetch_url(anonymous, describe);
    let fetched = cache::download_blocking_with_origin_within(
        &fetch_url,
        cache::MAX_DOWNLOAD,
        cache::BLOCKING_TIMEOUT,
        &[],
        cache::ceiling_for(describe),
    )
    .map_err(cache::large_file_hint)
    .map_err(|e| format!("{}: {e}", c.id))?;
    if fetched.origin.reach() == Reach::Public {
        cache::restrict_to_public(describe);
    }
    rustgis_data::ogc::parse_describe(c, &fetched.bytes)
}

#[cfg(target_arch = "wasm32")]
fn fetch_describe(c: &Coverage, _: &str, _: bool) -> Result<rustgis_data::ogc::CoverageInfo, String> {
    Err(format!("{}: in the web app, the description is read first (give it as \"describe\")", c.id))
}

/// `service.coverage`: the GetCoverage address of a WCS coverage over an area, for the app (which
/// downloads it in the background) and for scripts.
fn coverage(s: &mut Session, p: &Value) -> CmdResult {
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let url = url_of(p)?.to_string();
    let want = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()).ok_or("layer is required")?;
    let found = capabilities(s, p)?;
    notify_withheld(s, found.service.withheld_addresses);
    let (layer, source) = found
        .service
        .layers
        .iter()
        .zip(&found.sources)
        .filter(|(_, source)| ps(p, "source_url").is_none_or(|s| same_address(s, &source.address)))
        .find(|(l, _)| l.name == want || l.name.eq_ignore_ascii_case(want))
        .ok_or_else(|| not_listed(&url, "coverage", want, &found.service))?;
    let Offer::Coverage(c) = &layer.offer else {
        return Err(crate::sources::message_with_address(&url, &format!("'{want}' isn't a WCS coverage")));
    };
    let anonymous = source.crossed_origin
        || crosses_origin(&source.address, &c.endpoint)
        || s.web_logins.is_anonymous()
        || crate::cmd::asks_anonymous(p);
    let (get, area, describe, asked) = coverage_request(s, p, c, anonymous, source.public)?;
    let mut out = json!({"url": get, "name": layer.title, "bbox": area, "describe": describe});
    // The system the request asks the coverage in, when its own: given to the add as
    // `coverageCrs`, for an answer that doesn't say it.
    if let Some(crs) = asked {
        out["coverageCrs"] = json!(crs.code());
    }
    if anonymous {
        out["anonymous"] = json!(true);
    }
    if !s.policy_user() {
        crate::sources::redact_url_fields(&mut out);
    }
    Ok(out)
}

/// Said when the records read are those of an area asked for without its coordinate system.
pub const AREA_UNNAMED: &str = "the catalogue answered with an exception when the area's coordinate system was named (CRS84), so it was asked again without it, longitude first";

/// Said when an area across the antimeridian was given: it isn't asked for ([`search_area`]).
pub const AREA_ACROSS_ANTIMERIDIAN: &str =
    "the area crosses the antimeridian, which the catalogue isn't asked for: the whole catalogue is searched";

/// The notes `catalog.search` gives about its words alone, the same on every page of a search:
/// control characters left out and words cut.
pub fn words_notes(query: &str) -> Vec<String> {
    let (_, unwritable, cut) = rustgis_data::ogc::search_words(query);
    let mut notes = Vec::new();
    if unwritable > 0 {
        notes.push(format!("control characters left out of the words searched for: {unwritable}"));
    }
    if cut > 0 {
        notes.push(format!("the words are cut to {} characters; left out: {cut}", rustgis_data::ogc::MAX_SEARCH_WORDS));
    }
    notes
}

/// The area `catalog.search` asks for, if any. A box across the antimeridian isn't asked for: the
/// whole catalogue is searched.
fn search_area(s: &Session, p: &Value) -> Result<Option<[f64; 4]>, String> {
    match p.get("bbox") {
        None | Some(Value::Null) => Ok(None),
        Some(_) => Ok(Some(super::catalogs::area(s, p)?).filter(|a| a[0] <= a[2])),
    }
}

/// Whether `catalog.search` names its area's coordinate system; `None` when it isn't told, so one
/// refused with it named is asked for again without ([`records_again`]).
fn area_named(p: &Value) -> Result<Option<bool>, String> {
    match p.get("bboxCrs") {
        None | Some(Value::Null) => Ok(None),
        Some(v) if v == "CRS84" => Ok(Some(true)),
        Some(v) if v == "none" => Ok(Some(false)),
        Some(_) => Err("bboxCrs is \"CRS84\" or \"none\"".into()),
    }
}

/// The GetRecords request `catalog.search` makes of its parameters (the app fetches it first).
pub fn records_request(s: &Session, p: &Value) -> Result<String, String> {
    let url = url_of(p)?;
    let words = ps(p, "query").unwrap_or("");
    let bbox = search_area(s, p)?;
    let named = area_named(p)?.unwrap_or(true);
    let start = p.get("start").and_then(Value::as_u64).unwrap_or(1).clamp(1, 1_000_000);
    Ok(crate::render::rustgis_tiles::logins::inherit(url, &rustgis_data::ogc::records_url(url, words, bbox, named, start)))
}

/// `catalog.search`'s parameters for asking again after the answer `body`: the catalogue answered
/// an area whose coordinate system was named with an exception, so it is asked for without
/// ([`AREA_UNNAMED`]). With them, the error the answer is. `None` when there is nothing to ask again.
pub fn records_again(s: &Session, p: &Value, body: &[u8]) -> Option<(Value, String)> {
    if area_named(p).ok()?.is_some() || search_area(s, p).ok()?.is_none() || !rustgis_data::ogc::records_refused(body) {
        return None;
    }
    let url = url_of(p).ok()?;
    let refused = crate::sources::message_with_address(url, &rustgis_data::ogc::parse_records(url, body).err()?);
    let mut again = p.clone();
    again.as_object_mut()?.remove("text");
    again["bboxCrs"] = json!("none");
    Some((again, refused))
}

/// The error of a search refused with its area's coordinate system named (`first`) and failed
/// again without (`second`): the first, with what the second says besides.
pub fn refused_again(first: &str, second: &str) -> String {
    use rustgis_data::error::Fail;
    // The second answer's code (a network timeout, #4972) leads the whole, unless the first has one.
    let failure = Fail::from_legacy(second);
    let code = failure.code().filter(|_| Fail::from_legacy(first).code().is_none());
    let second = if code.is_some() { failure.body() } else { second };
    let shared = first.match_indices(": ").filter_map(|(i, _)| first.get(..i + 2)).filter(|label| second.starts_with(label)).last();
    let said = match second.strip_prefix(shared.unwrap_or("")) {
        Some(rest) if first != second => format!("{first} (asked again without the area's coordinate system: {rest})"),
        _ => first.to_string(),
    };
    match code {
        Some(code) => code.message(said),
        None => said,
    }
}

/// A WCS coverage's answer is a GeoTIFF; anything else (an XML exception, an HTML page, plain
/// text) is the service's error, its start reported.
pub(crate) fn coverage_check(name: &str, bytes: &[u8]) -> Result<(), String> {
    // TIFF's and BigTIFF's byte-order marks with their magic numbers.
    if [&b"II*\0"[..], b"MM\0*", b"II+\0", b"MM\0+"].iter().any(|m| bytes.starts_with(m)) {
        return Ok(());
    }
    let text = String::from_utf8_lossy(bytes.get(..bytes.len().min(400)).unwrap_or_default()).into_owned();
    Err(format!("{name}: the service answered with an error: {text}"))
}

/// `catalog.search`: a page of a catalogue's (CSW) records matching words and an area, with the
/// links RustGIS can follow (those pointing where a document on the web may not send it left out).
pub(super) fn catalog_search(s: &mut Session, p: &Value) -> CmdResult {
    catalog_search_read(s, p, None)
}

/// [`catalog_search`], with the supplied answer read at `read` when the engine itself fetched it
/// (a connection's browse, which knows where its fetch connected) rather than a caller.
pub(super) fn catalog_search_read(s: &mut Session, p: &Value, read: Option<Reach>) -> CmdResult {
    let bound = crate::service_logins::request_params(s, p)?;
    let p = bound.as_ref();
    let url = url_of(p)?;
    let request = records_request(s, p)?;
    // Where the answer was read: natively, where the fetch connected; otherwise what the app's
    // fetch recorded of it ([`cache::ceiling_for`]). The catalogue's own address is the caller's
    // choice; a plugin's is held to the internet ([`Session::named_reach`]), and one a document
    // read from the internet named is held there too.
    let within = s.named_reach(url)?.narrow(cache::ceiling_for(&request));
    // An answer supplied by anything but the app says nothing trustworthy about where it was read.
    let within = match read {
        Some(read) => within.narrow(read),
        None if ps(p, "text").is_some() && !s.policy_user() => within.narrow(Reach::Public),
        None => within,
    };
    let anonymous = s.web_logins.is_anonymous() || super::b(p, "anonymous") == Some(true);
    let mut named = area_named(p)?.unwrap_or(true);
    let mut notes = Vec::new();
    let parse = |request: &str, bytes: &[u8]| {
        rustgis_data::ogc::parse_records(request, bytes).map_err(|e| crate::sources::message_with_address(url, &e))
    };
    let (request, page, reach) = match ps(p, "text") {
        Some(text) => {
            let page = parse(&request, text.as_bytes())?;
            (request, page, within)
        }
        None => {
            let (bytes, reach) = fetch_records(url, &request, within, anonymous)?;
            match records_again(s, p, &bytes) {
                None => {
                    let page = parse(&request, &bytes)?;
                    (request, page, reach)
                }
                Some((again, refused)) => {
                    let request = records_request(s, &again)?;
                    let within = within.narrow(cache::ceiling_for(&request));
                    let (page, reach) = fetch_records(url, &request, within, anonymous)
                        .and_then(|(bytes, reach)| Ok((parse(&request, &bytes)?, reach)))
                        .map_err(|second| refused_again(&refused, &second))?;
                    named = false;
                    notes.push(AREA_UNNAMED.to_string());
                    (request, page, reach)
                }
            }
        }
    };
    notes.extend(words_notes(ps(p, "query").unwrap_or("")));
    if p.get("bbox").is_some_and(|b| !b.is_null()) && search_area(s, p)?.is_none() {
        notes.push(AREA_ACROSS_ANTIMERIDIAN.to_string());
    }
    let mut dropped = 0usize;
    let records: Vec<Value> = page
        .records
        .iter()
        .map(|r| {
            let links: Vec<Value> = r
                .links
                .iter()
                // Judged by where the answer was read, not by how the catalogue's address is
                // spelled: a public-looking name may connect on the local network.
                .filter(|l| {
                    let ok = crate::render::rustgis_tiles::address::check_reach(&l.url, reach).is_ok();
                    dropped += usize::from(!ok);
                    ok
                })
                .map(|l| {
                    let mut link = json!({"url": crate::render::rustgis_tiles::logins::inherit(&request, &l.url), "kind": l.kind, "name": l.name, "protocol": l.protocol});
                    // Read from the internet, the link leads only there: whoever follows it passes this on.
                    if reach == Reach::Public {
                        link["fromDocument"] = json!(true);
                    }
                    link
                })
                .collect();
            json!({"id": r.id, "title": r.title, "abstract": r.summary, "bbox": r.bbox, "links": links})
        })
        .collect();
    let mut out = json!({"matched": page.matched, "count": records.len(), "next": page.next, "records": records, "request": request});
    if dropped > 0 {
        notes.push(format!("{dropped} links point to addresses RustGIS won't fetch for a catalogue on the web and are left out"));
    }
    if !notes.is_empty() {
        out["notes"] = json!(notes);
    }
    // Given with the next page, it is read as this one was.
    if search_area(s, p)?.is_some() {
        out["bboxCrs"] = json!(if named { "CRS84" } else { "none" });
    }
    if !s.policy_user() {
        crate::sources::redact_url_fields(&mut out);
    }
    Ok(out)
}

/// Reads a GetRecords answer within `ceiling`, with the reach the fetch connected at.
#[cfg(not(target_arch = "wasm32"))]
fn fetch_records(url: &str, request: &str, ceiling: Reach, anonymous: bool) -> Result<(Vec<u8>, Reach), String> {
    let fetch_url = crate::service_logins::fetch_url(anonymous, request);
    let fetched = cache::download_blocking_with_origin_within(&fetch_url, cache::MAX_DOWNLOAD, cache::BLOCKING_TIMEOUT, &[], ceiling)
        .map_err(cache::large_file_hint)
        .map_err(|e| crate::sources::message_with_address(url, &e))?;
    let reach = fetched.origin.reach();
    Ok((fetched.bytes, reach))
}

#[cfg(target_arch = "wasm32")]
fn fetch_records(url: &str, _: &str, _: Reach, _: bool) -> Result<(Vec<u8>, Reach), String> {
    Err(crate::sources::message_with_address(url, "in the web app, use Home › Add › Add Data › From Service › Search Catalogue"))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    /// A second answer's code (a network timeout, #4972) leads the whole, both reasons kept; an
    /// uncoded pair reads as before.
    #[test]
    fn a_coded_second_refusal_leads_with_its_code() {
        let first = "https://csw.test/csw: service error: bad bbox";
        let second = "[error.network-timeout] https://csw.test/csw: timeout: global";
        assert_eq!(
            super::refused_again(first, second),
            "[error.network-timeout] https://csw.test/csw: service error: bad bbox (asked again without the area's coordinate system: timeout: global)"
        );
        assert_eq!(
            super::refused_again(first, "https://csw.test/csw: http status: 500"),
            "https://csw.test/csw: service error: bad bbox (asked again without the area's coordinate system: http status: 500)"
        );
    }

    /// A WFS type is asked again in degrees only on the server's refusal (an error status, its
    /// address set aside, or an exception report), never after a timeout, a cancel, an answer
    /// past the cap or an address refused here.
    #[test]
    fn only_a_servers_refusal_asks_a_wfs_type_again() {
        for (refusal, status) in [("http status: 400", 400), ("https://x.org/wfs?a=1: http status: 500", 500), ("HTTP 404", 404)] {
            assert!(server_refused(refusal), "{refusal}");
            assert_eq!(refusal_status(refusal), Some(status));
        }
        for other in [
            "https://x.org/wfs?a=1: the pages took too long",
            "cancelled",
            "https://x.org/wfs?a=1: larger than RustGIS downloads (512 MB)",
            "https://x.org/wfs?a=1: a public address can't lead to a local one",
            "http status: 302",
            "https://x.org/400: refused",
        ] {
            assert!(!server_refused(other), "{other}");
        }
        assert!(is_exception_report(br#"<?xml version="1.0"?><ows:ExceptionReport/>"#));
        assert!(is_exception_report("\u{feff}<ows:ExceptionReport/>".as_bytes()), "after a byte order mark");
        assert!(!is_exception_report(br#"<wfs:FeatureCollection/>"#));
        assert!(is_exception_report(br#"<?xml version="1.0"?><!-- a comment --><ServiceExceptionReport version="1.2.0"/>"#));
        assert!(is_exception_report(br#"<!DOCTYPE x [ <!ENTITY a "b"> ]><ows:ExceptionReport/>"#), "past a DOCTYPE's subset");
        // The words inside another document don't make it one.
        assert!(!is_exception_report(br#"<wfs:FeatureCollection><name>ExceptionReport</name></wfs:FeatureCollection>"#));
        assert!(!is_exception_report(br#"{"type":"FeatureCollection","features":[{"properties":{"n":"<ExceptionReport>"}}]}"#));
        assert!(!is_exception_report(b""));
    }

    /// Every fallback to the standard tile address off the frame is said (AGENTS.md, Never silent):
    /// a list leading on past two documents, a template refused, a document address refused. A
    /// template read says nothing (#1319).
    #[test]
    fn a_tile_list_off_the_frame_says_why_it_falls_back() {
        let (source, list) = ("https://x.org/collections", "https://x.org/collections/a/map/tiles");
        let land = |s: &mut Session, url: &str, body: Value| {
            let asked = s.asked_for(&json!({"url": url, "document": true}));
            let mut added = crate::cmd::plugins::fetch::Added::default();
            added.document = Some(serde_json::to_vec(&body).unwrap().into());
            s.rerun_landed.push((asked, Ok(json!({})), added));
        };
        let tilesets = |next: &str| json!({"tilesets": [{"tileMatrixSetId": "WebMercatorQuad", "links": [{"rel": "self", "href": next}]}]});
        let template = |href: &str| json!({"links": [{"rel": "item", "type": "image/png", "href": href}]});
        // A document asked for past the first, where none should be: it names nothing, said.
        let nothing_more = |_: &str| json!({});
        // What the list leads to, read in turn: the template it ends with, and what was said.
        // (`public`: the service's document was read from the internet.)
        let read = |first: Value, then: &dyn Fn(&str) -> Value, public: bool| {
            let mut s = Session::new(crate::sample::world_project());
            s.call_requests = Some(Vec::new());
            land(&mut s, list, first);
            let mark = s.notice_mark();
            for _ in 0..3 {
                match left_template(&mut s, source, list, false, &mut 0, public).unwrap() {
                    LeftTemplate::Read(out) => {
                        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
                        return (out.template, said);
                    }
                    LeftTemplate::Waiting(doc) => land(&mut s, &doc, then(&doc)),
                }
            }
            panic!("it never read a template");
        };
        let (t, said) = read(tilesets("https://x.org/t/1"), &|doc| tilesets(&format!("{doc}/more")), false);
        assert!(t.is_none() && said.len() == 1 && said[0].contains("past two documents"), "{said:?}");
        let (t, said) = read(template("https://x.org/paint/{tileMatrix}.png?token=hunter2"), &nothing_more, false);
        assert!(t.is_none() && said.len() == 1 && said[0].contains("tile template was refused"), "{said:?}");
        assert!(!said[0].contains("hunter2"), "{said:?}");
        // A document read from the internet pointing into the local network.
        let (t, said) = read(tilesets("http://127.0.0.1/t/1"), &nothing_more, true);
        assert!(t.is_none() && said.len() == 1 && said[0].contains("document was refused"), "{said:?}");
        let (t, said) = read(template("https://x.org/paint/{tileMatrix}/{tileCol}/{tileRow}.png"), &nothing_more, false);
        assert_eq!(t.as_deref(), Some("https://x.org/paint/{z}/{x}/{y}.png"));
        assert!(said.is_empty(), "{said:?}");
    }

    /// A plugin's `service.add` reads its documents off the frame: one read from the internet,
    /// as the read observed it, has what it links to read only from there, the documents its
    /// listing names and the tile set documents and template of a layer alike. One read from the
    /// local network leaves them as they were.
    #[test]
    fn documents_read_off_the_frame_hold_what_they_link_to() {
        use crate::render::rustgis_tiles::address::Origin;
        for observed in [Reach::Public, Reach::Local] {
            let host = if observed == Reach::Public { "left-public" } else { "left-local" };
            // What the read gives the command, run again, as the app's fetch observed it.
            let land = |s: &mut Session, url: &str, body: Value| {
                let origin = Origin::with_observed_reach(url, observed).unwrap();
                let read = crate::cmd::plugins::fetch::document_read(
                    url,
                    Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(&body).unwrap(), origin }),
                );
                let asked = s.asked_for(&json!({"url": url, "document": true}));
                let mut added = crate::cmd::plugins::fetch::Added::default();
                added.document = Some(read.unwrap().into());
                s.rerun_landed.push((asked, Ok(json!({})), added));
            };
            let root = format!("https://{host}.example/ogc");
            let caps = rustgis_data::ogc::capabilities_url(&root, Some("ogcapi"));
            let next = format!("https://{host}-links.example/collections");
            let mut s = Session::new(crate::Project::default());
            s.call_requests = Some(Vec::new());
            land(&mut s, &caps, json!({"links":[{"rel":"data","type":"application/json","href":next}]}));
            let found = read_documents(&mut s, &json!({"url": root, "type": "ogcapi"}), true, None).unwrap();
            assert_eq!(found.next.as_deref(), Some(next.as_str()));
            assert_eq!(cache::ceiling_for(&next), observed, "the linked document, its landing page observed {observed:?}");

            let (source, list) = (format!("https://{host}-api.example/collections"), format!("https://{host}-api.example/relief/tiles"));
            let tileset = format!("https://{host}-api.example/relief/tiles/WebMercatorQuad");
            let mut s = Session::new(crate::Project::default());
            s.call_requests = Some(Vec::new());
            land(&mut s, &list, json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","links":[{"rel":"self","href":tileset}]}]}));
            let LeftTemplate::Waiting(next) = left_template(&mut s, &source, &list, false, &mut 0, false).unwrap() else {
                panic!("it waits for the tile set");
            };
            assert!(next.starts_with(&tileset), "{next}");
            assert_eq!(cache::ceiling_for(&next), observed, "the tile set, its list observed {observed:?}");
            land(
                &mut s,
                &next,
                json!({"links":[{"rel":"item","type":"image/png","href":format!("https://{host}-tiles.example/{{tileMatrix}}/{{tileCol}}/{{tileRow}}.png")}]}),
            );
            let LeftTemplate::Read(out) = left_template(&mut s, &source, &list, false, &mut 0, false).unwrap() else {
                panic!("the template was read");
            };
            assert!(out.template.is_some_and(|t| t.starts_with(&format!("https://{host}-tiles.example/"))));
            assert_eq!(out.public, observed == Reach::Public, "the template, observed {observed:?}");
        }
    }

    /// A tile list that can't be asked for, with as many documents being read as can be, fails
    /// the command: it wasn't read, so the layer doesn't go on the standard tile address (#1319).
    #[test]
    fn a_tile_list_past_the_read_limit_fails_the_command() {
        let mut s = Session::new(crate::sample::world_project());
        s.call_requests = Some(Vec::new());
        for i in 0..crate::MAX_URL_REQUESTS {
            assert!(s.left_document(&format!("https://x.org/{i}")).unwrap().is_none());
        }
        let mark = s.notice_mark();
        let mut withheld = 0;
        let list = "https://x.org/collections/a/map/tiles";
        let Err(e) = left_template(&mut s, "https://x.org/collections", list, false, &mut withheld, false) else {
            panic!("it went on to a template");
        };
        assert!(e.contains("already being read"), "{e}");
        assert!(s.notices_since(mark).is_empty(), "no notice of a standard tile address");
        // Asked for while there is room, it waits for the list.
        let mut s = Session::new(crate::sample::world_project());
        s.call_requests = Some(Vec::new());
        assert!(
            matches!(left_template(&mut s, "https://x.org/collections", list, false, &mut withheld, false), Ok(LeftTemplate::Waiting(d)) if d == list)
        );
    }

    /// The blocking read of an advertised template says each fallback to the standard address.
    #[test]
    fn advertised_template_fallbacks_are_said() {
        let list = "https://tiles-fallback.example.invalid/tiles?f=json";
        let mut withheld = 0;
        let none = advertised_template_with(list, list, false, &mut withheld, Reach::Local, |_, _| Ok((b"{}".to_vec(), Reach::Local)));
        assert!(none.template.is_none());
        assert!(none.fallback.as_ref().is_some_and(|n| n.contains("names no tiles")), "{:?}", none.fallback);
        let refused = advertised_template_with(list, "file:///etc/tiles", false, &mut withheld, Reach::Local, |_, _| {
            Ok((b"{}".to_vec(), Reach::Local))
        });
        assert!(refused.fallback.as_ref().is_some_and(|n| n.contains("was refused")), "{:?}", refused.fallback);
        let next = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","links":[{"rel":"self","href":"https://tiles-fallback.example.invalid/next"}]}]});
        let far = advertised_template_with(list, list, false, &mut withheld, Reach::Local, |_, _| {
            Ok((serde_json::to_vec(&next).unwrap_or_default(), Reach::Local))
        });
        assert!(far.fallback.as_ref().is_some_and(|n| n.contains("past two documents")), "{:?}", far.fallback);
        // The address named in the notice says its secret query went; one without a query says nothing.
        let keyed = "https://tiles-fallback.example.invalid/tiles?key=hunter2";
        let far = advertised_template_with(keyed, keyed, false, &mut withheld, Reach::Local, |_, _| {
            Ok((serde_json::to_vec(&next).unwrap_or_default(), Reach::Local))
        });
        let said = far.fallback.unwrap_or_default();
        assert!(said.starts_with("https://tiles-fallback.example.invalid/tiles[query omitted]: its tile sets lead on past"), "{said}");
        assert!(!said.contains("hunter2"), "{said}");
        let bare = "https://tiles-fallback.example.invalid/tiles";
        let far = advertised_template_with(bare, bare, false, &mut withheld, Reach::Local, |_, _| {
            Ok((serde_json::to_vec(&next).unwrap_or_default(), Reach::Local))
        });
        let said = far.fallback.unwrap_or_default();
        assert!(
            said.starts_with("https://tiles-fallback.example.invalid/tiles: its tile sets lead on past") && !said.contains("omitted]"),
            "{said}"
        );
    }

    #[test]
    fn foreign_tileset_hops_stay_anonymous_on_return_and_fallback() {
        use crate::{Project, render::rustgis_tiles as tiles, service_logins as web};
        let (a, b) = ("https://tiles-a-r16.example.invalid", "https://tiles-b-r16.example.invalid");
        let mut s = Session::new(Project::default());
        let mut ids = Vec::new();
        for origin in [a, b] {
            let id = s.run("connection.new", &json!({"kind":"ogcapi","address":origin,"auth":"header","keyName":"X-Key"})).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();
            s.run("connection.login", &json!({"id":id,"apiKey":"RGSYNTH_tiles_r16"})).unwrap();
            ids.push(id);
        }
        let source = web::request(&mut s, Some(&ids[0]), &format!("{a}/collections")).unwrap();
        // Source A -> list B -> document A, and list A -> document B -> template A.
        // The third case fails after the foreign hop and uses A's original bound fallback.
        for (case, (list_origin, next_origin, fail)) in [(b, a, false), (a, b, false), (a, b, true)].into_iter().enumerate() {
            let list = tiles::logins::inherit(&source, &format!("{list_origin}/tiles?f=json"));
            let next = format!("{next_origin}/returned");
            let template = format!("{a}/paint/{{z}}/{{x}}/{{y}}.png");
            let mut reads = Vec::new();
            let mut withheld = 0;
            let resolved = advertised_template_with(&source, &list, false, &mut withheld, Reach::Local, |url, _| {
                let first = reads.is_empty();
                let header = tiles::logins::apply(url).unwrap().and_then(|a| a.header);
                assert_eq!(header.is_some(), first && list_origin == a);
                reads.push(tiles::logins::inner(url).to_string());
                if first {
                    Ok((
                        serde_json::to_vec(
                            &json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","links":[{"rel":"self","href":next}]}]}),
                        )
                        .unwrap(),
                        Reach::Local,
                    ))
                } else if fail {
                    Err("fixture tileset unavailable".into())
                } else {
                    Ok((serde_json::to_vec(&json!({"links":[{"rel":"item","type":"image/png","href":format!("{a}/paint/{{tileMatrix}}/{{tileCol}}/{{tileRow}}.png")}]})).unwrap(), Reach::Local))
                }
            });
            assert_eq!(reads, [format!("{list_origin}/tiles?f=json"), format!("{next}?f=json")]);
            assert!(resolved.crossed_origin);
            assert_eq!(withheld, 0);
            // A tile set that couldn't be read is said; one read gives no notice.
            assert_eq!(resolved.fallback.as_ref().is_some_and(|n| n.contains("couldn't be read")), fail, "{:?}", resolved.fallback);
            assert!(fail || resolved.fallback.is_none(), "{:?}", resolved.fallback);
            let chosen = resolved.template.unwrap_or_else(|| tiles::logins::inherit(&source, &template));
            if !fail {
                assert_eq!(chosen, template, "returning to A must not recover its binding");
            }
            let p = json!({"url":chosen,"kind":if case == 1 {"vector"} else {"raster"},"name":format!("Hop {case}"),"connection":ids[0]});
            // The real native tile consumer must narrow before its outer service.add hook.
            let before = web::before(&s, "service.add", &p).unwrap().unwrap();
            let out = add_tiles(&mut s, &p, resolved.crossed_origin).unwrap();
            web::tag(&mut s, &p, before, &out).unwrap();
            let tile = &s.map().tiles[out["index"].as_u64().unwrap() as usize];
            assert!(tile.anonymous && tile.connection.is_empty());
            assert_eq!(tile.url, template);
        }
        s.run("connection.login", &json!({"id":ids[0],"apiKey":"RGSYNTH_tiles_rotated_r16"})).unwrap();
        for tile in &s.map().tiles {
            assert!(tile.anonymous && tile.connection.is_empty());
            assert!(tiles::logins::apply(&tile.url).unwrap().is_none(), "a later login must not adopt the returned template");
        }
        let text = s.project.saved_text(None).unwrap().0;
        let mut reopened = Session::new(Project::default());
        reopened.connections = crate::connections::Connections::from_json(&s.connections.to_json());
        reopened.run("project.openText", &json!({"text":text})).unwrap();
        reopened.run("connection.login", &json!({"id":ids[0],"apiKey":"RGSYNTH_tiles_reopened_r16"})).unwrap();
        assert!(!reopened.map().tiles.is_empty());
        for tile in &reopened.map().tiles {
            assert!(tile.anonymous && tile.connection.is_empty());
            let url = tiles::template::expand(&tile.url, tiles::template::TileId { z: 0, x: 0, y: 0 }, 256, false, &[]);
            assert!(tiles::logins::apply(&url).unwrap().is_none(), "rendered and reopened tiles stay anonymous");
        }
    }

    /// A whole layer past the wait is pointed to `bbox`, unless a `bbox` was given (one the request
    /// couldn't carry, a WFS 1.0's or across the antimeridian), and an ArcGIS layer read without a
    /// `where` to one (#4169); other errors are left as they are.
    #[test]
    fn a_slow_whole_layer_suggests_bbox_only_when_none_was_given() {
        let slow = "https://x.org/wfs: timed out reading the answer".to_string();
        let bbox = "or ask for the features in an area only, with \"bbox\": [west, south, east, north] or \"view\"";
        let clause = "a \"where\" clause matches (SQL in the layer's field names)";
        assert_eq!(super::slow_whole_layer(slow.clone(), false, false), format!("{slow}; {bbox}"));
        assert_eq!(super::slow_whole_layer(slow.clone(), true, false), slow);
        assert_eq!(super::slow_whole_layer(slow.clone(), false, true), format!("{slow}; {bbox}, or for only those {clause}"));
        assert_eq!(super::slow_whole_layer(slow.clone(), true, true), format!("{slow}; or ask for only the features {clause}"));
        assert_eq!(super::slow_whole_layer("404 Not Found".into(), false, true), "404 Not Found");
        // A refusal whose answer says "timeout" is not one, whether or not the address leads it.
        for refused in ["http status: 504: Gateway timeout", "https://x.org/wfs: http status: 504: Gateway timeout"] {
            assert_eq!(super::slow_whole_layer(refused.into(), false, true), refused);
        }
        // Nor is another failure whose address says "timeout".
        let unreachable = "https://timeout.example.org/wfs: connection refused";
        assert_eq!(super::slow_whole_layer(unreachable.into(), false, true), unreachable);
    }

    /// An ArcGIS feature layer of 6 squares, 2 a page, whose pages after the first answer `slow`
    /// later (the issue's `slow_server.py`).
    #[cfg(not(target_arch = "wasm32"))]
    #[expect(
        clippy::disallowed_methods,
        clippy::unwrap_used,
        reason = "a test server: a socket or thread the system refuses fails the test, as it should"
    )]
    fn serve_slow_squares(slow: std::time::Duration) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                std::thread::spawn(move || {
                    let (mut head, mut buf) = (Vec::new(), [0u8; 4096]);
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 64 * 1024 {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => head.extend_from_slice(buf.get(..n).unwrap_or_default()),
                        }
                    }
                    let head = String::from_utf8_lossy(&head).to_string();
                    let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
                    let value = |key: &str| {
                        query.split('&').find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('='))).map(str::to_string)
                    };
                    let body = if path.ends_with("/query") {
                        let offset = value("resultOffset").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                        let count = value("resultRecordCount").and_then(|v| v.parse::<usize>().ok()).unwrap_or(2).min(2);
                        if offset > 0 {
                            std::thread::sleep(slow); // test-wait: a server slower than the command's wait is the case under test
                        }
                        let features: Vec<Value> = (offset..(offset + count).min(6))
                            .map(|i| {
                                let x = i as f64;
                                json!({"type": "Feature", "id": i + 1, "properties": {"OBJECTID": i + 1, "code": format!("C{}", i + 1)},
                                    "geometry": {"type": "Polygon", "coordinates": [[[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 1.0], [x, 1.0], [x, 0.0]]]}})
                            })
                            .collect();
                        json!({"type": "FeatureCollection", "features": features, "exceededTransferLimit": offset + count < 6})
                    } else {
                        json!({"id": 0, "name": "squares", "type": "Feature Layer", "geometryType": "esriGeometryPolygon",
                            "maxRecordCount": 2, "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true},
                            "extent": {"xmin": 0, "ymin": 0, "xmax": 6, "ymax": 1, "spatialReference": {"wkid": 4326}},
                            "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}, {"name": "code", "type": "esriFieldTypeString", "length": 8}]})
                    }
                    .to_string();
                    let answer = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(answer.as_bytes());
                });
            }
        });
        format!("http://{addr}/arcgis/rest/services/Squares/FeatureServer")
    }

    /// An ArcGIS feature layer whose reading the wait cuts short after its first page isn't added
    /// as if it were whole: `service.add` fails, saying how many features were read and pointing
    /// to `"bbox"` and `"where"` (#4169). Answered in time, the same layer is added whole.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layer_the_wait_cuts_short_is_refused_with_its_count_and_hints() {
        /// Puts the command's wait back however the test ends.
        struct Shorter;
        impl Drop for Shorter {
            fn drop(&mut self) {
                super::TEST_WAIT.with(|w| w.set(None));
            }
        }
        let wait = std::time::Duration::from_secs(2);
        let shorter = Shorter;
        super::TEST_WAIT.with(|w| w.set(Some(wait)));
        let doc = json!({"layers": [{"id": 0, "name": "squares", "type": "Feature Layer", "geometryType": "esriGeometryPolygon"}],
            "spatialReference": {"wkid": 4326}, "maxRecordCount": 2})
        .to_string();
        let mut s = Session::new(crate::Project::default());
        let url = serve_slow_squares(wait * 4);
        let e = s.run("service.add", &json!({"url": url, "layer": "squares", "text": doc})).unwrap_err();
        let said = concat!(
            "its features timed out after 2 were read, within the 2 seconds a command waits for them, so none are used; ",
            "or ask for the features in an area only, ",
            "with \"bbox\": [west, south, east, north] or \"view\", or for only those a \"where\" clause matches (SQL in the layer's field names)"
        );
        assert!(e.ends_with(said), "{e}");
        assert!(e.starts_with("[error.network-timeout] "), "the code leads (#4972): {e}");
        assert!(s.map().layers.is_empty(), "nothing added");
        // In time (the command's own wait), the same pages make the whole layer.
        drop(shorter);
        let url = serve_slow_squares(std::time::Duration::ZERO);
        let r = s.run("service.add", &json!({"url": url, "layer": "squares", "text": doc})).unwrap();
        assert_eq!(r["features"], 6, "{r}");
    }

    /// Nested columns asked of an ArcGIS layer read in protocol buffers are refused, as they are of
    /// one read in GeoJSON: nothing is added without them.
    #[test]
    fn columns_asked_of_a_layer_read_in_protocol_buffers_are_refused() {
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, ReadReport};
        let url = "https://x.example.invalid/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&f=geojson";
        let install = |s: &mut Session, p: &Value| {
            let mut ds = Dataset::new("query", GeometryType::Point, Vec::new());
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), Vec::new());
            let read = Downloaded::Read(Box::new((ds, ReadReport::default())));
            super::install_service_layer(s, p, "wells", url, read, None, None, None, |_| Ok("wells.geojson".to_string()))
        };
        let mut s = Session::new(crate::Project::default());
        let e = install(&mut s, &json!({"columns": ["names.primary"]})).unwrap_err();
        assert_eq!(e, format!("wells: {}", crate::cmd::layer::ONLY_GEOPARQUET_COLUMNS));
        assert!(s.map().layers.is_empty());
        // None asked for: added.
        install(&mut s, &json!({"columns": []})).unwrap();
        assert_eq!(s.map().layers.len(), 1);
    }

    /// An OGC API Features layer whose next page runs out of the command's wait isn't used, the
    /// features read counted (#4169); one whose next page is refused keeps them, with its notice,
    /// as before. (A `next` page has no shorter wait of its own: its fetch has all that's left.)
    /// A next address refused, before its fetch or by it, isn't a timeout, though its text says
    /// "timeout", nor is a fetch that fails otherwise with "timeout" in its address.
    #[test]
    fn a_next_page_the_wait_ends_is_refused_and_a_refused_one_keeps_the_read() {
        use crate::render::rustgis_tiles::{address::Origin, cache::Fetched};
        let root = "https://ogc.example.invalid/collections/a/items?limit=1";
        let next = "https://ogc.example.invalid/collections/a/items?offset=1";
        let local = "http://127.0.0.1/timeout/collections/a/items?offset=1";
        let resolved = "https://ogc.example.invalid/timeout/items?offset=1";
        let resolved_refusal =
            "https://ogc.example.invalid/timeout/items?offset=1: the name resolves to this computer or the local network";
        for (link, second, refused) in [
            (next, "timeout: global", true),
            (next, "http status: 500", false),
            (local, "fetched", false),
            (resolved, resolved_refusal, false),
            (resolved, "https://ogc.example.invalid/timeout/items?offset=1: connection refused", false),
        ] {
            let mut s = Session::new(crate::Project::default());
            let mut asked = Vec::new();
            let result = download_layer_with(&mut s, "a", root, 65536, false, |url, _, _, ceiling| {
                if url != root {
                    asked.push(url.to_string());
                    return Err(second.to_string());
                }
                let body = json!({"type": "FeatureCollection", "links": [{"rel": "next", "href": link}],
                    "features": [{"type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]}, "properties": {}}]});
                Ok(Fetched {
                    validators: Default::default(),
                    bytes: body.to_string().into_bytes(),
                    origin: Origin::named(url).narrow_reach(ceiling),
                })
            });
            if refused {
                let Err(e) = result else { panic!("a read the wait ended is refused") };
                assert!(e.ends_with(&super::cut_by_wait(1)), "{e}");
            } else {
                let Ok((Downloaded::Bytes(bytes), _)) = result else { panic!("a refused page keeps the read") };
                let doc: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(doc["features"].as_array().map(Vec::len), Some(1));
                // The rest not read is a coded loss, so `--strict`, Python and MCP see it (#4599).
                let cut: Vec<_> =
                    s.notices_since(0).iter().filter(|n| n.text.starts_with("a: ")).map(|n| (n.text.clone(), n.loss())).collect();
                assert_eq!(cut.len(), 1, "{cut:?}");
                assert!(cut[0].0.starts_with("a: the page after feature 1 couldn't be read"), "{cut:?}");
                assert!(cut[0].0.ends_with("; the rest aren't read"), "{cut:?}");
                assert_eq!(cut[0].1, Some(rustgis_data::loss::LossCode::DroppedFeature), "{cut:?}");
            }
            // The local address is refused before it is fetched.
            if link == local {
                assert!(asked.is_empty(), "{asked:?}");
            }
        }
    }

    /// A WFS whose request for its total, the check that no server cap cut its features, is the one
    /// the command's wait ends isn't used either (#4169); one whose total matches is read whole.
    #[test]
    fn a_wfs_total_the_wait_ends_is_refused_and_a_matching_one_is_read() {
        use crate::render::rustgis_tiles::{address::Origin, cache::Fetched};
        let root = "https://gis.example.invalid/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        let first = br#"{"features":[{"id":"r.1"},{"id":"r.2"},{"id":"r.3"}]}"#;
        for (total, refused) in [(Err("timeout: global"), true), (Ok(br#"<FeatureCollection numberMatched="3"/>"#), false)] {
            let mut s = Session::new(crate::Project::default());
            let result = download_layer_with(&mut s, "roads", root, 65536, false, |url, _, _, ceiling| {
                let bytes = if url.contains("RESULTTYPE=hits") {
                    total.map_err(str::to_string)?.to_vec()
                } else {
                    assert_eq!(url, root);
                    first.to_vec()
                };
                Ok(Fetched { validators: Default::default(), bytes, origin: Origin::named(url).narrow_reach(ceiling) })
            });
            if refused {
                let Err(e) = result else { panic!("a WFS whose total the wait ended is refused") };
                assert!(e.ends_with(&super::cut_by_wait(3)), "{e}");
                assert!(e.starts_with("[error.network-timeout] "), "the code leads (#4972): {e}");
            } else {
                let Ok((Downloaded::Bytes(bytes), _)) = result else { panic!("a WFS whose total matches is read") };
                let doc: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(doc["features"].as_array().map(Vec::len), Some(3));
                assert!(s.notices_since(0).is_empty(), "{:?}", s.notices_since(0));
            }
        }
    }

    /// Why a cut-short read isn't used names how many features were read, and says so without a
    /// count when none were joined yet (a first page kept whole, its paged re-read cut short).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_read_cut_short_names_its_count_when_there_is_one() {
        let tail = "within the 60 seconds a command waits for them, so none are used";
        assert_eq!(super::cut_by_wait(3), format!("its features timed out after 3 were read, {tail}"));
        assert_eq!(super::cut_by_wait(0), format!("its features timed out before they were all read, {tail}"));
    }

    /// What a command is told it waits for has no keys in it: a saved login's may be in the address.
    #[test]
    fn a_document_waited_for_is_named_without_its_keys() {
        let mut s = crate::Session::new(crate::sample::world_project());
        let r = super::waiting_for(&mut s, "https://x.org/wfs?request=GetCapabilities&token=hunter2").unwrap();
        let url = r["url"].as_str().unwrap();
        assert!(url.starts_with("https://x.org/wfs") && !url.contains("hunter2"), "{r}");
        assert_eq!(r["pending"], true);
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn service_pages_follow_observed_reach_instead_of_hostname_spelling() {
        use crate::render::rustgis_tiles::{
            address::{Origin, Reach},
            cache::Fetched,
        };
        let root = "https://gis.corp.example/collections/a/items?limit=1";
        for (peer, succeeds) in [("10.0.0.5", true), ("93.184.216.34", false)] {
            let mut s = Session::new(crate::Project::default());
            let mut seen = Vec::new();
            let result = download_layer_with(&mut s, "test", root, 65536, false, |url, _, _, ceiling| {
                seen.push(ceiling);
                let links = if seen.len() == 1 { json!([{"rel":"next","href":"http://10.0.0.5/page2"}]) } else { json!([]) };
                let body = json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{}}],"links":links});
                Ok(Fetched {
                    validators: Default::default(),
                    bytes: body.to_string().into_bytes(),
                    origin: Origin::connected(url, peer.parse().unwrap()).unwrap().narrow_reach(ceiling),
                })
            });
            let (Downloaded::Bytes(bytes), _) = result.unwrap() else { panic!("GeoJSON pages") };
            let result: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(result["features"].as_array().unwrap().len(), if succeeds { 2 } else { 1 });
            assert_eq!(seen, if succeeds { vec![Reach::Local, Reach::Local] } else { vec![Reach::Local] });
            if succeeds {
                assert!(s.notices_since(0).is_empty());
            } else {
                assert!(s.notices_since(0).iter().any(|notice| notice.text.contains("local network")));
            }
        }
    }

    /// The native reader charges the sorted retry to the same byte budget. An exhausted
    /// budget must still leave at least the rows that survived the original offset refusal.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn wfs_native_byte_budget_preserves_original_row_count() {
        use crate::render::rustgis_tiles::{address::Origin, cache::Fetched};
        let root = "https://gis.example.invalid/wfs?SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=roads";
        let first = br#"{"features":[{"id":"old.1"},{"id":"old.2"},{"id":"old.3"}]}"#;
        let hits = br#"<FeatureCollection numberMatched="4"/>"#;
        let schema = br#"<x:schema xmlns:x="http://www.w3.org/2001/XMLSchema"><x:element name="roads"><x:complexType><x:sequence><x:element name="k" type="x:int"/></x:sequence></x:complexType></x:element></x:schema>"#;
        for count in [1, 3] {
            let mut sorted = json!({"features": (1..=count)
                .map(|key| json!({"id":format!("sorted.{key}"),"properties":{"k":key}}))
                .collect::<Vec<_>>() })
            .to_string()
            .into_bytes();
            sorted.resize(sorted.len().max(schema.len()), b' ');
            let max = first.len() + hits.len() + sorted.len();
            let mut s = Session::new(crate::Project::default());
            let mut exhausted = false;
            let result = download_layer_with(&mut s, "roads", root, max, false, |url, budget, _, ceiling| {
                let bytes = if url.contains("REQUEST=DescribeFeatureType") {
                    assert!(budget <= rustgis_data::ogc::DESCRIPTION_MAX);
                    schema.to_vec()
                } else if url.contains("RESULTTYPE=hits") {
                    hits.to_vec()
                } else if url.contains("STARTINDEX=0") {
                    assert_eq!(budget, sorted.len());
                    sorted.clone()
                } else if url.contains("SORTBY=k") {
                    assert_eq!(budget, 0);
                    exhausted = true;
                    return Err("the pages are larger than RustGIS downloads".into());
                } else if url.contains("STARTINDEX=3") {
                    return Err("HTTP 400".into());
                } else {
                    assert_eq!(url, root);
                    first.to_vec()
                };
                Ok(Fetched { validators: Default::default(), bytes, origin: Origin::named(url).narrow_reach(ceiling) })
            });
            let (Downloaded::Bytes(bytes), _) = result.unwrap() else { panic!("GeoJSON pages") };
            let doc: Value = serde_json::from_slice(&bytes).unwrap();
            let ids: Vec<_> = doc["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap()).collect();
            if count == 1 {
                assert_eq!(ids, ["old.1", "old.2", "old.3"]);
                assert!(!exhausted);
            } else {
                assert_eq!(ids, ["sorted.1", "sorted.2", "sorted.3"]);
                assert!(exhausted);
            }
            let note = &s.notices_since(0)[0];
            assert!(note.text.contains("3 of 4 WFS features read"), "{}", note.text);
            // The page past the budget isn't read, nor what follows it: a coded loss (#4599).
            assert_eq!(note.loss(), Some(rustgis_data::loss::LossCode::DroppedFeature), "{}", note.text);
        }
    }

    /// A GeoJSON ArcGIS layer with measures that stops early reports both losses with their own
    /// codes so `--strict --allow dropped.feature` still sees `dropped.zm`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn arcgis_geojson_measures_loss_keeps_its_own_code_alongside_page_failure() {
        use crate::render::rustgis_tiles::address::Origin;
        use crate::render::rustgis_tiles::cache::Fetched;
        use rustgis_data::loss::LossCode::{DroppedFeature, DroppedZm};
        let query = "https://gis.example.org/arcgis/rest/services/P/FeatureServer/0/query?where=1%3D1&f=geojson";
        let desc = br#"{"maxRecordCount":2,"hasZ":false,"hasM":true,"advancedQueryCapabilities":{"supportsPagination":true}}"#;
        let page0 = br#"{"type":"FeatureCollection","exceededTransferLimit":true,"features":[{"type":"Feature","id":1,"geometry":{"type":"Point","coordinates":[0,0]},"properties":{}},{"type":"Feature","id":2,"geometry":{"type":"Point","coordinates":[1,1]},"properties":{}}]}"#;
        let mut s = Session::new(crate::Project::default());
        let result = download_layer_with(&mut s, "routes", query, 65536, false, |url, _, _, ceiling| {
            let bytes = if !url.contains("/query") {
                desc.to_vec()
            } else if url.contains("resultOffset=0") {
                page0.to_vec()
            } else {
                return Err("http status: 500".into());
            };
            Ok(Fetched { validators: Default::default(), bytes, origin: Origin::named(url).narrow_reach(ceiling) })
        });
        assert!(result.is_ok());
        let losses: Vec<_> = s.notices_since(0).iter().filter_map(|n| n.loss()).collect();
        assert_eq!(losses, [DroppedFeature, DroppedZm], "{:?}", s.notices_since(0));
    }

    /// A document a service links to is fetched within the reach its linking document's fetch was
    /// observed at: from a landing page on the internet, only the internet, however the links are
    /// spelled; from one on this computer or the local network, wherever they point (a self-hosted
    /// service linking to its own documents). Its layers carry that reach.
    #[test]
    fn linked_documents_are_fetched_within_the_reach_of_the_document_linking_them() {
        use crate::render::rustgis_tiles::address::Origin;
        for observed in [Reach::Public, Reach::Local] {
            // Each case its own names: a document read from the internet is recorded as such.
            let tag = if observed == Reach::Public { "public" } else { "local" };
            let linked = format!("https://looks-public-{tag}.example/collections");
            let landing = json!({"links":[{"rel":"data","type":"application/json","href":linked}]});
            let items = format!("{linked}/parcels/items");
            let collections = json!({"collections":[{"id":"parcels","title":"Parcels","links":[{"rel":"items","type":"application/geo+json","href":items}]}]});
            let mut asked = Vec::new();
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": format!("https://service-{tag}.example/ogc"), "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                asked.push((url.to_string(), ceiling));
                let body = if asked.len() == 1 { &landing } else { &collections };
                // A fetch connects no wider than its ceiling.
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(body).unwrap_or_default(), origin })
            })
            .unwrap();
            assert_eq!(asked.len(), 2, "{asked:?}");
            assert_eq!(asked[0].1, Reach::Local, "the service's own address is the user's choice");
            assert_eq!(asked[1], (linked.clone(), observed), "observed {observed:?}");
            assert_eq!(found.service.layers.len(), 1);
            assert_eq!(found.sources.iter().map(|source| source.public).collect::<Vec<_>>(), [observed == Reach::Public]);
        }
    }

    /// A service at a public-looking name that connected on the local network keeps its local links
    /// and layers: the document its landing links to and the features layer that document lists,
    /// both on a private address, are judged by where the landing was read, not by how its name is
    /// spelled. Read from the internet, the same link is refused, naming the address and why.
    #[test]
    fn a_service_on_the_local_network_keeps_its_local_links_whatever_its_name() {
        use crate::render::rustgis_tiles::address::Origin;
        for (n, observed) in [(1, Reach::Local), (2, Reach::Public)] {
            let linked = format!("http://10.0.{n}.5/collections");
            let landing = json!({"links":[{"rel":"data","type":"application/json","href":linked}]});
            let items = format!("{linked}/parcels/items");
            let collections = json!({"collections":[{"id":"parcels","title":"Parcels","links":[{"rel":"items","type":"application/geo+json","href":items}]}]});
            let mut asked = Vec::new();
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": format!("https://gis-{n}.corp-looks-public.example/ogc"), "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                asked.push((url.to_string(), ceiling));
                let body = if asked.len() == 1 { &landing } else { &collections };
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(body).unwrap_or_default(), origin })
            });
            if observed == Reach::Local {
                let found = found.unwrap();
                assert_eq!(asked.get(1), Some(&(linked.clone(), Reach::Local)), "{asked:?}");
                assert!(!found.excluded_layers, "{:?}", found.service.notes);
                let offers: Vec<_> = found.service.layers.iter().map(|l| l.offer.clone()).collect();
                assert!(matches!(offers.as_slice(), [Offer::Features { url }] if url.starts_with(&items)), "{offers:?}");
            } else {
                let e = found.err().unwrap_or_default();
                assert!(e.contains(&linked) && e.contains("local network"), "{e}");
                assert_eq!(asked.len(), 1, "the link is not fetched: {asked:?}");
            }
        }
    }

    /// A document the app supplies without a record of an internet read was read where the app's
    /// fetch connected, so its local links are followed; one supplied by the Assistant (or MCP, or a
    /// plugin) says nothing trustworthy about where it was read and is taken as read from the
    /// internet: its link into the local network is refused, naming it and why.
    #[test]
    fn a_document_supplied_by_anything_but_the_app_is_taken_as_read_from_the_internet() {
        use crate::policy::{Effects, Revocation, Scope};
        struct Live;
        impl Revocation for Live {
            fn allows(&self, _: Effects) -> bool {
                true
            }
        }
        for (n, app) in [(13, true), (14, false)] {
            let linked = format!("http://10.0.{n}.5/collections");
            let landing = json!({"links":[{"rel":"data","type":"application/json","href":linked}]}).to_string();
            let p = json!({"url": format!("https://gis-{n}.corp-looks-public.example/ogc"), "type": "ogcapi", "text": landing});
            let mut s = Session::new(crate::Project::default());
            let mut never = |_: &str, _: Reach| -> Result<cache::Fetched, String> { Err("nothing is fetched".into()) };
            let found = if app {
                read_documents_with(&mut s, &p, false, None, &mut never)
            } else {
                s.with_scope(Scope::assistant(4_201_301, std::sync::Arc::new(Live)), |s| {
                    read_documents_with(s, &p, false, None, &mut never)
                })
                .unwrap()
            };
            if app {
                let next = found.unwrap().next.unwrap_or_default();
                assert!(next.starts_with(&linked), "the app's document leads on: {next}");
            } else {
                let e = found.err().unwrap_or_default();
                assert!(e.contains(&linked) && e.contains("local network"), "{e}");
            }
            // A catalogue's answer the same way: its link into the local network is kept for the
            // app, left out for the Assistant.
            let record = format!(
                r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/"><csw:SearchResults numberOfRecordsMatched="1"><csw:Record><dc:identifier>a</dc:identifier><dc:title>A</dc:title><dc:URI protocol="OGC:WMS">http://10.0.{n}.4/wms</dc:URI></csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#
            );
            let p = json!({"url": format!("https://csw-{n}.corp-looks-public.example/csw"), "text": record});
            let out = if app {
                catalog_search(&mut s, &p).unwrap()
            } else {
                s.with_scope(Scope::assistant(4_201_302, std::sync::Arc::new(Live)), |s| catalog_search(s, &p)).unwrap().unwrap()
            };
            let links = out["records"][0]["links"].as_array().map_or(0, Vec::len);
            assert_eq!(links, usize::from(app), "{out}");
        }
    }

    /// The Assistant's own service address on the local network stays its choice: a document it
    /// supplies for that address has what it names taken as named on the internet, but the address
    /// itself isn't refused.
    #[test]
    fn a_callers_own_local_address_stays_its_choice_with_a_supplied_document() {
        use crate::policy::{Effects, Revocation, Scope};
        struct Live;
        impl Revocation for Live {
            fn allows(&self, _: Effects) -> bool {
                true
            }
        }
        let own = "http://10.0.15.5/collections";
        let items = "https://public-items-15.example/collections/parcels/items";
        let collections = json!({"collections":[{"id":"parcels","title":"Parcels","links":[{"rel":"items","type":"application/geo+json","href":items}]}]});
        let p = json!({"url": own, "type": "ogcapi", "text": collections.to_string()});
        let mut s = Session::new(crate::Project::default());
        let mut never = |_: &str, _: Reach| -> Result<cache::Fetched, String> { Err("nothing is fetched".into()) };
        let found = s
            .with_scope(Scope::assistant(4_201_304, std::sync::Arc::new(Live)), |s| read_documents_with(s, &p, false, None, &mut never))
            .unwrap();
        let found = found.unwrap();
        assert_eq!(found.service.layers.len(), 1);
        assert_eq!(found.sources.iter().map(|source| source.public).collect::<Vec<_>>(), [true], "what it names is held to the internet");
    }

    /// In a dataset document, a stylesheet read earlier (a TileJSON completing it names it again)
    /// is judged by where it was itself read: one read on the local network is kept under a
    /// TileJSON read from the internet. Outside completion, a style is judged by its document.
    #[test]
    fn a_completed_stylesheet_is_judged_by_where_it_was_read() {
        let style = "http://10.0.16.5/style.json";
        let service = || Service {
            layers: vec![rustgis_data::ogc::ServiceLayer {
                name: "s".into(),
                title: "S".into(),
                offer: Offer::Style { url: style.into() },
                bbox: None,
                tilesets: None,
                time: None,
                feature_info: None,
                legends: Vec::new(),
                legends_left_out: 0,
                zooms: None,
            }],
            ..Service::default()
        };
        let read = std::collections::HashMap::from([(style.to_string(), Reach::Local)]);
        assert_eq!(vet(service(), Reach::Public, true, &read).layers.len(), 1, "completing: the stylesheet's own reach");
        assert_eq!(vet(service(), Reach::Public, false, &read).layers.len(), 0, "an ordinary document: its own reach");
    }

    /// A template the app read and gives `service.add` is held to the internet when the tile list
    /// naming it was read from there, whatever the template's own record.
    #[test]
    fn a_given_template_is_held_where_its_list_was_read() {
        for (n, recorded) in [(17, true), (18, false)] {
            let list = format!("https://tiles-list-{n}.example/relief/map/tiles");
            let tiled = json!({"collections": [{"id": "relief", "links": [{"rel": "tilesets-map", "href": list}]}]}).to_string();
            let template = format!("https://tiles-paint-{n}.example/relief/{{z}}/{{y}}/{{x}}.png");
            let mut s = Session::new(crate::Project::default());
            let api = format!("https://tiles-api-{n}.example/collections");
            // The list as the app reads it (the layer's `tilesets`), recorded by its fetch.
            let listed = s.run("service.layers", &json!({"url": api, "text": tiled})).unwrap();
            let read = listed["layers"].as_array().and_then(|l| l.iter().find_map(|l| l["tilesets"].as_str())).unwrap().to_string();
            assert!(read.starts_with(&list), "{read}");
            if recorded {
                cache::restrict_to_public(&read);
            }
            s.run("service.add", &json!({"url": api, "layer": "relief (map tiles)", "text": tiled, "tiles": template})).unwrap();
            assert_eq!(cache::ceiling_for(&template) == Reach::Public, recorded, "{template}");
        }
    }

    /// The layers a service's document lists are judged by where the document was read: a
    /// collections document at a public-looking name read on the local network keeps a features
    /// layer on a private address; read from the internet, the layer is left out, as said.
    #[test]
    fn a_documents_layers_are_judged_by_where_it_was_read() {
        use crate::render::rustgis_tiles::address::Origin;
        for (n, observed) in [(11, Reach::Local), (12, Reach::Public)] {
            let items = format!("http://10.0.{n}.5/collections/parcels/items");
            let collections = json!({"collections":[{"id":"parcels","title":"Parcels","links":[{"rel":"items","type":"application/geo+json","href":items}]}]});
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": format!("https://gis-{n}.corp-looks-public.example/collections"), "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(&collections).unwrap_or_default(), origin })
            })
            .unwrap();
            assert_eq!(found.service.layers.len(), usize::from(observed == Reach::Local), "{:?}", found.service.notes);
            assert_eq!(found.excluded_layers, observed == Reach::Public);
            if observed == Reach::Public {
                assert!(found.service.notes.iter().any(|n| n.contains("won't fetch")), "{:?}", found.service.notes);
            }
        }
    }

    /// A tile set walk judges the tile set it is led to and the template it ends at by where the
    /// document naming them was read: from a list at a public-looking name read on the local
    /// network, a tile set and a template on a private address are used; from the same list read
    /// from the internet, the tile set is refused and the standard tile address used, as said.
    #[test]
    fn a_tile_set_walk_judges_what_each_document_names_by_where_it_was_read() {
        for (n, observed) in [(3, Reach::Local), (4, Reach::Public)] {
            let list = format!("https://tiles-{n}.corp-looks-public.example/tiles?f=json");
            let tileset = format!("http://10.0.{n}.7/tileset");
            let first = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","links":[{"rel":"self","href":tileset}]}]});
            let second = json!({"links":[{"rel":"item","type":"image/png","href":format!("http://10.0.{n}.7/map/{{tileMatrix}}/{{tileRow}}/{{tileCol}}.png")}]});
            let mut asked = Vec::new();
            let mut withheld = 0;
            let out = advertised_template_with(&list, &list, false, &mut withheld, Reach::Local, |doc, ceiling| {
                asked.push((doc.to_string(), ceiling));
                let body = if asked.len() == 1 { &first } else { &second };
                Ok((serde_json::to_vec(body).unwrap_or_default(), observed.narrow(ceiling)))
            });
            if observed == Reach::Local {
                assert_eq!(asked.get(1).map(|(_, c)| *c), Some(Reach::Local), "{asked:?}");
                assert!(out.template.as_deref().is_some_and(|t| t.starts_with(&format!("http://10.0.{n}.7/map/"))), "{:?}", out.fallback);
                assert!(!out.public);
            } else {
                assert_eq!(asked.len(), 1, "{asked:?}");
                assert!(out.template.is_none());
                let said = out.fallback.unwrap_or_default();
                assert!(said.contains("was refused") && said.contains("local network"), "{said}");
                assert!(out.public, "the standard address in its place comes from there too");
            }
        }
    }

    /// The tile template a dataset document names is judged by where that document was read: a
    /// map tile list at a public-looking name read on the local network keeps a template on a
    /// private address; read from the internet, the template is left out.
    #[test]
    fn a_dataset_template_is_judged_by_where_its_document_was_read() {
        use crate::render::rustgis_tiles::address::Origin;
        for (n, observed) in [(5, Reach::Local), (6, Reach::Public)] {
            let map = format!("https://map-{n}.corp-looks-public.example/tiles?f=json");
            let metadata = format!("https://map-{n}.corp-looks-public.example/metadata?f=json");
            let landing = json!({"links":[{"rel":"tilesets-map","href":map}]});
            let map_list = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"map","links":[
                {"rel":"self","type":"application/json","href":metadata}]}]});
            let map_metadata = json!({"tileMatrixSetId":"WebMercatorQuad","links":[
                {"rel":"item","type":"image/png","href":format!("http://10.0.{n}.9/map/{{tileMatrix}}/{{tileRow}}/{{tileCol}}.png")}]});
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": format!("https://dataset-{n}.corp-looks-public.example/ogc"), "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                let body = match url {
                    u if u == map => &map_list,
                    u if u == metadata => &map_metadata,
                    _ => &landing,
                };
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(body).unwrap_or_default(), origin })
            })
            .unwrap();
            let templates: Vec<_> = found
                .service
                .layers
                .iter()
                .filter_map(|l| match &l.offer {
                    Offer::Tiles { template } => Some(template.clone()),
                    _ => None,
                })
                .collect();
            assert_eq!(templates.len(), usize::from(observed == Reach::Local), "{templates:?} {:?}", found.service.notes);
            assert!(templates.iter().all(|t| t.starts_with(&format!("http://10.0.{n}.9/"))), "{templates:?}");
        }
    }

    /// A catalogue's links are judged by where its answer was read: one at a public-looking name
    /// read on the local network keeps a link on a private address; one read from the internet
    /// (the app's record of its answer) leaves it out, says so, and marks the links it keeps
    /// `fromDocument`, which the app passes on when it follows them.
    #[test]
    fn a_catalogues_links_are_judged_by_where_its_answer_was_read() {
        for (n, public) in [(7, false), (8, true)] {
            let url = format!("https://csw-{n}.corp-looks-public.example/csw");
            let answer = format!(
                r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2" xmlns:dc="http://purl.org/dc/elements/1.1/"><csw:SearchResults numberOfRecordsMatched="1"><csw:Record><dc:identifier>a</dc:identifier><dc:title>A</dc:title><dc:URI protocol="OGC:WMS">http://10.0.{n}.4/wms</dc:URI><dc:URI protocol="OGC:WMS">https://wms-{n}.example/wms</dc:URI></csw:Record></csw:SearchResults></csw:GetRecordsResponse>"#
            );
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": url, "text": answer});
            if public {
                cache::restrict_to_public(&records_request(&s, &p).unwrap());
            }
            let out = catalog_search(&mut s, &p).unwrap();
            let links = out["records"][0]["links"].as_array().cloned().unwrap_or_default();
            let urls: Vec<_> = links.iter().filter_map(|l| l["url"].as_str()).collect();
            if public {
                assert_eq!(urls, [format!("https://wms-{n}.example/wms")], "{out}");
                assert!(out["notes"][0].as_str().is_some_and(|n| n.starts_with("1 links")), "{out}");
                assert!(links.iter().all(|l| l["fromDocument"] == true), "{out}");
            } else {
                assert_eq!(urls, [format!("http://10.0.{n}.4/wms"), format!("https://wms-{n}.example/wms")], "{out}");
                assert!(out.get("notes").is_none(), "{out}");
                assert!(links.iter().all(|l| l.get("fromDocument").is_none()), "{out}");
            }
        }
    }

    /// A document read natively from the internet is recorded as such, so the app, which knows a
    /// listed layer's document only by its address (`source_url`), fetches what the layer links to
    /// from the internet too ([`cache::ceiling_for`], as Add From Service's `from_public` reads it).
    #[test]
    fn documents_read_natively_from_the_internet_are_recorded() {
        use crate::render::rustgis_tiles::address::Origin;
        for observed in [Reach::Public, Reach::Local] {
            let root = format!("https://native-read-{observed:?}.example/collections").to_ascii_lowercase();
            let items = format!("{root}/parcels/items");
            let collections = json!({"collections":[{"id":"parcels","title":"Parcels","links":[{"rel":"items","type":"application/geo+json","href":items}]}]});
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": root, "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(&collections).unwrap_or_default(), origin })
            })
            .unwrap();
            assert_eq!(found.sources.len(), 1);
            let source = &found.sources[0];
            assert!(source.address.starts_with(&root), "{}", source.address);
            assert_eq!(cache::ceiling_for(&source.address), observed, "the listed layer's document, observed {observed:?}");
        }
    }

    /// A dataset document linked a second time is not read again, so it keeps the reach its read
    /// observed: the documents it links to are fetched within that, whatever the reach of the
    /// document that repeated the link. Here a landing on the local network lists a vector tile
    /// list and a map tile list; the vector list links back to the map list, which links on to its
    /// metadata.
    #[test]
    fn a_repeated_dataset_document_keeps_the_reach_it_was_read_at() {
        use crate::render::rustgis_tiles::address::Origin;
        // Where the vector list and the map list were observed; the map list's metadata is asked
        // within the map list's reach either way.
        for (vector_reach, map_reach) in [(Reach::Local, Reach::Public), (Reach::Public, Reach::Local)] {
            // Each case its own names: a document read from the internet is recorded as such.
            let tag = if map_reach == Reach::Public { "a" } else { "b" };
            let (vector, map, metadata) = (
                format!("https://vector-list-{tag}.example/tiles?f=json"),
                format!("https://map-list-{tag}.example/tiles?f=json"),
                format!("https://map-list-{tag}.example/metadata?f=json"),
            );
            let (vector, map, metadata) = (vector.as_str(), map.as_str(), metadata.as_str());
            let landing = json!({"links":[{"rel":"tilesets-vector","href":vector},{"rel":"tilesets-map","href":map}]});
            let vector_list = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"vector","links":[
                {"rel":"self","type":"application/json","href":map}]}]});
            let map_list = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"map","links":[
                {"rel":"self","type":"application/json","href":metadata}]}]});
            let map_metadata = json!({"tileMatrixSetId":"WebMercatorQuad","links":[
                {"rel":"item","type":"image/png","href":format!("https://map-list-{tag}.example/map/{{tileMatrix}}/{{tileRow}}/{{tileCol}}.png")}]});
            let mut asked = Vec::new();
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": "https://service.example/dataset", "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                asked.push((url.to_string(), ceiling));
                let (body, observed) = match url {
                    u if u == vector => (&vector_list, vector_reach),
                    u if u == map => (&map_list, map_reach),
                    u if u == metadata => (&map_metadata, Reach::Local),
                    _ => (&landing, Reach::Local),
                };
                let origin = Origin::with_observed_reach(url, observed.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(body).unwrap_or_default(), origin })
            })
            .unwrap();
            let urls = asked.iter().map(|(url, _)| url.as_str()).collect::<Vec<_>>();
            assert_eq!(urls, ["https://service.example/dataset?f=json", vector, map, metadata], "the repeat is not fetched");
            assert_eq!(asked[3].1, map_reach, "vector list {vector_reach:?}, map list {map_reach:?}");
            assert!(found.service.notes.iter().any(|n| n.contains("repeated addresses")), "{:?}", found.service.notes);
            assert_eq!(found.service.layers.len(), 1, "{:?}", found.service.layers);
            assert_eq!(found.sources.iter().map(|source| source.public).collect::<Vec<_>>(), [map_reach == Reach::Public]);
        }
    }

    /// A repeated dataset document keeps its crossed-origin record: the documents its read linked
    /// to, read after the repeat, get the saved login only when the path that read it never left
    /// the service's origin, whatever path repeated it. Here a landing lists a vector tile list
    /// on another origin and a map tile list; the vector list links back to the map list, which
    /// links on to its metadata.
    #[test]
    fn a_repeated_dataset_document_keeps_its_crossed_origin_record() {
        use crate::render::rustgis_tiles::address::Origin;
        let vector = "https://vector-elsewhere.example/tiles?f=json";
        let metadata_json = |map: &str| {
            let metadata = map.replace("/tiles?f=json", "/metadata?f=json");
            let tiles = map.replace("/tiles?f=json", "/map/{tileMatrix}/{tileRow}/{tileCol}.png");
            (metadata, json!({"tileMatrixSetId":"WebMercatorQuad","links":[{"rel":"item","type":"image/png","href":tiles}]}))
        };
        // The map list on the service's own origin, read without leaving it; then on another.
        for (map, crossed) in
            [("https://crossed-record.example/maps/tiles?f=json", false), ("https://maps-elsewhere.example/tiles?f=json", true)]
        {
            let (metadata, map_metadata) = metadata_json(map);
            let landing = json!({"links":[{"rel":"tilesets-vector","href":vector},{"rel":"tilesets-map","href":map}]});
            let vector_list = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"vector","links":[
                {"rel":"self","type":"application/json","href":map}]}]});
            let map_list = json!({"tilesets":[{"tileMatrixSetId":"WebMercatorQuad","dataType":"map","links":[
                {"rel":"self","type":"application/json","href":metadata}]}]});
            let mut asked = Vec::new();
            let mut s = Session::new(crate::Project::default());
            let p = json!({"url": "https://crossed-record.example/dataset", "type": "ogcapi"});
            let found = read_documents_with(&mut s, &p, false, None, &mut |url, ceiling| {
                asked.push(url.to_string());
                let body = match url {
                    u if u == vector => &vector_list,
                    u if u == map => &map_list,
                    u if u == metadata => &map_metadata,
                    _ => &landing,
                };
                let origin = Origin::with_observed_reach(url, Reach::Local.narrow(ceiling))?;
                Ok(cache::Fetched { validators: Default::default(), bytes: serde_json::to_vec(body).unwrap_or_default(), origin })
            })
            .unwrap();
            assert_eq!(
                asked,
                ["https://crossed-record.example/dataset?f=json", vector, map, metadata.as_str()],
                "the repeat is not fetched"
            );
            assert!(found.service.notes.iter().any(|n| n.contains("repeated addresses")), "{:?}", found.service.notes);
            assert_eq!(found.service.layers.len(), 1, "{:?}", found.service.layers);
            assert_eq!(found.sources.iter().map(|source| source.crossed_origin).collect::<Vec<_>>(), [crossed], "{map}");
        }
    }

    /// The legend pictures a layer from a document read from the internet lists are fetched only
    /// from there, as its tiles are, whatever their names resolve to: the Layers pane and the print
    /// layout fetch them later, each within its address's record. One from the local network's
    /// document leaves them as they were.
    #[test]
    fn legends_listed_by_a_document_read_from_the_internet_are_held_there() {
        for public in [true, false] {
            let host = if public { "legend-public" } else { "legend-local" };
            let wms = format!("https://{host}.example/wms");
            let legend = format!("https://{host}-legend.example/legend.png");
            if public {
                cache::restrict_to_public(&rustgis_data::ogc::capabilities_url(&wms, Some("wms")));
            }
            let text = format!(
                r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://{host}.example/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title>
<Style><Name>default</Name><Title>Default</Title><LegendURL width="20" height="20"><Format>image/png</Format><OnlineResource xlink:type="simple" xlink:href="{legend}"/></LegendURL></Style>
</Layer></Layer></Capability></WMS_Capabilities>"#
            );
            let mut s = Session::new(crate::Project::default());
            s.run("service.add", &json!({"url": wms, "type": "wms", "layer": "roads", "text": text})).unwrap();
            let legends = s.map().tiles.last().map(|t| t.legends.iter().map(|l| l.url.clone()).collect::<Vec<_>>()).unwrap_or_default();
            assert_eq!(legends, [legend.as_str()], "{host}");
            assert_eq!(cache::ceiling_for(&legend) == Reach::Public, public, "{legend}");
        }
    }

    /// A coverage's GetCoverage request is built from its description: one read from the internet
    /// (recorded, as the app and the native read record it) restricts the request to the internet
    /// even when the capabilities listing the coverage came from the local network, so the
    /// endpoint's name can't resolve locally when the request is sent. One read locally leaves it.
    #[test]
    fn a_coverage_description_read_from_the_internet_holds_its_request() {
        let caps = r#"<wcs:Capabilities version="2.0.1" xmlns:wcs="http://www.opengis.net/wcs/2.0" xmlns:ows="http://www.opengis.net/ows/2.0">
        <ows:ServiceIdentification><ows:Title>Soils</ows:Title></ows:ServiceIdentification>
        <wcs:Contents><wcs:CoverageSummary><wcs:CoverageId>soc</wcs:CoverageId><ows:Title>Soil carbon</ows:Title>
          <ows:WGS84BoundingBox><ows:LowerCorner>5 49.2</ows:LowerCorner><ows:UpperCorner>5.8 50</ows:UpperCorner></ows:WGS84BoundingBox>
        </wcs:CoverageSummary></wcs:Contents></wcs:Capabilities>"#;
        let describe = r#"<CoverageDescriptions><CoverageDescription><Envelope srsName="http://www.opengis.net/def/crs/EPSG/0/4326" axisLabels="Lat Long">
        <lowerCorner>49.2 5</lowerCorner><upperCorner>50 5.8</upperCorner></Envelope></CoverageDescription></CoverageDescriptions>"#;
        for public in [true, false] {
            let url = format!("https://coverage-described-{public}.example/wcs");
            let p = json!({"url": url, "layer": "soc", "text": caps, "describe": describe, "bbox": "full"});
            let mut s = Session::new(crate::Project::default());
            let first = s.run("service.coverage", &p).unwrap();
            assert_eq!(cache::ceiling_for(first["url"].as_str().unwrap()), Reach::Local, "the capabilities are the user's own");
            if public {
                cache::restrict_to_public(first["describe"].as_str().unwrap());
            }
            let c = s.run("service.coverage", &p).unwrap();
            let get = c["url"].as_str().unwrap();
            assert!(get.contains("GetCoverage"), "{get}");
            assert_eq!(cache::ceiling_for(get) == Reach::Public, public, "{get}");
        }
    }

    /// The app fetches what a listing names next, and records a document it read from the
    /// internet ([`cache::restrict_to_public`]): the next document is then restricted to the
    /// internet for the app's fetch, and a layer the document lists is added restricted too. A
    /// document the app read from the local network restricts neither.
    #[test]
    fn documents_the_app_read_from_the_internet_restrict_what_they_link_to() {
        for public in [true, false] {
            let host = if public { "recorded-public" } else { "recorded-local" };
            let root = format!("https://{host}.example/ogc");
            let next = format!("https://{host}-links.example/collections");
            let caps = rustgis_data::ogc::capabilities_url(&root, Some("ogcapi"));
            if public {
                cache::restrict_to_public(&caps);
            }
            let landing = json!({"links":[{"rel":"data","type":"application/json","href":next}]}).to_string();
            let mut s = Session::new(crate::Project::default());
            let listing = s.run("service.layers", &json!({"url": root, "type": "ogcapi", "text": landing})).unwrap();
            assert_eq!(listing["next"], json!(next));
            assert_eq!(cache::ceiling_for(&next) == Reach::Public, public, "{host}");

            let wms = format!("https://{host}-wms.example/wms");
            let caps = rustgis_data::ogc::capabilities_url(&wms, Some("wms"));
            if public {
                cache::restrict_to_public(&caps);
            }
            let text = format!(
                r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://{host}-map.example/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#
            );
            s.run("service.add", &json!({"url": wms, "type": "wms", "layer": "roads", "text": text})).unwrap();
            let added = s.map().tiles.last().map(|t| t.url.clone()).unwrap_or_default();
            assert!(added.contains(&format!("{host}-map.example")), "{added}");
            assert_eq!(cache::ceiling_for(&added) == Reach::Public, public, "{added}");
        }
    }

    /// `service.add`'s read-ahead worker downloads discovered feature layers off the UI thread
    /// (for supplied `text` as well as URL-only discovery), so landing performs zero HTTP calls.
    #[test]
    fn service_add_downloads_discovered_features_off_the_ui_thread() {
        use std::io::{Read, Write};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let server_hits = hits.clone();
        let body = json!({
            "type": "FeatureCollection",
            "features": [{"type": "Feature", "properties": {"name": "A"}, "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}}]
        })
        .to_string();
        let server = std::thread::Builder::new()
            .name("test-service-http".into())
            .spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    server_hits.fetch_add(1, Ordering::SeqCst);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/geo+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            })
            .unwrap();

        let root = format!("http://{addr}/ogc");
        let items = format!("http://{addr}/ogc/collections/pts/items?f=json");
        let text = json!({
            "collections": [{
                "id": "pts",
                "title": "Pts",
                "links": [{"rel": "items", "type": "application/geo+json", "href": items}]
            }]
        })
        .to_string();
        let mut s = Session::new(crate::Project::default());
        let params = json!({"url": root, "type": "ogcapi", "layer": "pts", "text": text});
        let ahead = crate::cmd::reads::read_ahead(&mut s, "service.add", &params).unwrap();
        assert!(ahead.reads(), "service.add must prepare background work");
        assert_eq!(hits.load(Ordering::SeqCst), 0, "prepare must not download on the UI thread");

        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "worker must download the discovered feature layer");

        let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "landing must not re-download on the UI thread");
        assert!(s.map().layer_by_name("Pts").is_some(), "{answer}");
        let _ = server.join();
    }

    #[test]
    fn adding_ahead_skips_non_user_scope_and_carries_anonymous_flag() {
        let text = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://anon-read-ahead.example/wms?"/></Get></HTTP></DCPType></GetMap></Request>
<Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
        let params = json!({"url": "https://anon-read-ahead.example/wms", "type": "wms", "layer": "roads", "text": text});
        let mut s = Session::new(crate::Project::default());
        let non_user = s.with_scope(crate::policy::Scope::peer(), |s| adding_ahead(s, &params)).unwrap().unwrap();
        assert!(non_user.is_none(), "non-User scopes must not prepare on a User-scoped worker copy");

        s.web_logins.set_anonymous(true);
        let ahead = crate::cmd::reads::read_ahead(&mut s, "service.add", &params).unwrap();
        assert!(ahead.reads(), "anonymous User session still prepares off-thread");
        let done = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
        crate::cmd::reads::read_land(&mut s, done).unwrap();
        assert!(s.map().tiles.last().is_some_and(|t| t.anonymous), "landed layer must stay anonymous");
    }
}
