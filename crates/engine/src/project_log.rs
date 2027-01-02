//! The session log (#797): what was run in a session ([`SessionLog`]), which commands go in and
//! what of them is kept. It is held in memory only: a saved or shared project carries none of it.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CmdResult, Session};

/// A redacted output projection. Never use it as executable parameters or approval identity.
pub struct LogCopy(Value);

impl LogCopy {
    /// Consumes the output-only wrapper for serialization.
    pub fn into_log_value(self) -> Value {
        self.0
    }
}

/// The session log's bounded, document-aware parameter policy, shared with the agent audit.
/// The source value is never mutated and remains the only input to execution and planning.
pub fn log_params(params: &Value) -> LogCopy {
    LogCopy(kept_params(params))
}

/// Cleans a structural command/tool identifier for display and audit output only.
/// The original identifier remains the sole input to lookup, execution and approval.
pub fn log_identifier(id: &str) -> String {
    let public = crate::roles::identifier(id, &mut crate::durable::Report::default());
    crate::durable::generated_text(public.as_deref().unwrap_or(id))
}

/// Now, in milliseconds since 1970 (UTC).
pub(crate) fn now_ms() -> u64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Whether command `id`, run by itself with `params`, goes into the log: one that changes the
/// project (automatic edits or an explicit `Edits` effect; a plugin's when its manifest asks for
/// the Edit permission), undo and redo, a save, the log's own clearing and switching, and a command whose
/// parameters name a file, folder, address or connection (an export), as the plugin permission
/// gate reads them. Reading and looking around (listing, describing, moving the view) is left
/// out: agents, scripts and plugins call those hundreds of times, and they would push the changes
/// out of the log.
pub(crate) fn is_logged(s: &Session, id: &str, params: &Value) -> bool {
    // Making or opening a project from text names no place: it is logged as the open from a file is.
    if matches!(
        id,
        "edit.undo"
            | "edit.redo"
            | "project.save"
            | "project.clearLog"
            | "project.logCommands"
            | "project.new"
            | "project.sample"
            | "project.openText"
            // Logged so a script made of the log has the checkpoint its restore names.
            | "project.checkpoint"
    ) {
        return true;
    }
    let mutates = if id.starts_with(rustgis_plugins::PREFIX) {
        rustgis_plugins::command(id).is_some_and(|c| c.mutates())
    } else {
        match s.registry.get(id) {
            Some(spec) => spec.changes_project(),
            None => return false,
        }
    };
    mutates || crate::cmd::items::names_place(params, crate::cmd::plugins::PLACE_KEYS, 0)
}

/// `params` as the log keeps them: response bodies (`answer`) and documents given as text
/// (maps, projects, capabilities, GeoJSON) as their sizes only, since they may hold secrets no
/// field-name redaction finds; the rest clipped (so a long script costs little), then without
/// secrets (as History's Copy as code takes them out). A secret cut short is still taken
/// out: what is left of it follows its name. Within [`LOG_PARAMS_BYTES`] of JSON in three tries,
/// each giving up more: texts at that bound and lists at their first [`LOG_LIST_ITEMS`]; then
/// texts at 512 characters; then the first keys with their short values only.
pub(crate) fn kept_params(params: &Value) -> Value {
    // Scrub active logins and S3 wrappers before clipping so a secret spanning LOG_PARAMS_BYTES
    // cannot leave a recognizable prefix behind.
    let v = redacted(&clip(&scrub_log_value(params, 0, true), LOG_PARAMS_BYTES, LOG_LIST_ITEMS, 0));
    if serde_json::to_vec(&v).map_or(0, |b| b.len()) <= LOG_PARAMS_BYTES {
        return v;
    }
    // Texts shorter; lists as they are (already cut, their "… N items in all" kept); responses
    // already given as their sizes.
    let clipped = clip(&v, 512, usize::MAX, 0);
    if serde_json::to_vec(&clipped).map_or(0, |b| b.len()) <= LOG_PARAMS_BYTES {
        return clipped;
    }
    // Still too large (many keys, long lists): its first keys with their short values only (a
    // number, a flag, a text of up to 64 characters with no brace), the rest as "…", as many as
    // fit within the bound. Nothing in it is cut JSON, so it reads back as it was written.
    let short = |v: &Value| match v {
        Value::String(t) if t.chars().nth(64).is_none() && !t.contains('{') => v.clone(),
        Value::Number(_) | Value::Bool(_) | Value::Null => v.clone(),
        _ => Value::String("…".into()),
    };
    match clipped {
        Value::Object(o) => {
            // Each key and value is short, but forty of them can still add up (escaped or
            // multi-byte text): each pair counts its bytes, a colon and a comma. Room is kept for
            // the note of how many keys there were, when some are left out.
            let mut room = LOG_PARAMS_BYTES.saturating_sub(2 + 48);
            let mut out = serde_json::Map::new();
            for (k, v) in o.iter().take(40) {
                let (k, v): (String, Value) = (k.chars().take(64).collect(), short(v));
                // Two keys alike in their first 64 characters: the first stays.
                if out.contains_key(&k) {
                    continue;
                }
                let size = serde_json::to_vec(&k)
                    .map_or(usize::MAX, |b| b.len())
                    .saturating_add(serde_json::to_vec(&v).map_or(usize::MAX, |b| b.len()))
                    .saturating_add(2);
                if size > room {
                    break;
                }
                room -= size;
                out.insert(k, v);
            }
            if out.len() < o.len() {
                out.insert("…".into(), Value::String(format!("{} keys in all", o.len())));
            }
            Value::Object(out)
        }
        other => short(&other),
    }
}

/// An error as the log keeps it: active logins and `rustgis-s3:` wrappers are scrubbed before
/// clipping to [`LOG_ERROR_CHARS`] so a secret spanning the clip boundary cannot leave a prefix
/// behind, then other secrets are removed.
fn kept_error(e: &str) -> String {
    // Only as much is scrubbed as the clip can keep, plus [`scrub_margin`], so a long error (a
    // server's page) costs little and a secret crossing the clip is still whole when matched.
    let keep = LOG_ERROR_CHARS.saturating_add(scrub_margin());
    let cut = e.chars().nth(keep).is_some();
    let e = if cut { scrub_log_text(&e.chars().take(keep).collect::<String>()) } else { scrub_log_text(e) };
    let e = if cut || e.chars().nth(LOG_ERROR_CHARS).is_some() {
        format!("{}…", e.chars().take(LOG_ERROR_CHARS).collect::<String>())
    } else {
        e
    };
    crate::cmd::history::redacted_text(&sql_secrets_removed(&e))
}

/// `v` without secrets: as History's Copy as code takes them out (`history::redacted`), and,
/// first, inside the JSON a text holds (a script's command lines: `s3.connect {"secret": …}`),
/// whose objects are redacted in place.
/// A bounded review's display projection, without the log's clipping. Never used for
/// execution, consent equality or provenance; the policy retains its private original.
pub(crate) fn review_params(v: &Value) -> Result<Value, String> {
    review_value(v, 0)
}

