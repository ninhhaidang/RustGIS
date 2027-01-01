//! Atomic import and refresh of a service's feature collections. Both native callers and the
//! asynchronous GUI use the same discovery, response validation and layer update code.

use rustgis_data::{Dataset, ogc::Offer};
use rustgis_map::{ServiceChild, ServiceGroup};
use serde_json::{Value, json};

use super::{C, CmdResult, MAX_GROUP_BYTES, Session, capabilities, ps, service_json};

pub fn commands() -> Vec<C> {
    vec![
        C::new("service.import", "Import Service", "Home › Add", import).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).params(
            r#"{"url": "an OGC API landing page or collections address", "type"?, "name"?: "group name (default My OGC Layer)", "text"?, "documents"?: "as service.layers", "responses"?: [{"url": "features URL", "text": "downloaded GeoJSON"}], "connection"?: "as service.add", "anonymous"?: bool (internal: preserve plugin-selected service provenance)} ("group" and "layer" are rejected: use service.refresh)"#,
        ),
        C::new("service.refresh", "Refresh", "Layers", refresh).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).params(
            r#"{"group"?: id, "layer"?: "one child layer id or name", "text"?, "documents"?, "responses"?: "as service.import", "connection"?: "as service.add (default: the one its layers record)", "anonymous"?: bool (internal: do not borrow a saved login)}"#,
        ),
        C::new("service.groupPlan", "Service Import Requests", "Layers", plan).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).view().params(
            r#"{"url"?, "type"?, "name"?, "group"?: id, "layer"?: "one child layer", "sourceOnly"?: "return the connection without fetching", "text"?, "documents"?, "connection"?: "as service.add", "anonymous"?: bool (internal: preserve plugin-selected service provenance)} → request, layers, and next while discovery is incomplete"#,
        ),
        C::new("service.group", "Service Group", "Layers", set_group).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"group"?: id, "layer"?: "a child identifying its group", "name"?: text, "expanded"?: bool, "visible"?: "set all children", "remove"?: "remove the group and its children"}"#,
        ),
    ]
}

fn target(s: &Session, p: &Value) -> Result<Option<(ServiceGroup, Option<u32>)>, String> {
    let layer = p.get("layer").map(|_| s.layer_id(p)).transpose()?;
    if p.get("group").is_none() && layer.is_none() {
        return Ok(None);
    }
    let id = p.get("group").map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("invalid group id")).transpose()?;
    let group = s
        .map()
        .service_groups
        .iter()
        .find(|g| id.is_none_or(|id| g.id == id) && layer.is_none_or(|id| g.children.iter().any(|c| c.layer == id)))
        .ok_or("no such service group or child")?;
    Ok(Some((group.clone(), layer)))
}

fn request(s: &mut Session, p: &Value) -> CmdResult {
    let mut q = p.clone();
    let mut anonymous = s.web_logins.is_anonymous() || crate::cmd::asks_anonymous(p);
    if let Some((group, child)) = target(s, p)? {
        anonymous |= group.anonymous || child.and_then(|id| s.map().layer(id)).is_some_and(|l| l.anonymous);
        // A plugin-selected source never borrows a login, including a later user refresh.
        if !anonymous && q.get("connection").is_none_or(Value::is_null) {
            let mut ids = group
                .children
                .iter()
                .filter(|c| child.is_none_or(|id| c.layer == id))
                .filter_map(|c| s.map().layer(c.layer))
                .map(|l| l.connection.as_str());
            if let Some(id) = ids.next().filter(|id| !id.is_empty())
                && ids.all(|other| other == id)
                && valid_connection(s, id, &group.url)
            {
                q["connection"] = json!(id);
            }
        }
        q["url"] = json!(crate::render::rustgis_tiles::logins::inner(&group.url));
        q["type"] = json!(group.kind);
        q["name"] = json!(group.name);
    } else {
        // A new group's, refused before anything is read or downloaded.
        if p.get("name").is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err("name must be text".into());
        }
        crate::cmd::name_given(p, "a service group's name", 200)?;
    }
    if anonymous {
        q["anonymous"] = json!(true);
        if let Some(q) = q.as_object_mut() {
            q.remove("connection");
        }
    }
    super::url_of(&q)?;
    Ok(crate::service_logins::request_params(s, &q)?.into_owned())
}

fn valid_connection(s: &Session, id: &str, url: &str) -> bool {
    let origin = crate::render::rustgis_tiles::logins::origin(url);
    origin.is_some()
        && s.connections.connections.iter().any(|c| {
            c.id == id && crate::service_logins::is_service(c) && crate::render::rustgis_tiles::logins::origin(&c.address) == origin
        })
}

fn record_connection(s: &mut Session, layer: u32, request: &Value, anonymous: bool) {
    if anonymous || crate::cmd::asks_anonymous(request) {
        if let Some(layer) = s.map_mut().layer_mut(layer) {
            layer.anonymous = true;
            layer.connection.clear();
        }
        return;
    }
    let Some(id) = ps(request, "connection") else { return };
    let Some(url) = s.map().layer(layer).and_then(|l| l.dataset.source.as_deref()) else { return };
    if valid_connection(s, id, url)
        && let Some(layer) = s.map_mut().layer_mut(layer)
    {
        layer.connection = id.to_string();
    }
}

fn plan(s: &mut Session, p: &Value) -> CmdResult {
    let mut out = if p.get("sourceOnly").and_then(Value::as_bool) == Some(true) { request(s, p)? } else { listing(s, p)?.0 };
    if !s.policy_user() {
        crate::sources::redact_url_fields(&mut out);
    }
    Ok(out)
}

/// The service's collections to import, and for each whether the document listing it was read
/// from the internet (its features are then fetched only from there).
fn listing(s: &mut Session, p: &Value) -> Result<(Value, Vec<bool>), String> {
    let q = request(s, p)?;
    let mut found = capabilities(s, &q)?;
    super::notify_withheld(s, found.service.withheld_addresses);
    if let Some(error) = found.error {
        return Err(error);
    }
    if found.excluded_layers {
        return Err("the service contains disallowed addresses; the group was not changed".into());
    }
    if !found.service.kind.starts_with("OGC API") {
        return Err("group import requires an OGC API feature service".into());
    }
    if found.incomplete {
        return Err(
            "the service lists collections RustGIS cannot read (more than 2000, an address too long to read them all, or unreadable addresses); the group was not changed".into(),
        );
    }
    let previous = target(s, p)?;
    let child = previous.as_ref().and_then(|(g, id)| id.and_then(|id| g.children.iter().find(|c| c.layer == id).cloned()));
    let anonymous: std::collections::HashSet<&str> = previous
        .as_ref()
        .into_iter()
        .flat_map(|(g, _)| &g.children)
        .filter(|c| s.map().layer(c.layer).is_some_and(|l| l.anonymous))
        .map(|c| c.collection.as_str())
        .collect();
    let mut identities = std::collections::HashSet::new();
    let mut offered = Vec::new();
    for (layer, source) in found.service.layers.into_iter().zip(found.sources) {
        let mut source = source;
        if !matches!(layer.offer, Offer::Features { .. }) {
            continue;
        }
        source.crossed_origin |= anonymous.contains(layer.name.as_str());
        if !identities.insert((source.address.clone(), layer.name.clone())) {
            return Err("the service advertises duplicate collection identifiers".into());
        }
        offered.push((layer, source));
    }
    if offered.len() > 2000 {
        return Err("a service group supports at most 2000 collections".into());
    }
    // One child: its collection at its saved source, or else the one collection with its id (a
    // rotated query or a moved collections document keeps the child's identity).
    if let Some(c) = &child {
        let exact = offered.iter().position(|(l, src)| l.name == c.collection && super::same_address(&src.address, &c.source_url));
        let pos = match exact {
            Some(i) => Some(i),
            None => {
                let mut same = offered.iter().enumerate().filter(|(_, (l, _))| l.name == c.collection).map(|(i, _)| i);
                let first = same.next();
                if first.is_some() && same.next().is_some() {
                    return Err("the service advertises the collection identifier more than once".into());
                }
                first
            }
        };
        offered = pos.and_then(|i| offered.into_iter().nth(i)).into_iter().collect();
    }
    let (selected, sources): (Vec<_>, Vec<_>) = offered.into_iter().unzip();
    let public = sources.iter().map(|source| source.public).collect();
    if found.next.is_none() && child.is_some() && selected.is_empty() {
        return Err("the collection is no longer advertised by this service".into());
    }
    found.service.layers = selected;
    let mut out = service_json(&found.service);
    if let Some(layers) = out.get_mut("layers").and_then(Value::as_array_mut) {
        for (layer, source) in layers.iter_mut().zip(sources) {
            super::layer_source(layer, source);
        }
    }
    if let Some(next) = found.next {
        out["next"] = json!(next);
    }
    out["request"] = json!({"url": q.get("url"), "type": ps(&q, "type").unwrap_or("ogcapi")});
    if crate::cmd::asks_anonymous(&q) {
        out["request"]["anonymous"] = json!(true);
    } else if let Some(connection) = q.get("connection").filter(|v| !v.is_null()) {
        out["request"]["connection"] = connection.clone();
    }
    Ok((out, public))
}

