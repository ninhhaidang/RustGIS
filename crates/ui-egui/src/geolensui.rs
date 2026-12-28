//! The To GeoLens pane (Publish › Share As › Web Layer › To GeoLens…): a feature layer
//! published to a GeoLens server through a saved connection, with `share.analyzeGeoLens` (what
//! would go, nothing sent) and `share.publishGeoLens`. What the pane shows comes from their
//! answers and notices; the choices and the last results stay while the pane is closed.
//!
//! The pane shares one kind of thing, a web layer ([`Target`]); what it publishes is built from
//! the target, so another kind is another variant with its own chooser.

use egui::{RichText, Ui};
use serde_json::{Value, json};

use rustgis_engine::cmd::geolens::{LOGIN, MAX_DESCRIPTION, SEVERAL_DATASETS, STOPPED_AT_WARNINGS, description, same_server, tags};

use crate::theme::{Tokens, semibold};
use crate::{RustGisApp, i18n};

const ANALYZE: &str = "share.analyzeGeoLens";
const PUBLISH: &str = "share.publishGeoLens";
/// The commands whose results the pane shows.
pub(crate) const COMMANDS: [&str; 2] = [ANALYZE, PUBLISH];
/// The kind of a shared item published to GeoLens.
const KIND: &str = "geolens";
/// The most notices of one run the pane lists.
const MAX_ROWS: usize = 200;

/// What the pane publishes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Target {
    /// One feature layer, as a dataset.
    #[default]
    WebLayer,
}

/// A weak key catches edits to the same layer without retaining or scanning its rows.
#[derive(Clone, Debug)]
struct Rows(std::sync::Weak<rustgis_engine::data::Table>);

impl PartialEq for Rows {
    fn eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }
}

impl Eq for Rows {}

/// What a run was for: the project, the map, the layer and the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    opened: u64,
    map: u64,
    layer: u32,
    /// The item must name the layer, so a rename ends what was found or stopped on before it.
    name: String,
    layer_instance: u64,
    source_revision: u64,
    rows: Rows,
    fields: u64,
    export_crs: Option<rustgis_engine::data::raster::Crs>,
    definition_query: Option<String>,
    connection: String,
    server: String,
}

impl Selection {
    fn place(&self) -> Place {
        (self.opened, self.map, self.layer, self.layer_instance)
    }

    /// The same layer and connection, whatever was edited since.
    fn same_target(&self, other: &Self) -> bool {
        self.place() == other.place() && self.connection == other.connection && self.server == other.server
    }
}

/// Which layer of which map: the project's opening, the map, the layer's id and the layer itself.
type Place = (u64, u64, u32, u64);

/// What the user typed about a layer's dataset, sent with each publish of it.
#[derive(Default)]
struct Details {
    description: String,
    tags: String,
}

/// A matching name alone need not identify the dataset this layer can update.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Missing,
    Ambiguous,
    /// An item id can be reused. The dataset key is what a publish actually updates.
    Linked(u32, String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
    selection: Selection,
    item: Item,
    // Save As changes which project would update the dataset without reopening the map.
    project: Option<std::path::PathBuf>,
    other_project: Option<String>,
}

impl Key {
    fn same_item(&self, other: &Self) -> bool {
        self.selection == other.selection && self.item == other.item
    }

    /// Whether `out`, how a run for this ended, still holds for `now`. What was sent, or may have
    /// been, stays so after an edit; a refusal or a warning is of the data as it was.
    fn still_ended(&self, out: &Outcome, now: &Self) -> bool {
        self.same_item(now)
            || matches!(out, Outcome::Done { .. } | Outcome::Unconfirmed(_))
                && self.item == now.item
                && self.selection.same_target(&now.selection)
    }
}

