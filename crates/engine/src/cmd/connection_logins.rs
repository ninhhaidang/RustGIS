//! Resolves address-only project origins against trusted saved definitions, never project IDs.
use crate::Session;
#[cfg(not(target_arch = "wasm32"))]
use crate::connections::{Connection, LoginReason, LoginRequest, database_key, layer_database};

pub(crate) fn clear_active() {
    #[cfg(not(target_arch = "wasm32"))]
    rustgis_data::source::duckdb::forget_connection_passwords();
}

pub(crate) fn restore_active(s: &mut Session) {
    #[cfg(not(target_arch = "wasm32"))]
    for (key, id) in s.database_logins.activations() {
        if let Some(pw) = s.database_logins.known_password(&id) {
            rustgis_data::source::duckdb::set_connection_password(&key, &id, Some(pw.expose()));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = s;
}

#[cfg(not(target_arch = "wasm32"))]
fn groups(s: &Session) -> std::collections::BTreeMap<(&'static str, String), Vec<u32>> {
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for l in s.project.maps.iter().flat_map(|m| &m.layers) {
        // One opening off the frame is asked for once it has landed ([`notice_landed`]).
        let Some(src) = l.source.as_ref().filter(|src| !src.is_open() && !src.is_pending() && !src.reconnect_required()) else {
            continue;
        };
        let Some((_, db)) = layer_database(src) else { continue };
        let Some(key) = database_key(&crate::sources::redact(db)) else { continue };
        groups.entry(key).or_default().push(l.id);
    }
    groups
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn request_password(s: &mut Session, c: &Connection) {
    if let Some((kind, key)) = database_key(&c.address) {
        let layers = groups(s).remove(&(kind, key.clone())).unwrap_or_default();
        s.database_logins.request(LoginRequest {
            reason: LoginReason::Password,
            kind,
            key,
            connections: vec![c.id.clone()],
            layers,
            tiles: 0,
            opened: s.opened,
            prompted: false,
        });
    }
}

/// Resolves every unopened database of the project, and the web-service logins its layers read
/// with: a project was opened or imported.
pub(crate) fn resolve_project(s: &mut Session) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        // A project a window opened opens its database layers off the frame, once the saved
        // logins they are read with are in.
        let deferred = s.deferred_databases.take();
        resolve(s, None, deferred.is_some());
        if let Some(still) = deferred {
            open_deferred(s, still);
        } else {
            // Initial synchronous failures can remain when there is no saved login to retry.
            // Reopen already reports its selected outcomes; do not report those twice.
            let mut failures = crate::notice_text::SourceFailures::default();
            for layer in s.project.maps.iter_mut().flat_map(|map| map.layers.iter_mut()) {
                let Some(src) = layer.source.as_mut().filter(|src| !src.is_open() && !src.is_pending() && !src.reconnect_required()) else {
                    continue;
                };
                if layer_database(src).is_none() {
                    continue;
                }
                if let Some(error) = src.error_unsaid() {
                    failures.push(&error, layer.name.clone());
                }
            }
            for notice in failures.notices(false) {
                s.notify_source_attention(notice);
            }
        }
    }
    crate::service_logins::resolve(s, None);
}

/// A database whose layers a window is opening off the frame, said once they have all landed.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct OpeningDatabase {
    key: (&'static str, String),
    /// The saved connection logged in with first, said and asked again for as
    /// [`super::reopen`] does.
    login: Option<OpenedWith>,
    /// Which putting in use of a password for the database these opened with
    /// ([`crate::connections::DatabaseLogins::activation`]): a refusal of it doesn't reject a
    /// login given since.
    activation: u64,
    /// Its layers' opens ([`rustgis_map::source::SourceLayer::deferred_open`]), sorted: they tell
    /// the layers apart wherever they moved (a map removed or moved, a layer moved to another).
    opens: Vec<u64>,
    /// Given back with its project after a replacement rolled back ([`given_back`]): an open the
    /// replacement stopped waits for a Log In rather than failing.
    given_back: bool,
}

/// Marks the databases of a project given back after its replacement rolled back: their opens
/// may have stopped while the replacement was in.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn given_back(opening: &mut [OpeningDatabase]) {
    opening.iter_mut().for_each(|o| o.given_back = true);
}