#[cfg(not(target_arch = "wasm32"))]
fn download(s: &mut Session, name: &str, url: &str, max: usize, public: bool) -> Result<Vec<u8>, String> {
    super::download_features(s, name, url, max, public)
}

#[cfg(target_arch = "wasm32")]
fn download(_: &mut Session, _: &str, _: &str, _: usize, _: bool) -> Result<Vec<u8>, String> {
    Err("the browser must supply downloaded feature responses".into())
}

/// Each read is its child, its features, whether it is read anonymously and whether the service
/// cut its answer short.
fn read(s: &mut Session, p: &Value) -> Result<(Value, Vec<(ServiceChild, Dataset, bool, bool)>), String> {
    let (listing, public) = listing(s, p)?;
    if listing.get("next").is_some() {
        return Err("complete service discovery before importing or refreshing".into());
    }
    let layers = listing.get("layers").and_then(Value::as_array).ok_or("missing collections")?;
    let responses = p.get("responses").map(|v| v.as_array().ok_or("responses must be an array")).transpose()?;
    if responses.is_some_and(|r| r.len() > 2000) {
        return Err("at most 2000 feature responses may be supplied".into());
    }
    let mut bytes_read = 0usize;
    let mut reads = Vec::new();
    // The layers whose answers are cut off, said in one notice once all are read.
    let mut cuts = Vec::new();
    // `listing` returns one reach per layer it lists (`service_json` writes one entry per layer),
    // so the two never differ in length.
    for (layer, public) in layers.iter().zip(public) {
        let name = ps(layer, "title").unwrap_or("Collection");
        let url = layer.get("offer").and_then(|o| ps(o, "url")).ok_or("missing features address")?;
        let bytes = match responses {
            Some(responses) => {
                let text = responses
                    .iter()
                    .find(|r| ps(r, "url").is_some_and(|u| super::same_address(u, url)))
                    .and_then(|r| ps(r, "text"))
                    .ok_or_else(|| format!("{name}: missing downloaded response"))?;
                if text.len() > MAX_GROUP_BYTES.saturating_sub(bytes_read) {
                    return Err("service group data exceeds 64 MB".into());
                }
                text.as_bytes().to_vec()
            }
            None => download(s, name, url, MAX_GROUP_BYTES.saturating_sub(bytes_read), public)?,
        };
        bytes_read = bytes_read.saturating_add(bytes.len());
        if bytes_read > MAX_GROUP_BYTES {
            return Err("service group data exceeds 64 MB".into());
        }
        // The collection's bounds, from the listing: none read leaves the axes as they come.
        let bounds = super::bounds_of(layer.get("bbox")).ok().flatten();
        let (bytes, cut) = super::placed_answer(s, url, bytes, bounds);
        let partial = cut.is_some();
        cuts.extend(cut.map(|note| format!("{name}: {note}")));
        let text = std::str::from_utf8(&bytes).map_err(|e| format!("{name}: {e}"))?;
        let (mut dataset, report) = rustgis_data::io::read_geojson(text, name).map_err(|e| format!("{name}: {e}"))?;
        if dataset.features.is_empty() && !feature_collection(text) {
            return Err(format!("{name}: the service's answer is not a GeoJSON FeatureCollection with a features array"));
        }
        // Empty collections remain visible as children and can acquire geometry on refresh.
        dataset.source = Some(url.to_string());
        for message in report.messages {
            s.say(message);
        }
        reads.push((
            ServiceChild {
                layer: 0,
                collection: ps(layer, "name").unwrap_or_default().to_string(),
                source_url: ps(layer, "source_url").unwrap_or_default().to_string(),
            },
            dataset,
            crate::cmd::asks_anonymous(layer),
            partial,
        ));
    }
    say_cuts(s, &cuts);
    Ok((listing, reads))
}

/// The most cut layers one notice names; the rest are counted.
const MAX_CUTS_NAMED: usize = 10;

/// One notice for a group's cut layers (`cuts`, each its name and what it holds): by its name when
/// there is one, else with how many they are.
fn say_cuts(s: &mut Session, cuts: &[String]) {
    let text = match cuts {
        [] => return,
        [one] => one.clone(),
        _ => {
            let named: Vec<&str> = cuts.iter().take(MAX_CUTS_NAMED).map(String::as_str).collect();
            let more = cuts.len().saturating_sub(MAX_CUTS_NAMED);
            let more = if more > 0 { format!("; and {more} more") } else { String::new() };
            format!("{} service layers are only partly read: {}{more}", cuts.len(), named.join("; "))
        }
    };
    super::say_cut(s, text);
}

/// Whether an answer with no features is a FeatureCollection whose `features` is an array (an
/// explicit `[]`), not a malformed envelope that would erase a refreshed child's features.
fn feature_collection(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .is_ok_and(|v| v.get("type").and_then(Value::as_str) == Some("FeatureCollection") && v.get("features").is_some_and(Value::is_array))
}

/// Imports every feature collection a service advertises as a group of layers, framed on a map
/// that shows nothing yet.
fn import(s: &mut Session, p: &Value) -> CmdResult {
    if p.get("group").is_some() || p.get("layer").is_some() {
        return Err("use service.refresh for an existing group or child".into());
    }
    // `super` is `service`, which lacks the helper, so the path starts at the crate root.
    let empty_before = crate::cmd::map_is_empty(s);
    let (listing, reads) = read(s, p)?;
    if reads.is_empty() {
        return Err("the service has no feature collections".into());
    }
    let mut children = Vec::new();
    let mut extent = rustgis_geom::Extent::EMPTY;
    for (mut child, dataset, anonymous, _) in reads {
        child.layer = crate::cmd::layer::add_dataset(s, dataset);
        if let Some(request) = listing.get("request") {
            record_connection(s, child.layer, request, anonymous);
        }
        if let Some(layer) = s.map().layer(child.layer) {
            extent = extent.union(&layer.extent());
        }
        children.push(child);
    }
    // Its length was checked first, by `request`.
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("My OGC Layer").to_string();
    let req = listing.get("request").ok_or("missing service request")?;
    let group = ServiceGroup {
        id: 0,
        name,
        url: ps(req, "url").unwrap_or_default().into(),
        kind: ps(req, "type").unwrap_or("ogcapi").into(),
        anonymous: crate::cmd::asks_anonymous(req),
        expanded: true,
        children,
    };
    let ids: Vec<u32> = group.children.iter().map(|c| c.layer).collect();
    let id = s.map_mut().add_service_group(group);
    // As adding a service layer: the first group on an empty map is framed, a later one leaves
    // the view where it is.
    if empty_before && !extent.is_empty() {
        s.zoom_to(&extent);
    }
    Ok(json!({"group":id,"layers":ids}))
}

/// Per-layer label losses after a layer's fields are replaced by a reload or service refresh.
#[derive(Default)]
pub(crate) struct LabelReloadLosses {
    /// Label `by` expressions (text, size, color, angle) that no longer parse on the new fields.
    pub(crate) lost_by: usize,
    /// Enabled label classes whose priority no longer parses, gives dates, or gives no number.
    pub(crate) priorities: usize,
    /// Enabled label classes whose priority gave no number in the rows checked on a large layer.
    pub(crate) priorities_unchecked: usize,
    /// Enabled label classes whose priority still weighs (or wasn't value-checked on a partial
    /// reload) but reads a column that changed from numeric in `old_fields` to text now.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) priorities_turned_text: usize,
    /// Enabled label classes whose callout line fields are missing or no longer numeric.
    pub(crate) callout_lines: usize,
}