/// The To GeoLens pane's state.
#[derive(Default)]
pub struct State {
    target: Target,
    /// The layer chosen, by id in the map in view; none follows the selected layer.
    layer: Option<u32>,
    /// The saved connection chosen, by id. Nothing is chosen for the user.
    connection: Option<String>,
    details: std::collections::HashMap<Place, Details>,
    /// Servers the user agreed to send requests to though the project named them first, each with
    /// the project it was agreed for ([`Selection::opened`]).
    trusted: Vec<(u64, String)>,
    /// A question to answer before a run.
    asking: Option<Ask>,
    /// The command under way, what it is for, and its parameters.
    running: Option<(&'static str, Key, Value)>,
    /// What the last Analyze said.
    report: Option<(Key, Report)>,
    /// How the last Publish (or Publish as new) ended.
    outcome: Option<(Key, Outcome)>,
    /// A question, a run or a result is new: the next frame scrolls its first lines into view if
    /// they are below the edge of a small window.
    reveal: bool,
}

/// A question the pane asks before a run.
enum Ask {
    /// The project names the server and was published there from another computer.
    Server { command: &'static str, params: Value, key: Key },
    /// The layer was published to its dataset from another project file (`from`, where known).
    Update { from: Option<String>, params: Value, key: Key },
}

/// One thing a run said.
#[derive(Clone, Debug)]
struct Row {
    /// A RustGIS loss code, a `publish.*` code, or a GeoLens code such as `A053`.
    code: Option<String>,
    text: String,
    /// What to do, where the code has a remedy.
    fix: Option<&'static str>,
    error: bool,
}

/// What Analyze found.
struct Report {
    answer: Value,
    rows: Vec<Row>,
}

/// How a Publish ended.
enum Outcome {
    Done {
        answer: Value,
        rows: Vec<Row>,
    },
    /// The server warned: nothing was published. Accept and Publish sends `sent` again, the
    /// publish's own parameters, with `codes` added to what it accepted, for that one publish;
    /// with no codes, `why` says why there is nothing to accept here.
    Stopped {
        warnings: Vec<Row>,
        codes: Vec<String>,
        why: Option<&'static str>,
        sent: Value,
    },
    Unconfirmed(String),
    Refused {
        /// The command refused.
        command: &'static str,
        text: String,
        /// The connection whose login GeoLens didn't take, by id.
        login: Option<String>,
        save: bool,
        /// Whether the project had unsaved changes then: saving them answers `save`.
        unsaved: bool,
        /// Whether a new key is the way out: the server gave the layer's to someone else, or two
        /// maps each have a dataset for the layer.
        new_key: bool,
        /// Whether updating the dataset needs the user's yes, and the project it was last published
        /// from, where that is known.
        update: Option<Option<String>>,
    },
}

fn api_address(address: &str) -> &str {
    address.trim().trim_end_matches('/')
}

/// The saved connections that can be a GeoLens server's: OGC API connections to an `/api`.
fn connections(app: &RustGisApp) -> Vec<(String, String, String)> {
    app.session
        .connections
        .connections
        .iter()
        .filter(|c| c.kind == "ogcapi" && api_address(&c.address).to_ascii_lowercase().ends_with("/api"))
        .map(|c| (c.id.clone(), c.name.clone(), api_address(&c.address).to_string()))
        .collect()
}

/// The feature layers of the map in view: their ids and names.
fn layers(app: &RustGisApp) -> Vec<(u32, String)> {
    app.session.map().layers.iter().filter(|l| !l.is_raster() && !l.graphics).map(|l| (l.id, l.name.clone())).collect()
}

/// The layer the pane publishes: the one chosen, else the selected feature layer.
fn layer(app: &RustGisApp) -> Option<(u32, String)> {
    let all = layers(app);
    let pick = |id: Option<u32>| id.and_then(|id| all.iter().find(|(l, _)| *l == id).cloned());
    pick(app.ui.geolens.layer).or_else(|| pick(app.session.active_layer))
}

/// Whether what the user typed about the layer is more than GeoLens takes.
fn too_long(app: &RustGisApp) -> bool {
    place(app)
        .and_then(|p| app.ui.geolens.details.get(&p))
        .is_some_and(|d| description(&d.description, MAX_DESCRIPTION).is_err() || tags(&d.tags).is_err())
}

/// Where the pane's layer is, for what the user typed about it.
fn place(app: &RustGisApp) -> Option<Place> {
    let (id, _) = layer(app)?;
    let map = app.session.map();
    Some((app.session.opened, map.instance_id(), id, map.layer(id)?.instance_id()))
}

/// The connection chosen, while it is still saved: its id and address.
fn connection(app: &RustGisApp) -> Option<(String, String)> {
    let id = app.ui.geolens.connection.as_ref()?;
    connections(app).into_iter().find(|(c, ..)| c == id).map(|(id, _, address)| (id, address))
}

/// What the pane's next run is for, once a layer and a connection are chosen.
fn key(app: &RustGisApp) -> Option<Key> {
    let (layer, name) = layer(app)?;
    let (connection, server) = connection(app)?;
    let map = app.session.map();
    let source = map.layer(layer)?;
    let selection = Selection {
        opened: app.session.opened,
        map: map.instance_id(),
        layer,
        name: name.clone(),
        layer_instance: source.instance_id(),
        source_revision: source.replacement_revision(),
        rows: Rows(source.dataset.features.allocation_key()),
        fields: crate::exprcomplete::fields_key(&source.dataset),
        export_crs: source.dataset.crs.or(app.session.project.coordinate_system),
        definition_query: source.definition_query.clone(),
        connection,
        server,
    };
    let item = item(app, &selection, &name);
    let project = app.session.path.clone();
    let other_project = match &item {
        Item::Linked(id, dataset) => app
            .session
            .project
            .shared
            .iter()
            .find(|i| i.id == *id)
            .and_then(|i| i.remote.as_ref())
            .filter(|r| {
                &r.dataset_key == dataset && !r.project.is_empty() && project.as_ref().is_none_or(|p| p.to_string_lossy() != r.project)
            })
            .map(|r| r.project.clone()),
        _ => None,
    };
    Some(Key { selection, item, project, other_project })
}

/// The selected layer's item on its GeoLens server, if the project has one: the item the last Analyze
/// recorded, else the latest for this map and layer. Older items only have a name, which must be unique.
fn item(app: &RustGisApp, selection: &Selection, name: &str) -> Item {
    let st = &app.ui.geolens;
    let analyzed = st.report.as_ref().filter(|(k, _)| &k.selection == selection).map(|(k, _)| &k.item);
    let project = &app.session.project;
    let on_server = || {
        project.shared.iter().filter_map(|i| {
            let r = i.remote.as_ref()?;
            (i.kind == KIND && same_server(&r.server, &selection.server)).then_some((i, r))
        })
    };
    let recorded = || on_server().filter(|(_, r)| r.layer_id == Some(selection.layer) && r.map == app.session.map().name);
    if let Some(Item::Linked(id, dataset)) = analyzed
        && recorded().any(|(i, r)| i.id == *id && &r.dataset_key == dataset)
    {
        return Item::Linked(*id, dataset.clone());
    }
    if let Some((i, r)) = recorded().next_back() {
        return Item::Linked(i.id, r.dataset_key.clone());
    }
    let mut named = on_server().filter(|(i, _)| i.source == name);
    let Some((i, r)) = named.next() else { return Item::Missing };
    let mut layers = project.maps.iter().flat_map(|m| &m.layers).filter(|l| l.name == name);
    if r.layer_id.is_some() || named.next().is_some() || layers.nth(1).is_some() {
        return Item::Ambiguous;
    }
    Item::Linked(i.id, r.dataset_key.clone())
}

/// Whether the project names `server` for an item published from a connection this computer
/// hasn't got (a project from someone else, or from another computer) and the user hasn't agreed
/// to send to it yet.
fn must_ask(app: &RustGisApp, server: &str) -> bool {
    let opened = app.session.opened;
    !app.ui.geolens.trusted.iter().any(|(o, s)| *o == opened && same_server(s, server))
        && app.session.project.shared.iter().filter_map(|i| i.remote.as_ref()).any(|r| {
            same_server(&r.server, server)
                && app.session.connections.find(&r.connection).is_none_or(|c| !same_server(api_address(&c.address), server))
        })
}

/// Runs `command` for `key`, asking first when the project names a server the user hasn't
/// connected to from here.
fn ask_then_run(app: &mut RustGisApp, command: &'static str, params: Value, key: Key) {
    if must_ask(app, &key.selection.server) {
        app.ui.geolens.asking = Some(Ask::Server { command, params, key });
        app.ui.geolens.reveal = true;
        return;
    }
    run(app, command, params, key);
}

/// Runs `command` as the user: on the desktop it goes to the export's thread and lands in
/// [`landed`]; run here (tests, the screenshot tool), it lands at once.
fn run(app: &mut RustGisApp, command: &'static str, mut params: Value, key: Key) {
    app.ui.geolens.asking = None;
    // Another export under way refuses the run before it starts: said as a toast, so what the pane
    // shows of this layer's last runs stays.
    if let Err(e) = crate::exportjob::idle(app) {
        app.session.notify(e, true);
        return;
    }
    let st = &mut app.ui.geolens;
    if command == PUBLISH {
        st.outcome = None;
        // As the fields are now, also when this run answers a question or accepts a warning.
        let typed = st.details.get(&key.selection.place());
        for (name, text) in [("description", typed.map(|d| &d.description)), ("tags", typed.map(|d| &d.tags))] {
            params[name] = text.filter(|t| !t.trim().is_empty()).map_or(Value::Null, |t| json!(t));
        }
    }
    st.running = Some((command, key, params.clone()));
    st.reveal = true;
    let mark = app.session.notice_mark();
    let ran = app.run_by_user(command, params);
    if ran.as_ref().is_ok_and(|v| v.get("started").is_some()) {
        return;
    }
    landed(app, command, &ran, mark);
}

/// Takes what `command` answered, with the notices it gave since `mark`, for the pane's run.
pub(crate) fn landed(app: &mut RustGisApp, command: &str, done: &Result<Value, String>, mark: u64) {
    if app.ui.geolens.running.as_ref().is_none_or(|(running, ..)| *running != command) {
        return;
    }
    let Some((_, mut key, sent)) = app.ui.geolens.running.take() else { return };
    let said = || app.session.notices_since(mark).iter().filter(|n| !n.error);
    let mut rows: Vec<Row> = said().take(MAX_ROWS).map(row).collect();
    // The session keeps only its latest notices, but counts every one.
    let given = usize::try_from(app.session.notice_mark().saturating_sub(mark)).unwrap_or(usize::MAX);
    let errors = app.session.notices_since(mark).iter().filter(|n| n.error).count();
    let more = given.saturating_sub(rows.len() + errors);
    if more > 0 {
        let text = i18n::fmt("{n} more not shown.", &[("n", &more.to_string())]);
        rows.push(Row { code: None, text, fix: None, error: false });
    }
    let unsaved = unsaved(app);
    let st = &mut app.ui.geolens;
    st.reveal = true;
    match (command, done) {
        (ANALYZE, Ok(answer)) => {
            // A new Analyze is the start of a new publish: what the last one stopped on is over.
            st.outcome = None;
            // Analyze can create a new item, including when the user chose Publish as New.
            if let (Some(id), Some(dataset)) = (answer["item"].as_u64(), answer["datasetKey"].as_str())
                && let Ok(id) = u32::try_from(id)
            {
                key.item = Item::Linked(id, dataset.to_string());
                key.other_project = answer["otherProject"].as_str().map(str::to_owned);
            }
            st.report = Some((key, Report { answer: answer.clone(), rows }));
        }
        (ANALYZE, Err(e)) => {
            st.report = None;
            let out = refused(ANALYZE, e, unsaved, &key);
            st.outcome = Some((key, out));
        }
        (_, Ok(answer)) => {
            // The notice that says where it went repeats the link the pane shows.
            let to = answer.get("link").or_else(|| answer.get("server")).and_then(Value::as_str).unwrap_or("\u{0}");
            let server = answer.get("server").and_then(Value::as_str).unwrap_or("\u{0}");
            let from = format!("{}: ", rustgis_engine::Session::redacted(server).as_str());
            let rows = rows.into_iter().filter(|r| !r.text.ends_with(to)).map(|r| from_server(r, &from)).collect();
            st.outcome = Some((key, Outcome::Done { answer: answer.clone(), rows }));
        }
        (_, Err(e)) => {
            let out = match e.strip_prefix("(publish.unconfirmed) ") {
                Some(why) => Outcome::Unconfirmed(in_words(why)),
                None => stopped(e, sent).unwrap_or_else(|| refused(PUBLISH, e, unsaved, &key)),
            };
            let asks = matches!(out, Outcome::Stopped { .. });
            st.outcome = Some((key, out));
            // The card says it and holds the answer, so no toast repeats it.
            if asks && shows_outcome(app) && app.map.notices_seen == mark {
                app.map.notices_seen = app.session.notice_mark();
            }
        }
    }
}

/// Whether the pane is open on what the last Publish was for.
fn shows_outcome(app: &RustGisApp) -> bool {
    app.ui.right == Some(crate::RightPane::GeoLens)
        && key(app).is_some_and(|now| app.ui.geolens.outcome.as_ref().is_some_and(|(k, out)| k.still_ended(out, &now)))
}

/// A notice as a row: its loss code and remedy, or the code it ends with.
fn row(n: &rustgis_engine::Notice) -> Row {
    match n.loss() {
        Some(code) => Row { code: Some(code.spec().id.to_string()), text: n.text.clone(), fix: Some(code.spec().action), error: false },
        None => coded(in_words(&n.text), n.error),
    }
}

/// `row` as the pane shows it when the server said it: without the address `from`, which the pane
/// shows above, or the import warning's internal name at its end. Messages keeps both.
fn from_server(mut row: Row, from: &str) -> Row {
    if let Some(text) = row.text.strip_prefix(from) {
        let named = |kind: &str| kind.contains('_') && kind.chars().all(|c| c.is_ascii_lowercase() || c == '_');
        row.text = match text.strip_suffix(')').and_then(|t| t.rsplit_once(" (")) {
            Some((said, kind)) if named(kind) => said.to_string(),
            _ => text.to_string(),
        };
    }
    row
}

/// A row for `text`, its code taken off its end to show beside it.
fn coded(text: String, error: bool) -> Row {
    match code_in(&text) {
        Some(code) => {
            let shown = text.trim_end().strip_suffix(&format!("({code})")).map_or(text.as_str(), str::trim_end).to_string();
            Row { code: Some(code), text: shown, fix: None, error }
        }
        None => Row { code: None, text, fix: None, error },
    }
}

/// The code a message ends with in brackets: `publish.size`, or a GeoLens code such as `A053`.
fn code_in(text: &str) -> Option<String> {
    let inner = text.trim_end().strip_suffix(')')?;
    let code = &inner[inner.rfind('(')? + 1..];
    let geolens = code.len() == 4 && code.starts_with('A') && code[1..].chars().all(|c| c.is_ascii_digit());
    let ours = code.strip_prefix("publish.").is_some_and(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_lowercase()));
    (geolens || ours).then(|| code.to_string())
}

/// Whether the project has changes its file doesn't, or no file yet.
fn unsaved(app: &RustGisApp) -> bool {
    app.session.path.is_none() || app.session.dirty()
}

/// A refusal: its text, and whether saving the project, publishing as new or a yes to updating
/// is its way out.
fn refused(command: &'static str, e: &str, unsaved: bool, key: &Key) -> Outcome {
    let update = (command == PUBLISH && e.starts_with("(publish.update) ")).then(|| key.other_project.clone());
    let text = match &update {
        Some(Some(from)) => {
            i18n::fmt("This layer was last published to its dataset from {project}, so nothing was sent.", &[("project", from)])
        }
        _ => in_words(e),
    };
    Outcome::Refused {
        command,
        text,
        login: e.starts_with(LOGIN).then(|| key.selection.connection.clone()),
        save: e.starts_with("save the project first"),
        unsaved,
        new_key: e.starts_with("Nothing was published. (publish.keytaken) ") || e.starts_with(SEVERAL_DATASETS),
        update,
    }
}

/// The parameters and commands the engine's messages name for a script, and the pane's own words for
/// them, replaced in this order once each `"item": <id>` is out.
fn for_scripts() -> [(&'static str, &'static str); 13] {
    [
        (" (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)", ""),
        (
            "; name the item to publish to its dataset, or publish this layer as new (\"asNew\": true), then name its item",
            tl_raw!(". Choose Publish as New to give this layer a dataset of its own"),
        ),
        ("; name the item of the map whose dataset to publish to, or publish this layer as new (\"asNew\": true), then name its item", ""),
        (": publish with \"update\": true to update that dataset, or publish it as new", ""),
        (
            "to publish this layer to that dataset, run share.analyzeGeoLens first, or publish it as new",
            tl_raw!("choose Update Existing Dataset where the pane offers it, or Publish as New"),
        ),
        (
            "publishing it from this project needs \"update\": true, or publish it as new (\"asNew\": true, then name its item)",
            tl_raw!("Publish asks before it updates that dataset from this project, and Publish as New makes another one"),
        ),
        (
            "; name it to publish to that dataset",
            tl_raw!(". To publish to that dataset, give this layer the item's name and choose Update Existing Dataset"),
        ),
        ("run share.analyzeGeoLens for ", tl_raw!("analyze ")),
        ("run share.analyzeGeoLens again", tl_raw!("analyze again")),
        ("Run share.analyzeGeoLens again", tl_raw!("Analyze again")),
        ("run share.analyzeGeoLens", tl_raw!("analyze it")),
        (" (connection.login)", ""),
        ("Nothing was published. (publish.keytaken) ", tl_raw!("Nothing was published. ")),
    ]
}

/// An engine message as the pane shows it: what it says for scripts in the pane's own words, and
/// without the code it starts with, which is for the pane. Messages keeps the engine's text.
fn in_words(text: &str) -> String {
    let code = |t: &&str| t.strip_prefix("(publish.").and_then(|t| t.split_once(") ")).map(|(_, said)| said.len());
    let mut said = code(&text).map_or(text, |n| &text[text.len() - n..]).to_string();
    for (before, after) in [(" with \"item\": ", ""), (" (\"item\": ", ")")] {
        while let Some(at) = said.find(before) {
            let rest = &said[at + before.len()..];
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits == 0 || !rest[digits..].starts_with(after) {
                break;
            }
            said.replace_range(at..at + before.len() + digits + after.len(), "");
        }
    }
    for (script, pane) in for_scripts() {
        said = said.replace(script, pane);
    }
    said
}

/// How the engine's stop at a warning ends, after what the server said.
const STOP_TAIL: &str =
    ", or publish it as new (share.analyzeGeoLens with \"asNew\": true, then share.publishGeoLens with the \"item\" it answers)";
const UNCODED: &str = ". A warning without a code such as A053 can't be accepted: change what it names and publish again";
const TOO_MANY: &str = ". A publish can accept at most 64 different warning codes: change what the warnings name and publish again";
const ACCEPT_HEAD: &str = ". Publish again with \"accept\" listing ";
const ACCEPT_TAIL: &str = " to go ahead";

/// A publish stopped at the server's warnings: what they say, and the codes to accept. The codes
/// come only from the engine's own closing sentence, the last thing in the message, so nothing the
/// server says can set them; a message that can't be read that way is shown whole, with nothing to accept.
fn stopped(e: &str, sent: Value) -> Option<Outcome> {
    let body = e.strip_prefix(STOPPED_AT_WARNINGS)?.strip_suffix(STOP_TAIL)?;
    if let Some(said) = body.strip_suffix(UNCODED) {
        let why = tl!("A warning without a code such as A053 can't be accepted: change what it names and publish again.");
        return Some(Outcome::Stopped { warnings: warnings(said, &[]), codes: Vec::new(), why: Some(why), sent });
    }
    if let Some(said) = body.strip_suffix(TOO_MANY) {
        let why = tl!("A publish can accept at most 64 different warning codes: change what the warnings name and publish again.");
        return Some(Outcome::Stopped { warnings: warnings(said, &[]), codes: Vec::new(), why: Some(why), sent });
    }
    let parsed =
        body.strip_suffix(ACCEPT_TAIL).and_then(|b| b.rsplit_once(ACCEPT_HEAD)).and_then(|(said, list)| Some((said, codes(list)?)));
    Some(match parsed {
        Some((said, codes)) => Outcome::Stopped { warnings: warnings(said, &codes), codes, why: None, sent },
        None => Outcome::Stopped {
            warnings: vec![Row { code: None, text: in_words(e), fix: None, error: false }],
            codes: Vec::new(),
            why: Some(tl!(
                "The pane can't tell which codes these warnings have, so it can't accept them: change what they name and publish again."
            )),
            sent,
        },
    })
}

/// The codes of the engine's `"A053", "A054"`, when every one is a plain code and they make up the
/// whole list.
fn codes(list: &str) -> Option<Vec<String>> {
    let codes: Vec<String> = list.split(", ").map(|c| c.strip_prefix('"')?.strip_suffix('"').map(str::to_string)).collect::<Option<_>>()?;
    let plain = |c: &String| !c.is_empty() && c.len() <= 64 && c.chars().all(|ch| ch.is_ascii_alphanumeric() || "._-".contains(ch));
    (codes.iter().all(plain) && format!("\"{}\"", codes.join("\", \"")) == list).then_some(codes)
}

/// How the engine ends its count of the warnings it leaves out.
const UNLISTED: &str = " more warning(s) not shown";

/// The warnings as the engine joined them, `"<server>: <message> (<code>)"` by `"; "`: split only
/// where the next one starts with the same server, and a code shown beside a warning only when it
/// ends with one the engine asked to accept.
fn warnings(said: &str, codes: &[String]) -> Vec<Row> {
    let (said, more) = match said.rsplit_once("; ") {
        Some((head, last)) if last.ends_with(UNLISTED) && last.split(' ').next().is_some_and(|n| n.parse::<u32>().is_ok()) => {
            (head, Some(last))
        }
        _ => (said, None),
    };
    let server = said.split_once(": ").map(|(s, _)| s).filter(|s| s.contains("://") && !s.contains(' '));
    let parts: Vec<&str> = match server {
        Some(server) => said[server.len() + 2..].split(&format!("; {server}: ")).collect(),
        None => vec![said],
    };
    let mut rows: Vec<Row> = parts
        .into_iter()
        .map(|text| {
            let row = coded(text.to_string(), false);
            if row.code.as_ref().is_some_and(|c| codes.contains(c)) {
                row
            } else {
                Row { code: None, text: text.to_string(), fix: None, error: false }
            }
        })
        .collect();
    rows.extend(more.map(|m| Row { code: None, text: m.to_string(), fix: None, error: false }));
    rows
}

/// The parameters of a run for `layer` on `connection`. The layer goes by id: two layers can
/// share a name.
fn params(target: Target, layer: u32, connection: &str) -> Value {
    match target {
        Target::WebLayer => json!({"layer": layer, "connection": connection}),
    }
}

pub fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // A run that ended without landing here (its export stopped as the app closed) is no longer
    // under way.
    if let Some((command, ..)) = app.ui.geolens.running
        && crate::exportjob::progress_of(app, command).is_none()
    {
        app.ui.geolens.running = None;
    }
    let about = tl!("Publish a layer to a GeoLens server, as a dataset you can share from there.");
    ui.label(in_rows(ui, about, egui::TextStyle::Body).color(t.text_dim));
    ui.add_space(6.0);
    choosers(app, ui, t);
    ui.add_space(8.0);
    let key = key(app);
    if let Some(Ask::Server { key: pending, .. } | Ask::Update { key: pending, .. }) = &app.ui.geolens.asking
        && key.as_ref() != Some(pending)
    {
        app.ui.geolens.asking = None;
    }
    if let Some((pending, Outcome::Stopped { .. } | Outcome::Refused { update: Some(_), .. })) = &app.ui.geolens.outcome
        && (pending.project != app.session.path
            || key.as_ref().is_some_and(|k| pending.same_item(k) && pending.other_project != k.other_project))
    {
        app.ui.geolens.outcome = None;
    }
    if matches!(app.ui.geolens.outcome, Some((_, Outcome::Refused { save: true, unsaved: true, .. }))) && !unsaved(app) {
        app.ui.geolens.outcome = None;
    }
    actions(app, ui, t, key.as_ref());
    let top = ui.cursor().min;
    below(app, ui, t, key);
    let bottom = ui.min_rect().bottom().min(top.y + 200.0);
    // A run that lands in the frame of its click is drawn in the next one.
    if bottom > top.y && std::mem::take(&mut app.ui.geolens.reveal) {
        ui.scroll_to_rect(egui::Rect::from_min_max(top, egui::pos2(top.x, bottom)), None);
    }
}