/// Projects bounded review data recursively, including JSON held inside nested script strings.
/// A card that cannot show its structure safely is refused; log/diagnostic clipping is separate.
fn review_value(v: &Value, depth: usize) -> Result<Value, String> {
    if depth > 32 {
        return Err("too deeply nested to show in full; ask for a smaller request".into());
    }
    Ok(match v {
        Value::Object(o) => {
            let mut out = serde_json::Map::new();
            for (key, value) in o {
                let sensitive =
                    rustgis_data::address::normalized_name(key).as_deref() != Some("key") && rustgis_data::address::log_sensitive(key);
                let Value::String(public_key) = review_value(&Value::String(key.clone()), depth + 1)? else {
                    return Err("a review field name must be text".into());
                };
                let value = if sensitive { Value::String(String::new()) } else { review_value(value, depth + 1)? };
                if out.insert(public_key, value).is_some() {
                    return Err("redacted field names cannot be distinguished; simplify the request".into());
                }
            }
            crate::cmd::history::redacted(&Value::Object(out))
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| review_value(v, depth + 1)).collect::<Result<_, _>>()?),
        Value::String(text) => {
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(at) = rest.find(['{', '[']) {
                let (before, from) = rest.split_at(at);
                out.push_str(before);
                let mut values = serde_json::Deserializer::from_str(from).into_iter::<Value>();
                match values.next() {
                    Some(Ok(value @ (Value::Object(_) | Value::Array(_)))) => {
                        let value = review_value(&value, depth + 1)?;
                        out.push_str(&value.to_string());
                        rest = from.get(values.byte_offset()..).unwrap_or("");
                    }
                    _ if from.get(1..).is_some_and(|r| r.trim_start().starts_with(['"', '\''])) || last_secret_name(from).is_some() => {
                        return Err("structured text cannot be safely shown in full; simplify the request".into());
                    }
                    _ => {
                        let first = from.chars().next().ok_or("empty structured text")?;
                        out.push(first);
                        rest = from.get(first.len_utf8()..).unwrap_or("");
                    }
                }
            }
            out.push_str(rest);
            Value::String(crate::cmd::history::redacted_parameter(&sql_secrets_removed(&out)))
        }
        other => other.clone(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum JournalPrivacy {
    Checked,
    Unchecked,
    Credential,
}

/// Check a bounded recovery payload without using the display log's clipping.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn journal_privacy(id: &str, params: &Value) -> JournalPrivacy {
    use JournalPrivacy::{Checked, Credential, Unchecked};
    let (changed, report) = crate::roles::command(id, params, 0);
    if changed.is_some() || redacted(params) != *params {
        return Credential;
    }
    fn xml_privacy(text: &str) -> JournalPrivacy {
        let text = text.trim_start_matches('\u{feff}').trim_start();
        if !text.starts_with('<') {
            return Checked;
        }
        // Use the same credential checks used for unchecked document text. Check
        // decoded XML too, so character references cannot hide credential names.
        let credential = |text: &str| crate::roles::holds_credential(&Value::String(text.into()));
        if credential(text) {
            return Credential;
        }
        let Ok(doc) = rustgis_data::xml::parse(text, Default::default()) else { return Unchecked };
        if doc.descendants().any(|node| node.text().is_some_and(credential) || node.attributes().any(|attr| credential(attr.value()))) {
            Credential
        } else {
            Checked
        }
    }
    // In-memory text uploads can be inspected after decoding. Binary data can hide secrets
    // from the shared text checks, so leave it to the recovery copy.
    fn encoded(value: &Value, upload: bool) -> JournalPrivacy {
        use base64::Engine as _;
        match value {
            Value::String(text) if upload || is_base64(text) => {
                let body = text.strip_prefix("data:").and_then(|r| r.split_once(";base64,")).map_or(text.as_str(), |(_, body)| body);
                let decoded =
                    base64::engine::general_purpose::STANDARD.decode(body.trim()).ok().and_then(|bytes| String::from_utf8(bytes).ok());
                let Some(decoded) = decoded.filter(|s| !s.contains('\0')) else { return Unchecked };
                let v = Value::String(decoded);
                if redacted(&v) != v { Credential } else { xml_privacy(v.as_str().unwrap_or_default()) }
            }
            Value::String(text) => xml_privacy(text),
            Value::Object(values) => values.iter().map(|(key, v)| encoded(v, upload && key == "data")).max().unwrap_or(Checked),
            Value::Array(values) => values.iter().map(|v| encoded(v, false)).max().unwrap_or(Checked),
            _ => Checked,
        }
    }
    let encoded = encoded(params, id == "layer.addDataBytes");
    encoded.max(if report.unchecked > 0 { Unchecked } else { Checked })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn private_fingerprint(input: &rustgis_data::provenance::Fingerprint) -> bool {
    [&input.path]
        .into_iter()
        .chain(input.incomplete.iter())
        .any(|v| crate::durable::generated_text(v) != *v || crate::cmd::history::redacted_parameter(v) != *v)
}

fn redacted(v: &Value) -> Value {
    scrub_log_value(&crate::cmd::history::redacted(&embedded_redacted(v, 0)), 0, false)
}

/// Removes active login values and runtime capability wrappers from strings and object keys
/// retained in log parameters. Containers nested to depth 8 or deeper are omitted rather than
/// serialized so JSON escaping cannot disguise an active credential.
fn scrub_log_text(t: &str) -> String {
    crate::render::rustgis_tiles::logins::scrub(&crate::sources::scrub_s3_wrappers(t))
}

/// The least room past a bound that a text is cut to before it is scrubbed, enough for a
/// capability wrapper's head; [`scrub_margin`] widens it to the longest active login.
const SCRUB_MARGIN: usize = 256;

/// Room past a bound that a text is cut to before it is scrubbed: at least as long as every
/// active login (a bearer token or API key has no length cap), so one that crosses the bound is
/// still whole when it is taken out.
fn scrub_margin() -> usize {
    SCRUB_MARGIN.max(crate::render::rustgis_tiles::logins::longest_redaction())
}

/// `v` with active logins and runtime capability wrappers taken out of its texts and field names
/// ([`scrub_log_text`]). An object two of whose field names come out alike is replaced as a
/// whole by a marker, so no parameter is dropped without a word.
///
/// `sized`, before [`clip`]: what it would keep as a size (a document, a file's contents, a
/// response) is given as that size here, from the text passed; a text is scrubbed only as far as
/// clip keeps it, plus [`SCRUB_MARGIN`]; and a list's items past [`LOG_LIST_ITEMS`] stand as
/// nulls, which keeps its count. So a large parameter is neither copied nor scanned whole.
/// Otherwise (after the clip, and for JSON read out of text, [`redacted`]) every text is scrubbed.
fn scrub_log_value(v: &Value, depth: usize, sized: bool) -> Value {
    match v {
        Value::String(t) if sized && is_document(t) => Value::String(format!("(a document of {} characters)", t.chars().count())),
        Value::String(t) if sized && is_base64(t) => Value::String(format!("(file contents of {} characters, base64)", t.len())),
        Value::String(t) if sized && t.chars().nth(LOG_PARAMS_BYTES + SCRUB_MARGIN).is_some() => {
            let keep = LOG_PARAMS_BYTES.saturating_add(scrub_margin());
            Value::String(scrub_log_text(&t.chars().take(keep).collect::<String>()))
        }
        Value::String(t) => Value::String(scrub_log_text(t)),
        Value::Array(a) if depth < 8 => Value::Array(
            a.iter()
                .enumerate()
                .map(|(i, x)| if sized && i >= LOG_LIST_ITEMS { Value::Null } else { scrub_log_value(x, depth + 1, sized) })
                .collect(),
        ),
        Value::Object(o) if depth < 8 => {
            let mut out = serde_json::Map::new();
            for (k, x) in o {
                // A field name clip cuts (past 200 characters) is scrubbed as far as it keeps it.
                let k = if sized && k.chars().nth(200 + SCRUB_MARGIN).is_some() {
                    scrub_log_text(&k.chars().take(200usize.saturating_add(scrub_margin())).collect::<String>())
                } else {
                    scrub_log_text(k)
                };
                let x = match x.as_str() {
                    Some(text) if sized && k == "answer" => Value::String(format!("(a response of {} characters)", text.chars().count())),
                    _ => scrub_log_value(x, depth + 1, sized),
                };
                if out.contains_key(&k) {
                    return Value::String("[omitted: field names alike once logins were taken out]".into());
                }
                out.insert(k, x);
            }
            Value::Object(out)
        }
        Value::Array(_) | Value::Object(_) => Value::String("[omitted: nested too deeply]".into()),
        other => other.clone(),
    }
}

/// A bounded log-only context check for a short key beside nested connection settings.
/// User data/documents do not make an ordinary join or lookup key a credential.
pub(crate) fn address_context(key: &str, v: &Value, depth: usize) -> bool {
    if depth >= 8 || matches!(key, "data" | "text" | "values" | "attributes" | "properties" | "features" | "geometry") {
        return false;
    }
    match v {
        Value::String(s) => {
            let s = s.trim_start();
            [
                "http://",
                "https://",
                "s3://",
                "rustgis-login:",
                "rustgis-anonymous:",
                "rustgis-s3:",
                "postgres:",
                "postgresql:",
                "pg:",
                "mysql:",
                "mariadb:",
                "mssql:",
                "pmtiles:",
                "cog:",
            ]
            .iter()
            .any(|prefix| s.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)))
        }
        Value::Array(values) => values.iter().take(LOG_LIST_ITEMS).any(|v| address_context("", v, depth + 1)),
        Value::Object(values) => values.iter().any(|(key, v)| address_context(key, v, depth + 1)),
        _ => false,
    }
}

/// Scrubs bounded nested log parameters and JSON embedded in text before the log retains them.
fn embedded_redacted(v: &Value, depth: usize) -> Value {
    match v {
        Value::String(t) => {
            let t = if t.contains('{') { json_in_text_redacted(t) } else { t.clone() };
            Value::String(crate::sources::scrub_s3_wrappers(&sql_secrets_removed(&t)))
        }
        Value::Array(a) if depth < 8 => Value::Array(a.iter().map(|x| embedded_redacted(x, depth + 1)).collect()),
        Value::Object(o) if depth < 8 => {
            // The same-object login names the key parameter that "auth" would otherwise hide.
            let query_name = crate::cmd::history::query_login_name(o);
            Value::Object(
                o.iter()
                    .map(|(k, x)| {
                        // Preserve History's plain-key refinement; the log-only fields share diagnostics'
                        // canonical list.
                        let sensitive =
                            rustgis_data::address::normalized_name(k).as_deref() != Some("key") && rustgis_data::address::log_sensitive(k);
                        let value = if sensitive {
                            Value::String(String::new())
                        } else if k == "address"
                            && let (Some(name), Some(address)) = (query_name, x.as_str())
                        {
                            let address = crate::render::rustgis_tiles::logins::without_query_parameter(address, name);
                            embedded_redacted(&Value::String(address), depth + 1)
                        } else {
                            embedded_redacted(x, depth + 1)
                        };
                        (k.clone(), value)
                    })
                    .collect(),
            )
        }
        // Past eight levels, left out, as `clip` does: JSON read from a text wasn't clipped, and
        // what is that deep isn't looked at.
        Value::Array(_) | Value::Object(_) => Value::String("…".into()),
        other => other.clone(),
    }
}

/// JSON whose every object has each of its keys once, as its text is read: deserializing one with
/// a key written twice (at any depth) fails.
struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(UniqueKeys)
    }
}