/// Checks a layer's labels against its current dataset after a reload or service refresh.
/// When `partial` is true, rows omitted by a cut or limited answer are not judged for values
/// (missing or date-typed priority fields are still caught).
/// When `old_fields` is supplied (desktop builds), also counts enabled classes whose still-weighing
/// priority reads a column that changed from numeric in `old_fields` to text now in the same pass.
pub(crate) fn reloaded_label_losses(
    layer: &rustgis_map::Layer,
    old_fields: Option<&[rustgis_data::Field]>,
    partial: bool,
    had: &[String],
) -> LabelReloadLosses {
    let reads = |t: &str| rustgis_data::query::parse_fields(t, &layer.dataset).is_ok();
    // What waits only for a join's fields isn't lost by the source (#4161).
    let joined = |t: &str| crate::cmd::join::awaits(&layer.joins, &layer.dataset, had, t);
    let lost_by: usize = layer
        .labels
        .in_order()
        .map(|c| [&c.by.text, &c.by.size, &c.by.color, &c.by.angle].into_iter().flatten().filter(|t| !reads(t) && !joined(t)).count())
        .sum();
    let mut losses = LabelReloadLosses { lost_by, ..LabelReloadLosses::default() };
    // (Labels that are off draw nothing, so there is no line or priority to lose.)
    if !layer.labels.enabled {
        return losses;
    }
    if layer.labels.in_order().any(|c| c.priority.is_some()) {
        // (As the heat map's weight above, but a field left with no values isn't judged: it is
        // taken as not filled in yet, as when a priority is set.)
        use crate::cmd::effects::Weighing;
        #[cfg(target_arch = "wasm32")]
        let _ = old_fields;
        #[cfg(not(target_arch = "wasm32"))]
        let texts: Vec<usize> = old_fields
            .map(|old| {
                layer
                    .dataset
                    .fields
                    .iter()
                    .enumerate()
                    .filter_map(|(i, f)| {
                        (f.ty == rustgis_data::FieldType::Text
                            && old.iter().find(|b| b.name.eq_ignore_ascii_case(&f.name)).is_some_and(|b| b.ty.is_numeric()))
                        .then_some(i)
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Values an answer cut short leaves out aren't judged; a field it leaves out is gone.
        let ranks = |by: &str| match rustgis_data::query::parse_fields(by, &layer.dataset) {
            Ok(e) => {
                // A bare temporal field can never yield a number, even when all loaded rows are null.
                if let rustgis_data::query::Expr::Field(i) = e
                    && layer.dataset.fields.get(i).is_some_and(|f| f.ty.is_temporal())
                {
                    return (Weighing::Nothing(String::new()), false);
                }
                #[cfg(not(target_arch = "wasm32"))]
                let turned_text = !texts.is_empty() && texts.iter().any(|&i| rustgis_data::query::reads_field(&e, i));
                #[cfg(target_arch = "wasm32")]
                let turned_text = false;
                let weighing = if partial { Weighing::Weighs } else { crate::cmd::effects::weighs_nothing(by, &e, &layer.dataset) };
                (weighing, turned_text)
            }
            Err(_) => (Weighing::Nothing(String::new()), false),
        };
        // Only fall back to the synthetic-row type check when rows cannot be judged (partial or
        // empty read); on a complete non-empty read, let `weighs_nothing` judge the actual rows so
        // conditional priorities like `if(flag = 1, when_col, score)` still rank when real rows
        // take the numeric branch.
        let unread_by_type: Vec<bool> =
            if partial || layer.dataset.features.is_empty() { layer.labels.priority_unread(&layer.dataset).collect() } else { Vec::new() };
        // (Once for each expression: a look at the values can read the whole layer.)
        let mut judged = std::collections::HashMap::new();
        for (idx, c) in layer.labels.in_order().enumerate() {
            let Some(by) = c.priority.as_deref().filter(|by| !joined(by)) else { continue };
            if unread_by_type.get(idx).copied().unwrap_or(false) {
                losses.priorities += 1;
                continue;
            }
            let (weighing, turned_text) = judged.entry(by).or_insert_with(|| ranks(by));
            match weighing {
                Weighing::Weighs => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if *turned_text {
                        losses.priorities_turned_text += 1;
                    }
                    #[cfg(target_arch = "wasm32")]
                    let _ = turned_text;
                }
                Weighing::Nothing(_) => losses.priorities += 1,
                Weighing::Unchecked(..) => losses.priorities_unchecked += 1,
            }
        }
    }
    // A line is lost when one of its coordinates is, a join's beside it or not.
    let line_unread = |c: &&rustgis_map::LabelClass| c.callout_line_unread(&layer.dataset);
    let numeric = |f: &str| layer.dataset.field_index(f).and_then(|i| layer.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric());
    let gone = |f: &String| !numeric(f) && !crate::cmd::join::awaits_field(&layer.joins, &layer.dataset, had, f);
    losses.callout_lines = layer.labels.in_order().filter(line_unread).filter(|c| c.callout_from.iter().flatten().any(gone)).count();
    losses
}

fn refresh(s: &mut Session, p: &Value) -> CmdResult {
    let (old, child_id) = target(s, p)?.ok_or("group or layer is required")?;
    let hidden = old.children.iter().any(|c| s.map().layer(c.layer).is_some())
        && old.children.iter().filter_map(|c| s.map().layer(c.layer)).all(|l| !l.visible);
    let (listing, reads) = read(s, p)?;
    if !s.map().service_groups.iter().any(|g| g.id == old.id) {
        return Err("the group was removed".into());
    }
    let read_count = |name: &str| reads.iter().filter(|(c, _, _, _)| c.collection == name).count();
    let old_count = |name: &str| old.children.iter().filter(|c| c.collection == name).count();
    // A child refresh updates that child. A group refresh keeps a child whose collection is at the
    // same source, or else whose collection id is unique on both sides (the source address may
    // carry a rotated token or have moved).
    let matches: Vec<Option<u32>> = match child_id {
        Some(id) => reads.iter().map(|_| Some(id)).collect(),
        None => reads
            .iter()
            .map(|(child, _, _, _)| {
                old.children
                    .iter()
                    .find(|c| c.collection == child.collection && super::same_address(&c.source_url, &child.source_url))
                    .or_else(|| {
                        let unique = read_count(&child.collection) == 1 && old_count(&child.collection) == 1;
                        old.children.iter().find(|c| unique && c.collection == child.collection)
                    })
                    .map(|c| c.layer)
            })
            .collect(),
    };
    let mut children = Vec::new();
    // Label expressions a refresh left unreadable, said once each layer is read; and the layers
    // whose classes no longer read, drawn with a single symbol.
    let mut notes = Vec::new();
    let mut dropped_queries: Vec<(String, String)> = Vec::new();
    let mut dropped_filters: Vec<(String, usize, String)> = Vec::new();
    // Queries and filters that don't read on a cut answer, whose fields may be in what it left out.
    let mut kept_queries: Vec<(String, String)> = Vec::new();
    let mut kept_filters: Vec<(String, usize, String)> = Vec::new();
    let mut singled = Vec::new();
    // Layers whose symbology, sizes or labels read a field a cut answer lacks: kept, as their
    // queries are.
    let mut kept_style = Vec::new();
    let mut size_cleared = Vec::new();
    let mut heat_cleared = Vec::new();
    let mut heat_unchecked = Vec::new();
    let mut area_notes = Vec::new();
    // Label classes moved off a field the service dropped, by layer (#4382).
    let mut relabelled: Vec<(String, String, String)> = Vec::new();
    let mut line_classes = 0usize;
    // And those whose priority ranks nothing on what the service gives now (#4826).
    let mut priorities = 0usize;
    let mut priorities_unchecked = 0usize;
    let mut moved = 0;
    for ((mut child, mut dataset, anonymous, partial), existing) in reads.into_iter().zip(matches) {
        let existing = existing.and_then(|id| s.map_mut().layer_mut(id));
        if let Some(layer) = existing {
            if dataset.geometry_type == rustgis_data::GeometryType::None {
                dataset.geometry_type = layer.geometry_type();
            }
            let changed_type = layer.geometry_type() != dataset.geometry_type;
            dataset.name = layer.name.clone();
            let had: Vec<String> = layer.own_field_names().map(String::from).collect();
            layer.detach_joins();
            layer.dataset = dataset;
            layer.selection.clear();
            moved += layer.labels.in_order().map(|class| class.moved.len()).sum::<usize>();
            layer.labels.default.moved.clear();
            layer.labels.classes.iter_mut().for_each(|class| class.moved.clear());
            // The joins are worked out again after the command: what reads one isn't judged here.
            let named = |name: &str| crate::cmd::join::awaits_field(&layer.joins, &layer.dataset, &had, name);
            // Check the two fields independently. Waiting for one from a join must not
            // mask the loss of the other from a complete service response.
            let not_numeric = |field: &str| {
                !named(field)
                    && layer.dataset.field_index(field).and_then(|i| layer.dataset.fields.get(i)).is_none_or(|f| !f.ty.is_numeric())
            };
            let invalid_renderer = match &layer.renderer {
                rustgis_map::Renderer::Single(_) => false,
                rustgis_map::Renderer::Unique { expression: Some(e), .. } => {
                    !crate::cmd::join::awaits(&layer.joins, &layer.dataset, &had, e)
                        && rustgis_data::query::parse_fields(e, &layer.dataset).is_err()
                }
                rustgis_map::Renderer::Unique { field, .. } => !named(field) && layer.dataset.field_index(field).is_none(),
                rustgis_map::Renderer::Graduated { field, normalization, .. } => {
                    not_numeric(field) || normalization.as_deref().is_some_and(not_numeric)
                }
                rustgis_map::Renderer::Proportional { field, .. } => not_numeric(field),
            };
            let mut kept = invalid_renderer && partial && !changed_type;
            if changed_type || (invalid_renderer && !partial) {
                layer.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol::default_for(layer.geometry_type(), layer.id));
                if invalid_renderer {
                    singled.push(layer.name.clone());
                }
            }
            // A size mapping by a field the service dropped, or that no longer reads as numbers,
            // sizes nothing: cleared, as deleting its field clears it.
            let numeric =
                |field: &str| layer.dataset.field_index(field).and_then(|i| layer.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric());
            if layer.size_by.as_ref().is_some_and(|by| !numeric(&by.field) && !named(&by.field)) {
                if partial {
                    kept = true;
                } else {
                    layer.size_by = None;
                    size_cleared.push(layer.name.clone());
                }
            }
            // A heat map's weight that no longer reads, or reads a field the service now gives as text
            // with no numbers, would weigh nothing: each point counts 1 again, as deleting its field
            // does (#882 piece 8b). An answer the service cut short keeps the weight: the points it
            // left out might hold its field and weigh, and the next whole answer judges it.
            if let Some(h) = layer.aggregation.as_mut().and_then(|a| a.heat.as_mut())
                && let Some(w) = h.weight.as_deref()
            {
                use crate::cmd::effects::Weighing;
                let weighing = match rustgis_data::query::parse_fields(w, &layer.dataset) {
                    _ if partial || crate::cmd::join::awaits(&layer.joins, &layer.dataset, &had, w) => Weighing::Weighs,
                    Err(_) => Weighing::Nothing(String::new()),
                    Ok(e) => crate::cmd::effects::weighs_nothing_after_refresh(w, &e, &layer.dataset),
                };
                match weighing {
                    Weighing::Weighs => {}
                    Weighing::Nothing(_) => {
                        h.weight = None;
                        heat_cleared.push(layer.name.clone());
                    }
                    Weighing::Unchecked(named, read) => heat_unchecked.push((layer.name.clone(), named, read)),
                }
            }
            // (Labels by a text expression that still reads need no field.)
            let reads = |t: &Option<String>, ds: &rustgis_data::Dataset| {
                t.as_deref().is_some_and(|t| rustgis_data::query::parse_fields(t, ds).is_ok())
            };
            let by_text = |c: &rustgis_map::LabelClass, ds: &rustgis_data::Dataset| reads(&c.by.text, ds);
            let (joins, ds) = (&layer.joins, &layer.dataset);
            let named = |name: &str| crate::cmd::join::awaits_field(joins, ds, &had, name);
            let joined_class = |c: &rustgis_map::LabelClass| {
                named(&c.field) || c.by.text.as_deref().is_some_and(|t| crate::cmd::join::awaits(joins, ds, &had, t))
            };
            if partial {
                let ds = &layer.dataset;
                kept |= layer.labels.enabled
                    && layer.labels.in_order().any(|c| {
                        c.visible && !c.field.is_empty() && ds.field_index(&c.field).is_none() && !by_text(c, ds) && !joined_class(c)
                    });
            } else if layer.dataset.field_index(&layer.labels.default.field).is_none() && !named(&layer.labels.default.field) {
                // A field the service dropped isn't kept, even under a text expression (a web style
                // would label by it).
                layer.labels.default.field.clear();
                // Off, unless a shown class the map draws still labels as it stands: Default by its
                // text, another on its own field or by its text. (Classes repointed below onto a
                // fallback field don't count: with Default's field gone, labels go off as they
                // always did.)
                let ds = &layer.dataset;
                if !layer.labels.in_order().any(|c| c.visible && (ds.field_index(&c.field).is_some() || by_text(c, ds) || joined_class(c)))
                {
                    layer.labels.enabled = false;
                }
            }
            // A class on a join's field stays on it.
            let kept_fields: Vec<(usize, String)> =
                (layer.labels.classes.iter().enumerate()).filter(|(_, c)| named(&c.field)).map(|(i, c)| (i, c.field.clone())).collect();
            let mut moved_classes = if partial { Vec::new() } else { layer.labels.repoint_missing_fields(&layer.dataset) };
            moved_classes.retain(|(_, field, _)| !crate::cmd::join::awaits_field(&layer.joins, &layer.dataset, &had, field));
            for (i, field) in kept_fields {
                if let Some(class) = layer.labels.classes.get_mut(i) {
                    class.field = field;
                }
            }
            if kept {
                kept_style.push(crate::clip(&layer.name, 60));
            }
            // Expressions, priorities and callout lines that no longer read against the service's
            // fields are kept (a field may come back), but draw as if unset: said once for the
            // refresh.
            let label_losses = reloaded_label_losses(layer, None, partial, &had);
            if label_losses.lost_by > 0 {
                notes.push((layer.name.clone(), label_losses.lost_by));
            }
            priorities += label_losses.priorities;
            priorities_unchecked += label_losses.priorities_unchecked;
            line_classes += label_losses.callout_lines;
            let name = crate::clip(&layer.name, 60);
            if !moved_classes.is_empty() {
                // Named with its layer, for one notice for the refresh.
                relabelled.extend(moved_classes.into_iter().map(|(class, named, now)| (format!("{name} \u{203a} {class}"), named, now)));
            }
            let query = layer.definition_query.as_deref().filter(|q| !crate::cmd::join::awaits(&layer.joins, &layer.dataset, &had, q));
            if let Some(e) = query.and_then(|q| rustgis_data::query::parse_fields(q, &layer.dataset).err()) {
                if partial {
                    kept_queries.push((name.clone(), e));
                } else {
                    dropped_queries.push((name.clone(), e));
                    layer.definition_query = None;
                }
            }
            let mut bad_filters = 0usize;
            let mut first_filter_err = None;
            layer.display_filters.retain(|f| match rustgis_data::query::parse_fields(&f.where_, &layer.dataset) {
                Ok(_) => true,
                Err(_) if crate::cmd::join::awaits(&layer.joins, &layer.dataset, &had, &f.where_) => true,
                Err(e) => {
                    bad_filters += 1;
                    if first_filter_err.is_none() {
                        first_filter_err = Some(e);
                    }
                    partial
                }
            });
            if let Some(e) = first_filter_err {
                if partial {
                    kept_filters.push((name.clone(), bad_filters, e));
                } else {
                    dropped_filters.push((name.clone(), bad_filters, e));
                }
            }
            area_notes.push(layer.id);
            layer.touch_geometry();
            child.layer = layer.id;
            // Locked labels name the old features by id, and the new ones are numbered afresh.
            if let Some(lock) = &mut s.map_mut().label_lock {
                lock.retain(|((id, _, _, _), _)| *id != child.layer);
            }
            if let Some(request) = listing.get("request") {
                record_connection(s, child.layer, request, anonymous);
            }
        } else {
            child.layer = crate::cmd::layer::add_dataset(s, dataset);
            if let Some(request) = listing.get("request") {
                record_connection(s, child.layer, request, anonymous);
            }
            if hidden && let Some(layer) = s.map_mut().layer_mut(child.layer) {
                layer.visible = false;
            }
        }
        children.push(child);
    }
    if moved > 0 {
        s.notify(format!("{moved} saved label move(s) reset in refreshed service layers"), false);
    }
    // One notice for each kind: a setting removed beside one kept is named in the same one.
    let list = |items: Vec<(String, String)>| {
        let items = items
            .into_iter()
            .map(|(layer, e)| crate::notice_text::NoticeText::format("{layer}: {error}", [("layer", layer.into()), ("error", e.into())]))
            .collect();
        crate::notice_text::NoticeText::list_capped(items)
    };
    if !kept_queries.is_empty() {
        let count = ("count", kept_queries.len().to_string().into());
        let kept = ("layers", list(std::mem::take(&mut kept_queries)));
        let text = if dropped_queries.is_empty() {
            crate::notice_text::NoticeText::format(
                "{count} definition queries that can't be read on a cut-short answer were kept and aren't applied: {layers}",
                [count, kept],
            )
        } else {
            let removed_count = ("removed_count", dropped_queries.len().to_string().into());
            let removed = ("removed", list(std::mem::take(&mut dropped_queries)));
            crate::notice_text::NoticeText::format(
                "{count} definition queries that can't be read on a cut-short answer were kept and aren't applied: {layers}. {removed_count} that can't be read on the reloaded fields were removed: {removed}",
                [count, kept, removed_count, removed],
            )
        };
        s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, text);
    }
    if !kept_filters.is_empty() {
        let total = |filters: &[(String, usize, String)]| filters.iter().map(|(_, n, _)| *n).sum::<usize>().to_string();
        let named = |filters: Vec<(String, usize, String)>| list(filters.into_iter().map(|(layer, _, e)| (layer, e)).collect());
        let count = ("count", total(&kept_filters).into());
        let kept = ("layers", named(std::mem::take(&mut kept_filters)));
        let text = if dropped_filters.is_empty() {
            crate::notice_text::NoticeText::format(
                "{count} display filter(s) that can't be read on a cut-short answer were kept and aren't applied: {layers}",
                [count, kept],
            )
        } else {
            let removed_count = ("removed_count", total(&dropped_filters).into());
            let removed = ("removed", named(std::mem::take(&mut dropped_filters)));
            crate::notice_text::NoticeText::format(
                "{count} display filter(s) that can't be read on a cut-short answer were kept and aren't applied: {layers}. {removed_count} that can't be read on the reloaded fields were removed: {removed}",
                [count, kept, removed_count, removed],
            )
        };
        s.notify_loss(rustgis_data::loss::LossCode::DroppedDisplayFilter, text);
    }
    match dropped_queries.as_slice() {
        [] => {}
        [(layer, e)] => {
            let text = crate::notice_text::NoticeText::format(
                "{layer}: its definition query can't be read on the reloaded fields, so it was removed: {error}",
                [("layer", layer.clone().into()), ("error", e.clone().into())],
            );
            s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, text);
        }
        several => {
            let items = several
                .iter()
                .map(|(layer, e)| {
                    crate::notice_text::NoticeText::format(
                        "{layer}: {error}",
                        [("layer", layer.clone().into()), ("error", e.clone().into())],
                    )
                })
                .collect();
            let text = crate::notice_text::NoticeText::format(
                "{count} refreshed service layers had definition queries that can't be read on the reloaded fields, so they were removed: {layers}",
                [("count", several.len().to_string().into()), ("layers", crate::notice_text::NoticeText::list_capped(items))],
            );
            s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, text);
        }
    }
    match dropped_filters.as_slice() {
        [] => {}
        [(layer, count, e)] => {
            let text = crate::notice_text::NoticeText::format(
                "{layer}: {count} display filter(s) can't be read on the reloaded fields, so they were removed: {error}",
                [("layer", layer.clone().into()), ("count", count.to_string().into()), ("error", e.clone().into())],
            );
            s.notify_loss(rustgis_data::loss::LossCode::DroppedDisplayFilter, text);
        }
        several => {
            let total: usize = several.iter().map(|(_, n, _)| *n).sum();
            let items = several
                .iter()
                .map(|(layer, count, e)| {
                    crate::notice_text::NoticeText::format(
                        "{layer} ({count}): {error}",
                        [("layer", layer.clone().into()), ("count", count.to_string().into()), ("error", e.clone().into())],
                    )
                })
                .collect();
            let text = crate::notice_text::NoticeText::format(
                "{total} display filter(s) across {layers_count} refreshed service layers can't be read on the reloaded fields, so they were removed: {layers}",
                [
                    ("total", total.to_string().into()),
                    ("layers_count", several.len().to_string().into()),
                    ("layers", crate::notice_text::NoticeText::list_capped(items)),
                ],
            );
            s.notify_loss(rustgis_data::loss::LossCode::DroppedDisplayFilter, text);
        }
    }
    if let Some(note) = crate::cmd::design::display_area_messages(area_notes.into_iter().filter_map(|id| s.map().layer(id))) {
        s.notify(note, false);
    }
    if !relabelled.is_empty() {
        let text = crate::cmd::items::label_field_notice("the refreshed service layers", &relabelled);
        s.notify_loss(rustgis_data::loss::LossCode::ChangedLabelField, text.into());
    }
    if line_classes > 0 {
        let text = crate::notice_text::NoticeText::format(
            "{n} label class(es) in the refreshed service layers have callout lines that start at fields the service doesn't give now, so their labels are drawn without a line until the fields return",
            [("n", line_classes.to_string().into())],
        );
        s.notify_loss(rustgis_data::loss::LossCode::DroppedCalloutLine, text);
    }
    if priorities > 0 {
        let text = crate::notice_text::NoticeText::format(
            "the priority of {n} label class(es) in the refreshed service layers doesn't read on the fields the service gives now, or gives no number, so their labels are placed as without one until it does",
            [("n", priorities.to_string().into())],
        );
        s.notify_loss(rustgis_data::loss::LossCode::DroppedLabelPriority, text);
    }
    if priorities_unchecked > 0 {
        let text = crate::notice_text::NoticeText::format(
            "the priority of {n} label class(es) in the refreshed service layers gives no number for the features read to check it, so it may rank none; a layer this large isn't read whole for this",
            [("n", priorities_unchecked.to_string().into())],
        );
        s.notify_text(text, false);
    }
    if !notes.is_empty() {
        let lost: usize = notes.iter().map(|(_, n)| n).sum();
        let names: Vec<&str> = notes.iter().map(|(name, _)| name.as_str()).collect();
        s.notify(
            format!(
                "label expressions that don't read against the refreshed fields are kept but left out when drawing ({lost}, in {})",
                names.join(", ")
            ),
            false,
        );
    }
    if !kept_style.is_empty() {
        let count = ("count", kept_style.len().to_string().into());
        let names = kept_style.into_iter().map(Into::into).collect();
        let text = crate::notice_text::NoticeText::format(
            "{count} layer(s) keep symbology, marker sizes or labels that read fields the cut-short answer lacks or doesn't give as the numbers they need ({layers}); they may draw as unset until a whole answer settles them",
            [count, ("layers", crate::notice_text::NoticeText::list_capped(names))],
        );
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedKeptStyle, text);
    }
    if !singled.is_empty() {
        s.notify(
            format!(
                "layers whose classes read fields the refreshed service no longer has, or no longer read as numbers, or whose class expression no longer reads, are drawn with a single symbol ({}: {})",
                singled.len(),
                singled.join(", ")
            ),
            false,
        );
    }
    if !heat_cleared.is_empty() {
        s.notify(
            format!(
                "heat maps whose weight no longer reads against the refreshed fields, or reads a field that holds no numbers, count each point 1 ({}: {})",
                heat_cleared.len(),
                heat_cleared.join(", ")
            ),
            false,
        );
    }
    // One notice of the kind: a lone layer's names its weight and the points read, several are
    // counted and named.
    match heat_unchecked.as_slice() {
        [] => {}
        [(layer, named, read)] => s.notify_text(crate::cmd::effects::unchecked_weight_note(layer, named, *read), false),
        several => {
            let names: Vec<&str> = several.iter().map(|(layer, _, _)| layer.as_str()).collect();
            s.notify(
                format!(
                    "heat maps whose weight gives no number for the points read to check it may draw nothing; a layer this large isn't read whole for this ({}: {})",
                    names.len(),
                    names.join(", ")
                ),
                false,
            );
        }
    }
    if !size_cleared.is_empty() {
        s.notify(
            format!(
                "layers whose markers were sized by a field the refreshed service no longer has, or that no longer reads as numbers, keep their class sizes ({}: {})",
                size_cleared.len(),
                size_cleared.join(", ")
            ),
            false,
        );
    }
    let ids: Vec<u32> = children.iter().map(|c| c.layer).collect();
    if child_id.is_none() {
        let gone: Vec<u32> = old.children.iter().map(|c| c.layer).filter(|id| !ids.contains(id)).collect();
        let mut gone_moved = 0;
        for l in s.map().layers.iter().filter(|l| gone.contains(&l.id)) {
            gone_moved += l.labels.in_order().map(|class| class.moved.len()).sum::<usize>();
        }
        crate::cmd::layer::drop_layers(s, &gone);
        if gone_moved > 0 {
            s.notify(format!("{gone_moved} saved label move(s) dropped with layers the refreshed service no longer offers"), false);
        }
        if let Some(lock) = &mut s.map_mut().label_lock {
            lock.retain(|((id, _, _, _), _)| !gone.contains(id));
        }
    }
    let map = s.map_mut();
    let group = map.service_groups.iter_mut().find(|g| g.id == old.id).ok_or("the group was removed")?;
    if child_id.is_none() {
        group.anonymous |= crate::cmd::asks_anonymous(&listing["request"]);
        group.children = children;
    } else {
        // The child's provenance follows the service (a new source address or token).
        for new in children {
            if let Some(c) = group.children.iter_mut().find(|c| c.layer == new.layer) {
                *c = new;
            }
        }
    }
    Ok(json!({"group":old.id,"layers":ids}))
}