/// What is under the buttons: a question, the run under way, or how the last ones ended.
fn below(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, key: Option<Key>) {
    if let Some(server) = app.ui.geolens.asking.as_ref().map(|ask| matches!(ask, Ask::Server { .. })) {
        ui.add_space(8.0);
        asking(app, ui, t, server);
        return;
    }
    if let Some((command, ..)) = app.ui.geolens.running {
        ui.add_space(8.0);
        under_way(app, ui, t, command);
        return;
    }
    let Some(key) = key else { return };
    if app.ui.geolens.outcome.as_ref().is_some_and(|(k, out)| k.still_ended(out, &key)) {
        ui.add_space(8.0);
        outcome(app, ui, t, &key);
    }
    if shown_report(app, &key).is_some() {
        ui.add_space(8.0);
        report(app, ui, t);
    }
}

/// The last Analyze's report, while it still describes what `now` would publish.
fn shown_report<'a>(app: &'a RustGisApp, now: &Key) -> Option<&'a Report> {
    app.ui.geolens.report.as_ref().filter(|(k, _)| k.same_item(now) && k.other_project == now.other_project).map(|(_, r)| r)
}

/// Whether the last Publish sent what the report describes, and whether it is known to be published.
fn sent(app: &RustGisApp) -> Option<bool> {
    let (Some((analyzed, _)), Some((k, Outcome::Done { answer, .. }))) = (&app.ui.geolens.report, &app.ui.geolens.outcome) else {
        return None;
    };
    k.same_item(analyzed).then(|| matches!(answer.get("status").and_then(Value::as_str), Some("created" | "updated")))
}