impl<'de> serde::de::Visitor<'de> for UniqueKeys {
    type Value = UniqueKeys;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut items: A) -> Result<Self, A::Error> {
        while items.next_element::<UniqueKeys>()?.is_some() {}
        Ok(self)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut keys: A) -> Result<Self, A::Error> {
        let mut seen = std::collections::HashSet::new();
        while let Some(key) = keys.next_key::<String>()? {
            if !seen.insert(key) {
                return Err(serde::de::Error::custom("a key written twice"));
            }
            keys.next_value::<UniqueKeys>()?;
        }
        Ok(self)
    }
}

/// `t` with each JSON object it holds (from a `{` to where the object ends) redacted. Texts are
/// clipped before this, so trying each `{` stays cheap; the secret names are looked for once.
pub(crate) fn json_in_text_redacted(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let last_secret = last_secret_name(t);
    let mut rest = t;
    while let Some(at) = rest.find('{') {
        // Where this `{` is in `t`: a secret's name after it is one at a later offset.
        let brace = t.len() - rest.len() + at;
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let mut objects = serde_json::Deserializer::from_str(from).into_iter::<Value>();
        match objects.next() {
            Some(Ok(v @ Value::Object(_))) => {
                let end = objects.byte_offset();
                // Redacted by the log's own rule, as its parameters are. When that takes nothing
                // out, the object is kept as written: a script copied back from the log is the
                // one that ran, and its spacing doesn't make it partial. Not when a key is written
                // twice, though: the value read is the last one, but the text still holds the
                // first (a secret, perhaps, under an escaped name), so that object is written
                // out again from what was read.
                let kept = redacted(&v);
                let written = from.get(..end).unwrap_or("");
                if kept == v && serde_json::from_str::<UniqueKeys>(written).is_ok() {
                    out.push_str(written);
                } else {
                    out.push_str(&serde_json::to_string(&kept).unwrap_or_default());
                }
                rest = from.get(end..).unwrap_or("");
            }
            // Cut short by the clip, or an object that doesn't parse (a trailing comma, single
            // quotes) though a key starts it, or whose keys aren't quoted but one is a secret's
            // (`{secretAccessKey: …}`): what follows its `{` may hold a secret, so none of it
            // stays. Text such as `{name}` or `{x:.2f}` stays as it is.
            Some(Err(e))
                if e.is_eof()
                    || from.get(1..).is_some_and(|r| r.trim_start().starts_with(['"', '\'']))
                    || last_secret.is_some_and(|s| s > brace) =>
            {
                out.push('…');
                return out;
            }
            _ => {
                out.push('{');
                rest = from.get(1..).unwrap_or("");
            }
        }
    }
    out.push_str(rest);
    out
}

/// `t` with each SQL `CREATE … SECRET`'s options (`CREATE SECRET s3 (TYPE s3, KEY_ID 'a',
/// SECRET 'b')`, DuckDB's form, `OR REPLACE` and `PERSISTENT` too) as `(…)`: their values are
/// written as plain words, which no name or address form finds. With no `)`, the rest goes.
pub(crate) fn sql_secrets_removed(t: &str) -> String {
    // ASCII lowercase keeps every byte where it was.
    let lower = t.to_ascii_lowercase();
    let mut out = String::with_capacity(t.len());
    let mut from = 0;
    while let Some(at) = lower.get(from..).and_then(|r| r.find("create")).map(|i| i + from) {
        let after = at + "create".len();
        // `create` as a word of its own (not `recreate` or `created`).
        let word = lower.get(..at).and_then(|b| b.chars().next_back()).is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
            && lower.get(after..).is_some_and(|r| r.starts_with(char::is_whitespace));
        if !word {
            out.push_str(t.get(from..after).unwrap_or(""));
            from = after;
            continue;
        }
        // The statement's head, to its `(`: `create [or replace] [persistent] secret [name] (`.
        let Some(open) = lower.get(after..).and_then(|r| r.find(['(', ';'])).map(|i| i + after) else { break };
        let head = lower.get(after..open).unwrap_or("");
        // The object's kind comes first (`SECRET`, after `OR REPLACE`, `PERSISTENT` or
        // `TEMPORARY`): a table named `secret` isn't one.
        let kind = head.split_whitespace().find(|w| !matches!(*w, "or" | "replace" | "persistent" | "temporary" | "temp"));
        if !lower.get(open..).is_some_and(|r| r.starts_with('(')) || kind != Some("secret") {
            out.push_str(t.get(from..after).unwrap_or(""));
            from = after;
            continue;
        }
        out.push_str(t.get(from..open).unwrap_or(""));
        out.push_str("(…");
        // Its `)`, quotes and nested brackets aside.
        let (mut depth, mut quote, mut close) = (0usize, None, None);
        for (i, c) in t.get(open..).unwrap_or("").char_indices() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '(') => depth += 1,
                (None, ')') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        match close {
            Some(c) => {
                out.push(')');
                from = c + 1;
            }
            None => return out,
        }
    }
    out.push_str(t.get(from..).unwrap_or(""));
    out
}

/// Where in `t` the last secret's name (`credentials::secret_key`) written as a key, quoted or
/// not, before a `:` or `=` (`secretAccessKey: "…"`, `"token": …`, `token = …`) starts: one pass
/// over the text.
fn last_secret_name(t: &str) -> Option<usize> {
    let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut last = None;
    let mut rest = t;
    while let Some(at) = rest.find(name) {
        let from = rest.get(at..).unwrap_or("");
        let end = from.find(|c: char| !name(c)).unwrap_or(from.len());
        let (key, after) = from.split_at(end);
        let separator = after.trim_start_matches(['"', '\'']).trim_start();
        if separator.starts_with([':', '=']) && rustgis_data::source::credentials::secret_key(key) {
            last = Some(t.len() - from.len());
        }
        rest = after;
    }
    last
}