/// The saved connection a database's layers opened with.
#[cfg(not(target_arch = "wasm32"))]
struct OpenedWith {
    connection: Connection,
    /// Its saved password (a refusal rejects it).
    saved: bool,
    /// A password given this session (a refusal forgets it).
    session: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl OpeningDatabase {
    /// Whether `src` is one of the layers this is opening.
    fn opens(&self, src: &rustgis_map::source::SourceLayer) -> bool {
        src.deferred_open().is_some_and(|open| self.opens.binary_search(&open).is_ok())
    }
}

/// Opens the project's saved database layers off the frame, each database's together
/// ([`rustgis_map::source::open_databases`]), under the authority of the command that opened it.
///
/// One refusal answers for every layer opened together, so a layer whose own address holds a
/// password gets its own group and login check rather than joining the group of its database key
/// (and never claims a saved connection's pending login): a refusal of its own password affects
/// only that layer, while other layers of the same database still try theirs.
#[cfg(not(target_arch = "wasm32"))]
fn open_deferred(s: &mut Session, still: rustgis_data::source::remote::Still) {
    type Group = (Vec<u64>, Vec<rustgis_map::source::LocalOpen>);
    let mut groups = std::collections::BTreeMap::<((&'static str, String), Option<u64>), Group>::new();
    rustgis_data::source::remote::with_captured_still(Some(still), || {
        for l in s.project.maps.iter_mut().flat_map(|map| map.layers.iter_mut()) {
            if !crate::cmd::project::database_needs_open(l) {
                continue;
            }
            let Some(src) = l.source.as_mut() else { continue };
            let Some((_, db)) = layer_database(src) else { continue };
            let Some(key) = database_key(&crate::sources::redact(db)) else { continue };
            let own_password = rustgis_data::source::duckdb::Database::parse_secret(db).1.is_some();
            if let Some(open) = src.defer_database_open()
                && let Some(id) = src.deferred_open()
            {
                let group = groups.entry((key, own_password.then_some(id))).or_default();
                group.0.push(id);
                group.1.push(open);
            }
        }
    });
    let mut started = Vec::new();
    for ((key, own), (mut opens, database)) in groups {
        started.push(database);
        opens.sort_unstable();
        let existing = if own.is_none() { s.opening_databases.iter_mut().find(|o| o.key == key && o.opens.is_empty()) } else { None };
        match existing {
            Some(o) => o.opens = opens,
            None => {
                let activation = s.database_logins.activation(&key.1);
                s.opening_databases.push(OpeningDatabase { key, login: None, activation, opens, given_back: false });
            }
        }
    }
    rustgis_map::source::open_databases(started);
    // A login with no layer left to open is said as a reopen of none would be.
    let (idle, opening): (Vec<_>, Vec<_>) = std::mem::take(&mut s.opening_databases).into_iter().partition(|o| o.opens.is_empty());
    s.opening_databases = opening;
    for o in idle {
        if let Some(w) = o.login {
            super::reopened(s, &w.connection, w.saved, w.session, &o.key, super::Reopened::default(), true);
        }
    }
}

/// Takes the database layers a window opened off the frame that have landed: once all of one
/// database's have, says how they opened and asks again for a login the server refused, as a
/// reopen in place would. Called each frame; connects to nothing.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn notice_landed(s: &mut Session) {
    let mut i = 0;
    while let Some(o) = s.opening_databases.get(i) {
        let waiting = s
            .project
            .maps
            .iter()
            .flat_map(|map| &map.layers)
            .any(|l| l.source.as_ref().is_some_and(|src| o.opens(src) && src.opening_progress().is_some()));
        if waiting {
            i += 1;
            continue;
        }
        let o = s.opening_databases.remove(i);
        let mut result = super::Reopened::default();
        // Login refusals still control whether to request another password.
        let mut refused = 0;
        // Those the replacement stopped, in a project given back.
        let mut stopped = 0;
        let stop = rustgis_data::DataError::Cancelled.to_string();
        // Each open counted once, though every copy of its layer (a map duplicated as it
        // opened) takes what landed.
        let mut counted = std::collections::HashSet::new();
        for l in s.project.maps.iter_mut().flat_map(|map| map.layers.iter_mut()) {
            let Some(open) = l.source.as_ref().filter(|src| o.opens(src)).and_then(|src| src.deferred_open()) else { continue };
            // A layer not drawn yet takes what landed for it here. A database layer's open has
            // no note to give (only a GeoJSON file's has), and its failure is kept on its source.
            if l.source.as_ref().is_some_and(|src| !src.is_open() && src.is_pending()) {
                let _ = l.open_saved_source(false);
            }
            if o.given_back
                && let Some(src) = l.source.as_mut().filter(|src| src.error.as_deref() == Some(stop.as_str()))
            {
                src.require_reconnect();
                stopped += usize::from(counted.insert(open));
                continue;
            }
            let Some(src) = l.source.as_mut() else { continue };
            let reported = src.error_unsaid();
            if !counted.insert(open) {
                continue;
            }
            if src.is_open() {
                result.opened += 1;
            } else {
                result.failed += 1;
                result.refused |= src.login;
                refused += usize::from(src.login);
                if let Some(e) = reported {
                    result.failures.push(&e, l.name.clone());
                }
            }
        }
        // Those away (removed, held by Undo) are said without: one back later waits for a Log In
        // ([`came_back`]).
        s.missed_opens.extend(o.opens.iter().copied().filter(|open| !counted.contains(open)));
        if stopped > 0 {
            s.notify(
                format!(
                    "{stopped} layer(s) stopped opening while another project replaced theirs, until that was undone: right-click the connection in Data Sources › Connections, or one of the layers, and choose Log In… to open them again"
                ),
                false,
            );
        }
        if result.refused && s.database_logins.activation(&o.key.1) != o.activation {
            // A password was put in use for the database since they began (a login, or the same
            // password again), which a login given while they opened wasn't tried on
            // (`connection.login` passes over layers still opening). The refusal rejects
            // nothing: they wait, refused, for a Log In, which reopens them with what is in use.
            let name =
                o.login.as_ref().map_or_else(|| "their connection".to_string(), |w| format!("the connection '{}'", w.connection.name));
            for notice in std::mem::take(&mut result.failures).notices_after_login_change() {
                s.notify(rustgis_data::error::ErrorCode::with_context(&notice.english(), &name), true);
            }
            continue;
        }
        match o.login {
            Some(w) => {
                let refused = result.refused;
                super::reopened(s, &w.connection, w.saved, w.session, &o.key, result, true);
                if refused {
                    super::note_waiting_for(s, Some(&o.key));
                }
            }
            // Its login was asked for as the project opened (`resolve`); a login given since
            // opens them again (`connection.login`), never here on the frame. What failed is said
            // whatever saved connections there are, as a layer's own error says only on hover;
            // what opened isn't, as an open in place doesn't say it.
            None => {
                if refused > 0 {
                    super::note_waiting_for(s, Some(&o.key));
                }
                for notice in std::mem::take(&mut result.failures).notices(false) {
                    s.notify_source_attention(notice);
                }
            }
        }
    }
}

/// Database layers that came back with Undo or Redo still opening, or landed while they were
/// away, after their database's opens were said without them: nothing says how their open went,
/// so they come back unopened, waiting to be connected again by a Log In, with one notice.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn came_back(s: &mut Session) {
    if s.missed_opens.is_empty() {
        return;
    }
    let mut back = Vec::new();
    for l in s.project.maps.iter_mut().flat_map(|map| map.layers.iter_mut()) {
        let Some(src) = l.source.as_mut() else { continue };
        if src.is_pending() && src.deferred_open().is_some_and(|open| s.missed_opens.contains(&open)) {
            src.require_reconnect();
            back.push(l.name.clone());
        }
    }
    if let Some(first) = back.first() {
        s.notify(
            format!(
                "{} database layer(s), such as '{first}', came back with Undo or Redo while they were opening: right-click the connection in Data Sources › Connections, or one of the layers, and choose Log In… to open them again",
                back.len()
            ),
            false,
        );
    }
}

/// Resolves only the databases `keys` names: a saved definition or a single layer change can only
/// affect those, so an unrelated database that is down is not connected to again on every edit.
pub(crate) fn resolve_keys(s: &mut Session, keys: &[(&'static str, String)]) {
    #[cfg(target_arch = "wasm32")]
    let _ = (s, keys);
    #[cfg(not(target_arch = "wasm32"))]
    resolve(s, Some(keys), false);
}

/// With `defer`, a login found is only made ready: the layers open off the frame after
/// ([`open_deferred`]).
#[cfg(not(target_arch = "wasm32"))]
fn resolve(s: &mut Session, only: Option<&[(&'static str, String)]>, defer: bool) {
    if !s.policy_allows_reserved() {
        return;
    }
    for ((kind, key), layers) in groups(s) {
        if let Some(only) = only
            && !only.iter().any(|(k, database)| *k == kind && *database == key)
        {
            continue;
        }
        use rustgis_data::source::duckdb;
        if duckdb::has_explicit_password(&key) {
            s.database_logins.clear_requests_for(kind, &key);
            continue;
        }
        let selected = s
            .database_logins
            .selection(kind, &key)
            .and_then(|id| s.connections.find(id))
            .filter(|c| database_key(&c.address).is_some_and(|k| k == (kind, key.clone())))
            .cloned();
        let matches: Vec<_> = s.connections.matching_key(kind, &key).into_iter().cloned().collect();
        let candidates: Vec<_> = matches.iter().filter(|c| c.remembered && !s.database_logins.is_rejected(&c.id)).cloned().collect();
        let chosen = if let Some(c) = selected {
            Some(c)
        } else if candidates.len() == 1 {
            candidates.first().cloned()
        } else {
            duckdb::set_connection_password(&key, "", None);
            s.database_logins.drop_activation(&key);
            if candidates.len() > 1 {
                let ids = candidates.iter().map(|c| c.id.clone()).collect();
                s.database_logins.request(LoginRequest {
                    reason: LoginReason::Choose,
                    kind,
                    key: key.clone(),
                    connections: ids,
                    layers: layers.clone(),
                    tiles: 0,
                    opened: s.opened,
                    prompted: false,
                });
            } else if let Some(c) = matches.iter().find(|c| s.database_logins.is_rejected(&c.id)) {
                request_password(s, c);
            }
            None
        };
        let Some(c) = chosen else { continue };
        match super::credential(s, &c) {
            Ok(Some((pw, saved))) => {
                super::activate(s, &c, pw.expose());
                if defer {
                    let activation = s.database_logins.activation(&key);
                    s.opening_databases.push(OpeningDatabase {
                        key: (kind, key.clone()),
                        login: Some(OpenedWith { connection: c.clone(), saved, session: !saved }),
                        activation,
                        opens: Vec::new(),
                        given_back: false,
                    });
                } else {
                    super::reopen(s, &c, saved, !saved, super::ReopenMode::Automatic);
                }
            }
            Ok(None) => {
                duckdb::set_connection_password(&key, &c.id, None);
                s.database_logins.drop_activation(&key);
                request_password(s, &c);
            }
            Err(e) => {
                duckdb::set_connection_password(&key, &c.id, None);
                s.database_logins.drop_activation(&key);
                s.notify(e, true);
                request_password(s, &c);
            }
        }
    }
}