/// The dataset's description and tags, both optional, with what is too long said under its field.
fn details(typed: &mut Details, ui: &mut Ui, t: &Tokens, width: f32) {
    let refused = |ui: &mut Ui, why: Option<String>| {
        if let Some(why) = why {
            ui.add(egui::Label::new(in_rows(ui, &why, egui::TextStyle::Small).color(t.red)).wrap());
        }
    };
    let label = ui.label(RichText::new(tl!("Description")).strong());
    // The field stays three lines high; more text scrolls in it.
    egui::ScrollArea::vertical().id_salt("geolens_description").max_height(56.0).show(ui, |ui| {
        ui.add(egui::TextEdit::multiline(&mut typed.description).hint_text(tl!("Optional")).desired_rows(2).desired_width(width))
            .labelled_by(label.id);
    });
    refused(ui, description(&typed.description, MAX_DESCRIPTION).err());
    ui.add_space(4.0);
    let label = ui.label(RichText::new(tl!("Tags")).strong());
    ui.add(egui::TextEdit::singleline(&mut typed.tags).hint_text(tl!("Optional, separated by commas")).desired_width(width))
        .labelled_by(label.id);
    refused(ui, tags(&typed.tags).err());
}

/// Which layer, what to say about it, and to which saved connection.
fn choosers(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let width = ui.available_width().clamp(120.0, 320.0);
    let all = layers(app);
    let current = layer(app);
    let label = ui.label(RichText::new(tl!("Layer")).strong());
    let shown = current.as_ref().map_or_else(|| tl!("Choose a layer").to_string(), |(_, n)| n.clone());
    let combo = egui::ComboBox::from_id_salt("geolens_layer").selected_text(i18n::shaped(&shown)).width(width).show_ui(ui, |ui| {
        for (id, name) in &all {
            if ui.selectable_label(current.as_ref().is_some_and(|(c, _)| c == id), i18n::shaped(name)).clicked() {
                app.ui.geolens.layer = Some(*id);
            }
        }
    });
    combo.response.labelled_by(label.id);
    if all.is_empty() {
        ui.label(in_rows(ui, tl!("The map has no feature layer to publish."), egui::TextStyle::Body).weak());
    }
    if app.session.map().layers.iter().any(rustgis_engine::map::Layer::is_raster) || !app.session.project.tables.is_empty() {
        let text = tl!("Only feature layers can be published here, so rasters and tables aren't listed.");
        ui.add(egui::Label::new(in_rows(ui, text, egui::TextStyle::Small).color(t.text_dim)).wrap());
    }
    ui.add_space(4.0);
    if let Some(place) = place(app) {
        details(app.ui.geolens.details.entry(place).or_default(), ui, t, width);
        ui.add_space(4.0);
    }
    let saved = connections(app);
    let chosen = connection(app);
    let label = ui.label(RichText::new(tl!("GeoLens connection")).strong());
    let shown = chosen
        .as_ref()
        .and_then(|(id, _)| saved.iter().find(|(c, ..)| c == id))
        .map_or_else(|| tl!("Choose a connection").to_string(), |(_, name, _)| name.clone());
    let combo = egui::ComboBox::from_id_salt("geolens_connection").selected_text(i18n::shaped(&shown)).width(width).show_ui(ui, |ui| {
        for (id, name, address) in &saved {
            let on = chosen.as_ref().is_some_and(|(c, _)| c == id);
            if ui.selectable_label(on, i18n::shaped(name)).on_hover_text(address).clicked() {
                app.ui.geolens.connection = Some(id.clone());
            }
        }
    });
    combo.response.labelled_by(label.id);
    if let Some((_, address)) = &chosen {
        ui.label(RichText::new(address).small().weak());
    }
    if saved.is_empty() {
        // One the user may take for the server's: the address without its /api.
        let other = app.session.connections.connections.iter().rev().find(|c| c.kind == "ogcapi").map(|c| (c.id.clone(), c.name.clone()));
        if let Some((id, name)) = other {
            let text = i18n::fmt(
                "The address of the connection {name} doesn't end in /api, as a GeoLens server's does. If it is one, add /api to the address.",
                &[("name", &name)],
            );
            ui.add(egui::Label::new(in_rows(ui, &text, egui::TextStyle::Body)).wrap());
            if ui.button(tl!("Edit Connection…")).clicked() {
                edit_connection(app, &id);
            }
        }
        let none = tl!(
            "No saved GeoLens connection. Add an OGC API connection to the server's /api address, with an API key in the X-Api-Key header."
        );
        ui.add(egui::Label::new(in_rows(ui, none, egui::TextStyle::Body).weak()).wrap());
        if ui.button(tl!("New Connection…")).clicked() {
            let opened = app.run_by_user("ui.connection", json!({"kind": "ogcapi"}));
            report_error(app, opened);
        }
    }
}