/// The longest text kept as it is that reads as a document (it starts with `{`, `[` or `<`).
const DOCUMENT_CHARS: usize = 200;

/// Whether `t`, past [`DOCUMENT_CHARS`], is a file's contents in base64 (`layer.addDataBytes`'s
/// `data`, or a `data:` address): only base64's characters after any `data:…;base64,` head. A
/// secret's name can't be seen in it, so none of it is kept.
fn is_base64(t: &str) -> bool {
    let body = t.strip_prefix("data:").and_then(|r| r.split_once(";base64,")).map_or(t, |(_, b)| b);
    body.len() > DOCUMENT_CHARS
        && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_' | b'\n' | b'\r'))
}

/// Whether `t` is a document given as text (a map, a project, GeoJSON), which [`clip`] keeps as
/// its size only. A byte-order mark before it is still a document's start.
fn is_document(t: &str) -> bool {
    t.trim_start_matches('\u{feff}').trim_start().starts_with(['{', '[', '<']) && t.chars().nth(DOCUMENT_CHARS).is_some()
}

/// `v` with each text cut to `chars` characters (a key to 200), a text that reads as a document
/// (JSON or XML past [`DOCUMENT_CHARS`]) or as a file's contents in base64 given as its size, and
/// each list cut to its first `items` (and how many there were); nesting past eight levels is left
/// out. A response (`answer`) is given as its size before this, by [`scrub_log_value`].
fn clip(v: &Value, chars: usize, items: usize, depth: usize) -> Value {
    match v {
        Value::String(t) if is_document(t) => Value::String(format!("(a document of {} characters)", t.chars().count())),
        Value::String(t) if is_base64(t) => Value::String(format!("(file contents of {} characters, base64)", t.len())),
        Value::String(t) if t.chars().nth(chars).is_some() => Value::String(format!("{}…", t.chars().take(chars).collect::<String>())),
        Value::Array(a) if depth < 8 => {
            let mut out: Vec<Value> = a.iter().take(items).map(|x| clip(x, chars, items, depth + 1)).collect();
            if a.len() > items {
                out.push(Value::String(format!("… {} items in all", a.len())));
            }
            Value::Array(out)
        }
        Value::Object(o) if depth < 8 => {
            // Two keys alike in their first 200 characters: the first stays, and how many were left
            // out is said. A key cut short may hide a secret's name past the cut (redaction reads
            // the names after this): its value goes.
            let mut out = serde_json::Map::new();
            let mut alike = 0usize;
            for (k, x) in o {
                let key: String = k.chars().take(200).collect();
                if out.contains_key(&key) {
                    alike = alike.saturating_add(1);
                    continue;
                }
                let value = if k.chars().nth(200).is_some() { Value::String("…".into()) } else { clip(x, chars, items, depth + 1) };
                out.insert(key, value);
            }
            if alike > 0 {
                out.insert(
                    "…".into(),
                    Value::String(format!("{alike} field(s) left out: their names were alike in their first 200 characters")),
                );
            }
            Value::Object(out)
        }
        Value::Array(_) | Value::Object(_) => Value::String("…".into()),
        other => other.clone(),
    }
}

/// The entry of command `id`, which started at `at` and took `took`; its error without secrets,
/// clipped to [`LOG_ERROR_CHARS`].
/// `partial`: its parameters aren't all as given ([`kept_and_partial`]). It is the entry of the
/// project given, its name as the log keeps it ([`kept_name`]) and its `Session::opened`: the one
/// open as the command ended (the one it opened, for one that opens a project), or for an export,
/// the one it started in.
pub(crate) fn entry(
    project: (String, u64),
    id: &str,
    params: Value,
    partial: bool,
    res: &CmdResult,
    at: u64,
    took: web_time::Duration,
) -> LogEntry {
    let error = res.as_ref().err().map(|e| kept_error(e));
    LogEntry {
        at,
        command: id.chars().take(200).collect(),
        params,
        ok: res.is_ok(),
        error,
        millis: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
        project: project.0,
        opened: project.1,
        seq: 0,
        history: None,
        restored: false,
        partial,
        plugin: None,
        rustgis_version: Some(env!("CARGO_PKG_VERSION").into()),
        inputs_omitted: 0,
        inputs: rustgis_data::provenance::current()
            .into_iter()
            .map(|mut input| {
                input.path = Session::redacted(&input.path).into_string();
                input
            })
            .collect(),
    }
}

/// A project's name as the log keeps it: cut at [`crate::cmd::MAX_NAME`] characters and a `…`, as
/// a name read from a file may be longer than one given to `project.rename`.
pub(crate) fn kept_name(name: &str) -> String {
    let max = crate::cmd::MAX_NAME;
    if name.chars().nth(max).is_some() { format!("{}…", name.chars().take(max).collect::<String>()) } else { name.to_string() }
}

/// `params` as the log keeps them ([`kept_params`]), and whether that is less than they were:
/// cut to fit or with secrets taken out, so they wouldn't run again as they ran.
pub(crate) fn kept_and_partial(params: &Value) -> (Value, bool) {
    let kept = kept_params(params);
    let partial = kept != *params;
    (kept, partial)
}

/// What the entry of a project's open says of a file its rasters read after the project showed,
/// until the read lands ([`Session::apply_landed_open_inputs`]).
pub(crate) const OPEN_READ_MARK: &str = "read after the project showed: not listed";

/// The reason a read gives when another project is opened before it lands.
pub(crate) const OPEN_READ_REPLACED: &str = "another project was opened first";

/// Most characters of a read's failure that the mark of its entry keeps.
const MARK_REASON_CHARS: usize = 200;

/// Formats [`OPEN_READ_MARK`] with a bounded failure reason in parentheses.
pub(crate) fn open_read_failed_mark(why: &str) -> String {
    format!("{OPEN_READ_MARK} ({})", why.chars().take(MARK_REASON_CHARS).collect::<String>())
}

/// Most entries the log keeps; past it, the oldest go first.
pub const LOG_LIMIT: usize = 10_000;
/// The most entries of plugins' commands the log keeps, their oldest going first past it: a
/// plugin run many times can't push the user's own entries out of the log.
pub const LOG_PLUGIN_LIMIT: usize = 1_000;
/// Most bytes of JSON an entry's parameters keep (a long text is cut, a long list keeps its first
/// [`LOG_LIST_ITEMS`]), and most characters of its error.
pub const LOG_PARAMS_BYTES: usize = 4096;
pub const LOG_LIST_ITEMS: usize = 100;
pub const LOG_ERROR_CHARS: usize = 500;

/// How a session script follows a multi-file drop across Undo and Redo. State
/// numbers identify a change even after Undo and a different edit at the same depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LogHistory {
    /// A change that takes one step when replayed.
    Edit,
    /// One more file joined the preceding Undo step.
    JoinedFile { before: u64, after: u64 },
    /// The state undone or redone.
    Move(u64),
}

