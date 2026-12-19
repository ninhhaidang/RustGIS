//! Data sources the user returns to: favourites, the ones added recently, saved services,
//! databases and STAC APIs, and a library of well-known public ones. Kept for the session; the
//! desktop and web apps keep them with their preferences. Never a secret: addresses are kept
//! without their passwords, tokens or signatures.

use rustgis_data::source::credentials::{redact_query, secret_key};
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// How many recent sources are kept.
pub const MAX_RECENT: usize = 20;
/// How many favourites and saved sources are kept.
pub const MAX_KEPT: usize = 200;
/// The longest address or name kept.
const MAX_TEXT: usize = 2048;

/// The kinds of source, by what adds them.
pub const KINDS: &[&str] = &["file", "url", "tiles", "service", "database", "zarr", "stac", "sample", "s3"];

/// A data source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// One of [`KINDS`].
    pub kind: String,
    /// What it is called.
    pub name: String,
    /// Its path, web address, connection label or name.
    pub address: String,
    /// What else adds it: a service's type or layer, a database's table, a Zarr variable.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub extra: Value,
}

/// The sources kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sources {
    #[serde(default)]
    pub favourites: Vec<Source>,
    #[serde(default)]
    pub recent: Vec<Source>,
    #[serde(default)]
    pub saved: Vec<Source>,
    /// Bumped on every change, so the app knows when to keep them.
    #[serde(skip)]
    pub generation: u64,
    /// Of those, the bumps of reading the stored lists in ([`Sources::merge`]) and of saving
    /// over them ([`Sources::rebase`]), which [`Sources::changes`] leaves out.
    #[serde(skip)]
    rebases: u64,
    /// What of the preference this version couldn't use, written back as it was.
    #[serde(skip)]
    kept: Kept,
    /// What this session changed since the sources were last stored, by list, kind and address:
    /// the sources it kept or noted, and the ones it forgot. [`Sources::rebase`] lays these over
    /// the stored sources, so another window's changes stay.
    #[serde(skip)]
    touched: BTreeSet<(&'static str, String, String)>,
    #[serde(skip)]
    removed: BTreeSet<(&'static str, String, String)>,
    /// Of those, the sources whose details (`extra`) this session changed: their kept details
    /// from a newer RustGIS went with the old ones.
    #[serde(skip)]
    details_changed: BTreeSet<(&'static str, String, String)>,
    /// Details already reported as replaced, for deduplication when saving over the same row.
    #[serde(skip)]
    reported_details: BTreeMap<(&'static str, String, String), Value>,
    #[serde(skip)]
    replaced_details: usize,
}

/// The three lists, as the preference names them.
const LISTS: [&str; 3] = ["favourites", "recent", "saved"];

/// What of the saved sources this version couldn't use. A newer RustGIS may add kinds, fields and
/// lists: they are kept and written back unchanged, so a source noted or kept here never drops
/// what the newer one wrote.
#[derive(Clone, Debug, Default, PartialEq)]
struct Kept {
    /// The whole preference as read, when it couldn't be read at all, and why: it is never
    /// written over, so what changes in this session isn't kept.
    whole: Option<(String, String)>,
    /// Rows of each list that couldn't be read (an unknown kind, an address that isn't one…), or
    /// that are past the list's limit.
    rows: BTreeMap<&'static str, Vec<Value>>,
    /// How many of those rows are past the limit, rather than unreadable.
    over: usize,
    /// Fields of read sources this version doesn't know, by list, kind and address.
    fields: BTreeMap<(&'static str, String, String), Map<String, Value>>,
    /// Details (`extra`) of read sources that [`clean`] leaves out but a newer RustGIS may have
    /// written (a number, a list, more than eight entries…), by list, kind and address: the
    /// entries left out, or the whole value when it isn't an object. Only for rows without a
    /// password, key or token; written back beside the details this version uses.
    extra: BTreeMap<(&'static str, String, String), Value>,
    /// Keys beside the three lists this version doesn't know.
    top: Map<String, Value>,
    /// Rows and fields that couldn't be read and held a password, key or token: not kept, since
    /// this version can't strip it from what it doesn't understand.
    secrets: usize,
    /// Readable sources whose name, address or details [`clean`] changed (a name too long or with
    /// control characters, an address with a password, key or token, or details of a row holding
    /// one): saved that way. The details of other rows are kept in `extra` instead.
    cut: usize,
    /// Readable rows that repeat the identity of an earlier row of their list: dropped (the first
    /// one wins, with its unknown fields).
    repeated: usize,
}

impl Kept {
    /// The entries of `o` without a password, key or token, counting those left out. Every entry is
    /// classified on the original object first, beside the others and `address` (the one a row
    /// keeps apart from them): a bare `key` is a secret beside a web address, and an address
    /// holding a secret doesn't stop being one; `known` is the row's known details (its `extra`), a
    /// sibling too. Only then are the classified entries removed.
    fn without_secrets(&mut self, o: Map<String, Value>, address: &str, known: &Value) -> Map<String, Value> {
        let beside = web_address(&Value::String(address.into()), 0) || web_address(known, 0);
        let (o, secrets) = without_secrets(o, beside);
        self.secrets += secrets;
        o
    }
}

/// The entries of `o` without a password, key or token, and how many were left out. Every entry
/// is classified on the original object first, beside the others: a bare `key` is a secret beside
/// a web address (another entry, or one outside `o` when `beside`), and an address holding a
/// secret doesn't stop being one. Only then are the classified entries removed.
pub(crate) fn without_secrets(mut o: Map<String, Value>, beside: bool) -> (Map<String, Value>, usize) {
    // Count address-bearing siblings once; unknown preference fields are not capped.
    let addresses =
        o.iter().filter(|(k, v)| !k.eq_ignore_ascii_case("data") && !k.eq_ignore_ascii_case("text") && web_address(v, 0)).count();
    let secret: BTreeSet<String> = o
        .iter()
        .filter(|(k, v)| {
            let mut probe = Map::new();
            probe.insert((*k).clone(), (*v).clone());
            let own_address = !k.eq_ignore_ascii_case("data") && !k.eq_ignore_ascii_case("text") && web_address(v, 0);
            if beside || addresses > usize::from(own_address) {
                probe.insert("\u{1}beside".into(), "https://a".into());
            }
            holds_secret(&Value::Object(probe))
        })
        .map(|(k, _)| k.clone())
        .collect();
    let left_out = secret.len();
    o.retain(|k, _| !secret.contains(k));
    (o, left_out)
}

/// Whether `v` is, or holds, a web address (not under a file's `data` or `text`).
pub(crate) fn web_address(v: &Value, depth: usize) -> bool {
    match v {
        Value::String(t) => t.trim_start().get(..4).is_some_and(|p| p.eq_ignore_ascii_case("http")),
        Value::Object(o) if depth < 4 => {
            o.iter().any(|(k, v)| !k.eq_ignore_ascii_case("data") && !k.eq_ignore_ascii_case("text") && web_address(v, depth + 1))
        }
        Value::Array(a) if depth < 4 => a.iter().any(|v| web_address(v, depth + 1)),
        _ => false,
    }
}

/// Whether [`clean`] changed something of `before` that isn't just tidied (whitespace, an empty
/// name or details).
fn cut(before: &Source, after: &Source) -> bool {
    let name = before.name.trim();
    let extra = match &before.extra {
        Value::Null => false,
        Value::Object(o) => !o.is_empty() && before.extra != after.extra,
        _ => true,
    };
    (!name.is_empty() && after.name != name) || after.address != before.address.trim() || extra
}

/// What [`clean`] left out of a source's details `before` (now `after`): the entries it dropped, or
/// the whole value when it isn't an object (none when nothing was left out).
fn left_out(before: &Value, after: &Value) -> Option<Value> {
    match before {
        Value::Null => None,
        Value::Object(o) => {
            let used = after.as_object();
            let out: Map<String, Value> =
                o.iter().filter(|(k, _)| !used.is_some_and(|u| u.contains_key(*k))).map(|(k, v)| (k.clone(), v.clone())).collect();
            (!out.is_empty()).then_some(Value::Object(out))
        }
        other => Some(other.clone()),
    }
}

/// A saved row: the source, and the fields this version doesn't know.
#[derive(Deserialize)]
struct Row {
    #[serde(flatten)]
    source: Source,
    #[serde(flatten)]
    other: Map<String, Value>,
}

impl Sources {
    /// Sources read back from the app's preferences: each one checked and cleaned again (the
    /// preferences are a file anyone could have edited). What this version can't use is kept, to
    /// be written back by [`Sources::to_json`] as it was: rows it can't read, fields and lists it
    /// doesn't know, or the whole preference when it can't be read at all. [`Sources::unread`]
    /// says what was kept.
    pub fn from_json(text: &str) -> Sources {
        let mut s = Sources::default();
        // An editor's byte-order mark isn't part of the JSON; a preference kept whole keeps it.
        let body = text.trim_start_matches('\u{feff}');
        if body.trim().is_empty() {
            return s;
        }
        let whole = |why: &str| Kept { whole: Some((text.to_string(), why.to_string())), ..Kept::default() };
        let mut o = match serde_json::from_str::<Value>(body) {
            Ok(Value::Object(o)) => o,
            _ => {
                s.kept = whole("they aren't a JSON object");
                return s;
            }
        };
        let mut lists = Vec::with_capacity(LISTS.len());
        for list in LISTS {
            match o.remove(list) {
                None => lists.push(Vec::new()),
                Some(Value::Array(rows)) => lists.push(rows),
                Some(_) => {
                    s.kept = whole("a list of them isn't a JSON array");
                    return s;
                }
            }
        }
        s.kept.top = s.kept.without_secrets(o, "", &Value::Null);
        for (list, rows) in LISTS.into_iter().zip(lists) {
            let cap = if list == "recent" { MAX_RECENT } else { MAX_KEPT };
            let mut into: Vec<Source> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for mut row in rows {
                // An outer source address supplies context for the keys directly inside extra,
                // including in raw rows retained past the list limit.
                let has_secret = holds_secret(&row) || row.pointer("/extra/where").is_some_and(private_filter);
                let web = row.get("address").is_some_and(|address| web_address(address, 0));
                if web
                    && !has_secret
                    && let Some(extra) = row.get_mut("extra").and_then(Value::as_object_mut)
                {
                    let (safe, removed) = without_secrets(std::mem::take(extra), true);
                    *extra = safe;
                    s.kept.secrets += removed;
                }
                // Entry by entry: one that doesn't read is kept as it was, not the whole list.
                let read = serde_json::from_value::<Row>(row.clone()).ok().and_then(|r| {
                    let mut cleaned = clean(r.source.clone()).ok()?;
                    // Details this version doesn't use, from a row without a secret, are kept as
                    // they were: a newer RustGIS may have written them. A row holding a secret
                    // can't be kept as it was, so its details are saved cleaned (and said).
                    let newer = if has_secret { None } else { left_out(&r.source.extra, &cleaned.extra) };
                    let before = match newer {
                        Some(_) => Source { extra: cleaned.extra.clone(), ..r.source.clone() },
                        None => r.source.clone(),
                    };
                    let was_cut = cut(&before, &cleaned);
                    // A login binding is the app's own output, never authority from an earlier
                    // process's login: it isn't kept, and clearing it is no loss.
                    crate::s3_connections::clear_bindings(std::iter::once(&mut cleaned.address));
                    Some((was_cut, cleaned, r.other, newer))
                });
                match read {
                    // The first row of an identity wins; a repeat is dropped, and said.
                    Some((_, source, _, _)) if seen.contains(&identity(&source.kind, &source.address)) => s.kept.repeated += 1,
                    Some((was_cut, source, other, newer)) if into.len() < cap => {
                        seen.insert(identity(&source.kind, &source.address));
                        s.kept.cut += usize::from(was_cut);
                        let other = s.kept.without_secrets(other, &source.address, &source.extra);
                        let key = (list, source.kind.clone(), source.address.clone());
                        if !other.is_empty() {
                            s.kept.fields.insert(key.clone(), other);
                        }
                        if let Some(newer) = newer {
                            s.kept.extra.insert(key, newer);
                        }
                        into.push(source);
                    }
                    _ if has_secret => s.kept.secrets += 1,
                    read => {
                        // A readable row past the cap is still the first of its identity, so a
                        // later repeat of it is said as repeated, not counted past the cap again.
                        if let Some((_, source, _, _)) = &read {
                            seen.insert(identity(&source.kind, &source.address));
                        }
                        s.kept.over += usize::from(read.is_some());
                        s.kept.rows.entry(list).or_default().push(row);
                    }
                }
            }
            if let Ok(l) = s.list_mut(list) {
                *l = into;
            }
        }
        s
    }

    /// What of the preference read by [`Sources::from_json`] isn't used here, one line per kind
    /// (none when all of it is).
    pub fn unread(&self) -> Vec<String> {
        self.unread_by_kind().into_iter().map(|(_, _, said)| said).collect()
    }

    /// [`Sources::unread`], each line with its kind (`"whole"`, `"repeated"`, `"over"`, `"rows"`,
    /// `"newer"`, `"cut"` or `"secrets"`) and how many it is about, so a caller says each kind once,
    /// and again only when it is about more.
    pub fn unread_by_kind(&self) -> Vec<(&'static str, usize, String)> {
        let k = &self.kept;
        if let Some((_, why)) = &k.whole {
            return vec![(
                "whole",
                1,
                format!(
                    "The saved data sources couldn't be read ({why}): none is listed, and the favourites, recent and saved sources of this session aren't kept over them; fix or remove \"data_sources\" in the preferences file to keep them"
                ),
            )];
        }
        let mut said = Vec::new();
        let rows = k.rows.values().map(Vec::len).sum::<usize>().saturating_sub(k.over);
        if k.repeated > 0 {
            let n = k.repeated;
            said.push((
                "repeated",
                n,
                format!(
                    "{n} repeated saved data source{} removed (the first of each is kept, with its settings)",
                    if n == 1 { " was" } else { "s were" }
                ),
            ));
        }
        if k.over > 0 {
            let n = k.over;
            said.push(("over", n, format!(
                "{n} saved data source{} past the lists' limits ({MAX_KEPT} favourites or saved, {MAX_RECENT} recent): not listed, and kept as {} when the sources are saved",
                if n == 1 { " is" } else { "s are" },
                if n == 1 { "it was" } else { "they were" }
            )));
        }
        if rows > 0 {
            said.push(("rows", rows, format!(
                "{rows} saved data source{} couldn't be read (from a newer RustGIS, or damaged): not listed, and kept as {} when the sources are saved",
                if rows == 1 { "" } else { "s" },
                if rows == 1 { "it was" } else { "they were" }
            )));
        }
        if !k.fields.is_empty() || !k.extra.is_empty() {
            let n = k.fields.keys().chain(k.extra.keys()).collect::<BTreeSet<_>>().len();
            said.push(("newer", n, format!(
                "{n} saved data source{} settings this version doesn't know (from a newer RustGIS): ignored here, and kept when the sources are saved",
                if n == 1 { " has" } else { "s have" }
            )));
        }
        if k.cut > 0 {
            let n = k.cut;
            said.push(("cut", n, format!(
                "{n} saved data source{} a name, address or details this version changes (a name too long or with control characters, an address with a password, key or token, or details of a source holding one): saved changed",
                if n == 1 { " has" } else { "s have" }
            )));
        }
        if k.secrets > 0 {
            said.push(("secrets", k.secrets, secrets_notice(k.secrets)));
        }
        said
    }

    /// How many values holding a password, key or token have been left out of what is kept so far.
    /// A caller that changes a source compares it before and after, to say what that change left
    /// out ([`secrets_notice`]); [`Sources::unread`] says what reading did.
    pub fn secrets_left_out(&self) -> usize {
        self.kept.secrets
    }

    /// Takes in the sources kept with the preferences, keeping what this session already has:
    /// in-memory entries stay (and first), stored ones are added after them unless the same source
    /// ([`Source::is`]) is there already.
    /// Returns the number of stored rows whose unsupported details were replaced by this session.
    pub fn merge(&mut self, mut stored: Sources) -> usize {
        let mut reported = BTreeMap::new();
        let replaced_before = self.replaced_details;
        // Stored sources that no longer fit (a change before the first read filled the list) are
        // kept as rows, so they are said and written back.
        let mut over = Vec::new();
        for list in LISTS {
            let cap = if list == "recent" { MAX_RECENT } else { MAX_KEPT };
            let Ok(incoming) = stored.list_mut(list).map(std::mem::take) else { continue };
            let Ok(now) = self.list_mut(list) else { continue };
            for source in incoming {
                if let Some(mine) = now.iter().find(|n| same(n, &source)) {
                    // This session's own details win; kept details from a newer RustGIS were about
                    // the stored ones, so they go when this session's differ (as keep and note do).
                    let key = key_of(list, &source);
                    if mine.extra != source.extra
                        && let Some(details) = stored.kept.extra.remove(&key)
                    {
                        reported.insert(key, details);
                    }
                    continue;
                }
                if now.len() < cap {
                    now.push(source);
                } else {
                    over.push((list, stored.row(list, &source)));
                    let key = key_of(list, &source);
                    stored.kept.fields.remove(&key);
                    stored.kept.extra.remove(&key);
                }
            }
        }
        self.kept = stored.kept;
        self.kept.over += over.len();
        for (list, row) in over {
            self.kept.rows.entry(list).or_default().push(row);
        }
        // A readable row kept past a limit for a source that is listed gives it its fields.
        let replaced = reported.len();
        self.reported_details.extend(reported);
        for list in LISTS {
            if self.kept.rows.contains_key(list) {
                let ids: Vec<_> = self.list(list).iter().map(|s| identity(&s.kind, &s.address)).collect();
                for id in ids {
                    self.adopt(list, &id);
                }
            }
        }
        self.recheck_fields();
        self.generation += 1;
        self.rebases += 1;
        replaced + self.replaced_details.saturating_sub(replaced_before)
    }

    /// Lays this session's changes over the sources kept with the preferences as they are now,
    /// which another window may have changed since they were read: the sources this session kept
    /// or noted since then are taken as it has them, the ones it forgot stay forgotten, and every
    /// other source is as stored (another window's additions stay, its removals too). A recent
    /// source this session noted comes first.
    ///
    /// `stored` is the preference as it is now, `last_written` what this session last wrote of
    /// it. When nothing is stored (the preferences removed or reset), or what is stored is what
    /// this session wrote, there is nothing to lay the changes over: this session's sources are
    /// kept whole. Stored sources that can't be read at all are never written over (as
    /// [`Sources::merge`] does): an error says why, `self` is unchanged and its changes wait.
    pub fn rebase(&mut self, stored: Option<&str>, last_written: Option<&str>) -> Result<(), String> {
        let stored = stored.filter(|s| !s.trim_start_matches('\u{feff}').trim().is_empty());
        let Some(stored) = stored.filter(|s| Some(*s) != last_written) else {
            // This session's lists are what is stored now; what it read but can't use is kept.
            self.kept.whole = None;
            self.touched.clear();
            self.removed.clear();
            self.details_changed.clear();
            self.reported_details.clear();
            self.generation += 1;
            self.rebases += 1;
            return Ok(());
        };
        let mut next = Sources::from_json(stored);
        if next.kept.whole.is_some() {
            return Err(next.unread().into_iter().next().unwrap_or_default());
        }
        for (list, kind, address) in &self.removed {
            let _ = next.forget(list, kind, address);
        }
        // Row by row, this session's changes are laid over the stored row, never the other way:
        // what a newer RustGIS stored for a source since (unknown fields, details this version
        // doesn't use) stays, unless this session changed that part itself. A source this
        // session gave other details is written with what it keeps for them (none, when those
        // went with the old details), never the stored row's again; one the stored lists lack
        // is written with what this session keeps for it.
        next.replaced_details = self.replaced_details;
        next.reported_details.clone_from(&self.reported_details);
        let carry = |next: &mut Sources, key: &(&'static str, String, String), stored_had: bool| {
            let own_details = self.details_changed.contains(key);
            if !stored_had {
                match self.kept.fields.get(key) {
                    Some(fields) => next.kept.fields.insert(key.clone(), fields.clone()),
                    None => next.kept.fields.remove(key),
                };
            }
            if !stored_had || own_details {
                let ours = self.kept.extra.get(key);
                let removed = match ours {
                    Some(newer) => next.kept.extra.insert(key.clone(), newer.clone()),
                    None => next.kept.extra.remove(key),
                };
                if let Some(removed) = removed
                    && Some(&removed) != ours
                    && self.reported_details.get(key) != Some(&removed)
                {
                    next.replaced_details += 1;
                }
            }
        };
        for list in LISTS {
            let cap = if list == "recent" { MAX_RECENT } else { MAX_KEPT };
            let mut ours: Vec<Source> = self.list(list).iter().filter(|s| self.touched.contains(&key_of(list, s))).cloned().collect();
            for source in &mut ours {
                let key = key_of(list, source);
                let stored = next.list(list).iter().find(|r| same(r, source));
                // Details this session didn't change are the stored row's (another window may
                // have changed them since); its other changes (a name, a place) are its own.
                if let Some(stored) = stored
                    && !self.details_changed.contains(&key)
                {
                    source.extra = stored.extra.clone();
                }
                let stored_had = stored.is_some();
                carry(&mut next, &key, stored_had);
            }
            if list == "recent" {
                next.recent.retain(|r| !ours.iter().any(|o| same(o, r)));
                let older = std::mem::replace(&mut next.recent, ours.clone());
                next.recent.extend(older);
                next.keep_recent_overflow();
                let recent = &next.recent;
                next.kept.fields.retain(|(l, k, a), _| still_listed(recent, l, k, a));
                next.kept.extra.retain(|(l, k, a), _| still_listed(recent, l, k, a));
            } else {
                let mut over = Vec::new();
                let mine = self.list(list);
                let Ok(now) = next.list_mut(list) else { continue };
                for source in ours.iter().cloned() {
                    if let Some(slot) = now.iter_mut().find(|r| same(r, &source)) {
                        *slot = source;
                    } else if now.len() < cap {
                        let at = place(mine, now, &source);
                        now.insert(at, source);
                    } else {
                        over.push(source);
                    }
                }
                // Past the limit (another window filled the list): kept as rows, and said. A row
                // of the same source kept past the limit already is replaced, not repeated.
                for source in over {
                    let row = next.row(list, &source);
                    let key = key_of(list, &source);
                    next.kept.fields.remove(&key);
                    next.kept.extra.remove(&key);
                    let id = (key.1, key.2);
                    let rows = next.kept.rows.entry(list).or_default();
                    let before = rows.len();
                    rows.retain(|r| row_identity(r).as_ref() != Some(&id));
                    next.kept.over = next.kept.over.saturating_sub(before - rows.len());
                    rows.push(row);
                    next.kept.over += 1;
                }
            }
            let ids: Vec<_> = next.list(list).iter().map(|s| identity(&s.kind, &s.address)).collect();
            for id in ids {
                next.adopt(list, &id);
            }
        }
        next.kept.fields.retain(|_, f| !f.is_empty());
        // A source this session lists keeps its address as this session has it: reading what is
        // stored drops login bindings (another process's are never authority), but this session's
        // own stay with its sources whether or not it changed them since.
        for list in LISTS {
            let mine = self.list(list);
            let Ok(now) = next.list_mut(list) else { continue };
            for source in now.iter_mut() {
                if let Some(own) = mine.iter().find(|m| same(m, source)) {
                    source.address.clone_from(&own.address);
                }
            }
        }
        next.recheck_fields();
        // Stored as they are now: nothing is this session's own change any more.
        next.touched.clear();
        next.removed.clear();
        next.details_changed.clear();
        next.reported_details.clear();
        next.generation = self.generation + 1;
        next.rebases = self.rebases + 1;
        *self = next;
        Ok(())
    }

    /// Counts the changes this session made to the lists (a source noted, kept or forgotten),
    /// leaving out reading the stored lists in ([`Sources::merge`]) and saves
    /// ([`Sources::rebase`]), which also bump [`Sources::generation`]: a caller asking whether a
    /// command noted a source compares two of these, so a first read or a save that happens
    /// meanwhile doesn't count as one.
    pub fn changes(&self) -> u64 {
        self.generation.wrapping_sub(self.rebases)
    }

    /// Classifies the fields kept for each listed source again, against the source as it is now
    /// (a changed `extra` or address can make a field that passed at load a secret), and drops
    /// what is one, counted with the rest. Every change to a list that keeps fields ends here, so
    /// [`Sources::to_json`] writes only what passed.
    fn recheck_fields(&mut self) {
        let keys: Vec<_> = self.kept.fields.keys().cloned().collect();
        for key in keys {
            let (list, kind, address) = &key;
            let id = (kind.clone(), address.clone());
            let Some(source) = self.list(list).iter().find(|s| identity(&s.kind, &s.address) == id).cloned() else { continue };
            if let Some(fields) = self.kept.fields.remove(&key) {
                let fields = self.kept.without_secrets(fields, &source.address, &source.extra);
                if !fields.is_empty() {
                    self.kept.fields.insert(key, fields);
                }
            }
        }
        // Kept details passed with the row as it was read; beside details changed since (a web
        // address next to a bare `key`), one may read as a secret: those entries go, counted,
        // and the rest stay.
        let keys: Vec<_> = self.kept.extra.keys().cloned().collect();
        for key in keys {
            let (list, kind, address) = &key;
            let id = (kind.clone(), address.clone());
            let Some(source) = self.list(list).iter().find(|s| identity(&s.kind, &s.address) == id).cloned() else { continue };
            match self.kept.extra.remove(&key) {
                Some(Value::Object(entries)) => {
                    let entries = self.kept.without_secrets(entries, &source.address, &source.extra);
                    if !entries.is_empty() {
                        self.kept.extra.insert(key, Value::Object(entries));
                    }
                }
                // Details that aren't an object stand for this source's details whole.
                Some(whole) => {
                    if holds_secret(&json!({ "address": source.address, "extra": whole })) {
                        self.kept.secrets += 1;
                    } else {
                        self.kept.extra.insert(key, whole);
                    }
                }
                None => {}
            }
        }
    }

    /// Listing a source takes along the fields of a readable row of it kept past the list's limit
    /// (the first fields of an identity win), and removes that row: it would list it twice.
    fn adopt(&mut self, list: &'static str, id: &(String, String)) {
        let listed_extra = self.list(list).iter().find(|s| identity(&s.kind, &s.address) == *id).map(|s| s.extra.clone());
        let Some(rows) = self.kept.rows.get_mut(list) else { return };
        let mut taken = Vec::new();
        rows.retain(|r| {
            let ours = row_identity(r).as_ref() == Some(id);
            if ours && let Ok(row) = serde_json::from_value::<Row>(r.clone()) {
                // Its details this version doesn't use go along too, unless the row holds a secret.
                let (newer, same_details) = match clean(row.source.clone()) {
                    Ok(cleaned) if !holds_secret(r) => {
                        (left_out(&row.source.extra, &cleaned.extra), listed_extra.as_ref() == Some(&cleaned.extra))
                    }
                    _ => (None, false),
                };
                taken.push((row.other, newer, same_details));
            }
            !ours
        });
        self.kept.over = self.kept.over.saturating_sub(taken.len());
        let key = (list, id.0.clone(), id.1.clone());
        for (other, newer, same_details) in taken {
            let fields = self.kept.fields.entry(key.clone()).or_default();
            for (k, v) in other {
                fields.entry(k).or_insert(v);
            }
            if let Some(newer) = newer {
                if same_details {
                    self.kept.extra.entry(key.clone()).or_insert(newer);
                } else if self.reported_details.get(&key) != Some(&newer) {
                    self.replaced_details += 1;
                    self.reported_details.insert(key.clone(), newer);
                }
            }
        }
        self.kept.fields.retain(|_, f| !f.is_empty());
    }

    /// The `data_sources` preference: these sources, with what [`Sources::from_json`] kept
    /// written back as it was (a preference it couldn't read at all, unchanged).
    pub fn to_json(&self) -> String {
        if let Some((text, _)) = &self.kept.whole {
            return text.clone();
        }
        let mut o = self.kept.top.clone();
        for (list, sources) in LISTS.into_iter().zip([&self.favourites, &self.recent, &self.saved]) {
            let mut rows: Vec<Value> = sources.iter().map(|source| self.row(list, source)).collect();
            rows.extend(self.kept.rows.get(list).into_iter().flatten().cloned());
            o.insert(list.into(), Value::Array(rows));
        }
        Value::Object(o).to_string()
    }

    /// A source as a preference row: with the fields and details kept for it that this version
    /// doesn't know (what this version sets wins).
    fn row(&self, list: &'static str, source: &Source) -> Value {
        let mut row = serde_json::to_value(source).unwrap_or(Value::Null);
        let (kind, address) = identity(&source.kind, &source.address);
        let key = (list, kind, address);
        if let Value::Object(row) = &mut row {
            if let Some(other) = self.kept.fields.get(&key) {
                for (k, v) in other {
                    row.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
            match self.kept.extra.get(&key) {
                Some(Value::Object(newer)) => {
                    if let Value::Object(extra) = row.entry("extra").or_insert_with(|| Value::Object(Map::new())) {
                        for (k, v) in newer {
                            extra.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                    }
                }
                Some(whole) => {
                    row.entry("extra").or_insert_with(|| whole.clone());
                }
                None => {}
            }
        }
        row
    }

    /// Keeps any newer-version details from rows displaced by the Recent list's size limit.
    fn keep_recent_overflow(&mut self) {
        let displaced = self.recent.split_off(self.recent.len().min(MAX_RECENT));
        for source in displaced {
            let key = key_of("recent", &source);
            if self.kept.fields.contains_key(&key) || self.kept.extra.contains_key(&key) {
                let row = self.row("recent", &source);
                self.kept.rows.entry("recent").or_default().push(row);
                self.kept.over += 1;
            }
        }
    }

    /// Notes a source just added (the most recent first, each once).
    pub fn note(&mut self, s: Source) {
        if private_source_filter(&s) {
            self.kept.secrets += 1;
            return;
        }
        let Ok(s) = clean(s) else { return };
        // Only details this session changed from what it had drop the kept ones (a new name or
        // place keeps them). A source new here brings details of its own, which win over a
        // stored row's when one exists by then.
        let new = !self.recent.iter().any(|r| same(r, &s));
        let changed = self.recent.iter().any(|r| same(r, &s) && r.extra != s.extra);

        self.recent.retain(|r| !same(r, &s));
        self.recent.insert(0, s);
        self.keep_recent_overflow();
        let id = identity(&self.recent[0].kind, &self.recent[0].address);
        // Noted with other details, as in [`Sources::keep`].
        if changed {
            self.replace_details(("recent", id.0.clone(), id.1.clone()));
        }
        if changed || new {
            self.details_changed.insert(("recent", id.0.clone(), id.1.clone()));
        }
        self.adopt("recent", &id);
        // A source no longer recent takes the fields kept for it along.
        let recent = &self.recent;
        self.kept.fields.retain(|(list, kind, address), _| still_listed(recent, list, kind, address));
        self.kept.extra.retain(|(list, kind, address), _| still_listed(recent, list, kind, address));
        self.touched.retain(|(list, kind, address)| still_listed(recent, list, kind, address));
        self.details_changed.retain(|(list, kind, address)| still_listed(recent, list, kind, address));
        self.reported_details.retain(|(list, kind, address), _| still_listed(recent, list, kind, address));
        self.removed.remove(&("recent", id.0.clone(), id.1.clone()));
        self.touched.insert(("recent", id.0, id.1));
        self.recheck_fields();
        self.generation += 1;
    }

    /// Keeps a source in `list` (`favourites` or `saved`), replacing the one with the same
    /// identity ([`Source::is`]: kind and address), whose name and `extra` the new one's take over.
    pub fn keep(&mut self, list: &str, s: Source) -> Result<Source, String> {
        let s = clean(s)?;
        let list = LISTS.into_iter().find(|l| *l == list).ok_or_else(|| format!("unknown list '{list}' (favourites, saved or recent)"))?;
        let l = self.list_mut(list)?;
        // The same source keeps its place.
        let changed = if let Some(slot) = l.iter_mut().find(|r| same(r, &s)) {
            // Only other details drop the kept ones (a new name keeps them).
            let changed = slot.extra != s.extra;
            *slot = s.clone();
            changed
        } else {
            if l.len() >= MAX_KEPT {
                return Err(format!("up to {MAX_KEPT} sources in {list}"));
            }
            // New here: its details are its own, and win over a stored row's at the save.
            l.push(s.clone());
            true
        };
        let id = identity(&s.kind, &s.address);
        // Replaced with other details, a source's kept details from a newer RustGIS were about
        // the old ones (a WMS layer kept beside a WMTS source's): they go with them.
        if changed {
            self.replace_details((list, id.0.clone(), id.1.clone()));
            self.details_changed.insert((list, id.0.clone(), id.1.clone()));
        }
        self.adopt(list, &id);
        self.removed.remove(&(list, id.0.clone(), id.1.clone()));
        self.touched.insert((list, id.0, id.1));
        self.recheck_fields();
        self.generation += 1;
        // What was stored (cleaned): the caller reports it, wherever it sits in the list.
        Ok(s)
    }

    fn replace_details(&mut self, key: (&'static str, String, String)) {
        if let Some(details) = self.kept.extra.remove(&key) {
            self.replaced_details += 1;
            self.reported_details.insert(key, details);
        }
    }

    /// Counts the unsupported detail records replaced by edits and successful preference saves
    /// in this session, for a caller to report the change caused by its operation.
    pub fn replaced_details(&self) -> usize {
        self.replaced_details
    }

    /// Forgets the source of `kind` at `address` from `list`; whether there was one.
    pub fn forget(&mut self, list: &str, kind: &str, address: &str) -> Result<bool, String> {
        let id = identity(kind, address);
        let l = self.list_mut(list)?;
        let before = l.len();
        l.retain(|r| identity(&r.kind, &r.address) != id);
        let gone = l.len() != before;
        let mut kept_gone = false;
        if let Some(list) = LISTS.into_iter().find(|l| *l == list) {
            self.kept.fields.retain(|(l, k, a), _| *l != list || identity(k, a) != id);
            self.kept.extra.retain(|(l, k, a), _| *l != list || identity(k, a) != id);
            // A readable row kept past the list's limit with the same identity would be listed
            // again by the next start; a row this version can't read is not this source's.
            if let Some(rows) = self.kept.rows.get_mut(list) {
                let before = rows.len();
                rows.retain(|r| row_identity(r).as_ref() != Some(&id));
                self.kept.over = self.kept.over.saturating_sub(before - rows.len());
                kept_gone = rows.len() != before;
            }
            if gone || kept_gone {
                let key = (list, id.0.clone(), id.1.clone());
                self.touched.remove(&key);
                self.details_changed.remove(&key);
                self.reported_details.remove(&key);
                self.removed.insert(key);
            }
        }
        if gone || kept_gone {
            self.generation += 1;
        }
        Ok(gone || kept_gone)
    }

    /// The list named `list` (the recent one for a name that isn't another's).
    fn list(&self, list: &str) -> &Vec<Source> {
        match list {
            "favourites" => &self.favourites,
            "saved" => &self.saved,
            _ => &self.recent,
        }
    }

    fn list_mut(&mut self, list: &str) -> Result<&mut Vec<Source>, String> {
        match list {
            "favourites" => Ok(&mut self.favourites),
            "saved" => Ok(&mut self.saved),
            "recent" => Ok(&mut self.recent),
            other => Err(format!("unknown list '{other}' (favourites, saved or recent)")),
        }
    }
}

/// A source's identity, the one every list is matched by: its kind and its address with a login
/// binding cleared, as [`Sources::from_json`] reads it.
fn identity(kind: &str, address: &str) -> (String, String) {
    let mut address = address.to_string();
    crate::s3_connections::clear_bindings(std::iter::once(&mut address));
    (kind.to_string(), address)
}

/// Where `source`, which this session added, goes in a list `now` merged from what is stored,
/// keeping this session's order (`mine`): right after the nearest source before it in `mine`
/// that `now` lists, past what other windows added there; first when none is (as
/// [`Sources::merge`] puts this session's own sources first).
fn place(mine: &[Source], now: &[Source], source: &Source) -> usize {
    let before = mine.iter().take_while(|m| !same(m, source)).filter_map(|m| now.iter().position(|n| same(n, m))).last();
    let Some(at) = before.map(|p| p + 1) else { return 0 };
    at + now.iter().skip(at).take_while(|n| !mine.iter().any(|m| same(m, n))).count()
}

/// The key what is kept for a source in `list` goes under: the list and its identity.
fn key_of(list: &'static str, source: &Source) -> (&'static str, String, String) {
    let (kind, address) = identity(&source.kind, &source.address);
    (list, kind, address)
}

/// Whether what is kept under `list`, `kind` and `address` still has its source: always, but in
/// the recent list (`recent`), which drops its oldest.
fn still_listed(recent: &[Source], list: &str, kind: &str, address: &str) -> bool {
    list != "recent" || recent.iter().any(|r| identity(&r.kind, &r.address) == identity(kind, address))
}

/// The identity of a saved row [`Sources::from_json`] reads (none for one it can't).
fn row_identity(row: &Value) -> Option<(String, String)> {
    let source = clean(serde_json::from_value::<Row>(row.clone()).ok()?.source).ok()?;
    Some(identity(&source.kind, &source.address))
}

fn same(a: &Source, b: &Source) -> bool {
    identity(&a.kind, &a.address) == identity(&b.kind, &b.address)
}

/// What a `url` source's add may have had that changes how its address is read, kept in `extra`
/// for adding it again with `layer.addUrl`: a service's features are read page by page, a WCS
/// coverage in the system it was asked in (`coverageCrs`, kept with it).
pub const URL_FLAGS: [&str; 2] = ["service", "coverage"];

/// A flag as `extra` keeps it: its values are text.
const FLAG_ON: &str = "true";

impl Source {
    /// Whether the add this source records had `flag` (one of [`URL_FLAGS`]).
    pub fn flag(&self, flag: &str) -> bool {
        self.extra.get(flag).and_then(Value::as_str) == Some(FLAG_ON)
    }

    /// A source's identity: its kind and address. Everywhere a list is matched (kept, forgotten,
    /// noted as recent, shown as a favourite) it is by this; `extra` (a layer, a service type)
    /// is what the last one kept said.
    pub fn is(&self, kind: &str, address: &str) -> bool {
        self.kind == kind && self.address == address
    }
}

/// The notice for `n` values left out of the saved data sources because they hold a secret.
pub fn secrets_notice(n: usize) -> String {
    format!(
        "{n} value{} in the saved data sources {} a password, key or token: not kept, and left out the next time the sources are saved",
        if n == 1 { "" } else { "s" },
        if n == 1 { "holds" } else { "hold" }
    )
}

/// A source made safe to keep: a known kind, bounded text, and an address without secrets.
pub fn clean(mut s: Source) -> Result<Source, String> {
    if private_source_filter(&s) {
        return Err("a source's filter holds a password, key or token".into());
    }
    if !KINDS.contains(&s.kind.as_str()) {
        return Err(format!("unknown kind '{}' ({})", s.kind, KINDS.join(", ")));
    }
    let address = s.address.trim();
    // A display-only prefix is safe to show, but cannot be used as a saved source.
    s.address = match crate::durable::public_address(address) {
        crate::durable::Kept::Withheld(_) => return Err("a source needs an address (a path, web address or connection)".into()),
        crate::durable::Kept::Changed(public) => public,
        crate::durable::Kept::Unchanged => redact(address),
    };
    // Provenance has its own structural bound; it must not consume the destination's limit.
    let (head, archive) = template_archive(&s.address).unwrap_or(("", s.address.as_str()));
    let bounded = match rustgis_data::s3_address::parse(archive) {
        Ok(Some(bound)) => head.len().saturating_add(bound.url.len()) <= MAX_TEXT,
        Ok(None) => s.address.len() <= MAX_TEXT,
        Err(_) => false,
    };
    if s.address.is_empty() || !bounded || s.address.chars().any(char::is_control) {
        return Err("a source needs an address (a path, web address or connection)".into());
    }
    s.name = s.name.trim().chars().filter(|c| !c.is_control()).take(200).collect();
    if s.name.is_empty() {
        s.name = default_name(&s.address);
    }
    // What else adds it: a small object of short strings, never anything that looks secret.
    s.extra = match s.extra {
        Value::Object(o) => Value::Object(
            o.into_iter()
                .filter(|(k, v)| {
                    k.len() <= 32
                        && !secret_key(k)
                        && v.as_str()
                            .is_some_and(|t| if k == "where" { t.chars().count() <= rustgis_data::query::MAX_LEN } else { t.len() <= 512 })
                })
                .take(8)
                .collect(),
        ),
        _ => Value::Null,
    };
    if s.extra.as_object().is_some_and(|o| o.is_empty()) {
        s.extra = Value::Null;
    }
    Ok(s)
}

fn private_source_filter(source: &Source) -> bool {
    source.extra.get("where").is_some_and(private_filter)
}

/// Whether a filter (a source's `extra.where`, an area read's `where`) holds a secret or names a
/// secret's field.
pub fn private_filter(filter: &Value) -> bool {
    holds_secret(filter) || filter.as_str().is_some_and(names_secret_field)
}

/// Whether a filter names a field called like a password, secret or token (`password = '…'`):
/// what it compares that field with may be one. A plain `key` is as often a lookup key. Quoted as
/// the expression language quotes: `'…'` is text, which is passed over, and `"…"` and `!…!` are
/// field names, which an apostrophe inside doesn't end.
fn names_secret_field(filter: &str) -> bool {
    let secret = |name: &str| !name.trim().eq_ignore_ascii_case("key") && secret_key(name.trim());
    let mut names = Vec::new();
    let mut bare = String::new();
    let mut chars = filter.chars().peekable();
    while let Some(c) = chars.next() {
        let close = match c {
            '\'' | '"' => Some(c),
            '!' if chars.peek().is_some_and(|n| *n != '=') => Some('!'),
            _ => None,
        };
        let Some(close) = close else {
            bare.push(if c.is_alphanumeric() || c == '_' { c } else { ' ' });
            continue;
        };
        bare.push(' ');
        let mut quoted = String::new();
        while let Some(ch) = chars.next() {
            if ch != close {
                quoted.push(ch);
            } else if close != '!' && chars.peek() == Some(&close) {
                // Doubled, the quote is part of what it quotes.
                quoted.push(ch);
                chars.next();
            } else {
                break;
            }
        }
        if close != '\'' {
            names.push(quoted);
        }
    }
    names.iter().any(|n| secret(n) || n.split(|c: char| !c.is_alphanumeric() && c != '_').any(secret))
        || bare.split_whitespace().any(secret)
}

/// A name from an address: its last part, without the extension.
pub fn default_name(address: &str) -> String {
    let base = address.split(['?', '#']).next().unwrap_or(address).trim_end_matches(['/', '\\']);
    let last = base.rsplit(['/', '\\']).next().unwrap_or(base);
    let stem = last.rsplit_once('.').map(|(s, _)| s).filter(|s| !s.is_empty()).unwrap_or(last);
    let n: String = stem.chars().take(80).collect();
    if n.is_empty() { address.chars().take(80).collect() } else { n }
}

/// Whether command parameters hold something that gives access: a non-empty value under a key
/// that names a password, key, secret or token ([`secret_key`]), or an address or PostgreSQL
/// connection that [`redact`] would change. Recording a task leaves such a command out, since a
/// task is saved with the project and shared as a file.
pub fn holds_secret(params: &serde_json::Value) -> bool {
    // Keys holding a file's contents.
    fn contents_key(k: &str) -> bool {
        k.eq_ignore_ascii_case("data") || k.eq_ignore_ascii_case("text")
    }
    // A PEM private key (`-----BEGIN … PRIVATE KEY-----`), wherever it was pasted.
    fn private_key(t: &str) -> bool {
        t.contains("PRIVATE KEY-----")
    }
    fn walk(v: &serde_json::Value, depth: usize) -> bool {
        use serde_json::Value;
        match v {
            Value::Object(o) if depth < 16 => o.iter().any(|(k, v)| {
                // A switch (`"token": false`) holds no secret; a number might (a PIN).
                let filled = match v {
                    Value::String(t) => !t.trim().is_empty(),
                    Value::Null | Value::Bool(_) => false,
                    Value::Object(o) => !o.is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    Value::Number(_) => true,
                };
                // A bare `key` beside a web address is that service's key; elsewhere it's as likely
                // a field or a lookup key (a `?key=…` in an address `redact` reads in the string).
                // (The address may sit inside a sibling: `{"source": {"url": …}, "key": …}`; a file's
                // contents, under `data` or `text`, isn't one.)
                fn address(v: &Value, depth: usize) -> bool {
                    match v {
                        Value::String(t) => t.trim_start().get(..4).is_some_and(|p| p.eq_ignore_ascii_case("http")),
                        Value::Object(o) if depth < 4 => o.iter().any(|(k, v)| !contents_key(k) && address(v, depth + 1)),
                        Value::Array(a) if depth < 4 => a.iter().any(|v| address(v, depth + 1)),
                        _ => false,
                    }
                }
                let beside_address = || o.iter().any(|(sibling, v)| sibling != k && !contents_key(sibling) && address(v, 0));
                // A file's contents (Add Data's `data`, a GeoJSON `text`) isn't an address to read
                // through, only checked for a private key pasted in.
                let contents = contents_key(k);
                let inside = match v {
                    // (Short ones, which can't be much of a file, are read as any string.)
                    Value::String(t) if contents && t.len() > 1024 => private_key(t),
                    _ => walk(v, depth + 1),
                };
                let plain_key = k.eq_ignore_ascii_case("key");
                let key_like = || v.as_str().is_some_and(looks_like_a_key);
                (secret_key(k) && (!plain_key || beside_address() || key_like()) && filled) || inside
            }),
            Value::Array(a) if depth < 16 => a.iter().any(|v| walk(v, depth + 1)),
            Value::Object(_) | Value::Array(_) => true,
            Value::String(t) => private_key(t) || redact(t) != *t || crate::roles::sql_secrets_removed(t) != *t,
            _ => false,
        }
    }
    walk(params, 0)
}

/// Whether `t` reads as an access key rather than a name: long, with no spaces, and changing
/// between lower case, upper case and digits at a good share of its letters and digits, as a
/// random token does (`sk-4f9aB27c…`, `pk.eyJ1Ijoi…`, a hex hash or id), unlike a field or a
/// lookup key, whose words and numbers come in runs (`parcel_id`, `municipalityCode2020`,
/// `area_2010_2020_km2_total`). A hex id counts as a key on purpose: it may be one, and a step
/// left out (with a notice) costs less than a key shared.
pub(crate) fn looks_like_a_key(t: &str) -> bool {
    #[derive(PartialEq)]
    enum Class {
        Lower,
        Upper,
        Digit,
    }
    let t = t.trim();
    let class = |c: char| {
        if c.is_ascii_digit() {
            Some(Class::Digit)
        } else if c.is_ascii_lowercase() {
            Some(Class::Lower)
        } else if c.is_ascii_uppercase() {
            Some(Class::Upper)
        } else {
            None
        }
    };
    let classes: Vec<Option<Class>> = t.chars().map(class).collect();
    let alnum = classes.iter().filter(|c| c.is_some()).count();
    // Changes between two letters or digits side by side (a separator breaks the pair). An upper
    // case letter followed by lower case is a capitalised word going on (`Land` in camelCase), so
    // each word boundary counts once, at its capital.
    let changes =
        classes.windows(2).filter(|w| matches!(w, [Some(a), Some(b)] if a != b && !(*a == Class::Upper && *b == Class::Lower))).count();
    t.chars().count() >= 20 && !t.contains(char::is_whitespace) && changes * 10 >= alnum * 3
}

/// Whether command parameters set a plain `key` (at any depth), which [`holds_secret`] lets
/// through: as often a field or a lookup key as an access key, so a recording keeps it and says so.
pub fn holds_plain_key(params: &serde_json::Value) -> bool {
    fn walk(v: &serde_json::Value, depth: usize) -> bool {
        use serde_json::Value;
        match v {
            Value::Object(o) if depth < 16 => o
                .iter()
                .any(|(k, v)| (k.eq_ignore_ascii_case("key") && v.as_str().is_some_and(|t| !t.trim().is_empty())) || walk(v, depth + 1)),
            Value::Array(a) if depth < 16 => a.iter().any(|v| walk(v, depth + 1)),
            _ => false,
        }
    }
    walk(params, 0)
}

/// A known source address safe to compose into a repeatedly redacted diagnostic, without
/// publishing a web-login runtime binding or the credentials inside a source wrapper.
pub fn address_in_message(address: &str) -> String {
    let mut shown = rustgis_data::diagnostics::address_in_message(&redact(address));
    // Source redaction can take out a secret query whole; the diagnostic label still says one went.
    let raw = rustgis_data::diagnostics::address_in_message(address);
    if let Some(marker) = ["[query omitted]", "[fragment omitted]"].into_iter().find(|m| raw.ends_with(m))
        && !shown.ends_with(marker)
        && !shown.ends_with("omitted]")
    {
        shown.push_str(marker);
    }
    shown
}

/// An error naming a long known address shortened to `limit` characters, then `reason` (fixed
/// prose, not from the network). A trailing omission marker (`[query omitted]`) is kept whole
/// and the address before it is cut instead, marked `…`; a cut never leaves half a marker. The
/// shortened address is already sanitized, so it isn't parsed again as an address.
pub fn shortened_message_with_address(address: &str, limit: usize, reason: &str) -> String {
    let full = address_in_message(address);
    if full.chars().count() <= limit {
        return message_with_address(address, reason);
    }
    let (head, marker) = match full.rfind('[') {
        Some(at) if full.ends_with(']') => full.split_at(at),
        _ => (full.as_str(), ""),
    };
    let mut shown: String = head.chars().take(limit.saturating_sub(marker.chars().count() + 1)).collect();
    if let Some(at) = shown.rfind('[').filter(|&at| !shown.get(at..).unwrap_or("").contains(']')) {
        shown.truncate(at);
    }
    shown.push('…');
    shown.push_str(marker);
    format!("{shown}: {reason}")
}

/// Names a known source while keeping its failure reason. Exact address occurrences are
/// sanitized before the conservative free-text redactor sees any unescaped secret whitespace.
/// A reason's leading error code stays first, as [`ErrorCode::with_context`] keeps it:
/// `[error.network-unreachable] address: reason` (#4972).
///
/// [`ErrorCode::with_context`]: rustgis_data::error::ErrorCode::with_context
pub fn message_with_address(address: &str, reason: &str) -> String {
    use rustgis_data::error::ErrorCode;
    match ErrorCode::from_message(reason) {
        Some(code) => code.message(addressed(address, reason.strip_prefix(&code.message("")).unwrap_or(reason))),
        None => addressed(address, reason),
    }
}

/// [`message_with_address`] for a reason without a leading code.
fn addressed(address: &str, reason: &str) -> String {
    let message = rustgis_data::diagnostics::message_with_address(address, reason);
    let raw_shown = rustgis_data::diagnostics::address_in_message(address);
    let shown = address_in_message(address);
    let message = if raw_shown.is_empty() || raw_shown == shown { message } else { message.replace(&raw_shown, &shown) };
    // Reusing this helper must not prepend the same safe source label on every hop.
    // Only a verified companion belongs to the same download; unrelated targets keep their origin.
    let reason = message.strip_prefix(&shown).and_then(|tail| tail.strip_prefix(": "));
    let message = match reason.filter(|reason| {
        reason.strip_prefix(&shown).is_some_and(|tail| tail.is_empty() || tail.starts_with(": "))
            || reason.split_once(": ").is_some_and(|(label, _)| {
                label.contains("://")
                    && rustgis_data::io::shapefile_part_urls(address).is_some_and(|parts| {
                        // The part's label may come from either layer's composition.
                        parts.iter().any(|(_, part)| {
                            address_in_message(part) == label || rustgis_data::diagnostics::address_in_message(part) == label
                        })
                    })
            })
    }) {
        Some(reason) => reason,
        None => &message,
    };
    crate::render::rustgis_tiles::logins::scrub(message)
}

/// A PMTiles or COG tile template (`pmtiles:{z}/{x}/{y}@archive`, `cog:…@archive`): what comes
/// before its archive (up to and with the first `@`), and the archive, whose address is the one
/// that holds credentials and names a saved S3 connection.
pub(crate) fn template_archive(address: &str) -> Option<(&str, &str)> {
    use crate::render::rustgis_tiles::{cog, pmtiles};
    let rest = [pmtiles::SCHEME, cog::SCHEME].iter().find_map(|s| address.strip_prefix(s))?;
    let (_, archive) = rest.split_once('@')?;
    let head = address.get(..address.len() - archive.len())?;
    Some((head, archive))
}

/// An address without what would give someone else the user's access: the user and password of
/// a web address, query parameters that are keys, tokens or signatures (a signed blob's SAS, an
/// S3 presigned URL), and a PostgreSQL connection string's password. A MySQL, MariaDB or SQL Server
/// address keeps its user (the one to connect as), never its password. An address read through a
/// saved S3 connection is redacted inside (its inner address), and its length-prefixed form
/// rebuilt; a tile template, in its archive. Web-login runtime bindings are never published.
pub fn redact(address: &str) -> String {
    match crate::durable::public_address(address) {
        crate::durable::Kept::Changed(s) => return s,
        crate::durable::Kept::Withheld(prefix) => return prefix.into(),
        crate::durable::Kept::Unchanged => {}
    }
    // A clean recognized wrapper or database label already passed the shared owner. Keep its
    // layout, including a COG look; the generic scheme fallback is for older connection forms.
    if template_archive(address).is_some()
        || rustgis_data::s3_address::is_wrapper(address)
        || ["rustgis-anonymous:", "postgres:", "postgresql:", "pg:"]
            .iter()
            .any(|p| address.trim_start().get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)))
    {
        return address.to_string();
    }
    if let Some((mut public, _)) = rustgis_data::source::myconn::split_password(address) {
        rustgis_data::address::redact_query(&mut public);
        return public;
    }
    if let Some((public, _)) = rustgis_data::source::msconn::split_password(address) {
        return public;
    }
    let Some((scheme, rest)) = address.split_once("://") else { return address.to_string() };
    // The user and password go first, before anything splits the address: a password may hold
    // an unencoded `/`, `?`, `#` or `@`. They end at the last `@` before the first `/`, or (a `/`
    // in the password) at the last `@` with a `:` before it.
    let cut = rustgis_data::source::pgconn::userinfo_end(rest);
    let rest = match cut {
        Some(i) => rest.get(i + 1..).unwrap_or(""),
        None => rest,
    };
    // The fragment never: OAuth and SAS-style links carry tokens there, and nothing that adds a
    // source needs it.
    let rest = rest.split('#').next().unwrap_or(rest);
    let mut out = format!("{scheme}://{rest}");
    redact_query(&mut out);
    out
}

/// Strips runtime capability wrappers (`rustgis-login:` and `rustgis-s3:`) from an address or
/// archive template while keeping its inner public/raw URL and any plain COG look.
pub(crate) fn strip_capabilities(address: &str) -> String {
    strip_capabilities_at(address, 0)
}

fn strip_capabilities_at(address: &str, depth: usize) -> String {
    if depth >= 8 {
        return "[address omitted]".into();
    }
    let text = address.trim_start();
    if let Some((head, archive)) = template_archive(text) {
        return format!("{head}{}", strip_capabilities_at(archive, depth + 1));
    }
    if text.starts_with(rustgis_data::login_address::PREFIX) {
        return match rustgis_data::login_address::parse(text) {
            Ok(Some(bound)) => strip_capabilities_at(bound.url, depth + 1),
            _ => "[address omitted]".into(),
        };
    }
    if let Some(inner) = text.strip_prefix(crate::render::rustgis_tiles::s3::ANONYMOUS) {
        return format!("{}{}", crate::render::rustgis_tiles::s3::ANONYMOUS, strip_capabilities_at(inner, depth + 1));
    }
    if rustgis_data::s3_address::is_wrapper(text) {
        let (file, look) = crate::durable::split_look(text);
        return match rustgis_data::s3_address::parse(file) {
            Ok(Some(bound)) => format!("{}{look}", strip_capabilities_at(bound.url, depth + 1)),
            _ => "[address omitted]".into(),
        };
    }
    address.to_string()
}

/// Redacts credentials AND strips all runtime capability wrappers (`rustgis-login:` and
/// `rustgis-s3:`) for command results and untrusted callers.
pub fn redact_output(address: &str) -> String {
    redact(&strip_capabilities(address))
}

/// Replaces every `rustgis-s3:` capability wrapper in free text or serialized JSON strings with
/// its inner address (or `[redacted]` when malformed), matching `rustgis_tiles::logins::scrub`.
pub fn scrub_s3_wrappers(text: &str) -> String {
    if !text.contains(rustgis_data::s3_address::PREFIX) {
        return text.to_string();
    }
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(wrapper) = rest.strip_prefix(rustgis_data::s3_address::PREFIX) {
            let unwrapped = wrapper
                .split_once(':')
                .filter(|(b, _)| rustgis_data::s3_address::valid_binding(b))
                .and_then(|(_, r)| r.split_once(':'))
                .and_then(|(len, r)| {
                    len.parse::<usize>().ok().filter(|&n| n <= rustgis_data::s3_address::MAX_ENDPOINT).and_then(|n| r.get(n..))
                })
                .and_then(|r| r.strip_prefix(':'))
                .filter(|u| {
                    !rustgis_data::s3_address::is_wrapper(u)
                        && ["https://", "http://", "s3://"].iter().any(|p| u.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)))
                });
            if let Some(url) = unwrapped {
                rest = url;
                continue;
            }
            result.push_str("[redacted]");
            rest = wrapper.split_once(char::is_whitespace).map_or("", |(_, r)| r);
            continue;
        }
        let Some(ch) = rest.chars().next() else { break };
        result.push(ch);
        rest = rest.get(ch.len_utf8()..).unwrap_or("");
    }
    result
}

/// Recursively redacts known URL fields in a JSON value for non-User callers.
/// `tilesets`, `describe` and `capabilities` name protocol documents' addresses, not their
/// contents: respectively `ogc::tileset`, `describe_coverage_url` and Identify's `next_fetch`.
/// Supplied protocol bodies are parsed separately; Identify's input `capabilities` parameter
/// contains XML, while its result field of the same name is a GetCapabilities address.
pub(crate) fn redact_url_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if matches!(k.as_str(), "url" | "next" | "source_url" | "tilesets" | "describe" | "capabilities")
                    && let Some(s) = v.as_str()
                {
                    *v = Value::String(redact_output(s));
                } else if k == "request" && v.is_string() {
                    if let Some(s) = v.as_str() {
                        *v = Value::String(redact_output(s));
                    }
                } else {
                    redact_url_fields(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_url_fields),
        _ => {}
    }
}

fn text<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// The source a successful command added, using `result` when it refines what actually landed
/// (for a package's `"layers"` request, the last dataset actually added rather than a trailing
/// missing, failed or deduplicated name).
pub(crate) fn added_with_result(id: &str, p: &Value, result: &Value) -> Option<Source> {
    if id == "layer.addData"
        && text(p, "layer").is_none()
        && p.get("layers").is_some_and(Value::is_array)
        && let Some(last) = result.get("added").and_then(Value::as_array).and_then(|a| a.last())
        && let Some(item) = text(last, "item")
    {
        let pick = match text(last, "layer") {
            Some(layer) => format!("{item}/{layer}"),
            None => item.to_string(),
        };
        return Some(Source {
            kind: "file".into(),
            name: text(p, "name").unwrap_or_default().to_string(),
            address: text(p, "path")?.to_string(),
            extra: json!({"layer": pick}),
        });
    }
    added_by(id, p)
}

/// The source a successful command added, if it adds one.
pub fn added_by(id: &str, p: &Value) -> Option<Source> {
    let src = |kind: &str, address: &str, name: Option<&str>, extra: Value| Source {
        kind: kind.into(),
        name: name.unwrap_or_default().to_string(),
        address: address.to_string(),
        extra,
    };
    let layer = |k: &str| text(p, k).map(|l| json!({k: l})).unwrap_or(Value::Null);
    match id {
        "layer.addData" => {
            // A source is one file, with the layer last added from it: a package's datasets named
            // together in `"layers"` are recorded as the last, as a request for each recorded.
            let last = p
                .get("layers")
                .and_then(Value::as_array)
                .and_then(|l| l.iter().rev().filter_map(Value::as_str).map(str::trim).find(|l| !l.is_empty()));
            let extra = if text(p, "layer").is_some() { layer("layer") } else { last.map_or(Value::Null, |l| json!({"layer": l})) };
            Some(src("file", text(p, "path")?, text(p, "name"), extra))
        }
        "layer.addUrl" | "layer.addDownload" => {
            let mut extra = serde_json::Map::new();
            if let Some(l) = text(p, "layer") {
                extra.insert("layer".into(), json!(l));
            }
            for flag in URL_FLAGS {
                // `"allPages"` is recorded under its older name, which saved lists know.
                let on = |k: &str| p.get(k).and_then(crate::cmd::bool_value) == Some(true);
                if on(flag) || (flag == "service" && on("allPages")) {
                    extra.insert(flag.into(), json!(FLAG_ON));
                }
            }
            if extra.contains_key("coverage")
                && let Some(crs) = text(p, "coverageCrs")
            {
                extra.insert("coverageCrs".into(), json!(crs));
            }
            let url = text(p, "url")?;
            if crate::cmd::layer::vector_url_extent(p, url).is_ok_and(|e| e.is_some())
                && let Some(bbox) = p.get("bbox")
            {
                extra.insert("bbox".into(), json!(bbox.to_string()));
                if let Some(filter) = text(p, "where") {
                    extra.insert("where".into(), json!(filter));
                }
            }
            let extra = if extra.is_empty() { Value::Null } else { Value::Object(extra) };
            Some(src("url", url, text(p, "name"), extra))
        }
        "map.addTiles" => {
            let url = text(p, "url")?;
            let mut extra = serde_json::Map::new();
            if let Some(k) = text(p, "kind") {
                extra.insert("kind".into(), json!(k));
            }
            Some(src("tiles", url, text(p, "name"), Value::Object(extra)))
        }
        "service.add" | "service.import" => {
            let mut extra = serde_json::Map::new();
            for k in ["layer", "type"] {
                if let Some(v) = text(p, k) {
                    extra.insert(k.into(), json!(v));
                }
            }
            Some(src("service", text(p, "url")?, None, Value::Object(extra)))
        }
        "layer.addDatabase" => Some(src("database", text(p, "database")?, None, layer("layer"))),
        "layer.addZarr" => {
            let address = text(p, "url").or_else(|| text(p, "path"))?;
            Some(src("zarr", address, None, text(p, "variable").map(|v| json!({"variable": v})).unwrap_or(Value::Null)))
        }
        "stac.addAsset" => Some(src("stac", text(p, "url")?, None, layer("asset"))),
        "stac.addCube" => {
            let mut extra = serde_json::Map::new();
            for k in ["collection", "asset"] {
                if let Some(v) = text(p, k) {
                    extra.insert(k.into(), json!(v));
                }
            }
            // No API given: Earth Search, as the command takes.
            Some(src("stac", text(p, "url").unwrap_or(crate::render::rustgis_tiles::stac::EARTH_SEARCH), None, Value::Object(extra)))
        }
        "layer.addSample" => Some(src("sample", text(p, "name")?, None, Value::Null)),
        _ => None,
    }
}

/// Well-known public sources, ready to add: basemap tiles, map and feature services, STAC APIs
/// and the sample data.
pub fn library() -> &'static [(&'static str, Source)] {
    static LIBRARY: std::sync::OnceLock<Vec<(&'static str, Source)>> = std::sync::OnceLock::new();
    LIBRARY.get_or_init(build_library)
}

fn build_library() -> Vec<(&'static str, Source)> {
    let s = |kind: &str, name: &str, address: &str, extra: Value| Source {
        kind: kind.into(),
        name: name.into(),
        address: address.into(),
        extra,
    };
    vec![
        (
            "Basemaps",
            s(
                "tiles",
                "OpenStreetMap",
                "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
                json!({"attribution": "© OpenStreetMap contributors", "maxZoom": "19"}),
            ),
        ),
        // Heights encoded in the tiles' colours (Terrarium), so drawn as a layer they look like noise:
        // they are for `map.terrain` and `raster.elevationFromTiles`. Credits are shortened from the
        // tile set's own list, which the address at the end gives in full.
        (
            "Elevation",
            s(
                "tiles",
                "Terrarium elevation tiles (AWS Open Data)",
                "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png",
                json!({
                    "attribution": "Terrain Tiles (AWS Open Data, Mapzen): USGS 3DEP, SRTM and GMTED2010, NOAA ETOPO1, Copernicus EU-DEM, Geoscience Australia, Kartverket, INEGI, Environment Agency and other national sources. Full credits: https://github.com/tilezen/joerd/blob/master/docs/attribution.md",
                    "maxZoom": "15",
                    "encoding": "terrarium"
                }),
            ),
        ),
        (
            "Imagery",
            s("service", "EOX Sentinel-2 cloudless", "https://tiles.maps.eox.at/wmts/1.0.0/WMTSCapabilities.xml", json!({"type": "wmts"})),
        ),
        // Attributions as EOX's WMTS capabilities give them; 2016 is CC BY 4.0, later years CC BY-NC-SA 4.0.
        (
            "Imagery",
            s(
                "tiles",
                "Sentinel-2 cloudless 2016",
                "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless_3857/default/g/{z}/{y}/{x}.jpg",
                json!({
                    "attribution": "EOxCloudless https://cloudless.eox.at by EOX IT Services GmbH (Contains modified Copernicus Sentinel data 2016); CC BY 4.0",
                    "maxZoom": "15"
                }),
            ),
        ),
        (
            "Imagery",
            s(
                "tiles",
                "Sentinel-2 cloudless 2025 (non-commercial)",
                "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2025_3857/default/g/{z}/{y}/{x}.jpg",
                json!({
                    "attribution": "EOxCloudless https://cloudless.eox.at by EOX IT Services GmbH (Contains modified Copernicus Sentinel data 2025); CC BY-NC-SA 4.0",
                    "maxZoom": "15"
                }),
            ),
        ),
        (
            "Imagery",
            s(
                "service",
                "NASA GIBS (Web Mercator)",
                "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/1.0.0/WMTSCapabilities.xml",
                json!({"type": "wmts"}),
            ),
        ),
        (
            "Imagery",
            s(
                "service",
                "USGS Imagery",
                "https://basemap.nationalmap.gov/arcgis/rest/services/USGSImageryOnly/MapServer",
                json!({"type": "arcgis"}),
            ),
        ),
        (
            "Maps",
            s("service", "USGS Topo", "https://basemap.nationalmap.gov/arcgis/rest/services/USGSTopo/MapServer", json!({"type": "arcgis"})),
        ),
        (
            "Maps",
            s("service", "USGS Hydrography", "https://hydro.nationalmap.gov/arcgis/rest/services/nhd/MapServer", json!({"type": "arcgis"})),
        ),
        (
            "Maps",
            s("service", "GEBCO bathymetry", "https://wms.gebco.net/mapserv?request=getcapabilities&service=wms", json!({"type": "wms"})),
        ),
        (
            "Maps",
            s(
                "service",
                "swisstopo WMTS (geo.admin.ch)",
                "https://wmts.geo.admin.ch/EPSG/3857/1.0.0/WMTSCapabilities.xml",
                json!({"type": "wmts"}),
            ),
        ),
        // The same maps as images drawn on request: unlike the tiles, most layers answer Identify.
        (
            "Maps",
            s(
                "service",
                "swisstopo WMS (geo.admin.ch)",
                "https://wms.geo.admin.ch/?SERVICE=WMS&REQUEST=GetCapabilities&VERSION=1.3.0",
                json!({"type": "wms"}),
            ),
        ),
        ("Catalogs", s("stac", "Earth Search (AWS)", "https://earth-search.aws.element84.com/v1", json!({"api": "true"}))),
        (
            "Catalogs",
            s("stac", "Microsoft Planetary Computer", "https://planetarycomputer.microsoft.com/api/stac/v1", json!({"api": "true"})),
        ),
        ("Sample data", s("sample", "World Countries", "countries", Value::Null)),
        ("Sample data", s("sample", "Populated Places", "cities", Value::Null)),
        ("Sample data", s("sample", "Major Rivers", "rivers", Value::Null)),
        ("Sample data", s("sample", "Major Lakes", "lakes", Value::Null)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deeply_nested_capability_addresses_say_when_the_inner_address_is_omitted() {
        let public = "https://example.invalid/data.tif";
        assert_eq!(strip_capabilities(public), public);
        let prefix = crate::render::rustgis_tiles::s3::ANONYMOUS;
        for depth in [8, 32] {
            let nested = format!("{}{public}", prefix.repeat(depth));
            let shown = strip_capabilities(&nested);
            assert!(shown.ends_with("[address omitted]"), "{shown}");
            assert!(!shown.contains(public), "the unvisited inner address is not returned");
        }
    }

    #[test]
    fn restored_sources_never_reuse_a_previous_process_login_binding() {
        let address = rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example.org", "s3://data/a.fgb").unwrap();
        let source = Source { kind: "url".into(), name: "Saved".into(), address, extra: Value::Null };
        let text = serde_json::json!({"favourites": [source.clone()], "saved": [source.clone()], "recent": [source]}).to_string();
        let restored = Sources::from_json(&text);
        for source in restored.favourites.iter().chain(&restored.saved).chain(&restored.recent) {
            let bound = rustgis_data::s3_address::parse(&source.address).unwrap().unwrap();
            assert_eq!(bound.binding, "");
            assert_eq!(bound.endpoint, "https://s3.example.org");
            assert_eq!(bound.url, "s3://data/a.fgb");
        }
    }

    #[test]
    fn a_saved_archive_still_bounds_its_template_head() {
        let address = rustgis_data::s3_address::bind("", "", "s3://data/a.pmtiles").unwrap();
        let source = Source {
            kind: "url".into(),
            name: "Huge template".into(),
            address: format!("pmtiles:{}@{address}", "x".repeat(MAX_TEXT)),
            extra: Value::Null,
        };
        assert!(clean(source).is_err());
    }

    #[test]
    fn secrets_in_command_parameters_are_noticed() {
        use serde_json::json;
        for p in [
            json!({"database": "postgres:host=db dbname=gis user=ana", "password": "s3cret"}),
            json!({"database": "postgres:host=db dbname=gis user=ana password=s3cret"}),
            json!({"url": "https://ana:s3cret@example.com/data.geojson"}),
            json!({"url": "https://example.com/tiles/{z}/{x}/{y}.png?access_token=pk.abc"}),
            json!({"url": "https://maps.example.com/tiles/{z}/{x}/{y}.png?key=abc"}),
            json!({"url": "https://api.example.com/tiles", "key": "abc"}),
            json!({"source": {"url": "https://api.example.com/tiles"}, "key": "abc"}),
            // A plain key with no address near it, but reading as an access key.
            json!({"provider": "x", "key": "sk-4f9aB27c81dE0e5f3a6b9C"}),
            json!({"key": "pk.eyJ1IjoiYW5hIiwiYSI6ImNsMnQ4"}),
            // Mostly letters, mixed case, as random tokens are.
            json!({"key": "kXqPzLmNvBtRwYsHaJdFgQ"}),
            // A hex hash or id counts as a key on purpose (see `looks_like_a_key`).
            json!({"key": "3fa85f64-5717-4562-b3fc-2c963f66afa6"}),
            json!({"source": {"headers": {"X-API-Key": "abc"}}}),
            json!({"url": "https://example.com/data.geojson", "headers": {"Authorization": "Bearer abc"}}),
            json!({"headers": {"Cookie": "session=abc"}}),
            json!({"text": "https://ana:s3cret@example.com/x"}),
            json!({"url": format!("https://example.com/{}?sig=abc&sv=2024", "a".repeat(10_000))}),
            json!({"certificate": "-----BEGIN RSA PRIVATE KEY-----
MIIE
-----END RSA PRIVATE KEY-----"}),
        ] {
            assert!(holds_secret(&p), "{p}");
        }
        for p in [
            json!({"layer": "Lakes", "color": "#336699"}),
            json!({"tool": "buffer", "params": {"input": "rivers", "distance": 30, "output": "APP"}}),
            json!({"url": "https://example.com/data.geojson"}),
            json!({"database": "postgres:host=db dbname=gis user=ana", "password": ""}),
            json!({"url": "https://example.com/data.geojson", "token": false}),
            json!({"token": {}, "password": []}),
            json!({"layer": "Parcels", "key": "parcel_id"}),
            json!({"fileName": "big.geojson", "data": "A".repeat(100_000)}),
            // A file's contents, past what an address could be, isn't read as one.
            json!({"fileName": "a.geojson", "text": format!("{{\"type\": \"FeatureCollection\", \"note\": \"https://x.example/?token=t\", \"pad\": \"{}\"}}", "x".repeat(2000))}),
        ] {
            assert!(!holds_secret(&p), "{p}");
        }
        // A plain key is let through, and noticed so the user is told.
        assert!(holds_plain_key(&json!({"layer": "Parcels", "key": "parcel_id"})));
        // A file's contents beside a plain key is no address for it.
        assert!(!holds_secret(&json!({"key": "parcel_id", "source": {"data": "https://example.com/list"}})));
        assert!(!holds_secret(&json!({"key": "parcel_id", "text": "https://example.com/list"})));
        // Names stay plain keys, long or not.
        for name in [
            "parcel_id",
            "municipality_code_2020",
            "municipalityCode2020Total",
            "parcelLandUseAreaCode2020",
            "ParcelLandUseAreaCode",
            "CD_MUN",
            "nome do município com espaços longos",
            "area_2010_2020_km2_total",
        ] {
            assert!(!holds_secret(&json!({"layer": "Parcels", "key": name})), "{name}");
        }
        assert!(holds_plain_key(&json!({"source": [{"key": "abc"}]})));
        assert!(!holds_plain_key(&json!({"layer": "Parcels", "key": ""})));
        assert!(!holds_plain_key(&json!({"api_key": "abc"})));
    }

    #[test]
    fn postgres_connections_lose_every_secret() {
        // Quoted values with spaces and escapes, `key = value`, other secret keys, every form.
        for (given, kept) in [
            ("postgres:host=h password='my secret' user=u", "postgres:host=h user=u"),
            ("postgres:host=h password = 'a \\'b c' dbname=g", "postgres:host=h dbname=g"),
            ("postgresql:host=h sslpassword='k k' passfile=/p user=u", "postgres:host=h user=u"),
            ("PG:host=h dbname=g password=pw", "postgres:host=h dbname=g"),
            ("postgres:host=h password='unterminated user=u", "postgres:host=h"),
            ("postgresql://u:p w@h:5432/g?sslmode=require&password=x", "postgresql://u@h:5432/g?sslmode=require"),
        ] {
            let r = redact(given);
            assert_eq!(r, kept, "{given}");
            for secret in ["secret", "pw", "'b", "k k", "p w", "=x", "unterminated"] {
                assert!(!r.contains(secret), "{secret} in {r}");
            }
        }
    }

    #[test]
    fn stored_sources_join_what_the_session_has() {
        // A favourite made (and a source added) before the stored lists are read survives them.
        let mut s = Sources::default();
        s.keep("favourites", Source { kind: "file".into(), address: "/new.gpkg".into(), ..Source::default() }).unwrap();
        s.note(Source { kind: "file".into(), address: "/added.csv".into(), ..Source::default() });
        let stored = Sources::from_json(
            r#"{"favourites":[{"kind":"file","name":"","address":"/old.gpkg"},{"kind":"file","name":"","address":"/new.gpkg"}],"recent":[{"kind":"file","name":"","address":"/older.csv"}],"saved":[{"kind":"stac","name":"","address":"https://s/v1"}]}"#,
        );
        let before = s.generation;
        s.merge(stored);
        let fav: Vec<&str> = s.favourites.iter().map(|f| f.address.as_str()).collect();
        assert_eq!(fav, ["/new.gpkg", "/old.gpkg"]);
        let recent: Vec<&str> = s.recent.iter().map(|f| f.address.as_str()).collect();
        assert_eq!(recent, ["/added.csv", "/older.csv"]);
        assert_eq!(s.saved.len(), 1);
        assert!(s.generation > before);
    }

    /// Rows, fields and lists a newer RustGIS wrote are kept through recording a recent source
    /// and keeping a favourite here; a preference that can't be read at all is kept byte for
    /// byte. Clean input says nothing.
    #[test]
    fn sources_keep_what_this_version_cannot_read() {
        let future = json!({"kind": "gcs", "name": "Bucket", "address": "gs://b/a.tif"});
        let text = json!({
            "favourites": [{"kind": "file", "name": "A", "address": "/a.gpkg", "pinned": true}, future.clone()],
            "recent": [{"kind": "file", "name": "R", "address": "/r.csv", "opened": 3}],
            "saved": [],
            "folders": ["/data"]
        })
        .to_string();
        // With an editor's byte-order mark it reads the same.
        let bom = Sources::from_json(&format!("\u{feff}{text}"));
        assert_eq!((bom.favourites.len(), bom.unread().len()), (1, 2), "{:?}", bom.unread());
        let mut s = Sources::default();
        s.merge(Sources::from_json(&text));
        assert_eq!(s.unread().len(), 2, "{:?}", s.unread());
        assert!(s.unread()[0].starts_with("1 saved data source couldn't be read"), "{:?}", s.unread());
        s.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
        s.keep("favourites", Source { kind: "file".into(), address: "/b.gpkg".into(), ..Source::default() }).unwrap();
        let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(saved["folders"], json!(["/data"]));
        assert_eq!(saved["favourites"][0]["pinned"], true);
        assert_eq!(saved["favourites"][1]["address"], "/b.gpkg");
        assert_eq!(saved["favourites"][2], future);
        assert_eq!(saved["recent"][1]["opened"], 3);
        // An evicted recent source keeps newer fields in overflow. Forgetting removes its fields.
        for i in 0..MAX_RECENT {
            s.note(Source { kind: "file".into(), address: format!("/{i}.csv"), ..Source::default() });
        }
        s.forget("favourites", "file", "/a.gpkg").unwrap();
        let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(saved["recent"][MAX_RECENT]["address"], "/r.csv");
        assert_eq!(saved["recent"][MAX_RECENT]["opened"], 3);
        assert!(!s.to_json().contains("pinned") && s.to_json().contains("gs://b/a.tif"));

        for whole in ["[1]", r#"{"favourites": {"a": 1}}"#] {
            let mut s = Sources::default();
            s.merge(Sources::from_json(whole));
            assert!(matches!(s.unread().as_slice(), [one] if one.contains("couldn't be read")), "{whole}");
            s.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
            assert_eq!(s.recent.len(), 1, "this session's sources are still listed");
            assert_eq!(s.to_json(), whole);
        }
        // Rows past a list's limit are kept, and said as that.
        let recent: Vec<Value> = (0..=MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        let s = Sources::from_json(&json!({ "recent": recent }).to_string());
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert!(matches!(s.unread().as_slice(), [one] if one.starts_with("1 saved data source is past")), "{:?}", s.unread());
        assert!(s.to_json().contains(&format!("/{MAX_RECENT}.csv")));
        // What it can't read and that holds a secret isn't kept: this version can't strip it.
        let secret = json!({"token": "hidden", "saved": [
            {"kind": "url", "name": "A", "address": "https://a/x.fgb", "apiKey": "hidden"},
            {"kind": "gcs", "name": "B", "address": "https://g.example/b?sig=hidden"}
        ]});
        let s = Sources::from_json(&secret.to_string());
        assert!(
            s.unread().iter().any(|t| t.starts_with("3 values in the saved data sources hold a password, key or token")),
            "{:?}",
            s.unread()
        );
        assert!(!s.to_json().contains("hidden"));
        // A key beside a web address is one, in a readable source and among the preference's own keys.
        let beside = json!({"endpoint": "https://api.example", "key": "abc", "saved": [
            {"kind": "url", "name": "A", "address": "https://a/x.fgb", "mirror": "https://m.example", "key": "abc"}
        ]});
        let s = Sources::from_json(&beside.to_string());
        assert!(
            !s.to_json().contains("abc") && s.to_json().contains("api.example") && s.to_json().contains("m.example"),
            "{}",
            s.to_json()
        );
        assert!(s.unread().iter().any(|t| t.starts_with("2 values in the saved data sources hold")), "{:?}", s.unread());
        // A key beside an address among the preference's own keys.
        let top = json!({"address": "https://api.example", "key": "abc"});
        assert!(!Sources::from_json(&top.to_string()).to_json().contains("abc"));
        // Even when that address holds a secret itself.
        let top = json!({"address": "https://api.example?token=hidden", "key": "abc"});
        let saved = Sources::from_json(&top.to_string()).to_json();
        assert!(!saved.contains("abc") && !saved.contains("hidden"), "{saved}");
        // A change before the first read that fills a list doesn't drop what was stored.
        let stored: Vec<Value> =
            (0..MAX_KEPT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv"), "pinned": i})).collect();
        let mut s = Sources::default();
        s.keep("favourites", Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() }).unwrap();
        s.merge(Sources::from_json(&json!({ "favourites": stored }).to_string()));
        assert_eq!(s.favourites.len(), MAX_KEPT);
        assert!(s.unread()[0].starts_with("1 saved data source is past"), "{:?}", s.unread());
        assert!(s.to_json().contains(&format!("/{}.csv", MAX_KEPT - 1)) && s.to_json().contains(&format!("\"pinned\":{}", MAX_KEPT - 1)));
        // Rows of one identity are one source: the first row wins, with its fields, a later row is
        // dropped and said (whatever it holds), and forgetting it leaves nothing behind.
        for twins in [
            json!({"saved": [
                {"kind": "file", "name": "A", "address": "/a.csv", "future": 1},
                {"kind": "file", "name": "A", "address": "/a.csv", "future": 2, "more": 3, "token": "hidden", "endpoint": "https://api.example"}
            ]}),
            json!({"saved": [
                {"kind": "file", "name": "A", "address": "/a.csv", "key": "abc"},
                {"kind": "file", "name": "A", "address": "/a.csv", "endpoint": "https://api.example"}
            ]}),
            json!({"saved": [
                {"kind": "file", "name": "A", "address": "/a.csv", "extra": {"endpoint": "https://api.example"}},
                {"kind": "file", "name": "A", "address": "/a.csv", "key": "abc"}
            ]}),
            json!({"saved": [
                {"kind": "file", "name": "A", "address": "/a.csv", "key": "abc"},
                {"kind": "file", "name": "A", "address": "/a.csv", "extra": {"endpoint": "https://api.example"}}
            ]}),
        ] {
            let mut s = Sources::from_json(&twins.to_string());
            assert_eq!(s.saved.len(), 1);
            let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
            assert_eq!(saved["saved"].as_array().map(Vec::len), Some(1));
            assert!(saved["saved"][0].get("more").is_none() && !s.to_json().contains("hidden"));
            // Nothing of a dropped row combines with the first: no key beside an endpoint.
            assert!(!(s.to_json().contains("abc") && s.to_json().contains("api.example")), "{}", s.to_json());
            assert_eq!(
                s.unread().first().map(String::as_str),
                Some("1 repeated saved data source was removed (the first of each is kept, with its settings)")
            );
            s.forget("saved", "file", "/a.csv").unwrap();
            assert!(!s.to_json().contains("/a.csv"));
        }
        // A source's known details can be changed after its fields were kept, as a key beside an
        // endpoint it now has: checked again when it is written, by keep and by merge.
        let a = || Source {
            kind: "file".into(),
            address: "/a.csv".into(),
            extra: json!({"endpoint": "https://api.example"}),
            ..Source::default()
        };
        let kept = json!({"favourites": [{"kind": "file", "name": "", "address": "/a.csv", "key": "abc", "future": 1}]}).to_string();
        let mut s = Sources::from_json(&kept);
        assert!(s.to_json().contains("abc"));
        s.keep("favourites", a()).unwrap();
        assert!(
            !s.to_json().contains("abc") && s.to_json().contains("\"future\":1") && s.to_json().contains("api.example"),
            "{}",
            s.to_json()
        );
        assert!(s.unread().iter().any(|t| t.starts_with("1 value in the saved data sources holds")), "{:?}", s.unread());
        let mut s = Sources::default();
        s.keep("favourites", a()).unwrap();
        s.merge(Sources::from_json(&kept));
        assert!(!s.to_json().contains("abc") && s.to_json().contains("api.example"), "{}", s.to_json());
        // A readable row kept past the limit gives its fields to the source when it is listed.
        let recent: Vec<Value> =
            (0..=MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv"), "future": i})).collect();
        let mut s = Sources::from_json(&json!({ "recent": recent }).to_string());
        s.note(Source { kind: "file".into(), address: format!("/{MAX_RECENT}.csv"), ..Source::default() });
        let mut s = Sources::from_json(&s.to_json());
        s.note(Source { kind: "file".into(), address: format!("/{MAX_RECENT}.csv"), ..Source::default() });
        let saved: Value = serde_json::from_str(&Sources::from_json(&s.to_json()).to_json()).unwrap();
        assert_eq!(saved["recent"][0]["future"], json!(MAX_RECENT), "{saved}");
        assert_eq!(saved["recent"].as_array().map(Vec::len), Some(MAX_RECENT + 1));
        assert_eq!(saved["recent"][MAX_RECENT]["future"], json!(MAX_RECENT - 1));
        // The same by merge: the session lists a source the stored preference kept past the limit.
        let mut s = Sources::default();
        s.note(Source { kind: "file".into(), address: format!("/{MAX_RECENT}.csv"), ..Source::default() });
        let recent: Vec<Value> =
            (0..=MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv"), "future": i})).collect();
        s.merge(Sources::from_json(&json!({ "recent": recent }).to_string()));
        assert!(s.to_json().contains(&format!("\"future\":{MAX_RECENT}")), "{}", s.to_json());
        assert_eq!(s.to_json().matches(&format!("/{MAX_RECENT}.csv")).count(), 1, "{}", s.to_json());
        // The row's known details count beside an unknown key, as its address does.
        let extra = json!({"saved": [{"kind": "file", "name": "A", "address": "/a.csv", "extra": {"endpoint": "https://api.example"}, "key": "abc"}]});
        let saved = Sources::from_json(&extra.to_string()).to_json();
        assert!(!saved.contains("abc") && saved.contains("api.example"), "{saved}");
        // Sources merged past the limit are said by the merged sources.
        let mut s = Sources::default();
        s.keep("favourites", Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() }).unwrap();
        let stored: Vec<Value> = (0..MAX_KEPT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        s.merge(Sources::from_json(&json!({ "favourites": stored }).to_string()));
        assert!(s.unread().iter().any(|t| t.contains("past the lists' limits")), "{:?}", s.unread());
        // A row past the limit counts once: its repeat is said as repeated, not past the limit.
        let mut over: Vec<Value> = (0..MAX_KEPT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        over.extend([json!({"kind": "file", "name": "", "address": "/x.csv"}), json!({"kind": "file", "name": "", "address": "/x.csv"})]);
        let s = Sources::from_json(&json!({ "saved": over }).to_string());
        assert_eq!((s.kept.over, s.kept.repeated), (1, 1));
        assert!(s.unread().iter().any(|t| t.starts_with("1 saved data source is past the lists' limits")), "{:?}", s.unread());
        // A repeat past the limit is dropped, not kept as an overflow row. A bound address is the
        // bare one's identity: forgetting by either form removes a kept over-limit row of it, never
        // an unreadable row that merely shares the address.
        let bound = rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example.org", "s3://data/a.fgb").unwrap();
        let mut full: Vec<Value> = (0..MAX_KEPT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        full.push(json!({"kind": "file", "name": "", "address": "/0.csv", "token": "hidden"}));
        let s = Sources::from_json(&json!({"saved": full.clone()}).to_string());
        assert!(!s.to_json().contains("hidden") && s.kept.over == 0 && s.kept.repeated == 1);
        full.truncate(MAX_KEPT);
        full.push(json!({"kind": "url", "name": "", "address": bound}));
        let twin = rustgis_data::s3_address::bind("fedcba9876543210", "https://s3.example.org", "s3://data/a.fgb").unwrap();
        full.push(json!({"kind": "url", "name": "", "address": twin, "gcs": 1}));
        full.push(json!({"kind": "gcs", "name": "", "address": "gs://b/a.tif"}));
        full.push(json!({"kind": "future", "name": "", "address": twin}));
        full.push(json!({"kind": " url ", "name": 5, "address": twin}));
        let mut s = Sources::from_json(&json!({"saved": full}).to_string());
        // The twin repeats the bound row's identity, past the limit as it is: said as repeated.
        assert_eq!((s.kept.over, s.kept.repeated), (1, 1), "{:?}", s.unread());
        let generation = s.generation;
        // Only kept rows go: that is still a removal, and the pane must still save.
        assert!(s.forget("saved", "url", &twin).unwrap() && s.generation != generation);
        assert!(
            s.to_json().contains("gs://b/a.tif")
                && s.to_json().contains("\"future\"")
                && !s.to_json().contains("\"gcs\":1")
                && s.to_json().contains("\"name\":5")
        );
        assert_eq!(s.kept.over, 0);
        // A login binding is the app's own output: cleared on read without a notice.
        let s = Sources::from_json(&json!({"saved": [{"kind": "url", "name": "B", "address": bound}]}).to_string());
        assert!(
            s.unread().is_empty() && rustgis_data::s3_address::parse(&s.saved[0].address).unwrap().unwrap().binding.is_empty(),
            "{:?}",
            s.unread()
        );
        // A file's contents beside a field isn't an address for it.
        let file = json!({"data": "https://example.invalid/a.csv", "key": "feature_id"});
        assert!(Sources::from_json(&file.to_string()).to_json().contains("feature_id"));
        // An address with a signed query is changed, and said.
        let signed = json!({"saved": [{"kind": "url", "name": "U", "address": "https://a/x.fgb?sig=hidden"}]});
        let s = Sources::from_json(&signed.to_string());
        assert!(matches!(s.unread().as_slice(), [one] if one.starts_with("1 saved data source has")), "{:?}", s.unread());
        // A name this version cuts down when it reads it is said, and saved cut. Details it doesn't
        // use are no longer cut: they may be a newer RustGIS's, which an older one never saves
        // again without (AGENTS.md, "Never silent"), so they are kept as they were and said as
        // kept, not as changed.
        let long = "n".repeat(300);
        let cut = json!({"saved": [
            {"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "future": {"mode": 1}}},
            {"kind": "file", "name": long, "address": "/a.csv"}
        ]});
        let s = Sources::from_json(&cut.to_string());
        assert!(
            matches!(s.unread().as_slice(), [kept, cut] if kept.starts_with("1 saved data source has settings")
                && cut.starts_with("1 saved data source has a name")),
            "{:?}",
            s.unread()
        );
        assert_eq!(s.saved[0].extra, json!({"type": "wms"}));
        assert!(s.to_json().contains(r#""extra":{"future":{"mode":1},"type":"wms"}"#), "{}", s.to_json());
        for clean in [
            "",
            r#"{"favourites": [], "recent": [], "saved": []}"#,
            r#"{"recent": [{"kind": "file", "name": " R ", "address": "/r.csv", "extra": {}}]}"#,
            r#"{"saved": [{"kind": "service", "name": "", "address": "https://h/wms", "extra": {"type": "wms"}}]}"#,
        ] {
            assert!(Sources::from_json(clean).unread().is_empty(), "{clean}");
        }
    }

    /// Details a newer RustGIS wrote that this version doesn't use (a number, a list, more than
    /// eight entries, a value that isn't an object) survive reading, noting a source and saving:
    /// this version uses what it can, and writes the rest back as it was.
    #[test]
    fn newer_details_survive_a_save() {
        let nine: Map<String, Value> = (0..9).map(|i| (format!("k{i}"), json!(format!("v{i}")))).collect();
        let rows = json!({"saved": [
            {"kind": "tiles", "name": "T", "address": "https://h/{z}/{x}/{y}.png", "extra": {"type": "xyz", "tileSize": 512}},
            {"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"layers": ["a", "b"], "type": "wms"}},
            {"kind": "file", "name": "N", "address": "/n.csv", "extra": nine},
            {"kind": "file", "name": "W", "address": "/w.csv", "extra": [1, 2]}
        ]});
        let mut s = Sources::from_json(&rows.to_string());
        // This version uses only what it can.
        assert_eq!(s.saved[0].extra, json!({"type": "xyz"}));
        assert_eq!(s.saved[1].extra, json!({"type": "wms"}));
        assert_eq!(s.saved[2].extra.as_object().map(Map::len), Some(8));
        assert_eq!(s.saved[3].extra, Value::Null);
        // Nothing is lost, so nothing is said to be changed: only that settings are kept.
        assert!(
            matches!(s.unread().as_slice(), [one] if one.starts_with("4 saved data sources have settings") && one.contains("kept")),
            "{:?}",
            s.unread()
        );
        s.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
        let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(saved["saved"], rows["saved"], "{saved}");
        // Read again by this version: the same, and saved the same again.
        let again = Sources::from_json(&s.to_json());
        assert_eq!(serde_json::from_str::<Value>(&again.to_json()).unwrap()["saved"], rows["saved"]);
        // Kept again unchanged, a source keeps the details kept for it.
        let same = s.saved[1].clone();
        s.keep("saved", same).unwrap();
        assert!(s.to_json().contains(r#""layers":["a","b"]"#), "{}", s.to_json());
        // Replaced with other details, its kept ones were about the old: they go (a WMTS source
        // saved over a WMS one doesn't keep the WMS layers).
        s.keep(
            "saved",
            Source { kind: "service".into(), name: "S".into(), address: "https://h/wms".into(), extra: json!({"type": "wmts"}) },
        )
        .unwrap();
        let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(saved["saved"][1]["extra"], json!({"type": "wmts"}));
        s.keep("saved", Source { kind: "file".into(), name: "N".into(), address: "/n.csv".into(), extra: json!({"k8": "mine"}) }).unwrap();
        let saved: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(saved["saved"][2]["extra"], json!({"k8": "mine"}));
        // Noted again with other details, a recent source drops them too.
        let mut r = Sources::from_json(
            &json!({"recent": [{"kind": "tiles", "name": "T", "address": "https://h/t", "extra": {"type": "xyz", "tileSize": 512}}]})
                .to_string(),
        );
        r.note(Source { kind: "tiles".into(), name: "T".into(), address: "https://h/t".into(), extra: json!({"type": "xyz"}) });
        assert!(r.to_json().contains("tileSize"), "unchanged details keep it: {}", r.to_json());
        r.note(Source { kind: "tiles".into(), name: "T".into(), address: "https://h/t".into(), extra: json!({"type": "tms"}) });
        assert!(!r.to_json().contains("tileSize"), "{}", r.to_json());
        // Forgotten, a source's kept details go with it.
        assert!(s.forget("saved", "tiles", "https://h/{z}/{x}/{y}.png").unwrap());
        assert!(!s.to_json().contains("tileSize"));

        // A normal row is written back unchanged, with no notice.
        let plain =
            json!({"saved": [{"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "layer": "roads"}}]});
        let mut s = Sources::from_json(&plain.to_string());
        assert!(s.unread().is_empty(), "{:?}", s.unread());
        s.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
        assert_eq!(serde_json::from_str::<Value>(&s.to_json()).unwrap()["saved"], plain["saved"]);

        // A row holding a secret is still cleaned and saved without it, and said.
        for secret in [
            json!({"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "token": "hidden", "tileSize": 512}}),
            json!({"kind": "url", "name": "U", "address": "https://h/x.fgb?sig=hidden", "extra": {"tileSize": 512}}),
        ] {
            let mut s = Sources::from_json(&json!({"saved": [secret]}).to_string());
            assert!(s.unread().iter().any(|t| t.contains("saved changed")), "{:?}", s.unread());
            s.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
            let saved = s.to_json();
            assert!(!saved.contains("hidden") && !saved.contains("tileSize"), "{saved}");
        }
        // Kept details that would sit beside a secret once this version changes the source go.
        let mut s = Sources::from_json(
            &json!({"saved": [{"kind": "file", "name": "F", "address": "/f.csv", "extra": {"key": "feature_id"}}]}).to_string(),
        );
        assert!(s.to_json().contains("feature_id"));
        s.keep(
            "saved",
            Source { kind: "file".into(), name: "F".into(), address: "/f.csv".into(), extra: json!({"endpoint": "https://api.example"}) },
        )
        .unwrap();
        assert!(!s.to_json().contains("feature_id"), "{}", s.to_json());
    }

    /// Laying this session's changes over what is stored: nothing stored (removed, reset, or set
    /// aside as malformed) or only what this session last wrote keeps its whole list; a stored
    /// preference that can't be read is never written over, and the changes wait.
    #[test]
    fn rebase_keeps_the_whole_list_when_nothing_else_is_stored() {
        let file = |address: &str| Source { kind: "file".into(), address: address.into(), ..Source::default() };
        let stored =
            json!({"favourites": (0..50).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect::<Vec<_>>()})
                .to_string();
        let mut s = Sources::from_json(&stored);
        s.keep("favourites", file("/new.csv")).unwrap();
        for nothing in [None, Some(""), Some("\u{feff} \n")] {
            let mut next = s.clone();
            next.rebase(nothing, None).unwrap();
            assert_eq!(next.favourites.len(), 51, "{nothing:?}");
            assert_eq!(Sources::from_json(&next.to_json()).favourites.len(), 51);
        }
        // What this session last wrote is its own: its list is kept whole, no rebase needed.
        let mut next = s.clone();
        next.rebase(Some(&stored), Some(&stored)).unwrap();
        assert_eq!(next.favourites.len(), 51);
        // Another window's list is merged with.
        let theirs = json!({"favourites": [{"kind": "file", "name": "", "address": "/theirs.csv"}]}).to_string();
        let mut next = s.clone();
        next.rebase(Some(&theirs), Some(&stored)).unwrap();
        let listed: Vec<_> = next.favourites.iter().map(|f| f.address.as_str()).collect();
        // This session's addition goes where it had it, first when nothing before it is listed.
        assert_eq!(listed, ["/new.csv", "/theirs.csv"]);
        // Unreadable: an error that says so, and nothing of this session changed or written.
        let mut next = s.clone();
        let error = next.rebase(Some("[\"not\", \"an object\"]"), None).unwrap_err();
        assert!(error.contains("couldn't be read"), "{error}");
        assert_eq!(next, s);
    }

    /// What a newer RustGIS stored for a source after this session read it (an unknown field,
    /// details this version doesn't use) stays when this session saves a change to that source
    /// that doesn't touch its details: noting it again, renaming it.
    #[test]
    fn rebase_lays_only_what_this_session_did_over_what_is_stored() {
        let file = |address: &str| Source { kind: "file".into(), address: address.into(), ..Source::default() };
        let favorites = |s: &Sources| s.favourites.iter().map(|f| f.address.clone()).collect::<Vec<_>>();

        // A source new to this session that another window stored since, with other details: this
        // session's details win, as it added them itself.
        let mut s = Sources::from_json(&json!({"favourites": []}).to_string());
        s.keep(
            "favourites",
            Source { kind: "service".into(), name: "S".into(), address: "https://h/wms".into(), extra: json!({"type": "wms"}) },
        )
        .unwrap();
        let theirs = json!({"favourites": [{"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wmts", "tileSize": 512}}]})
            .to_string();
        s.rebase(Some(&theirs), None).unwrap();
        let written: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(written["favourites"][0]["extra"], json!({"type": "wms"}), "{written}");
        // Window B stored layer roads; window A newly adds the same address with rivers: rivers.
        // A source A already had and didn't change takes B's details.
        let wms = |layer: &str| Source {
            kind: "service".into(),
            name: "S".into(),
            address: "https://h/wms".into(),
            extra: json!({"type": "wms", "layer": layer}),
        };
        let theirs = json!({"favourites": [wms("roads")], "recent": [wms("roads")]}).to_string();
        let mut a = Sources::from_json(&json!({}).to_string());
        a.keep("favourites", wms("rivers")).unwrap();
        a.note(wms("rivers"));
        a.rebase(Some(&theirs), None).unwrap();
        assert_eq!((a.favourites[0].extra["layer"].clone(), a.recent[0].extra["layer"].clone()), (json!("rivers"), json!("rivers")));
        let mut a = Sources::from_json(&json!({"favourites": [wms("lakes")]}).to_string());
        a.keep("favourites", file("/other.csv")).unwrap();
        a.rebase(Some(&theirs), None).unwrap();
        assert_eq!(a.favourites.iter().find(|f| f.kind == "service").map(|f| f.extra["layer"].clone()), Some(json!("roads")));

        // This session's additions keep their place: before what it had, first; after, right
        // after it (past what another window added there).
        let stored = json!({"favourites": [file("/a.csv"), file("/b.csv")]}).to_string();
        let mut s = Sources::from_json(&stored);
        s.keep("favourites", file("/y.csv")).unwrap();
        let mut early = Sources::default();
        early.keep("favourites", file("/x.csv")).unwrap();
        early.merge(Sources::from_json(&stored));
        assert_eq!(favorites(&early), ["/x.csv", "/a.csv", "/b.csv"]);
        let theirs = json!({"favourites": [file("/a.csv"), file("/b.csv"), file("/c.csv")]}).to_string();
        early.rebase(Some(&theirs), None).unwrap();
        assert_eq!(favorites(&early), ["/x.csv", "/a.csv", "/b.csv", "/c.csv"]);
        s.rebase(Some(&theirs), None).unwrap();
        assert_eq!(favorites(&s), ["/a.csv", "/b.csv", "/c.csv", "/y.csv"]);

        // Past the limit (another window filled the list), a source this session added is kept as
        // one row, replacing a row of it already kept there, not counted twice.
        let full: Vec<Value> = (0..=MAX_KEPT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        let mut full = full;
        full.push(json!({"kind": "file", "name": "", "address": "/z.csv"}));
        let stored = json!({ "favourites": full }).to_string();
        let mut s = Sources::from_json(&json!({"favourites": []}).to_string());
        s.keep("favourites", file("/z.csv")).unwrap();
        s.rebase(Some(&stored), None).unwrap();
        let rows = s.kept.rows.get("favourites").map_or(0, |r| r.iter().filter(|r| r["address"] == json!("/z.csv")).count());
        assert_eq!(rows, 1, "{:?}", s.kept.rows);
        assert_eq!(s.kept.over, 2, "/{MAX_KEPT}.csv and /z.csv");
        assert_eq!(s.to_json().matches("/z.csv").count(), 1);
    }

    /// Reading what is stored over a session that already lists a source with other details: the
    /// details a newer RustGIS kept beside the stored ones go, as they were about those (no WMS
    /// layers on a WMTS source); with the same details they stay (#1962).
    #[test]
    fn a_merge_drops_kept_details_of_a_source_listed_with_other_details() {
        let stored = json!({"favourites": [{"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "layers": ["a", "b"]}}]})
            .to_string();
        let source =
            |kind: &str| Source { kind: "service".into(), name: "S".into(), address: "https://h/wms".into(), extra: json!({"type": kind}) };
        let mut s = Sources::default();
        s.keep("favourites", source("wmts")).unwrap();
        assert_eq!(s.merge(Sources::from_json(&stored)), 1);
        let written: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(written["favourites"][0]["extra"], json!({"type": "wmts"}), "{written}");
        let mut s = Sources::default();
        s.keep("favourites", source("wms")).unwrap();
        assert_eq!(s.merge(Sources::from_json(&stored)), 0);
        let written: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(written["favourites"][0]["extra"], json!({"type": "wms", "layers": ["a", "b"]}), "{written}");
    }

    /// A source this session lists keeps its login binding through a save that lays its changes
    /// over what another window stored, though it didn't change that source; without one, what is
    /// stored is read as it was (#1962).
    #[test]
    fn a_saved_rebase_keeps_this_sessions_login_bindings() {
        let bound = rustgis_data::s3_address::bind("0123456789abcdef", "https://s3.example.org", "s3://data/a.fgb").unwrap();
        let mut s = Sources::from_json("{}");
        s.note(Source { kind: "url".into(), name: "B".into(), address: bound.clone(), ..Source::default() });
        assert_eq!(s.recent[0].address, bound);
        s.rebase(None, None).unwrap();
        let written = s.to_json();
        // An unrelated change here, and another window's change stored since.
        s.keep("favourites", Source { kind: "file".into(), address: "/a.csv".into(), ..Source::default() }).unwrap();
        let mut theirs: Value = serde_json::from_str(&written).unwrap();
        theirs["saved"] = json!([{"kind": "file", "name": "", "address": "/theirs.csv"}]);
        s.rebase(Some(&theirs.to_string()), Some(&written)).unwrap();
        assert_eq!(s.recent[0].address, bound);
        assert_eq!(s.saved.len(), 1);
        // A source this session doesn't list is read as stored, without a binding.
        let stored = json!({"recent": [{"kind": "url", "name": "B", "address": bound}]}).to_string();
        let mut other = Sources::from_json("{}");
        other.keep("favourites", Source { kind: "file".into(), address: "/b.csv".into(), ..Source::default() }).unwrap();
        other.rebase(Some(&stored), None).unwrap();
        assert!(rustgis_data::s3_address::parse(&other.recent[0].address).unwrap().unwrap().binding.is_empty());
    }

    #[test]
    fn noting_a_recent_source_preserves_unknown_details_on_the_displaced_row() {
        let recent: Vec<Value> = (0..MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        for with_details in [false, true] {
            let mut recent = recent.clone();
            if with_details {
                recent[MAX_RECENT - 1]["future"] = json!({"a": 1});
                recent[MAX_RECENT - 1]["extra"] = json!({"future": 2});
            }
            let oldest = recent[MAX_RECENT - 1]["address"].clone();
            let stored = json!({"recent": recent}).to_string();
            let mut sources = Sources::from_json(&stored);
            sources.note(Source { kind: "file".into(), address: "/new.csv".into(), ..Source::default() });
            for rebased in [false, true] {
                if rebased {
                    sources.rebase(Some(&stored), Some("{}")).unwrap();
                }
                let saved: Value = serde_json::from_str(&sources.to_json()).unwrap();
                assert_eq!(sources.recent.len(), MAX_RECENT);
                assert_eq!(sources.kept.over, usize::from(with_details));
                let rows: Vec<_> = saved["recent"].as_array().unwrap().iter().filter(|row| row["address"] == oldest).collect();
                assert_eq!(rows.len(), usize::from(with_details));
                if let Some(row) = rows.first() {
                    assert_eq!(row["future"], json!({"a": 1}));
                    assert_eq!(row["extra"], json!({"future": 2}));
                }
            }
        }
    }

    #[test]
    fn a_web_key_is_removed_from_an_overflow_row() {
        let mut recent: Vec<Value> = (0..MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
        recent.push(json!({
            "kind": "url", "name": "Web", "address": "https://example.com/service",
            "extra": {"key": "private", "future": 5}
        }));
        let sources = Sources::from_json(&json!({"recent": recent}).to_string());
        let written = sources.to_json();
        assert_eq!(sources.secrets_left_out(), 1);
        assert!(written.contains(r#""future":5"#) && !written.contains("private"), "{written}");
    }

    /// Kept details from a newer RustGIS rechecked beside details changed since: only the entries
    /// that now read as a secret go (and are counted), the others stay.
    #[test]
    fn rechecked_kept_details_lose_only_their_secrets() {
        let mut s = Sources::from_json(
            &json!({"saved": [{"kind": "file", "name": "F", "address": "/f.csv", "extra": {"key": "feature_id", "n": 5}}]}).to_string(),
        );
        assert!(s.to_json().contains("feature_id"));
        s.saved[0].extra = json!({"endpoint": "https://api.example"});
        let before = s.secrets_left_out();
        s.recheck_fields();
        assert_eq!(s.kept.extra.values().next(), Some(&json!({"n": 5})), "{:?}", s.kept.extra);
        assert_eq!(s.secrets_left_out() - before, 1);
    }

    #[test]
    fn rebase_keeps_what_a_newer_window_stored_since() {
        let read = json!({
            "recent": [{"kind": "file", "name": "X", "address": "/x.csv"}],
            "saved": [{"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "layers": ["a"]}}]
        })
        .to_string();
        let mut s = Sources::from_json(&read);
        // A newer window stores more for both since.
        let newer = json!({
            "recent": [{"kind": "file", "name": "X", "address": "/x.csv", "future": 1, "extra": {"tileSize": 512}}],
            "saved": [{"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "layers": ["a", "b"]}, "opened": 2}]
        })
        .to_string();
        s.note(Source { kind: "file".into(), name: "X".into(), address: "/x.csv".into(), extra: Value::Null });
        // Renamed here: a new name keeps the details kept for it.
        s.keep(
            "saved",
            Source { kind: "service".into(), name: "WMS".into(), address: "https://h/wms".into(), extra: json!({"type": "wms"}) },
        )
        .unwrap();
        assert!(s.to_json().contains(r#""layers":["a"]"#), "a rename keeps them: {}", s.to_json());
        s.rebase(Some(&newer), Some(&read)).unwrap();
        let written: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(written["recent"][0]["future"], json!(1), "{written}");
        assert_eq!(written["recent"][0]["extra"], json!({"tileSize": 512}), "{written}");
        assert_eq!(written["saved"][0]["name"], json!("WMS"), "this session's rename");
        assert_eq!(written["saved"][0]["extra"], json!({"type": "wms", "layers": ["a", "b"]}), "{written}");
        assert_eq!(written["saved"][0]["opened"], json!(2), "{written}");
    }

    /// Through the desktop's save (laid over what is stored): a source this session saved again
    /// with other details is written with what this session keeps for it, never the stored row's
    /// old details glued back; a source it didn't change keeps the stored row's.
    #[test]
    fn rebase_writes_this_sessions_details_for_what_it_changed() {
        let stored = json!({"saved": [
            {"kind": "service", "name": "S", "address": "https://h/wms", "extra": {"type": "wms", "layers": ["a"]}, "future": 1},
            {"kind": "tiles", "name": "T", "address": "https://h/t", "extra": {"type": "xyz", "tileSize": 512}}
        ]})
        .to_string();
        let mut s = Sources::from_json(&stored);
        let wmts = Source { kind: "service".into(), name: "S".into(), address: "https://h/wms".into(), extra: json!({"type": "wmts"}) };
        s.keep("saved", wmts).unwrap();
        // As another window stored it since, then this one saves.
        s.rebase(Some(&stored), None).unwrap();
        let written: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(written["saved"][0]["extra"], json!({"type": "wmts"}), "{written}");
        assert_eq!(written["saved"][0]["future"], json!(1), "unknown fields stay");
        assert_eq!(written["saved"][1]["extra"], json!({"type": "xyz", "tileSize": 512}));
        // Saved again later, the old details don't come back from what was stored either.
        let again = s.to_json();
        s.keep("saved", Source { kind: "file".into(), address: "/x.csv".into(), ..Source::default() }).unwrap();
        s.rebase(Some(&again), None).unwrap();
        assert!(!s.to_json().contains("layers"), "{}", s.to_json());
    }

    #[test]
    fn identity_is_kind_and_address() {
        let mut s = Sources::default();
        let svc = |extra: Value| Source { kind: "service".into(), name: "W".into(), address: "https://h/wms".into(), extra };
        s.keep("saved", svc(json!({"type": "wms"}))).unwrap();
        s.keep("saved", svc(json!({"type": "wms", "layer": "roads"}))).unwrap();
        // The same kind and address: one entry, with the last one's extra.
        assert_eq!(s.saved.len(), 1);
        assert_eq!(s.saved[0].extra, json!({"type": "wms", "layer": "roads"}));
        // Saved again, a source keeps its place in the list.
        s.keep("saved", Source { kind: "file".into(), address: "/z.gpkg".into(), ..Source::default() }).unwrap();
        // What `keep` gives back is the entry stored, even when it sits earlier in the list.
        let kept = s.keep("saved", svc(json!({"type": "wmts"}))).unwrap();
        assert_eq!((kept.address.as_str(), &kept.extra), ("https://h/wms", &json!({"type": "wmts"})));
        assert_eq!(s.saved.last().map(|l| l.address.as_str()), Some("/z.gpkg"));
        assert_eq!(s.saved[0].address, "https://h/wms");
        assert_eq!(s.saved[0].extra, json!({"type": "wmts"}));
        assert!(s.forget("saved", "file", "/z.gpkg").unwrap());
        // Another kind at the same address is another source.
        s.keep("saved", Source { kind: "url".into(), address: "https://h/wms".into(), ..Source::default() }).unwrap();
        assert_eq!(s.saved.len(), 2);
        assert!(s.forget("saved", "service", "https://h/wms").unwrap());
        assert_eq!(s.saved.len(), 1);
        s.note(svc(Value::Null));
        s.note(svc(json!({"layer": "x"})));
        assert_eq!(s.recent.len(), 1);
        assert!(s.recent[0].is("service", "https://h/wms"));
    }

    #[test]
    fn address_messages_stay_private_and_named_once_across_hops() {
        for address in [
            "https://alice:hidden@host.example/data?token=hidden hidden-tail",
            "https://host.example/data?page=2&token=hidden",
            "https://host.example/data?custom=hidden hidden-tail",
        ] {
            let mut message = message_with_address(address, "HTTP 503 Service Unavailable");
            for _ in 0..3 {
                message = message_with_address(address, &message);
                let clean = crate::Session::redacted(&message);
                assert!(clean.as_str().contains("HTTP 503 Service Unavailable"), "{clean:?}");
                assert_eq!(clean.as_str().matches("host.example/data").count(), 1, "{clean:?}");
                assert!(!clean.as_str().contains("hidden") && !clean.as_str().contains("alice"), "{clean:?}");
            }
        }
    }

    #[test]
    fn unrelated_target_failures_retain_the_requested_source() {
        let requested = "https://source.example/roads.shp?token=hidden-source";
        let target = "http://127.0.0.1/elsewhere.dbf?token=hidden-target";
        let cause = crate::render::rustgis_tiles::address::check(target, Some(requested)).unwrap_err();
        let mut message = message_with_address(requested, &cause);
        for _ in 0..3 {
            assert!(message.contains("source.example/roads.shp") && message.contains("127.0.0.1/elsewhere.dbf"), "{message}");
            assert!(message.contains(&cause) && !message.contains("hidden"), "{message}");
            assert_eq!(message.matches("source.example/roads.shp").count(), 1, "{message}");
            assert_eq!(crate::Session::redacted(&message).as_str(), message);
            message = message_with_address(requested, &message);
        }
    }

    #[test]
    fn shapefile_parts_with_secret_queries_are_named_once() {
        let shp = "https://h.example/roads.shp?token=hidden";
        let part = "https://h.example/roads.dbf?token=hidden";
        // A part failure as the data layer writes it, passed back through the source's helper.
        let label = rustgis_data::diagnostics::message_with_address(part, "http status: 404");
        let message = message_with_address(shp, &label);
        assert!(message.contains("roads.dbf") && message.contains("404") && !message.contains("hidden"), "{message}");
        assert_eq!(message.matches("://").count(), 1, "{message}");
    }

    #[test]
    fn recent_area_sources_keep_multibyte_filters_and_refuse_private_ones() {
        let source = |filter: &str| Source {
            kind: "url".into(),
            name: "Area".into(),
            address: "https://example.com/points.fgb".into(),
            extra: serde_json::json!({"bbox": "[0,0,2,2]", "where": filter}),
        };
        let text = format!("name = '{}'", "山".repeat(4000));
        let mut session = crate::Session::new(crate::Project::default());
        session.note_source(source(&text));
        assert_eq!(session.sources.recent[0].extra["where"], text);
        let mut private = source("asset = 'https://example.com/tile?token=fixture'");
        private.address = "https://example.com/private.fgb".into();
        let mark = session.notice_mark();
        session.note_source(private);
        assert_eq!(session.sources.recent.len(), 1);
        assert_eq!(session.sources.recent[0].extra["where"], text);
        assert_eq!(session.sources.secrets_left_out(), 1);
        assert!(session.notices_since(mark).iter().any(|n| n.text.contains("password, key or token")));
        assert!(!session.sources.to_json().contains("token=fixture"));
        let mut compared = source("\"Password\" = 'hunter2-fixture'");
        compared.address = "https://example.com/compared.fgb".into();
        session.note_source(compared);
        assert_eq!(session.sources.recent.len(), 1);
        assert_eq!(session.sources.secrets_left_out(), 2);
        assert!(!session.sources.to_json().contains("hunter2-fixture"));
        // Nor is one read from stored preferences kept as it was written.
        let stored = json!({"recent": [{"kind": "url", "name": "Area", "address": "https://example.com/stored.fgb",
            "extra": {"bbox": "[0,0,2,2]", "where": "\"Password\" = 'hunter4-fixture'"}}]});
        let stored = Sources::from_json(&stored.to_string());
        assert!(stored.recent.is_empty());
        assert_eq!(stored.secrets_left_out(), 1);
        assert!(!stored.to_json().contains("hunter4-fixture"));
        // An apostrophe inside a quoted field name doesn't hide the field after it.
        let mut hidden = source("\"owner's name\" = 'x' AND password = 'hunter3-fixture'");
        hidden.address = "https://example.com/hidden.fgb".into();
        session.note_source(hidden);
        assert_eq!(session.sources.recent.len(), 1);
        assert!(!session.sources.to_json().contains("hunter3-fixture"));
        let mut bang = source("!api_token! = 'x'");
        bang.address = "https://example.com/bang.fgb".into();
        session.note_source(bang);
        assert_eq!(session.sources.recent.len(), 1);
        // A lookup key or a word inside a literal isn't a secret's field.
        let mut plain = source("key = 'token' AND kind = 2 AND kind != 3 AND \"owner's name\" = 'password'");
        plain.address = "https://example.com/plain.fgb".into();
        session.note_source(plain);
        assert_eq!(session.sources.recent.len(), 2);
    }

    #[test]
    fn secrets_are_never_kept() {
        assert_eq!(redact("https://me:pw@host.example/a?token=abc&layer=x&X-Amz-Signature=1#k"), "https://host.example/a?layer=x");
        // A port and an `@` later in the address: an ordinary address, left whole.
        assert_eq!(redact("https://host.example:8080/@user/x"), "https://host.example:8080/@user/x");
        assert_eq!(redact("https://h:80/x?email=a@b"), "https://h:80/x?email=a@b");
        assert_eq!(redact("https://[::1]:8080/@a"), "https://[::1]:8080/@a");
        // An empty port is a port too.
        assert_eq!(redact("https://host:/x?email=a@b"), "https://host:/x?email=a@b");
        // A PostgreSQL URI's password, whatever it holds; its fragment never; libpq's hosts kept.
        for (given, kept) in [
            ("postgresql://u:p/w@db.example/gis", "postgresql://u@db.example/gis"),
            ("postgresql://u:p?w@db.example/gis", "postgresql://u@db.example/gis"),
            ("postgresql://u:p#w@db.example/gis", "postgresql://u@db.example/gis"),
            ("postgresql://u:pw@db.example:5432/gis#x", "postgresql://u@db.example:5432/gis"),
            ("postgresql://db.example:5432/gis", "postgresql://db.example:5432/gis"),
            ("postgresql://h1:5432,h2:5432/db?options=a@b", "postgresql://h1:5432,h2:5432/db?options=a@b"),
            // A password of digits with an unencoded `/` reads like a port: a database's name
            // holds no `@`, so the password still goes.
            ("postgresql://u:123/w@db.example/gis", "postgresql://u@db.example/gis"),
            // No credentials: the fragment goes all the same.
            ("postgresql://db.example/gis#x", "postgresql://db.example/gis"),
        ] {
            assert_eq!(redact(given), kept, "{given}");
        }
        // The user and password go, whatever the password holds (an unencoded `?`, `/`, `#`, `@`).
        for (given, kept) in [
            ("https://u:p?w@host.example/x", "https://host.example/x"),
            ("https://u:p/w@host.example/x", "https://host.example/x"),
            ("https://u:p#w@host.example/x", "https://host.example/x"),
            ("https://u:p@w@host.example/x", "https://host.example/x"),
            ("https://u@host.example/x", "https://host.example/x"),
            ("https://host.example/@user/x", "https://host.example/@user/x"),
        ] {
            assert_eq!(redact(given), kept, "{given}");
        }
        // Short keys are secrets only where they are: an ArcGIS `sr` and a WMS `code` stay; an Azure
        // SAS's fields and an OAuth redirect's code go.
        assert_eq!(
            redact("https://h/arcgis/rest/services/x/MapServer/export?bbox=1&sr=3857&f=image"),
            "https://h/arcgis/rest/services/x/MapServer/export?bbox=1&sr=3857&f=image"
        );
        assert_eq!(redact("https://h/wms?service=WMS&code=EPSG:4326"), "https://h/wms?service=WMS&code=EPSG:4326");
        assert_eq!(
            redact("https://a.blob.core.windows.net/c/x.tif?sv=2024&sr=b&sp=r&se=2026&sig=abc&layer=1"),
            "https://a.blob.core.windows.net/c/x.tif?layer=1"
        );
        assert_eq!(redact("https://h/cb?code=xyz&state=s&tile=1"), "https://h/cb?state=s&tile=1");
        for k in ["Refresh_Token", "x-api-key", "API-KEY", "client_secret", "accessKey", "X-Amz-Credential", "x-amz-security-token", "pwd"]
        {
            assert_eq!(redact(&format!("https://h/x?{k}=v&a=1")), "https://h/x?a=1", "{k}");
        }
        // A fragment is never kept (OAuth and SAS-style links put tokens there).
        for f in ["#Access_Token=t", "#sig=s", "#password=p", "#id_token=i", "#map=4/1/2"] {
            assert_eq!(redact(&format!("https://h.example/x.fgb{f}")), "https://h.example/x.fgb", "{f}");
        }
        // Unreadable connections, web addresses and wrappers cannot become saved sources.
        for (kind, bare) in [
            ("database", "postgres:dbname"),
            ("database", "PG:"),
            ("database", "postgres:password='x"),
            ("url", "https:///path?token=RGSYNTH_unusable_source_20261104"),
            ("tiles", "pmtiles:unreadable"),
        ] {
            assert!(clean(Source { kind: kind.into(), address: bare.into(), ..Source::default() }).is_err(), "{bare}");
        }
        assert_eq!(
            redact("https://acct.blob.core.windows.net/c/a.tif?se=2026&sp=r&sv=1&sig=zzz"),
            "https://acct.blob.core.windows.net/c/a.tif"
        );
        assert_eq!(
            redact("https://m.example/cgi-bin/mapserv?map=/m.map&SERVICE=WMS"),
            "https://m.example/cgi-bin/mapserv?map=/m.map&SERVICE=WMS"
        );
        assert_eq!(redact("postgres:host=h dbname=g password=pw user=u"), "postgres:host=h dbname=g user=u");
        assert_eq!(redact("postgresql://u:pw@h:5432/g"), "postgresql://u@h:5432/g");
        assert_eq!(redact("/data/places.gpkg"), "/data/places.gpkg");
        let s = clean(Source {
            kind: "service".into(),
            name: String::new(),
            address: "https://x.example/wms?apikey=1".into(),
            extra: json!({"type": "wms", "accessToken": "t", "n": 3}),
        })
        .unwrap();
        assert_eq!((s.address.as_str(), s.name.as_str()), ("https://x.example/wms", "wms"));
        assert_eq!(s.extra, json!({"type": "wms"}));
        assert!(clean(Source { kind: "nope".into(), address: "x".into(), ..Source::default() }).is_err());
        assert!(clean(Source { kind: "file".into(), address: " ".into(), ..Source::default() }).is_err());
    }

    #[test]
    fn a_scheme_alone_in_prose_is_no_address() {
        // Notices and errors go through the one diagnostic redactor: a supported scheme alone in
        // prose names no address and is kept.
        for text in [
            "give an http://, https:// or s3:// address",
            "needs an http:// or https:// address",
            "uses unencrypted http://. Tick the confirmation",
            "only http:// and https:// addresses are fetched",
            "(http://) or \"https://\" or 's3://'",
            "HTTP:// and Https://",
        ] {
            assert_eq!(crate::Session::redacted(text).as_str(), text);
            // An error naming the address it refused keeps those words, and its key stays out.
            let error = message_with_address("https://h.example/a?token=hidden", text);
            assert_eq!(error, format!("https://h.example/a[query omitted]: {text}"));
            assert_eq!(crate::Session::redacted(&error).as_str(), error);
        }
        // Anything after the scheme is an address: what can hold a credential goes. A hint's
        // `https://…` is read as its scheme; other schemes are taken for addresses.
        for (text, kept) in [
            ("for example https://…", "for example https:"),
            ("file:// and ftp://", "[address omitted] and [address omitted]"),
            ("see https://user:pw@host/x, or http://", "see https://host/x, or http://"),
            ("https://user:pw@", "https:"),
            ("https://user:pw@…", "https:"),
            ("https://:pw@ failed", "https: failed"),
            ("https://?token=x", "[address omitted][query and the rest omitted]"),
            ("https://#x", "https:"),
            ("https://…?token=x", "[address omitted][query and the rest omitted]"),
            ("http:///", "http:"),
            ("s3://bucket/a.tif?X-Amz-Signature=s", "s3://bucket/a.tif[query and the rest omitted]"),
        ] {
            assert_eq!(crate::Session::redacted(text).as_str(), kept, "{text}");
        }
    }

    #[test]
    fn recent_keeps_each_once_newest_first() {
        let mut s = Sources::default();
        for a in ["/a.geojson", "/b.geojson", "/a.geojson"] {
            s.note(Source { kind: "file".into(), address: a.into(), ..Source::default() });
        }
        let names: Vec<&str> = s.recent.iter().map(|r| r.address.as_str()).collect();
        assert_eq!(names, ["/a.geojson", "/b.geojson"]);
        for i in 0..40 {
            s.note(Source { kind: "file".into(), address: format!("/{i}.csv"), ..Source::default() });
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
        // Read back from preferences someone edited: bad entries are dropped, secrets removed.
        let text = r#"{"favourites":[{"kind":"url","name":"x","address":"https://h/x.fgb?token=s"},{"kind":"bad","name":"","address":"y"}],"recent":[1,2]}"#;
        let back = Sources::from_json(text);
        assert_eq!(back.favourites.len(), 1);
        assert_eq!(back.favourites[0].address, "https://h/x.fgb");
        assert!(back.recent.is_empty());
        // The unreadable rows, and the address cut of its token.
        assert_eq!(back.unread().len(), 2, "{:?}", back.unread());
        let unreadable = Sources::from_json("not json");
        assert!(unreadable.favourites.is_empty() && unreadable.recent.is_empty() && unreadable.saved.is_empty());
    }

    /// A source is one file: several datasets of a package added in one request are recorded as
    /// the last of them, as the request for each had left it, so that opening it again adds that
    /// dataset, not the whole package.
    #[test]
    fn a_package_s_datasets_added_together_are_recorded_as_the_last() {
        let layers = |p: Value| added_by("layer.addData", &p).map(|s| s.extra);
        assert_eq!(layers(json!({"path": "C.ppkx", "layers": ["p30/a", "p30/b"]})), Some(json!({"layer": "p30/b"})));
        assert_eq!(layers(json!({"path": "C.ppkx", "layer": "p30/a"})), Some(json!({"layer": "p30/a"})));
        assert_eq!(layers(json!({"path": "C.ppkx", "layers": []})), Some(Value::Null));
        assert_eq!(layers(json!({"path": "C.ppkx"})), Some(Value::Null));
        // With a command result, Recent records the last dataset actually added (ignoring trailing
        // missing/failed names or deduplicated trailing duplicates, and keeping a sublayer name).
        let with_res = |p: Value, res: Value| added_with_result("layer.addData", &p, &res).map(|s| s.extra);
        assert_eq!(
            with_res(
                json!({"path": "C.ppkx", "layers": ["p30/a.geojson", "p30/missing.geojson"]}),
                json!({"added": [{"item": "p30/a.geojson", "result": {}}]}),
            ),
            Some(json!({"layer": "p30/a.geojson"}))
        );
        assert_eq!(
            with_res(
                json!({"path": "C.ppkx", "layers": ["p30/a.geojson", "p30/b.geojson", "p30/a.geojson"]}),
                json!({"added": [{"item": "p30/a.geojson", "result": {}}, {"item": "p30/b.geojson", "result": {}}]}),
            ),
            Some(json!({"layer": "p30/b.geojson"}))
        );
        assert_eq!(
            with_res(
                json!({"path": "C.ppkx", "layers": ["p30/m.gpkg/roads", "p30/m.gpkg/rivers"]}),
                json!({"added": [{"item": "p30/m.gpkg", "layer": "roads", "result": {}}, {"item": "p30/m.gpkg", "layer": "rivers", "result": {}}]}),
            ),
            Some(json!({"layer": "p30/m.gpkg/rivers"}))
        );
    }

    #[test]
    fn commands_name_what_they_added() {
        let s =
            added_by("layer.addDatabase", &json!({"database": "postgres:host=h dbname=g password=pw", "password": "pw", "layer": "roads"}))
                .unwrap();
        let s = clean(s).unwrap();
        assert_eq!(s.address, "postgres:host=h dbname=g");
        assert_eq!(s.extra, json!({"layer": "roads"}));
        assert!(!serde_json::to_string(&s).unwrap().contains("pw"));
        // A MySQL address keeps its user, never its password (in the user part or the query).
        let s = added_by("layer.addDatabase", &json!({"database": "mysql://ana:p%40w#x@db:3306/gis?pass=pw2", "password": "pw"})).unwrap();
        let s = clean(s).unwrap();
        assert_eq!(s.address, "mysql://ana@db:3306/gis");
        assert!(!serde_json::to_string(&s).unwrap().contains("pw"));
        assert!(holds_secret(&json!({"database": "mariadb://ana:pw@db/gis"})));
        assert!(!holds_secret(&json!({"database": "mariadb://ana@db/gis"})));
        let s = added_by(
            "layer.addDatabase",
            &json!({"database": "mssql://ana:p%40w@db:1433/gis?password=pw2&encrypt=strict", "password": "pw"}),
        )
        .unwrap();
        let s = clean(s).unwrap();
        assert_eq!(s.address, "mssql://ana@db:1433/gis?encrypt=strict");
        assert!(!serde_json::to_string(&s).unwrap().contains("pw"));
        assert!(holds_secret(&json!({"database": "mssql://ana:pw@db/gis"})));
        assert!(!holds_secret(&json!({"database": "mssql://ana@db/gis"})));
        for key in ["pwd", "passwd", "token", "access_token", "client_secret"] {
            let params = json!({"database": format!("mssql://ana@db/gis?{key}=query-secret&encrypt=strict")});
            assert!(holds_secret(&params), "{key}");
            let saved = clean(added_by("layer.addDatabase", &params).unwrap()).unwrap();
            assert_eq!(saved.address, "mssql://ana@db/gis?encrypt=strict", "{key}");
            assert!(!serde_json::to_string(&saved).unwrap().contains("query-secret"), "{key}");
        }
        assert_eq!(
            added_by("service.add", &json!({"url": "https://h/wms", "layer": "a", "type": "wms"})).unwrap().extra,
            json!({"layer": "a", "type": "wms"})
        );
        let service = json!({"url": "https://h/collections/a/items", "name": "A", "service": true});
        assert_eq!(added_by("layer.addUrl", &service).unwrap().extra, json!({"service": "true"}));
        assert_eq!(clean(added_by("layer.addDownload", &service).unwrap()).unwrap().extra, json!({"service": "true"}));
        assert_eq!(added_by("layer.addUrl", &json!({"url": "https://h/a.geojson", "service": false})).unwrap().extra, Value::Null);
        let coverage = json!({"url": "https://h/wcs?REQUEST=GetCoverage", "coverage": true, "coverageCrs": "EPSG:2056"});
        let kept = clean(added_by("layer.addDownload", &coverage).unwrap()).unwrap();
        assert_eq!(kept.extra, json!({"coverage": "true", "coverageCrs": "EPSG:2056"}));
        assert!(kept.flag("coverage") && !kept.flag("service"));
        // A system without the coverage flag isn't one the address is read in.
        assert_eq!(added_by("layer.addUrl", &json!({"url": "https://h/a.tif", "coverageCrs": "EPSG:2056"})).unwrap().extra, Value::Null);
        assert!(added_by("layer.remove", &json!({})).is_none());
        assert!(added_by("layer.addData", &json!({})).is_none());
        assert!(library().iter().all(|(_, s)| clean(s.clone()).is_ok()));
    }
}