/// Opens connection `id`'s settings.
fn edit_connection(app: &mut RustGisApp, id: &str) {
    let opened = app.run_by_user("ui.connection", json!({"id": id}));
    report_error(app, opened);
}

/// Publish as New also lets a layer with an ambiguous name get its own dataset key; when the name is
/// that of one item whose layer or map is gone, Update Existing Dataset takes that item instead.
fn actions(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, key: Option<&Key>) {
    let (item, ambiguous) = match key.map(|k| &k.item) {
        Some(Item::Linked(id, _)) => (Some(*id), false),
        Some(Item::Ambiguous) => (None, true),
        _ => (None, false),
    };
    let published = item.is_some_and(|id| {
        app.session.project.shared.iter().any(|i| i.id == id && i.remote.as_ref().is_some_and(|r| r.dataset_id.is_some()))
    });
    let reusable = key
        .filter(|_| ambiguous)
        .and_then(|k| rustgis_engine::cmd::geolens::reusable_item(&app.session, &k.selection.server, k.selection.layer));
    let new_key = matches!(
        &app.ui.geolens.outcome,
        Some((refused, Outcome::Refused { new_key: true, .. })) if Some(refused) == key
    );
    let busy = app.ui.geolens.running.is_some() || app.ui.geolens.asking.is_some();
    let why = if key.is_none() {
        Some(tl!("Choose a layer and a GeoLens connection first."))
    } else if busy {
        Some(tl!("Wait for the run under way, or cancel it."))
    } else {
        None
    };
    let publish_why = why.or_else(|| {
        if reusable.is_some() {
            Some(tl!(
                "An earlier dataset on this server has this layer's name, but its layer or map was renamed or removed. Choose Update Existing Dataset to publish this layer to it, or Publish as New for a new one."
            ))
        } else if ambiguous {
            Some(tl!("A shared item on this server has the same name. Choose Publish as New to give this layer its own dataset key."))
        } else {
            let long = || too_long(app).then(|| tl!("Shorten the description or the tags first."));
            item.is_none().then(|| tl!("Analyze first: it records the dataset key every publish of this layer sends.")).or_else(long)
        }
    });
    let (mut analyze, mut publish, mut as_new, mut reuse) = (false, false, false, false);
    ui.horizontal_wrapped(|ui| {
        let r = ui.add_enabled(why.is_none(), egui::Button::new(tl!("Analyze")));
        analyze = r
            .on_hover_text(tl!("See what would be published. Nothing from the layer is sent."))
            .on_disabled_hover_text(why.unwrap_or_default())
            .clicked();
        let r = ui.add_enabled(publish_why.is_none(), egui::Button::new(RichText::new(tl!("Publish")).strong()));
        publish = r.on_disabled_hover_text(publish_why.unwrap_or_default()).clicked();
        if reusable.is_some() {
            let r = ui.add_enabled(why.is_none(), egui::Button::new(tl!("Update Existing Dataset")));
            reuse = r
                .on_hover_text(tl!("Analyze this layer for the earlier dataset. Publish then replaces that dataset's data."))
                .on_disabled_hover_text(why.unwrap_or_default())
                .clicked();
        }
        if published || ambiguous || new_key {
            let r = ui.add_enabled(why.is_none(), egui::Button::new(tl!("Publish as New")));
            as_new = r
                .on_hover_text(tl!("Record a new dataset key and leave existing datasets unchanged."))
                .on_disabled_hover_text(why.unwrap_or_default())
                .clicked();
        }
    });
    if let Some(why) = publish_why.filter(|_| !busy) {
        ui.add(egui::Label::new(in_rows(ui, why, egui::TextStyle::Small).color(t.text_dim)).wrap());
    }
    let Some(key) = key else { return };
    let mut p = params(app.ui.geolens.target, key.selection.layer, &key.selection.connection);
    if as_new {
        p["asNew"] = json!(true);
    } else if let Some(id) = reusable.filter(|_| reuse).or(item) {
        p["item"] = json!(id);
    }
    if analyze || as_new || reuse {
        ask_then_run(app, ANALYZE, p, key.clone());
    } else if publish {
        if let Some(from) = &key.other_project
            && app.ui.geolens.report.as_ref().is_some_and(|(k, _)| k.same_item(key))
        {
            app.ui.geolens.asking = Some(Ask::Update { from: Some(from.clone()), params: p, key: key.clone() });
            app.ui.geolens.reveal = true;
        } else {
            ask_then_run(app, PUBLISH, p, key.clone());
        }
    }
}