/// One command run in the session: when it started (UTC, milliseconds since 1970), its id, its
/// parameters (secrets taken out, large values clipped), whether it succeeded, its error, how
/// long it took, and the project it ran in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: u64,
    pub command: String,
    #[serde(default)]
    pub params: serde_json::Value,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub millis: u64,
    /// The name of the project open when it ran (the one it opened, for a command that opens one).
    #[serde(default)]
    pub project: String,
    /// Which of the session's projects that was ([`Session::opened`]), so two of the same name
    /// (two new ones, both "Untitled") are told apart. The session's own: not saved with the log.
    #[serde(skip)]
    pub opened: u64,
    /// Which push of the session's log this was (the log gives it; a joined entry keeps its
    /// first's), so one entry's notice is told from another's. The session's own: not saved.
    #[serde(skip)]
    pub seq: u64,
    /// Only the live session can match its state numbers to its history.
    #[serde(skip)]
    pub history: Option<LogHistory>,
    /// It restored a checkpoint as it ran, itself or in a step of its own (a script's line, a
    /// task's step): what a task held then can't be told from the project later. The session's
    /// own: not saved.
    #[serde(skip)]
    pub restored: bool,
    /// Its parameters aren't all as given (cut to fit, or with secrets taken out): copied, they
    /// wouldn't run as they ran.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// The plugin whose session program asked for it between its commands: it counts with the
    /// plugins' commands toward [`LOG_PLUGIN_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// RustGIS that executed this entry; absent in older exported logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rustgis_version: Option<String>,
    /// Observed local file reads, never output paths inferred from parameters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<rustgis_data::provenance::Fingerprint>,
    /// Input fingerprints left out past [`LOG_LIST_ITEMS`]; absent in older exported logs.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub inputs_omitted: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl LogEntry {
    /// Keeps whole fingerprints, counting those cut rather than shortening their identities. The
    /// marks saying a list is incomplete there ([`Fingerprint::incomplete`]) are kept first, in
    /// their place: cut, the list would look complete.
    ///
    /// [`Fingerprint::incomplete`]: rustgis_data::provenance::Fingerprint::incomplete
    fn bound_inputs(&mut self) {
        self.bound_inputs_into(None);
    }

    /// Bounds `self.inputs` to [`LOG_LIST_ITEMS`] (keeping incomplete marks first) and, when `cut`
    /// is provided, moves any non-mark fingerprints evicted past the limit into `cut`.
    fn bound_inputs_into(&mut self, mut cut: Option<&mut Vec<rustgis_data::provenance::Fingerprint>>) {
        let omitted = self.inputs.len().saturating_sub(LOG_LIST_ITEMS);
        if omitted > 0 {
            let marks = self.inputs.iter().filter(|i| i.incomplete.is_some()).count().min(LOG_LIST_ITEMS);
            let mut others = LOG_LIST_ITEMS - marks;
            let mut kept_marks = marks;
            let mut kept = Vec::with_capacity(LOG_LIST_ITEMS);
            for item in self.inputs.drain(..) {
                if item.incomplete.is_some() && kept_marks > 0 {
                    kept_marks -= 1;
                    kept.push(item);
                } else if item.incomplete.is_none() && others > 0 {
                    others -= 1;
                    kept.push(item);
                } else if item.incomplete.is_none()
                    && let Some(evicted) = cut.as_deref_mut()
                {
                    evicted.push(item);
                }
            }
            self.inputs = kept;
        }
        self.inputs.truncate(LOG_LIST_ITEMS);
        self.inputs_omitted = self.inputs_omitted.saturating_add(u64::try_from(omitted).unwrap_or(u64::MAX));
    }

    /// Its parameters as one line of JSON: none for no parameters.
    pub fn params_text(&self) -> String {
        match &self.params {
            Value::Null => String::new(),
            Value::Object(m) if m.is_empty() => String::new(),
            p => p.to_string(),
        }
    }

    /// A Script pane line for it: its command and parameters, as History's Copy as Command writes
    /// one. Undo and redo alone: what the log keeps of them is the step's label, not a parameter.
    pub fn script_line(&self) -> String {
        let params = self.params_text();
        if params.is_empty() || matches!(self.command.as_str(), "edit.undo" | "edit.redo") {
            self.command.clone()
        } else {
            format!("{} {params}", self.command)
        }
    }

    /// When it started, as `2026-10-30 14:05:09` (UTC).
    pub fn time_utc(&self) -> String {
        let (date, time) = rustgis_map::graphics::civil(self.at / 1000);
        format!("{date} {time}:{:02}", (self.at / 1000) % 60)
    }
}

/// The session's log (#797): one entry for each command run in the session, from any front end
/// and in whatever project was open, oldest first. It sits outside the project and its undo
/// history: undoing a command doesn't take its entry back, and saving, sharing or packaging a
/// project carries none of it. It lasts until RustGIS closes, or until it is cleared.
#[derive(Debug, Default)]
pub struct SessionLog {
    /// Logging turned off (`project.logCommands`); on by default.
    off: bool,
    /// Oldest first; the oldest go first past [`LOG_LIMIT`], without moving the rest.
    entries: std::collections::VecDeque<LogEntry>,
    /// How many of `entries` are plugins' commands', kept in step with them so a push doesn't
    /// count them.
    plugin_entries: usize,
    /// Counts each change to `entries` (an entry added, the log cleared), so a view of it knows
    /// when to read it again ([`SessionLog::changes`]).
    changes: u64,
    /// How many entries were dropped since the log was last cleared, so a view or a saved file
    /// can say so ([`SessionLog::dropped_said`]): the oldest, past [`LOG_LIMIT`], and older plugin
    /// commands' (newer than some of the user's still kept), past [`LOG_PLUGIN_LIMIT`].
    dropped: u64,
    dropped_plugin: u64,
    /// Each entry's single omission notice, if already said: the entry's [`LogEntry::seq`], with
    /// the notice's absolute mark and diagnostics record id (when published). The newest few are
    /// kept: an entry that omits fingerprints again (a step joined to it, a raster landing in an
    /// open's entry) updates its notice and diagnostics record.
    input_notices: Vec<(u64, u64, Option<u64>)>,
    /// How many entries were pushed, for [`LogEntry::seq`].
    pushes: u64,
    /// How many times logging was turned off since the log was last cleared (one when it was off
    /// then), however it was turned off: a script's line leaves no entry of its own.
    turned_off: u64,
}

/// Most entries' omission notices the log remembers to update ([`SessionLog::input_notices`]).
const INPUT_NOTICES_KEPT: usize = 32;

impl SessionLog {
    pub fn on(&self) -> bool {
        !self.off
    }

    pub fn set_on(&mut self, on: bool) {
        if !on && !self.off {
            self.turned_off = self.turned_off.saturating_add(1);
        }
        self.off = !on;
    }

    /// How many times logging was turned off since the log was last cleared, counting once when
    /// it was off then: what ran while it was off isn't in it.
    pub fn turned_off(&self) -> u64 {
        self.turned_off
    }