fn set_group(s: &mut Session, p: &Value) -> CmdResult {
    let (group, _) = target(s, p)?.ok_or("group is required")?;
    // Read first: a name refused changes nothing.
    let name = crate::cmd::group::name_of(p)?;
    if p.get("remove").and_then(Value::as_bool) == Some(true) {
        let ids: Vec<u32> = group.children.iter().map(|c| c.layer).collect();
        crate::cmd::layer::drop_layers(s, &ids);
        s.map_mut().service_groups.retain(|g| g.id != group.id);
        return Ok(Value::Null);
    }
    if let Some(visible) = p.get("visible").and_then(Value::as_bool) {
        for layer in &mut s.map_mut().layers {
            if group.children.iter().any(|c| c.layer == layer.id) {
                layer.visible = visible;
            }
        }
    }
    let g = s.map_mut().service_groups.iter_mut().find(|g| g.id == group.id).ok_or("no such service group")?;
    if let Some(name) = name {
        g.name = name;
    }
    if let Some(expanded) = p.get("expanded").and_then(Value::as_bool) {
        g.expanded = expanded;
    }
    Ok(json!({"group":group.id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(ids: &[&str]) -> Value {
        json!({"collections": ids.iter().map(|id| json!({
            "id": id, "title": id,
            "links": [{"rel": "items", "type": "application/geo+json",
                "href": format!("https://group-none757.example.org/collections/{id}/items")}]
        })).collect::<Vec<_>>()})
    }

    fn features() -> String {
        json!({"type": "FeatureCollection", "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]},
            "properties": {"collection": "any"}
        }]})
        .to_string()
    }

    /// Answers keyed by the offer addresses `service.layers` reports (a service may spell them
    /// its own way), exactly as `service.import` and `service.refresh` look them up.
    fn answers(s: &mut Session, p: &Value, text: &str) -> Value {
        let plan = s.run("service.layers", p).unwrap();
        json!(plan["layers"].as_array().unwrap().iter().map(|l| json!({"url": l["offer"]["url"], "text": text})).collect::<Vec<_>>())
    }

    /// A cut answer may leave out the only features with a field: a query and a filter naming it
    /// are kept, and said not to apply, where a whole answer removes them (#5183).
    #[test]
    fn refresh_from_a_cut_answer_keeps_queries_and_filters() {
        let url = "https://group-none757.example.org/collections";
        let cut = json!({"type": "FeatureCollection", "numberMatched": 5, "numberReturned": 1, "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"other": 1}
        }]})
        .to_string();
        for (answer, kept) in [(cut.clone(), true), (cut.replace("\"numberMatched\":5", "\"numberMatched\":1"), false)] {
            let mut s = Session::new(crate::Project::default());
            let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old"]).to_string()});
            p["responses"] = answers(&mut s, &p, &features());
            let imported = s.run("service.import", &p).unwrap();
            let old = imported["layers"][0].as_u64().unwrap() as u32;
            let layer = s.map_mut().layer_mut(old).unwrap();
            layer.definition_query = Some("collection = 'any'".into());
            let filter = rustgis_map::effects::DisplayFilter {
                name: "Named".into(),
                min_scale: None,
                max_scale: None,
                where_: "collection = 'any'".into(),
            };
            layer.display_filters = vec![filter.clone(), filter];
            let mut q = json!({"url": url, "group": imported["group"], "text": document(&["old"]).to_string()});
            q["responses"] = answers(&mut s, &q, &answer);
            let mark = s.notice_mark();
            s.run("service.refresh", &q).unwrap();
            let layer = s.map().layer(old).unwrap();
            assert_eq!(layer.definition_query.is_some(), kept);
            assert_eq!(layer.display_filters.len(), if kept { 2 } else { 0 });
            let said = |code| s.notices_since(mark).iter().find(|n| n.loss() == Some(code)).map(|n| n.text.clone()).unwrap_or_default();
            assert!(said(rustgis_data::loss::LossCode::AssumedNoQuery).contains("definition quer"));
            let filters = said(rustgis_data::loss::LossCode::DroppedDisplayFilter);
            assert!(filters.contains("2 display filter(s)") && filters.contains("kept") == kept, "{filters}");
        }
    }

    /// A cut answer may leave out the only features with a field: the renderer, marker sizes and
    /// labels reading it are kept and said, where a whole answer resets them (#6053).
    #[test]
    fn refresh_from_a_cut_answer_keeps_symbology_sizes_and_labels() {
        let url = "https://group-none757.example.org/collections";
        let full = json!({"type": "FeatureCollection", "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"name": "a", "size": 3}
        }]})
        .to_string();
        let cut = json!({"type": "FeatureCollection", "numberMatched": 5, "numberReturned": 1, "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"other": 1}
        }]})
        .to_string();
        for (answer, kept) in [(cut.clone(), true), (cut.replace("\"numberMatched\":5", "\"numberMatched\":1"), false)] {
            let mut s = Session::new(crate::Project::default());
            let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old"]).to_string()});
            p["responses"] = answers(&mut s, &p, &full);
            let imported = s.run("service.import", &p).unwrap();
            let old = imported["layers"][0].as_u64().unwrap() as u32;
            s.run("layer.symbology", &json!({"layer": old, "type": "unique", "field": "name"})).unwrap();
            s.run("layer.sizeBy", &json!({"layer": old, "field": "size", "min": 3, "max": 8})).unwrap();
            let layer = s.map_mut().layer_mut(old).unwrap();
            layer.labels.enabled = true;
            layer.labels.default.field = "name".into();
            let mut q = json!({"url": url, "group": imported["group"], "text": document(&["old"]).to_string()});
            q["responses"] = answers(&mut s, &q, &answer);
            let mark = s.notice_mark();
            s.run("service.refresh", &q).unwrap();
            let layer = s.map().layer(old).unwrap();
            assert_eq!(matches!(layer.renderer, rustgis_map::Renderer::Unique { .. }), kept);
            assert_eq!(layer.size_by.is_some(), kept);
            assert_eq!(layer.labels.enabled, kept);
            assert_eq!(layer.labels.default.field == "name", kept);
            let said = s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedKeptStyle));
            assert_eq!(said, kept);
            // It draws, with a field gone or not.
            let camera = s.map().camera;
            let view = crate::render::View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
            assert!(!crate::render::render_png(s.map_mut(), &view).unwrap().is_empty());
        }
    }

    #[test]
    fn refresh_checks_the_graduated_divisor_even_when_the_numerator_is_joined() {
        let url = "https://group-none757.example.org/collections";
        let rows = |properties: Value, matched: usize| {
            json!({"type":"FeatureCollection", "numberMatched":matched, "numberReturned":1,
            "features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":properties}]})
            .to_string()
        };
        let full = rows(json!({"code":1,"population":100}), 1);
        for (answer, keep) in [
            (full.clone(), true),
            (rows(json!({"code":1}), 2), true),
            (rows(json!({"code":1}), 1), false),
            (rows(json!({"code":1,"population":"unknown"}), 1), false),
        ] {
            let mut s = Session::new(crate::Project::default());
            let mut p = json!({"url":url, "type":"ogcapi", "text":document(&["old"]).to_string()});
            p["responses"] = answers(&mut s, &p, &full);
            let imported = s.run("service.import", &p).unwrap();
            let id = imported["layers"][0].as_u64().unwrap() as u32;
            s.run("layer.addDataText", &json!({"fileName":"cases.csv","name":"cases","text":"code,n\n1,7\n2,4\n"})).unwrap();
            s.run("layer.addJoin", &json!({"layer":id,"field":"code","joinTable":"cases"})).unwrap();
            s.run("layer.symbology", &json!({"layer":id,"type":"graduated","field":"cases.n","normalization":"population"})).unwrap();
            let mut q = json!({"url":url,"group":imported["group"],"text":document(&["old"]).to_string()});
            q["responses"] = answers(&mut s, &q, &answer);
            let mark = s.notice_mark();
            s.run("service.refresh", &q).unwrap();
            let renderer = &s.map().layer(id).unwrap().renderer;
            assert_eq!(renderer.normalization(), keep.then_some("population"), "{answer}");
            assert_eq!(s.notices_since(mark).iter().any(|n| n.text.contains("drawn with a single symbol")), !keep, "{answer}");
        }
    }

    /// One refresh that removes a query on a whole answer and keeps one on a cut answer says so in
    /// one notice.
    #[test]
    fn refresh_names_removed_and_kept_queries_in_one_notice() {
        let url = "https://group-none757.example.org/collections";
        let answer = |matched: u32| {
            json!({"type": "FeatureCollection", "numberMatched": matched, "numberReturned": 1, "features": [{
                "type": "Feature", "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": {"other": 1}
            }]})
            .to_string()
        };
        let mut s = Session::new(crate::Project::default());
        let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["cut", "whole"]).to_string()});
        p["responses"] = answers(&mut s, &p, &features());
        let imported = s.run("service.import", &p).unwrap();
        for id in imported["layers"].as_array().unwrap() {
            let layer = s.map_mut().layer_mut(id.as_u64().unwrap() as u32).unwrap();
            layer.definition_query = Some("collection = 'any'".into());
        }
        let mut q = json!({"url": url, "group": imported["group"], "text": document(&["cut", "whole"]).to_string()});
        let mut responses = answers(&mut s, &q, &answer(1));
        responses[0]["text"] = json!(answer(5));
        q["responses"] = responses;
        let mark = s.notice_mark();
        s.run("service.refresh", &q).unwrap();
        let said: Vec<_> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedNoQuery))
            .map(|n| n.text.clone())
            .collect();
        assert!(matches!(said.as_slice(), [t] if t.contains("kept") && t.contains("removed")), "{said:?}");
    }

    /// The joined columns are off while a refresh judges a layer's settings: what reads a join's
    /// field is kept, whether the join comes back, fails on the new answer (no key field) or was
    /// failing already (its table removed), and nothing blames the service for it (#4161).
    #[test]
    fn refresh_keeps_the_settings_that_read_a_join() {
        let url = "https://group-none757.example.org/collections";
        // The features in `order`, their key field named `key`, `matched` of them in all.
        let items = |key: &str, order: [u32; 2], matched: u32| {
            let features: Vec<Value> = order
                .iter()
                .map(|n| {
                    json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [n, 2]},
                        "properties": {key: n, "name": "a"}})
                })
                .collect();
            json!({"type": "FeatureCollection", "numberMatched": matched, "numberReturned": 2, "features": features}).to_string()
        };
        let cases = [("code", 2, false), ("code", 9, false), ("other", 2, false), ("code", 2, true), ("code", 9, true)];
        for (key, matched, removed) in cases {
            let case = format!("{key} {matched} {removed}");
            let mut s = Session::new(crate::Project::default());
            let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old", "more"]).to_string()});
            p["responses"] = answers(&mut s, &p, &items("code", [1, 2], 2));
            let imported = s.run("service.import", &p).unwrap();
            let old = imported["layers"][0].as_u64().unwrap() as u32;
            // Joined to a table, and to a child of the group that is refreshed after it.
            let text = "code,kind,people\n1,x,120\n2,y,45\n";
            s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": text, "name": "census"})).unwrap();
            for from in ["census", "more"] {
                s.run("layer.addJoin", &json!({"layer": old, "field": "code", "joinTable": from})).unwrap();
            }
            s.run("layer.symbology", &json!({"layer": old, "type": "unique", "field": "census.kind"})).unwrap();
            s.run("layer.sizeBy", &json!({"layer": old, "field": "census.people", "min": 3, "max": 8})).unwrap();
            s.run("layer.aggregation", &json!({"layer": old, "shape": "heatmap", "weight": "\"census.people\""})).unwrap();
            let layer = s.map_mut().layer_mut(old).unwrap();
            layer.labels.enabled = true;
            layer.labels.default.field = "census.kind".into();
            layer.labels.default.priority = Some("\"census.people\"".into());
            layer.labels.default.callout = Some(20.0);
            layer.labels.default.callout_from = Some(["census.people".into(), "census.people".into()]);
            let mut class = layer.labels.default.clone();
            (class.name, class.field, class.priority, class.callout, class.callout_from) =
                ("Sibling".into(), "more.name".into(), None, None, None);
            class.by.text = Some("\"census.kind\"".into());
            layer.labels.classes = vec![class];
            layer.definition_query = Some("\"census.people\" > 0".into());
            layer.display_filters = vec![rustgis_map::effects::DisplayFilter {
                name: "Named".into(),
                min_scale: None,
                max_scale: None,
                where_: "\"more.name\" = 'a'".into(),
            }];
            if removed {
                s.run("table.remove", &json!({"table": "census"})).unwrap();
            }
            let mut q = json!({"group": imported["group"], "text": document(&["old", "more"]).to_string()});
            q["responses"] = answers(&mut s, &p, &items(key, [2, 1], matched));
            let mark = s.notice_mark();
            s.run("service.refresh", &q).unwrap();

            let layer = s.map().layer(old).unwrap();
            assert!(matches!(&layer.renderer, rustgis_map::Renderer::Unique { field, .. } if field == "census.kind"), "{case}");
            assert_eq!(layer.size_by.as_ref().map(|by| by.field.as_str()), Some("census.people"), "{case}");
            let heat = layer.aggregation.as_ref().and_then(|a| a.heat.as_ref()).unwrap();
            assert_eq!(heat.weight.as_deref(), Some("\"census.people\""), "{case}");
            assert!(layer.labels.enabled, "{case}");
            assert_eq!(layer.labels.default.field, "census.kind", "{case}");
            assert_eq!(layer.labels.classes[0].field, "more.name", "{case}");
            assert!(layer.definition_query.is_some() && layer.display_filters.len() == 1, "{case}");
            // By the rejoined values, the rows being in the other order now.
            let read = |name: &str| {
                let at = layer.dataset.field_index(name)?;
                Some((0..layer.dataset.features.len()).map(|r| layer.dataset.value(r, at).to_string()).collect::<Vec<_>>())
            };
            let joins = key == "code";
            assert_eq!(read("census.people"), (joins && !removed).then(|| vec!["45".into(), "120".into()]), "{case}");
            assert_eq!(read("more.name"), joins.then(|| vec!["a".into(), "a".into()]), "{case}");
            let mut said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.to_string()).collect();
            said.retain(|t| !t.contains("only partly read"));
            assert!(said.iter().all(|t| t.starts_with("old: the fields of join ")), "{case}: {said:?}");
            assert_eq!(said.len(), if joins { 0 } else { 2 }, "{case}: {said:?}");
            // It draws, with its fields there or not.
            let camera = s.map().camera;
            let view = crate::render::View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
            assert!(!crate::render::render_png(s.map_mut(), &view).unwrap().is_empty());
        }
    }

    /// The source dropping Default's own field leaves the labels on for a class on a join's field.
    #[test]
    fn refresh_keeps_labels_on_for_a_class_on_a_join() {
        let url = "https://group-none757.example.org/collections";
        let items = |properties: Value| {
            json!({"type": "FeatureCollection", "features": [{"type": "Feature",
                "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": properties}]})
            .to_string()
        };
        let mut s = Session::new(crate::Project::default());
        let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old"]).to_string()});
        p["responses"] = answers(&mut s, &p, &items(json!({"code": 1, "gone": "x"})));
        let imported = s.run("service.import", &p).unwrap();
        let old = imported["layers"][0].as_u64().unwrap() as u32;
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": "code,kind\n1,x\n", "name": "census"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": old, "field": "code", "joinTable": "census"})).unwrap();
        let layer = s.map_mut().layer_mut(old).unwrap();
        layer.labels.enabled = true;
        layer.labels.default.field = "gone".into();
        let mut class = layer.labels.default.clone();
        (class.name, class.field) = ("Joined".into(), "census.kind".into());
        layer.labels.classes = vec![class];
        let mut q = json!({"group": imported["group"], "text": document(&["old"]).to_string()});
        q["responses"] = answers(&mut s, &p, &items(json!({"code": 1})));
        s.run("service.refresh", &q).unwrap();
        let labels = &s.map().layer(old).unwrap().labels;
        assert!(labels.enabled);
        assert_eq!((labels.default.field.as_str(), labels.classes[0].field.as_str()), ("", "census.kind"));
    }

    /// A setting is kept through a refresh only when the fields it lacks are all a join's: one
    /// that also reads a field the service dropped is judged, and said (#4161).
    #[test]
    fn a_refresh_judges_a_setting_that_reads_a_dropped_field_beside_a_join() {
        let url = "https://group-none757.example.org/collections";
        let items = |properties: Value| {
            json!({"type": "FeatureCollection", "features": [{"type": "Feature",
                "geometry": {"type": "Point", "coordinates": [1, 2]}, "properties": properties}]})
            .to_string()
        };
        let mut s = Session::new(crate::Project::default());
        let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old"]).to_string()});
        // The service's own `census.amount` is named like a field of the join.
        p["responses"] = answers(&mut s, &p, &items(json!({"code": 1, "amount": 2, "y": 3, "kind": "a", "census.amount": 5})));
        let imported = s.run("service.import", &p).unwrap();
        let old = imported["layers"][0].as_u64().unwrap() as u32;
        s.run("layer.addDataText", &json!({"fileName": "census.csv", "text": "code,people\n1,120\n", "name": "census"})).unwrap();
        s.run("layer.addJoin", &json!({"layer": old, "field": "code", "joinTable": "census"})).unwrap();
        let both = "\"census.people\" > 0 AND amount > 0";
        let filter = |name: &str, where_: &str| rustgis_map::effects::DisplayFilter {
            name: name.into(),
            min_scale: None,
            max_scale: None,
            where_: where_.into(),
        };
        s.run("layer.aggregation", &json!({"layer": old, "shape": "heatmap", "weight": "\"census.people\""})).unwrap();
        let layer = s.map_mut().layer_mut(old).unwrap();
        layer.aggregation.as_mut().unwrap().heat.as_mut().unwrap().weight = Some("\"census.people\" + amount".into());
        layer.definition_query = Some(both.into());
        // Text in quotes is a value, not a field of the join.
        layer.display_filters =
            vec![filter("Both", both), filter("Text", "kind = 'census.people'"), filter("Own", "\"census.amount\" > 0")];
        layer.labels.enabled = true;
        layer.labels.default.field = "code".into();
        layer.labels.default.by.text = Some("\"census.people\" || amount".into());
        layer.labels.default.priority = Some("\"census.people\" + amount".into());
        layer.labels.default.callout = Some(20.0);
        layer.labels.default.callout_from = Some(["census.people".into(), "y".into()]);
        let mut q = json!({"group": imported["group"], "text": document(&["old"]).to_string()});
        q["responses"] = answers(&mut s, &p, &items(json!({"code": 1})));
        let mark = s.notice_mark();
        s.run("service.refresh", &q).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.to_string()).collect();
        let layer = s.map().layer(old).unwrap();
        assert!(layer.definition_query.is_none(), "{said:?}");
        assert!(layer.display_filters.is_empty(), "{:?} {said:?}", layer.display_filters);
        assert!(layer.aggregation.as_ref().unwrap().heat.as_ref().unwrap().weight.is_none(), "{said:?}");
        for part in ["definition quer", "display filter", "heat", "expression", "priorit", "callout line"] {
            assert!(said.iter().any(|t| t.to_lowercase().contains(part)), "{part}: {said:?}");
        }
    }

    #[test]
    fn refresh_new_children_keep_the_unambiguous_auth_none_connection() {
        let mut s = Session::new(crate::Project::default());
        let connection = s
            .run(
                "connection.new",
                &json!({
                    "kind": "ogcapi", "name": "Public", "auth": "none",
                    "address": "https://group-none757.example.org/collections"
                }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let mut p = json!({
            "url": "https://group-none757.example.org/collections", "type": "ogcapi",
            "connection": connection, "text": document(&["old"]).to_string()
        });
        p["responses"] = answers(&mut s, &p, &features());
        let imported = s.run("service.import", &p).unwrap();
        let old = imported["layers"][0].as_u64().unwrap() as u32;
        let mut q = json!({
            "url": "https://group-none757.example.org/collections",
            "group": imported["group"], "text": document(&["old", "new"]).to_string()
        });
        q["responses"] = answers(&mut s, &q, &features());
        s.run("service.refresh", &q).unwrap();
        assert_eq!(s.map().layers.len(), 2);
        assert!(s.map().layer(old).is_some());
        for layer in &s.map().layers {
            assert_eq!(layer.connection, connection);
            assert_eq!(layer.dataset.features.len(), 1);
        }
    }

    #[test]
    fn refresh_with_an_explicit_connection_records_it_on_existing_children() {
        let mut s = Session::new(crate::Project::default());
        let url = "https://group-none757.example.org/collections";
        let mut p = json!({"url": url, "type": "ogcapi", "text": document(&["old"]).to_string()});
        p["responses"] = answers(&mut s, &p, &features());
        let imported = s.run("service.import", &p).unwrap();
        let old = imported["layers"][0].as_u64().unwrap() as u32;
        assert_eq!(s.map().layer(old).unwrap().connection, "");
        let definition = json!({"kind": "ogcapi", "name": "Public", "auth": "none", "address": url});
        let connection = s.run("connection.new", &definition).unwrap()["id"].as_str().unwrap().to_string();
        let mut q = json!({"url": url, "group": imported["group"], "connection": connection, "text": document(&["old"]).to_string()});
        q["responses"] = answers(&mut s, &q, &features());
        s.run("service.refresh", &q).unwrap();
        assert_eq!(s.map().layer(old).unwrap().connection, connection);
    }

    /// A name over 200 characters is refused with its length before the service is read, by the
    /// import and by the plan the window starts with; one of 200 is kept whole (#2139).
    #[test]
    fn a_long_group_name_is_refused_before_the_service_is_read() {
        let mut s = Session::new(crate::Project::default());
        let url = "https://group-none757.example.org/collections";
        let long = "x".repeat(201);
        // The listing isn't one: reading it first would give another error.
        for (command, p) in [
            ("service.import", json!({"url": url, "name": long, "text": "not a listing"})),
            ("service.groupPlan", json!({"url": url, "name": long, "sourceOnly": true})),
        ] {
            let e = s.run(command, &p).unwrap_err().to_string();
            assert!(e.contains("201 characters") && e.contains("at most 200"), "{command}: {e}");
            let mut p = p;
            p["name"] = json!(5);
            let e = s.run(command, &p).unwrap_err().to_string();
            assert!(e.contains("name must be text"), "{command}: {e}");
        }
        assert!(s.map().layers.is_empty() && s.map().service_groups.is_empty());

        let name = "é".repeat(200);
        let mut p = json!({"url": url, "type": "ogcapi", "name": format!(" {name} "), "text": document(&["old"]).to_string()});
        p["responses"] = answers(&mut s, &p, &features());
        s.run("service.import", &p).unwrap();
        assert_eq!(s.map().service_groups[0].name, name);
    }

    #[test]
    fn an_unrelated_explicit_connection_is_not_attributed_to_imported_children() {
        let mut s = Session::new(crate::Project::default());
        let connection = s
            .run(
                "connection.new",
                &json!({
                    "kind": "ogcapi", "name": "Elsewhere", "auth": "none",
                    "address": "https://elsewhere757.example.org/collections"
                }),
            )
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let mut p = json!({
            "url": "https://group-none757.example.org/collections", "type": "ogcapi",
            "connection": connection, "text": document(&["new"]).to_string()
        });
        p["responses"] = answers(&mut s, &p, &features());
        s.run("service.import", &p).unwrap();
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layers[0].dataset.features.len(), 1);
        assert!(s.map().layers[0].connection.is_empty());
    }
}