/// The question the pane asks before a run.
fn asking(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, server: bool) {
    let text = match &app.ui.geolens.asking {
        Some(Ask::Server { key, .. }) => i18n::fmt(
            "This project was published to {server} through a connection this computer doesn't have. Send requests to it?",
            &[("server", &key.selection.server)],
        ),
        Some(Ask::Update { from: Some(from), .. }) => i18n::fmt(
            "This layer was last published to its dataset from {project}. Update that dataset from this project?",
            &[("project", from)],
        ),
        Some(Ask::Update { from: None, .. }) => tl!(
            "GeoLens already has this layer's dataset, sent by a copy of this project or before it was closed without saving. Update that dataset from this project?"
        )
        .to_string(),
        None => return,
    };
    let (mut go, mut stop, mut fresh) = (false, false, false);
    card(ui, t, t.amber, |ui| {
        ui.add(egui::Label::new(in_rows(ui, &text, egui::TextStyle::Body)).wrap());
        ui.horizontal_wrapped(|ui| {
            go = ui.button(if server { tl!("Continue") } else { tl!("Update It") }).clicked();
            if !server {
                fresh = ui.button(tl!("Publish as New")).clicked();
            }
            stop = ui.button(tl!("Cancel")).clicked();
        });
    });
    if stop {
        app.ui.geolens.asking = None;
    } else if fresh {
        if let Some(Ask::Update { mut params, key, .. }) = app.ui.geolens.asking.take() {
            if let Some(map) = params.as_object_mut() {
                map.retain(|k, _| k == "layer" || k == "connection");
            }
            params["asNew"] = json!(true);
            ask_then_run(app, ANALYZE, params, key);
        }
    } else if go {
        match app.ui.geolens.asking.take() {
            Some(Ask::Server { command, params, key }) => {
                app.ui.geolens.trusted.push((key.selection.opened, key.selection.server.clone()));
                run(app, command, params, key);
            }
            Some(Ask::Update { mut params, key, .. }) => {
                params["update"] = json!(true);
                ask_then_run(app, PUBLISH, params, key);
            }
            None => {}
        }
    }
}