    /// Adds `e` when logging is on, the oldest entries dropped past [`LOG_LIMIT`], and a plugin's
    /// command's past [`LOG_PLUGIN_LIMIT`] the oldest of those; turning the log off
    /// (`project.logCommands`), and clearing it while off, are recorded too, so the log says why
    /// it stops or is empty.
    pub fn push(&mut self, mut e: LogEntry) {
        if self.off && !matches!(e.command.as_str(), "project.logCommands" | "project.clearLog") {
            return;
        }
        e.bound_inputs();
        let plugin = |e: &LogEntry| e.command.starts_with(rustgis_plugins::PREFIX) || e.plugin.is_some();
        if plugin(&e)
            && self.plugin_entries >= LOG_PLUGIN_LIMIT
            && let Some(oldest) = self.entries.iter().position(plugin)
        {
            self.entries.remove(oldest);
            self.plugin_entries = self.plugin_entries.saturating_sub(1);
            self.dropped_plugin = self.dropped_plugin.saturating_add(1);
        }
        if plugin(&e) {
            self.plugin_entries += 1;
        }
        e.seq = self.pushes;
        self.pushes = self.pushes.wrapping_add(1);
        self.changes = self.changes.wrapping_add(1);
        self.entries.push_back(e);
        while self.entries.len() > LOG_LIMIT {
            if self.entries.pop_front().is_some_and(|x| plugin(&x)) {
                self.plugin_entries = self.plugin_entries.saturating_sub(1);
            }
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Adds `e` as part of the last entry when that is the same command, run well: a step merged
    /// into the last undo step ([`crate::Session::merge_undo`]). The entry keeps when the first
    /// started, takes the last one's parameters, and adds up how long they took.
    pub fn join_last(&mut self, mut e: LogEntry) {
        // A session plugin's entry between the steps isn't the user's step to join.
        if let Some(last) = self.entries.back_mut().filter(|l| l.ok && l.command == e.command && l.plugin == e.plugin) {
            e.inputs.extend(last.inputs.iter().cloned());
            e.inputs.sort();
            e.inputs.dedup();
            e.inputs_omitted = e.inputs_omitted.saturating_add(last.inputs_omitted);
            e.bound_inputs();
            e.at = last.at;
            e.seq = last.seq;
            e.restored |= last.restored;
            // A repeat that changes nothing leaves the step the earlier ones made.
            e.history = e.history.or(last.history);
            e.millis = last.millis.saturating_add(e.millis);
            *last = e;
            // The newest entry changed: a view of the log reads it again.
            self.changes = self.changes.wrapping_add(1);
            return;
        }
        self.push(e);
    }

    /// Completes the entry whose [`LogEntry::seq`] is `seq` (a project's open, whose rasters were
    /// read after it showed) for the file at `path` (as the entry names it): what one read of it
    /// landed with is listed as any input, and the file's mark `OPEN_READ_MARK` goes once every read
    /// of it has (`finished`) and none failed (`failed`: a read of it that did keeps the mark, and
    /// `why`, this read's own failure, is said on it). The mark may have been cut by the limit
    /// ([`LogEntry::bound_inputs`] keeps marks first, but only so many): then it was counted in
    /// `inputs_omitted`, and goes from that count instead. Nothing changes, and `false` is given,
    /// when the entry is gone (cleared, dropped past the limit) or failed. The fingerprints are as
    /// the log keeps them (paths redacted).
    #[cfg(test)]
    pub(crate) fn amend_open_inputs(&mut self, seq: u64, path: &str, landing: Landing) -> bool {
        self.amend_open_inputs_into(seq, path, landing, None)
    }

    /// Like [`Self::amend_open_inputs`], moving any non-mark fingerprints evicted past
    /// [`LOG_LIST_ITEMS`] into `cut`.
    pub(crate) fn amend_open_inputs_into(
        &mut self,
        seq: u64,
        path: &str,
        landing: Landing,
        cut: Option<&mut Vec<rustgis_data::provenance::Fingerprint>>,
    ) -> bool {
        let Some(at) = self.index_of_seq(seq) else { return false };
        let Some(entry) = self.entries.get_mut(at).filter(|e| e.ok) else { return false };
        let before = (entry.inputs.clone(), entry.inputs_omitted);
        let plain = entry.inputs.iter().position(|i| i.path == path && i.incomplete.as_deref() == Some(OPEN_READ_MARK));
        let marked = plain.or_else(|| {
            entry.inputs.iter().position(|i| i.path == path && i.incomplete.as_deref().is_some_and(|m| m.starts_with(OPEN_READ_MARK)))
        });
        match (&landing.why, plain, marked) {
            (Some(why), _, Some(mark_at)) => {
                let said = open_read_failed_mark(why);
                if let Some(input) = entry.inputs.get_mut(mark_at) {
                    input.incomplete = Some(said);
                }
            }
            (None, Some(mark_at), _) if landing.finished && !landing.failed => {
                entry.inputs.remove(mark_at);
            }
            // No plain mark in the list, though the read was noted from the open's capture, which
            // put one in it: the limit cut it, and it was counted in `inputs_omitted`, which its
            // file's landing takes it out of.
            (None, None, _) if landing.finished && !landing.failed => {
                entry.inputs_omitted = entry.inputs_omitted.saturating_sub(1);
            }
            _ => {}
        }
        entry.inputs.extend(landing.prints);
        entry.inputs.sort();
        entry.inputs.dedup();
        entry.bound_inputs_into(cut);
        if (&entry.inputs, entry.inputs_omitted) != (&before.0, before.1) {
            self.changes = self.changes.wrapping_add(1);
        }
        true
    }

    /// The file at `path`, marked as one the open entry `seq` didn't read, is waited for again
    /// (Undo brought its layer back): its mark says only that, until its read lands.
    fn await_open_input(&mut self, seq: u64, path: &str) {
        let Some(entry) = self.index_of_seq(seq).and_then(|at| self.entries.get_mut(at)).filter(|e| e.ok) else { return };
        let failed = |i: &&mut rustgis_data::provenance::Fingerprint| {
            i.path == path && i.incomplete.as_deref().is_some_and(|m| m != OPEN_READ_MARK && m.starts_with(OPEN_READ_MARK))
        };
        if let Some(input) = entry.inputs.iter_mut().find(failed) {
            input.incomplete = Some(OPEN_READ_MARK.to_string());
            entry.inputs.sort();
            self.changes = self.changes.wrapping_add(1);
        }
    }

    /// Where the entry with this [`LogEntry::seq`] is, if the log still holds it: the sequence
    /// numbers rise from the oldest entry to the newest.
    fn index_of_seq(&self, seq: u64) -> Option<usize> {
        let at = self.entries.partition_point(|e| e.seq < seq);
        self.entries.get(at).filter(|e| e.seq == seq).map(|_| at)
    }

    fn entry_with_seq(&self, seq: u64) -> Option<&LogEntry> {
        self.index_of_seq(seq).and_then(|at| self.entries.get(at))
    }

    /// The entries, oldest first.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &LogEntry> {
        self.entries.iter()
    }

    /// The last `limit` entries that `keep` keeps, oldest first, with how many it keeps and how
    /// many there are: only those are copied.
    pub fn select(&self, keep: impl Fn(&LogEntry) -> bool, limit: usize) -> (Vec<LogEntry>, usize, usize) {
        let matching: Vec<&LogEntry> = self.entries.iter().filter(|e| keep(e)).collect();
        let tail = matching.get(matching.len().saturating_sub(limit)..).unwrap_or_default().iter().map(|e| (*e).clone()).collect();
        (tail, matching.len(), self.entries.len())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// How many times the entries have changed (one added, the log cleared): the same number
    /// means the same entries.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// How many entries were dropped past the log's limits since it was last cleared.
    pub fn dropped(&self) -> u64 {
        self.dropped.saturating_add(self.dropped_plugin)
    }

    /// What was dropped past the log's limits since it was last cleared, by kind, as the pane, an
    /// export and a download say it; `None` when nothing was.
    pub fn dropped_said(&self) -> Option<String> {
        let mut said = Vec::new();
        if self.dropped > 0 {
            said.push(format!("{} oldest entries were dropped past the log's limit of {LOG_LIMIT}", self.dropped));
        }
        if self.dropped_plugin > 0 {
            said.push(format!(
                "{} older plugin command entries were dropped past the {LOG_PLUGIN_LIMIT} kept for plugins",
                self.dropped_plugin
            ));
        }
        (!said.is_empty()).then(|| said.join("; "))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Writes the log to `w`, oldest first: as CSV (`csv`: a header, then one row an entry, a
    /// readable UTC time first and the parameters as a JSON column) or as JSON Lines (one entry a
    /// line). Entry by entry, so a long log isn't held as text first.
    pub fn write(&self, w: &mut dyn std::io::Write, csv: bool) -> std::io::Result<()> {
        if csv {
            w.write_all(b"time_utc,at,command,ok,millis,error,params,plugin,project,rustgis_version,inputs,inputs_omitted\n")?;
        }
        self.entries.iter().try_for_each(|e| write_entry(w, e, csv))
    }

    /// Empties the log; how many entries it had.
    pub fn clear(&mut self) -> usize {
        self.input_notices.clear();
        self.plugin_entries = 0;
        self.dropped = 0;
        self.dropped_plugin = 0;
        self.turned_off = u64::from(self.off);
        self.changes = self.changes.wrapping_add(1);
        std::mem::take(&mut self.entries).len()
    }
}

/// A CSV cell: quoted, and kept from being read as a formula where it starts as one does (`=`,
/// `+`, `-`, `@`, or a tab or carriage return before them), as spreadsheets would.
fn csv_cell(t: &str) -> String {
    let lead = if t.starts_with(['=', '+', '-', '@', '\t', '\r']) { "'" } else { "" };
    format!("\"{lead}{}\"", t.replace('"', "\"\""))
}

/// Entry `e` as a CSV row (`csv`) or a JSON line, written to `w`.
fn write_entry(w: &mut dyn std::io::Write, e: &LogEntry, csv: bool) -> std::io::Result<()> {
    if csv {
        writeln!(
            w,
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            e.time_utc(),
            e.at,
            csv_cell(&e.command),
            e.ok,
            e.millis,
            csv_cell(e.error.as_deref().unwrap_or("")),
            csv_cell(&e.params.to_string()),
            csv_cell(e.plugin.as_deref().unwrap_or("")),
            csv_cell(&e.project),
            csv_cell(e.rustgis_version.as_deref().unwrap_or("")),
            csv_cell(&serde_json::to_string(&e.inputs).map_err(std::io::Error::other)?),
            e.inputs_omitted
        )
    } else {
        serde_json::to_writer(&mut *w, e).map_err(std::io::Error::other)?;
        w.write_all(b"\n")
    }
}

/// What one raster read of a project's open landed with, for the open's log entry
/// ([`SessionLog::amend_open_inputs`]).
pub(crate) struct Landing {
    pub(crate) prints: Vec<rustgis_data::provenance::Fingerprint>,
    /// Why this read didn't land, if it didn't.
    pub(crate) why: Option<String>,
    /// Every read of the file has landed.
    pub(crate) finished: bool,
    /// One read of the file didn't land (this or an earlier one).
    pub(crate) failed: bool,
}

/// A raster a project's open read after the project showed, landed: what it observed, or why it
/// didn't land, for the open's log entry ([`Session::apply_landed_open_inputs`]).
pub(crate) struct LandedOpenInput {
    opened: u64,
    read_id: u64,
    path: String,
    landed: Result<Vec<rustgis_data::provenance::Fingerprint>, String>,
    /// Frames that looked for its entry and found none.
    misses: u8,
}

impl LandedOpenInput {
    pub(crate) fn new(opened: u64, read_id: u64, path: String, landed: Result<Vec<rustgis_data::provenance::Fingerprint>, String>) -> Self {
        Self { opened, read_id, path, landed, misses: 0 }
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

/// The reads of one file that a project's open started and left to land: kept apart from the
/// entry's list of inputs, which the limit cuts, and one for each file however many layers read it.
pub(crate) struct OpenRead {
    /// Distinct reads of this file still to land (by [`rustgis_map::raster::RasterLayer::read_inputs_id`]):
    /// copies of the same layer (a duplicated map, a clipboard paste) share one id and consume it once.
    outstanding: std::collections::BTreeSet<u64>,
    /// Those that didn't land.
    failed: std::collections::BTreeSet<u64>,
    /// The log entry of the open, once it is written ([`LogEntry::seq`]).
    entry: Option<u64>,
}

/// A read still to land whose layer left the map ([`Session::settle_replaced_raster`]): noted again
/// should Undo bring the layer back ([`Session::follow_open_reads`]).
pub(crate) struct LeftOpenRead {
    opened: u64,
    read_id: u64,
    path: String,
    /// The other reads of its file that hadn't landed for good.
    failed: std::collections::BTreeSet<u64>,
    entry: u64,
}

/// A file as the log names it: absolute, and as redacted as an entry's inputs are.
fn logged_path(path: &str) -> String {
    Session::redacted(&std::path::absolute(path).map_or_else(|_| path.to_string(), |a| a.display().to_string())).into_string()
}

impl Session {
    /// Notes the reads of the project just opened that will land after it showed, one for each
    /// layer, to be added to its log entry as they land. Only when its entry will be written: the
    /// log is on.
    pub(crate) fn note_open_reads(&mut self) {
        let opened = self.opened;
        // What an earlier project of this number left (a command that opened one was rolled back,
        // and the number is used again) is not this one's.
        self.forget_open_reads(opened);
        if !self.log.on() {
            return;
        }
        for rl in self.project.maps.iter().flat_map(|m| m.layers.iter()).filter_map(|l| l.raster.as_ref()) {
            if let (Some(id), Some(path)) = (rl.read_inputs_id(), rl.path.as_deref()) {
                self.open_reads
                    .entry((opened, logged_path(path)))
                    .or_insert_with(|| OpenRead { outstanding: Default::default(), failed: Default::default(), entry: None })
                    .outstanding
                    .insert(id);
            }
        }
    }

    /// Lets go of the reads noted for the project opened as `opened`: the project is replaced.
    pub(crate) fn forget_open_reads(&mut self, opened: u64) {
        self.open_reads.retain(|(o, _), _| *o != opened);
        self.left_open_reads.retain(|left| left.opened != opened);
        self.open_read_seen.remove(&opened);
        self.landed_open_inputs.retain(|item| item.opened != opened);
    }

    /// Lets go of the reads noted for projects opened after the one numbered `opened`: a command
    /// that opened them failed, and is rolled back to that one.
    pub(crate) fn forget_open_reads_after(&mut self, opened: u64) {
        self.open_reads.retain(|(o, _), _| *o <= opened);
        self.left_open_reads.retain(|left| left.opened <= opened);
        self.open_read_seen.retain(|o, _| *o <= opened);
        self.landed_open_inputs.retain(|item| item.opened <= opened);
    }

    /// Settles an outgoing raster layer's landed or pending deferred open-read inputs when it is
    /// replaced in place (e.g. via `relinked` during Reload Data or Repair Data Source) or removed
    /// from the map, so the original open's log mark records why it did not land (#4872). Skips
    /// abandonment if another raster (e.g. from a duplicated map) still holds the same read id.
    pub(crate) fn settle_replaced_raster(&mut self, mut old: rustgis_map::RasterLayer, why: &str) {
        let Some(path) = old.path.clone() else { return };
        if let Some((read_id, landed)) = old.take_landed_inputs() {
            self.landed_open_inputs.push(LandedOpenInput::new(self.opened, read_id, path, landed));
            self.apply_landed_open_inputs(false);
        } else if let Some(read_id) = old.abandon_read_inputs() {
            self.leave_open_read(read_id, path, why);
        }
    }

    /// Settles the read `read_id` of the raster at `path`, still to land when its layer left the
    /// map, with `why`, unless another raster of the project still holds it.
    fn leave_open_read(&mut self, read_id: u64, path: String, why: &str) {
        let mut rasters = self.project.maps.iter().flat_map(|m| m.layers.iter()).filter_map(|l| l.raster.as_ref());
        if rasters.any(|r| r.read_inputs_id() == Some(read_id)) {
            return;
        }
        let logged = logged_path(&path);
        if let Some(read) = self.open_reads.get(&(self.opened, logged.clone()))
            && read.outstanding.contains(&read_id)
            && let Some(entry) = read.entry
        {
            self.left_open_reads.push(LeftOpenRead { opened: self.opened, read_id, path: logged, failed: read.failed.clone(), entry });
        }
        self.landed_open_inputs.push(LandedOpenInput::new(self.opened, read_id, path, Err(why.to_string())));
        self.apply_landed_open_inputs(false);
    }

    /// After Undo, Redo or a rollback swaps the project (`before` is the one swapped out): the read
    /// still to land of a raster it brought back is waited for again by the open's log entry, and
    /// that of one it took away is settled as a removed layer's is.
    pub(crate) fn follow_open_reads(&mut self, before: &crate::Project) {
        if self.open_reads.is_empty() && self.left_open_reads.is_empty() {
            return;
        }
        let pending = |project: &crate::Project| -> std::collections::BTreeMap<u64, String> {
            let rasters = project.maps.iter().flat_map(|m| m.layers.iter()).filter_map(|l| l.raster.as_ref());
            rasters.filter_map(|r| Some((r.read_inputs_id()?, r.path.clone()?))).collect()
        };
        let now = pending(&self.project);
        // Those brought back no longer count as failed, in the reads still set aside either.
        let back: std::collections::BTreeSet<u64> =
            self.left_open_reads.iter().filter(|l| l.opened == self.opened && now.contains_key(&l.read_id)).map(|l| l.read_id).collect();
        for left in &mut self.left_open_reads {
            left.failed.retain(|id| !back.contains(id));
        }
        for left in std::mem::take(&mut self.left_open_reads) {
            if left.opened != self.opened || !now.contains_key(&left.read_id) {
                self.left_open_reads.push(left);
                continue;
            }
            let LeftOpenRead { opened, read_id, path, failed, entry } = left;
            let read = self.open_reads.entry((opened, path.clone())).or_insert_with(|| OpenRead {
                outstanding: Default::default(),
                failed,
                entry: Some(entry),
            });
            read.outstanding.insert(read_id);
            read.failed.remove(&read_id);
            if read.failed.is_empty() {
                self.log.await_open_input(entry, &path);
            }
        }
        for (read_id, path) in pending(before) {
            if !now.contains_key(&read_id) {
                self.leave_open_read(read_id, path, "removed before it landed");
            }
        }
    }

    /// Whether any deferred open reads are still pending for open generation `opened`.
    fn has_open_reads_for(&self, opened: u64) -> bool {
        self.open_reads.range((opened, String::new())..).next().is_some_and(|((o, _), _)| *o == opened)
    }

    /// Drops the evicted-input deduplication set for `opened` once no deferred reads remain for it.
    fn release_open_read_seen(&mut self, opened: u64) {
        if !self.has_open_reads_for(opened) {
            self.open_read_seen.remove(&opened);
        }
    }

    /// Applies the abandoned reads of replaced project `opened` to its log entry and forgets its
    /// pending registrations.
    pub(crate) fn finalize_abandoned_open_reads(&mut self, opened: u64, gone: Vec<LandedOpenInput>) {
        self.landed_open_inputs.extend(gone);
        self.apply_landed_open_inputs(false);
        self.forget_open_reads(opened);
    }

    /// Adds what the rasters of a project's open observed as they landed to that open's log entry,
    /// as a background export's or tool's work is recorded when it finishes: a file whose read
    /// landed is listed as any input, and one whose read failed, was cancelled or was stopped by
    /// another open keeps its mark, with why. The window never waits for it: the reader's thread
    /// only fills a list. With logging turned off it does nothing, as no entry is added: what the
    /// log holds stays as it is. One whose entry isn't there yet (the open's command is still
    /// running: its pixels may land inside it) stays; one whose entry isn't there for a second look
    /// of a frame (`frame`: the log was cleared, or dropped it) is let go.
    pub(crate) fn apply_landed_open_inputs(&mut self, frame: bool) {
        if !self.log.on() {
            self.landed_open_inputs.clear();
            self.open_reads.clear();
            self.left_open_reads.clear();
            self.open_read_seen.clear();
            return;
        }
        for mut item in std::mem::take(&mut self.landed_open_inputs) {
            let key = (item.opened, logged_path(&item.path));
            let Some(read) = self.open_reads.get_mut(&key) else { continue };
            if !read.outstanding.contains(&item.read_id) {
                continue;
            }
            let Some(seq) = read.entry else {
                item.misses = item.misses.saturating_add(u8::from(frame));
                if item.misses < 2 {
                    self.landed_open_inputs.push(item);
                } else {
                    read.outstanding.remove(&item.read_id);
                    if read.outstanding.is_empty() {
                        self.open_reads.remove(&key);
                        self.release_open_read_seen(item.opened);
                    }
                }
                continue;
            };
            read.outstanding.remove(&item.read_id);
            let (mut prints, why) = match item.landed {
                Ok(prints) if prints.is_empty() => (Vec::new(), Some("no input file was recorded".to_string())),
                Ok(prints) => (
                    prints
                        .into_iter()
                        .map(|mut print| {
                            print.path = Session::redacted(&print.path).into_string();
                            print
                        })
                        .collect(),
                    None,
                ),
                Err(why) => (Vec::new(), Some(Session::redacted(&why).into_string())),
            };
            if why.is_some() {
                read.failed.insert(item.read_id);
                // Kept with the file's reads set aside too: one brought back finds it failed.
                for left in self.left_open_reads.iter_mut().filter(|l| l.opened == item.opened && l.path == key.1) {
                    left.failed.insert(item.read_id);
                }
            }
            let landing_finished = read.outstanding.is_empty();
            let landing_failed = !read.failed.is_empty();
            // Skip observations already evicted past the 100-item limit in an earlier step of this
            // open generation (including shared sidecars such as `.wld` read by distinct rasters)
            // so `inputs_omitted` counts each distinct file once (#4872).
            if let Some(seen) = self.open_read_seen.get(&item.opened) {
                prints.retain(|print| !seen.contains(print));
            }
            let landing = Landing { prints, why, finished: landing_finished, failed: landing_failed };
            let omitted = self.log.entry_with_seq(seq).map_or(0, |e| e.inputs_omitted);
            let mut cut = Vec::new();
            let found = self.log.amend_open_inputs_into(seq, &key.1, landing, Some(&mut cut));
            if landing_finished || !found {
                self.open_reads.remove(&key);
                self.release_open_read_seen(item.opened);
            }
            if !cut.is_empty() && self.has_open_reads_for(item.opened) {
                self.open_read_seen.entry(item.opened).or_default().extend(cut);
            }
            if found
                && let Some(index) = self.log.index_of_seq(seq)
                && self.log.entries.get(index).is_some_and(|e| e.inputs_omitted != omitted)
            {
                self.say_inputs_omitted(index);
            }
        }
    }

    /// Records a command's entry and says when its input list could not be kept in full.
    pub(crate) fn log_entry(&mut self, mut entry: LogEntry, joins: bool) {
        let before = self.log.changes();
        // Record only fingerprints evicted past the 100-item limit by the open's own entry (the
        // one logged while its deferred reads still have `entry: None`), so later commands during a
        // pending open never seed the set and opens within the limit allocate nothing.
        let is_open_entry = !joins
            && self.log.on()
            && self
                .open_reads
                .range((entry.opened, String::new())..)
                .take_while(|((o, _), _)| *o == entry.opened)
                .any(|(_, r)| r.entry.is_none());
        if is_open_entry {
            let mut cut = Vec::new();
            entry.bound_inputs_into(Some(&mut cut));
            if !cut.is_empty() {
                self.open_read_seen.entry(entry.opened).or_default().extend(cut);
            }
        }
        if joins {
            self.log.join_last(entry)
        } else {
            self.log.push(entry)
        }
        // The reads a project's open left to land belong to the entry it has just written; those that
        // landed inside the command, before its entry was there, are added to it.
        if let Some((seq, opened)) = self.log.entries.back().map(|e| (e.seq, e.opened)) {
            for (_, read) in self.open_reads.range_mut((opened, String::new())..).take_while(|((o, _), _)| *o == opened) {
                read.entry.get_or_insert(seq);
            }
        }
        self.apply_landed_open_inputs(false);
        if self.log.changes() == before {
            return;
        }
        self.say_inputs_omitted(self.log.entries.len().saturating_sub(1));
    }

    /// Says entry `index` omitted input fingerprints past [`LOG_LIST_ITEMS`], once for the entry:
    /// a later step joined to it, or a raster landing in an open's entry after other commands, that
    /// omits more updates its notice and diagnostics record to the running total.
    fn say_inputs_omitted(&mut self, index: usize) {
        let newest = index + 1 == self.log.entries.len();
        let Some(entry) = self.log.entries.get(index).filter(|e| e.inputs_omitted > 0) else { return };
        let key = entry.seq;
        let localized = crate::notice_text::NoticeText::format(
            if newest {
                "Session log omitted {count} input fingerprints from this entry (limit {limit})"
            } else {
                "Session log omitted {count} input fingerprints from an earlier entry (limit {limit})"
            },
            [("count", entry.inputs_omitted.to_string().into()), ("limit", LOG_LIST_ITEMS.to_string().into())],
        );
        let text = localized.english();
        if let Some(&(_, mark, record)) = self.log.input_notices.iter().find(|(k, _, _)| *k == key) {
            // A notice already consumed or evicted is not published again for each repeating step.
            let offset = usize::try_from(self.notice_mark().saturating_sub(mark)).unwrap_or(usize::MAX);
            if let Some(index) = self.notices.len().checked_sub(offset)
                && let Some(notice) = self.notices.get_mut(index)
                && notice.text.starts_with("Session log omitted ")
            {
                notice.text = text.clone();
                notice.localized = Some(localized);
            }
            if let Some(record) = record {
                self.diagnostics.update_message(record, &Self::redacted(&text));
            }
        } else {
            if self.log.input_notices.len() >= INPUT_NOTICES_KEPT {
                self.log.input_notices.remove(0);
            }
            let mark = self.notice_mark();
            self.notify_text(localized, false);
            let record = (self.notice_mark() > mark).then(|| self.notices.last().and_then(|n| n.record)).flatten();
            self.log.input_notices.push((key, mark, record));
        }
    }
}