/// The run under way: what it is, how far its current step has come, and Cancel.
fn under_way(app: &RustGisApp, ui: &mut Ui, t: &Tokens, command: &str) {
    let (progress, cancellable) = crate::exportjob::progress_of(app, command).unwrap_or((None, false));
    let waiting = crate::exportjob::waiting_of(app, command).map(|step| tl!(step));
    let mut cancel = false;
    card(ui, t, t.accent, |ui| {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(waiting.unwrap_or(if command == ANALYZE { tl!("Analyzing…") } else { tl!("Publishing…") }));
            // Above the bar, which comes and goes with the steps, so it can't move the button.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                cancel = ui.add_enabled(cancellable, egui::Button::new(tl!("Cancel"))).clicked();
            });
        });
        if let Some((done, total)) = progress {
            ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).show_percentage());
        }
    });
    if cancel {
        crate::exportjob::cancel(app, command);
    }
}

/// How the last Publish ended.
fn outcome(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, shown: &Key) {
    let long = too_long(app);
    let Some((_, out)) = &app.ui.geolens.outcome else { return };
    let (mut accept, mut save, mut update, mut edit) = (None, false, None, None);
    match out {
        Outcome::Done { answer, rows } => {
            let status = answer.get("status").and_then(Value::as_str).unwrap_or("");
            let (title, who) = match status {
                "created" => (tl!("Published"), tl!("This dataset is private. Organization admins may still have access.")),
                "updated" => (tl!("Updated"), tl!("This dataset keeps its sharing settings.")),
                "unchanged" => (tl!("Unchanged: GeoLens already has this data"), tl!("Who can see it is unchanged.")),
                "held" => (
                    tl!("Sent, and held for review"),
                    tl!("The replacement changes the dataset's columns: accept it on the dataset's page. Who can see it is unchanged."),
                ),
                _ => (
                    tl!("Sent: GeoLens is still importing it"),
                    tl!(
                        "New datasets are private. Organization admins may still have access. Republishing keeps existing sharing settings. The dataset page shows when the import finishes."
                    ),
                ),
            };
            let link = answer.get("link").and_then(Value::as_str).map(str::to_string);
            card(ui, t, t.green, |ui| {
                ui.label(RichText::new(title).font(semibold(13.0)));
                match &link {
                    Some(link) => {
                        ui.add(egui::Label::new(RichText::new(link).monospace().small()).wrap().selectable(true));
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(tl!("Copy Link")).clicked() {
                                ui.ctx().copy_text(link.clone());
                            }
                            if ui.button(tl!("Open")).on_hover_text(tl!("Open the dataset's page in the browser")).clicked() {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(link));
                            }
                        });
                    }
                    None => {
                        ui.label(in_rows(ui, tl!("The server gave no link to the dataset yet."), egui::TextStyle::Body).weak());
                    }
                }
                ui.add(egui::Label::new(in_rows(ui, who, egui::TextStyle::Body).color(t.text_dim)).wrap());
                // The summary below lists what Analyze said.
                let below = shown_report(app, shown).map(|r| r.rows.as_slice()).unwrap_or_default();
                let rows: Vec<&Row> = rows.iter().filter(|r| !below.iter().any(|b| b.code == r.code && b.text == r.text)).collect();
                rows_list(ui, t, Some(tl!("Warnings from this publish")), &rows);
            });
        }
        Outcome::Stopped { warnings, codes, why, sent } => {
            card(ui, t, t.amber, |ui| {
                ui.label(RichText::new(tl!("Nothing was published: the server warns")).font(semibold(13.0)));
                rows_list(ui, t, None, &warnings.iter().collect::<Vec<_>>());
                if let Some(why) = why {
                    ui.add(egui::Label::new(in_rows(ui, why, egui::TextStyle::Body).color(t.text_dim)).wrap());
                } else if !codes.is_empty() {
                    let listed = codes.join(", ");
                    let unlisted = warnings.last().is_some_and(|w| w.text.ends_with(UNLISTED));
                    let text = if unlisted {
                        i18n::fmt(
                            "Accept and Publish goes ahead despite {codes}, this time only. That includes the warnings not shown here.",
                            &[("codes", &listed)],
                        )
                    } else {
                        i18n::fmt("Accept and Publish goes ahead despite {codes}, this time only.", &[("codes", &listed)])
                    };
                    ui.add(egui::Label::new(in_rows(ui, &text, egui::TextStyle::Body).color(t.text_dim)).wrap());
                    let r = ui.add_enabled(!long, egui::Button::new(tl!("Accept and Publish")));
                    if r.on_disabled_hover_text(tl!("Shorten the description or the tags first.")).clicked() {
                        // What that publish already accepted stays accepted: its dry run left
                        // those out of the warnings.
                        let mut p = sent.clone();
                        let mut all: Vec<Value> = p.get("accept").and_then(Value::as_array).cloned().unwrap_or_default();
                        for c in codes {
                            if !all.contains(&json!(c)) {
                                all.push(json!(c));
                            }
                        }
                        p["accept"] = Value::Array(all);
                        accept = Some(p);
                    }
                }
            });
        }
        Outcome::Unconfirmed(text) => {
            card(ui, t, t.amber, |ui| {
                ui.label(RichText::new(tl!("Publish status unknown")).font(semibold(13.0)));
                ui.add(egui::Label::new(in_rows(ui, text, egui::TextStyle::Body).color(t.text)).wrap().selectable(true));
            });
        }
        Outcome::Refused { command, text, login, save: offer_save, new_key, update: from, .. } => {
            card(ui, t, t.red, |ui| {
                let title = if *command == ANALYZE { tl!("Not analyzed") } else { tl!("Not published") };
                ui.label(RichText::new(title).font(semibold(13.0)));
                ui.add(egui::Label::new(in_rows(ui, text, egui::TextStyle::Body).color(t.text)).wrap().selectable(true));
                if *new_key {
                    let then = tl!("Choose Publish as New to get a new key. Save the project, then choose Publish.");
                    ui.add(egui::Label::new(in_rows(ui, then, egui::TextStyle::Body).color(t.text_dim)).wrap());
                }
                edit = login.clone().filter(|_| ui.button(tl!("Edit Connection…")).clicked());
                if *offer_save {
                    save = ui.button(tl!("Save Project")).clicked();
                }
                if let Some(from) = from
                    && ui.button(tl!("Update It…")).on_hover_text(tl!("Ask before updating the dataset from this project")).clicked()
                {
                    update = Some(from.clone());
                }
            });
        }
    }
    if save {
        let saved = app.run_by_user("ui.save", Value::Null);
        report_error(app, saved);
    }
    if let Some(id) = edit {
        edit_connection(app, &id);
    }
    // The stopped publish again, as it was sent (an update stays one) with the codes accepted, for
    // this one publish only: the next publish's dry run is asked again.
    if let Some(p) = accept
        && key(app).as_ref() == Some(shown)
    {
        ask_then_run(app, PUBLISH, p, shown.clone());
    }
    if let Some(from) = update
        && key(app).as_ref() == Some(shown)
        && let Item::Linked(id, _) = &shown.item
    {
        let mut params = params(app.ui.geolens.target, shown.selection.layer, &shown.selection.connection);
        params["item"] = json!(id);
        app.ui.geolens.asking = Some(Ask::Update { from, params, key: shown.clone() });
        app.ui.geolens.reveal = true;
    }
}

/// What the last Analyze found: what goes, what is left out, and what it said.
fn report(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some((_, r)) = &app.ui.geolens.report else { return };
    let a = &r.answer;
    let num = |k: &str| a.get(k).and_then(Value::as_u64).unwrap_or(0).to_string();
    let mut save = false;
    let unsaved = unsaved(app);
    let sent = sent(app);
    let title = match sent {
        None => tl!("What would be published"),
        Some(true) => tl!("What was published"),
        // Unchanged, held for review or still importing.
        Some(false) => tl!("What was sent"),
    };
    let rows: Vec<&Row> = r.rows.iter().collect();
    let (about, tagged) = match (&app.ui.geolens.outcome, sent) {
        (Some((_, Outcome::Done { answer, .. })), Some(_)) => (
            answer.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
            answer.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
        ),
        _ => place(app).and_then(|p| app.ui.geolens.details.get(&p)).map_or_else(Default::default, |d| {
            (description(&d.description, MAX_DESCRIPTION).unwrap_or_default(), tags(&d.tags).unwrap_or_default().join(", "))
        }),
    };
    card(ui, t, t.border_strong, |ui| {
        ui.label(RichText::new(title).font(semibold(13.0)));
        if a.get("onServer").and_then(Value::as_bool) == Some(true) {
            let there = tl!("This layer was read from this GeoLens server, so it is already there: nothing is uploaded.");
            ui.add(egui::Label::new(in_rows(ui, there, egui::TextStyle::Body)).wrap());
            if let Some(link) = a.get("link").and_then(Value::as_str) {
                ui.add(egui::Label::new(RichText::new(link).monospace().small()).wrap().selectable(true));
            }
            rows_list(ui, t, Some(tl!("Losses and warnings")), &rows);
            return;
        }
        let grid = |ui: &mut Ui, label: &str, value: String| {
            ui.label(RichText::new(label).color(t.text_dim));
            ui.add(egui::Label::new(in_rows(ui, &value, egui::TextStyle::Body)).wrap());
            ui.end_row();
        };
        egui::Grid::new("geolens_report").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
            for (label, text) in [(tl!("Description"), about), (tl!("Tags"), tagged)] {
                if !text.is_empty() {
                    grid(ui, label, text);
                }
            }
            grid(ui, tl!("Features"), num("features"));
            if a.get("filtered").and_then(Value::as_u64).unwrap_or(0) > 0 {
                grid(ui, tl!("Left out"), i18n::fmt("{n} by the definition query", &[("n", &num("filtered"))]));
            }
            let query = a.get("definitionQuery").and_then(Value::as_str).filter(|q| !q.trim().is_empty());
            grid(ui, tl!("Definition query"), query.map_or_else(|| tl!("None: every feature goes").to_string(), str::to_string));
            grid(ui, tl!("Format"), a.get("format").and_then(Value::as_str).unwrap_or("").to_string());
            grid(ui, tl!("Coordinate system"), a.get("crs").and_then(Value::as_str).unwrap_or("").to_string());
            grid(ui, tl!("Upload size"), bytes(&num("bytes")));
            if let Some(max) = a.get("maxBytes").and_then(Value::as_u64) {
                grid(ui, tl!("Server limit"), bytes(&max.to_string()));
            }
        });
        let fields = a.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
        egui::CollapsingHeader::new(i18n::fmt("Fields ({n})", &[("n", &fields.len().to_string())])).id_salt("geolens_fields").show(
            ui,
            |ui| {
                for f in &fields {
                    let text = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or("");
                    let alias = text("alias");
                    let named = [("name", text("name")), ("type", text("type")), ("alias", alias)];
                    let line = if alias.is_empty() {
                        i18n::fmt("{name} · {type}", &named)
                    } else {
                        i18n::fmt("{name} · {type} · {alias}", &named)
                    };
                    ui.add(egui::Label::new(in_rows(ui, &line, egui::TextStyle::Body)).wrap());
                }
            },
        );
        rows_list(ui, t, Some(tl!("Losses and warnings")), &rows);
        if unsaved {
            ui.add_space(4.0);
            let text = if sent.is_some() {
                tl!("Save the project: it keeps the dataset's key, so the next publish updates the same dataset.")
            } else {
                tl!("Save the project before publishing: it keeps the dataset's key, so the next publish updates the same dataset.")
            };
            ui.add(egui::Label::new(in_rows(ui, text, egui::TextStyle::Body).color(t.text_dim)).wrap());
            save = ui.button(tl!("Save Project")).clicked();
        }
    });
    if save {
        let saved = app.run_by_user("ui.save", Value::Null);
        report_error(app, saved);
    }
}

/// A size in bytes, in the largest unit that keeps it above one.
fn bytes(n: &str) -> String {
    let n: f64 = n.parse().unwrap_or(0.0);
    match n {
        n if n >= 1e9 => i18n::fmt("{n} GB", &[("n", &format!("{:.1}", n / 1e9))]),
        n if n >= 1e6 => i18n::fmt("{n} MB", &[("n", &format!("{:.1}", n / 1e6))]),
        n if n >= 1e3 => i18n::fmt("{n} KB", &[("n", &format!("{:.1}", n / 1e3))]),
        n => i18n::fmt("{n} B", &[("n", &n.to_string())]),
    }
}

/// Losses and warnings under `title`, each with its code and what to do where there is a remedy.
fn rows_list(ui: &mut Ui, t: &Tokens, title: Option<&str>, rows: &[&Row]) {
    if rows.is_empty() {
        return;
    }
    ui.add_space(4.0);
    if let Some(title) = title {
        ui.label(RichText::new(title).strong());
    }
    for r in rows {
        ui.horizontal_wrapped(|ui| {
            if let Some(code) = &r.code {
                // The code is an identifier, never translated: scripts and the guide match on it.
                let color = if r.error { t.red } else { t.amber };
                ui.label(RichText::new(format!("[{code}]")).small().monospace().color(color));
            }
            ui.add(egui::Label::new(in_rows(ui, &r.text, egui::TextStyle::Body)).wrap().selectable(true));
        });
        if let Some(fix) = r.fix {
            ui.add(egui::Label::new(in_rows(ui, i18n::t(fix), egui::TextStyle::Small).color(t.text_dim)).wrap());
        }
    }
}

/// `text` broken to the width left, so its first words are on the first row in a right-to-left
/// interface too ([`i18n::fit_display_cached`]); any other text is left to the label's wrapping.
fn in_rows(ui: &Ui, text: &str, style: egui::TextStyle) -> RichText {
    let font = style.resolve(ui.style());
    RichText::new(i18n::fit_display_cached(ui, text, &font)).text_style(style)
}

/// A framed block with a coloured edge.
fn card(ui: &mut Ui, t: &Tokens, edge: egui::Color32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(t.pane_header)
        .stroke(egui::Stroke::new(1.0, edge))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn report_error(app: &mut RustGisApp, r: Result<Value, String>) {
    if let Err(e) = r {
        app.session.notify(e, true);
    }
}

#[cfg(test)]
mod tests;
