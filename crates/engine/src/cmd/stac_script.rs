//! `stac.exportScript`: a STAC search as a script that makes the same request without RustGIS, in
//! Python (pystac-client), a Jupyter notebook, bash (curl), Windows cmd (curl), R (httr2) or Rust
//! (ureq).
//!
//! The script holds what the pane sends: the address of the API and the body `stac::search_body`
//! builds from the same parameters `stac.search` reads (area, dates, cloud limit, sort,
//! collections), so it can't drift from the search. It never holds a login: an address with one, or
//! a saved connection, is refused instead. A static catalog has no search to ask, so it is refused
//! too.

use serde_json::{Value, json};

use super::history::{code_path_in, py, shell, written_file_in, written_in};
use super::{ps, stac};
use crate::render::rustgis_tiles::stac as tiles;
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        // A `path` writes the text to a file too: the file-write effect then comes with the path
        // (`policy::effects::declared`), so the access level and protected files apply to it.
        C::new("stac.exportScript", "Export STAC Search As Script", "Home › Add › Web Data › STAC Search", export)
            .inputs(|ctx, p| {
                let mut inputs = written_file_in(p, Kind::from_params(p).map_or(ALL_EXTENSIONS, |k| k.extensions()))?;
                // A selection area is read from a layer: the one named, else the active one. Bound
                // as other commands bind theirs, so a replay refuses another layer's selection.
                if super::stac_area::names_selection(p) {
                    let layer = super::Inputs::single_layer(ctx, p)?;
                    inputs.layers.extend(layer.layers);
                    inputs.future_layers.extend(layer.future_layers);
                    inputs.uses_default |= layer.uses_default;
                }
                Ok(inputs)
            })
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .null_path_in_memory()
            .view()
            .scoped_read(crate::ScopedRead::SearchArea)
            .read_ahead("Make Search Area", true, super::stac_area::ahead)
            .params(
                r#"{"as"?: "python" (default, pystac-client)|"notebook" (.ipynb)|"bash" (curl)|"cmd" (Windows, curl)|"r" (httr2)|"rust" (ureq), "path"?: ".py, .ipynb, .sh, .cmd or .bat, .r, .rs file to write the script to as well, as its kind says (replaced when it is there)", "url"?: the API's address (as stac.search takes it), "collections"?: ids, "bbox"?: [west, south, east, north]|"view", "intersects"?: "selection"|a GeoJSON geometry, "layer"?, "buffer"?, "unit"?, "datetime"?, "limit"?, "maxCloud"?, "sortby"?, "connection"?: refused, a script holds no login, "anonymous"?: bool (the search sends no saved login, so none is refused)} → {fileName, text, kind, url: the address the script searches, path?: the file written}. The script holds the search stac.search describes and always asks with a POST of its body (the pane GETs a search with no area). It holds no login: a connection or an address with a password or a token is refused, and so is a static catalog, which has no search to ask."#,
            ),
    ]
}

/// What the script is written in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Python,
    Notebook,
    Bash,
    Cmd,
    R,
    Rust,
}

/// Every extension a script is written to, for a `path` whose kind isn't readable.
const ALL_EXTENSIONS: &[&str] = &["py", "ipynb", "sh", "cmd", "bat", "r", "rs"];

impl Kind {
    fn parse(name: &str) -> Result<Kind, String> {
        Ok(match name.trim().to_ascii_lowercase().as_str() {
            "python" | "py" => Kind::Python,
            "notebook" | "ipynb" | "jupyter" => Kind::Notebook,
            "bash" | "sh" | "curl" => Kind::Bash,
            "cmd" | "bat" | "windows" => Kind::Cmd,
            "r" => Kind::R,
            "rust" | "rs" => Kind::Rust,
            other => return Err(format!("unknown kind '{other}': python, notebook, bash, cmd, r or rust")),
        })
    }

    fn from_params(p: &Value) -> Result<Kind, String> {
        Kind::parse(ps(p, "as").unwrap_or("python"))
    }

    /// The extensions a file of this kind may have.
    fn extensions(self) -> &'static [&'static str] {
        match self {
            Kind::Python => &["py"],
            Kind::Notebook => &["ipynb"],
            Kind::Bash => &["sh"],
            Kind::Cmd => &["cmd", "bat"],
            Kind::R => &["r"],
            Kind::Rust => &["rs"],
        }
    }

    /// The name offered when the text is a download.
    fn file_name(self) -> String {
        let ext = match self {
            Kind::R => "R",
            other => other.extensions().first().copied().unwrap_or("txt"),
        };
        format!("stac_search.{ext}")
    }
}

/// The most a script may hold: a search area past this is refused, not cut.
const MOST_BYTES: usize = 4 << 20;

/// The longest line a `.cmd` file may have (cmd reads 8191 characters of one), with room to spare.
const CMD_LINE: usize = 6000;

/// What ends each line that writes the body of a Windows script: a write that fails removes the file
/// begun and its folder and stops the script, so no body is left behind and none is posted.
const CMD_FAIL: &str = " || (del \"%BODY%\" 2>nul & rmdir \"%WORK%\" 2>nul & exit /b 1)";

/// Makes the folder a Windows script writes its body in. `mkdir` fails on one that is there, so two
/// runs that draw the same number never share a body: the second draws again, 20 times at most.
const CMD_RESERVE: &str = "set \"TRIES=0\"\r\n:reserve\r\nset /a TRIES+=1\r\n\
    if %TRIES% gtr 20 echo Could not make a temporary folder for the search. 1>&2 & exit /b 1\r\n\
    set \"WORK=%TEMP%\\rustgis-stac-search-%RANDOM%%RANDOM%\"\r\nmkdir \"%WORK%\" 2>nul || goto reserve\r\n\
    set \"BODY=%WORK%\\search.json\"\r\n";

/// The request a search makes: where, and with what body.
struct Request {
    /// The API's address, the root its search is found from.
    api: String,
    /// The address the search is posted to.
    post: String,
    /// What is posted: `stac::search_body`.
    body: Value,
}

/// Writes the search the STAC pane describes as a script. It runs on the calling thread: building
/// the body is a few lines of JSON, a selection area reads at most `area::MAX_FEATURES` features'
/// geometries, and an area that is widened is made ahead (`stac_area::ahead`).
fn export(s: &mut Session, p: &Value) -> CmdResult {
    // `ps` reads a key that isn't text as absent, which would write another kind, search another
    // API or drop the date: refused, as `bbox` of a wrong type is.
    for key in ["as", "url", "datetime", "sortby"] {
        if p.get(key).is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err(format!("{key} is text: give it as a string, or leave it out"));
        }
    }
    // The same for the numbers and the collection ids: `search_params` reads a wrong type as absent.
    for key in ["maxCloud", "limit"] {
        if p.get(key).is_some_and(|v| !v.is_null()) && crate::cmd::f(p, key).is_none() {
            return Err(format!("{key} is a number: give a number, or leave it out"));
        }
    }
    match p.get("collections") {
        None | Some(Value::Null | Value::String(_)) => {}
        Some(Value::Array(a)) if a.iter().all(Value::is_string) => {}
        Some(_) => return Err("collections is an id or a list of ids (text): give them as text, or leave them out".into()),
    }
    let kind = Kind::from_params(p)?;
    code_path_in(p, kind.extensions())?;
    if p.get("connection").is_some_and(|c| !c.is_null()) {
        return Err("a script holds no login, so it can't use a saved connection: leave connection out, for an API that needs none".into());
    }
    // Checked as given: `tiles::api` drops a query and a user without saying.
    if ps(p, "url").is_some_and(|u| crate::sources::redact_output(u) != u) {
        return Err("the address holds a login (a password or a token): a script can't keep one, so give the address without it".into());
    }
    let api = tiles::api(ps(p, "url"))?;
    if tiles::catalog::is_static(&api) {
        return Err("this catalog has no search to ask (RustGIS reads its files itself): a script can't search it".into());
    }
    // The search the pane makes may carry a login saved for this address, though no connection is
    // named: a script can't, so it is refused rather than written without it. `anonymous` asks the
    // pane's search to send none, so it needs no refusal.
    if !super::b(p, "anonymous").unwrap_or(false) && crate::service_logins::may_carry_login(s, &api) {
        return Err(
            "a login is saved for this address, and a script holds no login: the search is refused rather than written without it".into()
        );
    }
    for ignored in ["phase", "properties", "footprints"] {
        if p.get(ignored).is_some_and(|v| !v.is_null()) {
            s.warn(format!("{ignored} is not used: a script holds the search, not what the app does with its results"));
        }
    }
    let (search, _) = stac::search_with_area(s, p)?;
    stac::say_cuts(s, p, &search);
    let body = tiles::search_body(&search)?;
    let request = Request { post: tiles::search_post_url(&api), api, body };
    let text = render(kind, &request)?;
    if text.len() > MOST_BYTES {
        return Err(format!("the script is too large ({} MB at most): narrow the search area", MOST_BYTES >> 20));
    }
    let name = kind.file_name();
    // The file holds the text, unless it is a download, which the caller can't read back.
    let answer = if p.get("path").is_some_and(|path| !path.is_null()) && !s.downloads_files() {
        json!({"fileName": name, "kind": format!("{kind:?}").to_lowercase(), "url": request.post})
    } else {
        json!({"fileName": name, "kind": format!("{kind:?}").to_lowercase(), "url": request.post, "text": text})
    };
    written_in(s, "stac.exportScript", p, &text, answer, kind.extensions())
}

/// The script of `kind` for `r`. A search field the scripts don't carry is refused for every kind,
/// so no kind sends a request another would not.
fn render(kind: Kind, r: &Request) -> Result<String, String> {
    if let Some(k) = unknown_field(&r.body) {
        return Err(format!("the search has a field ({k}) the script doesn't carry"));
    }
    // Before any scan of the text: a body past the size a script may have is refused unread.
    if r.body.to_string().len() > MOST_BYTES {
        return Err(format!("the search is too large for a script ({} MB at most): narrow it", MOST_BYTES >> 20));
    }
    // A character that reorders how text is shown makes code read as something else than it is: an
    // address or a value holding one is refused for every kind, since each writes it as a literal.
    let shown = format!("{}{}{}", r.api, r.post, r.body);
    if let Some(c) = shown.chars().find(|c| is_bidi_control(*c)) {
        return Err(format!(
            "the search holds a text-direction control character (U+{:04X}), which a script can't carry safely",
            u32::from(c)
        ));
    }
    match kind {
        Kind::Python => python(r),
        Kind::Notebook => notebook(r),
        Kind::Bash => bash(r),
        Kind::Cmd => cmd(r),
        Kind::R => r_script(r),
        Kind::Rust => rust(r),
    }
}

/// Whether `c` changes the direction text is shown in (the Unicode bidirectional controls).
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
}

/// The body as the readable JSON the scripts hold, or why it can't be written.
fn pretty(body: &Value) -> Result<String, String> {
    serde_json::to_string_pretty(body).map_err(|e| format!("the search can't be written as JSON: {e}"))
}

/// `t` on one line, for a comment in any of the languages: cut where `history::line` cuts it (300
/// characters), and saying so, so a comment never names a shorter address than the request posts to.
fn comment_text(t: &str) -> String {
    let line = super::history::line(t);
    if t.chars().count() > line.chars().count() { format!("{line}... (cut)") } else { line }
}

/// The keys of a search body the scripts know how to carry.
const KNOWN: &[&str] = &["limit", "collections", "bbox", "intersects", "datetime", "query", "sortby"];

/// The first key of `body` the scripts don't carry: a search field added to the request without
/// the scripts learning it would otherwise leave them asking something else.
fn unknown_field(body: &Value) -> Option<&str> {
    body.as_object()?.keys().map(String::as_str).find(|k| !KNOWN.contains(k))
}

/// Where the Python script and notebook can fail when the pane's search works (#5960), said in both.
const NEEDS_ITEM_SEARCH: &str = "pystac-client stops with DoesNotConformTo, before it searches, on an API that doesn't advertise Item Search.\nIf yours does that, export the search as bash, cmd, R or Rust instead: those post to /search directly.";

/// The Python of the search, as `pystac-client` asks it.
fn python_code(r: &Request) -> Result<String, String> {
    if let Some(k) = unknown_field(&r.body) {
        return Err(format!("the search has a field ({k}) the script doesn't carry"));
    }
    let mut args = String::new();
    for key in ["collections", "bbox", "intersects", "datetime", "query", "sortby"] {
        if let Some(v) = r.body.get(key) {
            args.push_str(&format!("    {key}={},\n", py(v, 1)));
        }
    }
    let limit = r.body.get("limit").and_then(Value::as_u64).unwrap_or(10);
    Ok(format!(
        "from pystac_client import Client\n\ncatalog = Client.open({})\nsearch = catalog.search(\n{args}    max_items={limit},\n    limit={limit},\n)\nitems = list(search.items())\nprint(f\"{{len(items)}} items\")\nfor item in items:\n    print(item.id, item.datetime, item.properties.get(\"eo:cloud_cover\"))\n",
        super::history::quoted(&r.api)
    ))
}

fn python(r: &Request) -> Result<String, String> {
    let note = NEEDS_ITEM_SEARCH.replace('\n', "\n# ");
    Ok(format!(
        "# A STAC search, from RustGIS ({}).\n# Needs: pip install pystac-client\n# {note}\n\n{}",
        comment_text(&r.api),
        python_code(r)?
    ))
}

/// The search as a Jupyter notebook (nbformat 4.5): what it is, the install, the search.
fn notebook(r: &Request) -> Result<String, String> {
    let cell = |kind: &str, id: &str, source: &str| {
        let lines: Vec<&str> = source.split_inclusive('\n').collect();
        let mut c = json!({"cell_type": kind, "id": id, "metadata": {}, "source": lines});
        if kind == "code" {
            c["execution_count"] = Value::Null;
            c["outputs"] = json!([]);
        }
        c
    };
    let intro = format!(
        "# A STAC search\n\nMade by RustGIS from the search in its STAC pane. It asks `{}`.\n\n{}\n",
        comment_text(&r.api).replace('`', "'"),
        NEEDS_ITEM_SEARCH
    );
    let doc = json!({
        "nbformat": 4,
        "nbformat_minor": 5,
        "metadata": {
            "kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"},
            "language_info": {"name": "python"},
        },
        "cells": [
            cell("markdown", "rustgis-intro", &intro),
            cell("code", "rustgis-install", "%pip install pystac-client\n"),
            cell("code", "rustgis-search", python_code(r)?.trim_end()),
        ],
    });
    pretty(&doc).map(|t| t + "\n")
}

/// A heredoc delimiter no line of `body` is.
fn delimiter(body: &str) -> String {
    let mut d = "RUSTGIS_SEARCH".to_string();
    while body.lines().any(|l| l == d) {
        d.push('_');
    }
    d
}

fn bash(r: &Request) -> Result<String, String> {
    let body = pretty(&r.body)?;
    let d = delimiter(&body);
    Ok(format!(
        "#!/usr/bin/env bash\n# A STAC search, from RustGIS ({}).\n# Needs curl. This is the first page of the answer; its \"next\" link, if any, is the next.\nset -euo pipefail\n\ncurl --globoff --silent --show-error --fail-with-body \\\n  --request POST {} \\\n  --header 'Content-Type: application/json' \\\n  --header 'Accept: application/geo+json' \\\n  --data-binary @- <<'{d}'\n{body}\n{d}\n",
        comment_text(&r.api),
        shell(&r.post)
    ))
}

/// `v` as compact JSON in which every character a batch file could read as more than text, and
/// every one that isn't printable ASCII, is a `\u` escape: the lines an `echo` writes then read
/// back as the same JSON.
fn cmd_json(v: &Value, out: &mut String) {
    fn text(t: &str, out: &mut String) {
        out.push('"');
        for c in t.chars() {
            if c.is_ascii_alphanumeric() || " ._:/,+-".contains(c) {
                out.push(c);
            } else {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
        out.push('"');
    }
    match v {
        Value::String(t) => text(t, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                cmd_json(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                text(k, out);
                out.push(':');
                cmd_json(x, out);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// `t` cut after a comma outside a string wherever a line would pass `most`: JSON allows a line
/// break between its tokens, which a string's text never holds (it is escaped).
fn lines_of(t: &str, most: usize) -> Vec<String> {
    let (mut lines, mut line, mut in_string, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in t.chars() {
        line.push(c);
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
        } else if c == '"' {
            in_string = true;
        } else if c == ',' && line.len() >= most / 2 {
            lines.push(std::mem::take(&mut line));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `url` in double quotes for a batch file, or why it can't be.
fn cmd_url(url: &str) -> Result<String, String> {
    // `!` is expanded inside quotes when the calling session has delayed expansion on.
    if !url.chars().all(|c| c.is_ascii_graphic()) || url.contains(['"', '^', '!']) {
        return Err(
            "the address has a character a Windows cmd script can't carry safely (a quote, a caret, an exclamation mark or a non-ASCII one)"
                .into(),
        );
    }
    Ok(format!("\"{}\"", url.replace('%', "%%")))
}

/// `t` for a `rem` line of a batch file: cmd splits a line on `& | < > ^` before `rem` runs, and
/// expands `%`, so those are replaced and the percent doubled.
fn cmd_comment(t: &str) -> String {
    comment_text(t).replace(['&', '|', '<', '>', '^', '"'], "_").replace('%', "%%")
}

fn cmd(r: &Request) -> Result<String, String> {
    let mut json = String::new();
    cmd_json(&r.body, &mut json);
    let lines = lines_of(&json, CMD_LINE);
    // A line is cut by cmd past 8191 characters, with its `>>"%BODY%" echo ` and ` || (del ...)` (CMD_FAIL)
    // around it: no line may pass `CMD_LINE`, which leaves them room.
    if lines.iter().any(|l| l.len() > CMD_LINE) {
        return Err("a value in the search is too long for a Windows cmd script (a line holds 8191 characters)".into());
    }
    let mut out = format!(
        "@echo off\r\nrem A STAC search, from RustGIS ({}).\r\nrem Needs curl (in Windows 10 and later). This is the first page of the answer.\r\nsetlocal\r\n\
         rem A folder of this run's own, so two runs at once don't read each other's body.\r\n{CMD_RESERVE}",
        cmd_comment(&r.api)
    );
    for (i, l) in lines.iter().enumerate() {
        // The redirection first, so a line's last digit is not read as a handle; a write that fails stops the script.
        let redirect = if i == 0 { ">" } else { ">>" };
        out.push_str(&format!("{redirect}\"%BODY%\" echo {l}{CMD_FAIL}\r\n"));
    }
    let curl = format!(
        "curl --globoff --silent --show-error --fail-with-body --request POST {} --header \"Content-Type: application/json\" --header \"Accept: application/geo+json\" --data-binary \"@%BODY%\"\r\nset \"CODE=%ERRORLEVEL%\"\r\ndel \"%BODY%\"\r\nrmdir \"%WORK%\"\r\nexit /b %CODE%\r\n",
        cmd_url(&r.post)?
    );
    // The curl line is one line to cmd too: the address makes it long.
    if curl.lines().next().is_some_and(|l| l.len() > CMD_LINE) {
        return Err("the address is too long for a Windows cmd script (a line holds 8191 characters)".into());
    }
    out.push_str(&curl);
    Ok(out)
}

/// The longest run of dashes or hashes a raw string is given: a text that closes every shorter one is refused.
const MOST_RAW: usize = 255;

/// `t` as a raw string literal of a language that spells them `<open>` + dashes/hashes + `<close>`:
/// `prefix(n)` and `suffix(n)` with the fewest `n` the text doesn't contain the closing of.
fn raw(t: &str, prefix: impl Fn(usize) -> String, suffix: impl Fn(usize) -> String) -> Result<String, String> {
    let n = (0..=MOST_RAW)
        .find(|n| !t.contains(&suffix(*n)))
        .ok_or_else(|| "the search holds a value a script can't carry as a raw string".to_string())?;
    Ok(format!("{}{t}{}", prefix(n), suffix(n)))
}

fn r_script(r: &Request) -> Result<String, String> {
    let body = pretty(&r.body)?;
    // R's raw strings: r"---( ... )---", with as many dashes as the text needs.
    let lit = |t: &str| raw(t, |n| format!("r\"{}(", "-".repeat(n)), |n| format!("){}\"", "-".repeat(n)));
    Ok(format!(
        "# A STAC search, from RustGIS ({}).\n# Needs R 4.1 or later and httr2: install.packages(\"httr2\")\nlibrary(httr2)\n\nbody <- {}\n\nresponse <- request({}) |>\n  req_headers(Accept = \"application/geo+json\") |>\n  req_body_raw(body, type = \"application/json\") |>\n  req_perform()\nfound <- resp_body_json(response)\ncat(length(found$features), \"items\\n\")\nfor (item in found$features) {{\n  cat(item$id, item$properties$datetime, \"\\n\")\n}}\n",
        comment_text(&r.api),
        lit(&body)?,
        lit(&r.post)?
    ))
}

fn rust(r: &Request) -> Result<String, String> {
    let body = pretty(&r.body)?;
    // rustc lexes at most 255 `#` in a raw string: a text that closes a 255-hash literal can't be written.
    let closes_255 = |t: &str| t.contains(&format!("\"{}", "#".repeat(255)));
    if closes_255(&body) || closes_255(&r.post) {
        return Err("the search holds a value a Rust script can't carry (a quote followed by 255 hashes)".into());
    }
    // Rust's raw strings: r#"..."#, with as many hashes as the text needs.
    let lit = |t: &str| raw(t, |n| format!("r{}\"", "#".repeat(n)), |n| format!("\"{}", "#".repeat(n)));
    Ok(format!(
        "// A STAC search, from RustGIS ({}).\n//\n// In a new project: cargo add ureq serde_json, then put this in src/main.rs.\n// This is the first page of the answer; its \"next\" link, if any, is the next.\n\nfn main() -> Result<(), Box<dyn std::error::Error>> {{\n    let body = {};\n    let mut response = ureq::post({})\n        .header(\"Content-Type\", \"application/json\")\n        .header(\"Accept\", \"application/geo+json\")\n        .send(body)?;\n    let found: serde_json::Value = serde_json::from_str(&response.body_mut().read_to_string()?)?;\n    let items = found[\"features\"].as_array().cloned().unwrap_or_default();\n    println!(\"{{}} items\", items.len());\n    for item in &items {{\n        println!(\"{{}} {{}}\", item[\"id\"], item[\"properties\"][\"datetime\"]);\n    }}\n    Ok(())\n}}\n",
        comment_text(&r.api),
        lit(&body)?,
        lit(&r.post)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value that is a quote, a percent, a shell and a batch file's specials, and a newline, in a
    /// collection name and a date: what every script has to carry as text.
    const HOSTILE: &str = "a\"b%PATH%&calc|x^y<z>!'`$(id)\\q\n\u{e9}\u{1f30d}";

    fn search_in(collections: &[&str]) -> tiles::Search {
        tiles::Search {
            collections: collections.iter().map(|c| c.to_string()).collect(),
            bbox: Some([10.0, 45.0, 11.5, 46.25]),
            datetime: Some("2024-01-01/2024-02-01".into()),
            limit: 25,
            max_cloud: Some(20.0),
            sortby: Some("-properties.datetime".into()),
            intersects: None,
        }
    }

    fn request(collections: &[&str]) -> Request {
        let body = tiles::search_body(&search_in(collections)).unwrap();
        let api = "https://example.test/stac/v1".to_string();
        Request { post: tiles::search_post_url(&api), api, body }
    }

    /// The text between `open` and `close`, the first of each.
    fn between<'a>(text: &'a str, open: &str, close: &str) -> &'a str {
        let from = text.find(open).map(|i| i + open.len()).unwrap();
        let len = text[from..].find(close).unwrap();
        &text[from..from + len]
    }

    #[test]
    fn bash_holds_the_body_as_it_was() {
        let r = request(&[HOSTILE, "sentinel-2-l2a"]);
        let text = bash(&r).unwrap();
        let body: Value = serde_json::from_str(between(&text, "<<'RUSTGIS_SEARCH'\n", "\nRUSTGIS_SEARCH\n")).unwrap();
        assert_eq!(body, r.body);
        assert!(text.contains("--request POST 'https://example.test/stac/v1/search'"), "{text}");
    }

    #[test]
    fn a_body_that_holds_the_delimiter_gets_another() {
        let mut r = request(&["x"]);
        r.body["note"] = json!("RUSTGIS_SEARCH");
        let text = bash(&r).unwrap();
        let body: Value = serde_json::from_str(between(&text, "<<'RUSTGIS_SEARCH'\n", "\nRUSTGIS_SEARCH\n")).unwrap();
        assert_eq!(body, r.body, "a note that is only the delimiter's words is no line of the body");
        let d = delimiter("a\nRUSTGIS_SEARCH\nb");
        assert_eq!(d, "RUSTGIS_SEARCH_");
    }

    #[test]
    fn a_batch_file_holds_the_body_as_it_was_and_nothing_a_batch_file_reads() {
        let r = request(&[HOSTILE, "sentinel-2-l2a"]);
        let text = cmd(&r).unwrap();
        assert!(text.contains("\r\n") && !text.replace("\r\n", "").contains('\n'), "every line ends in CR LF");
        let mut json = String::new();
        let mut echoed = 0;
        for line in text.split("\r\n") {
            if let Some(rest) = line.strip_prefix(">\"%BODY%\" echo ").or_else(|| line.strip_prefix(">>\"%BODY%\" echo ")) {
                echoed += 1;
                let rest = rest.strip_suffix(CMD_FAIL).expect("a write that fails stops the script");
                // What follows `echo` holds none of what a batch file reads as more than text.
                assert!(rest.chars().all(|c| c.is_ascii_alphanumeric() || " ._:/,+-{}[]\"\\".contains(c)), "{rest}");
                json.push_str(rest);
            }
        }
        assert!(echoed >= 1);
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), r.body);
        assert!(text.contains("\"https://example.test/stac/v1/search\""), "{text}");
    }

    #[test]
    fn a_long_body_is_split_between_tokens_and_a_batch_file_line_stays_short() {
        let many: Vec<String> = (0..2000).map(|i| format!("collection-number-{i}")).collect();
        let mut r = request(&["x"]);
        r.body["collections"] = json!(many);
        let text = cmd(&r).unwrap();
        let lines: Vec<&str> = text.split("\r\n").filter(|l| l.contains("\"%BODY%\" echo ")).collect();
        assert!(lines.len() > 5, "{} lines", lines.len());
        assert!(lines.iter().all(|l| l.len() < 8000), "a line passes what cmd reads");
        let json: String = lines.iter().filter_map(|l| l.split_once(" echo ").map(|(_, r)| r.trim_end_matches(CMD_FAIL))).collect();
        assert_eq!(serde_json::from_str::<Value>(&json).unwrap(), r.body);
    }

    #[test]
    fn an_address_a_batch_file_cant_carry_is_refused() {
        let mut r = request(&["x"]);
        r.post = "https://example.test/a^b/search".into();
        assert!(cmd(&r).unwrap_err().contains("can't carry"));
        r.post = "https://example.test/a\"b".into();
        assert!(cmd(&r).is_err());
        r.post = "https://example.test/50%/search".into();
        assert!(cmd(&r).unwrap().contains("\"https://example.test/50%%/search\""));
    }

    #[test]
    fn r_and_rust_hold_the_body_as_it_was_whatever_it_has_in_it() {
        let mut r = request(&[HOSTILE, "x"]);
        // Text that closes both languages' raw strings at their shortest.
        r.body["note"] = json!("end )--\" and \"# and \"## and )---\"");
        let text = r_script(&r).unwrap();
        let from = text.find("body <- r\"").unwrap() + "body <- r\"".len();
        let dashes = text[from..].chars().take_while(|c| *c == '-').count();
        let open = from + dashes + 1;
        let close = format!("){}\"", "-".repeat(dashes));
        let body: Value = serde_json::from_str(&text[open..open + text[open..].find(&close).unwrap()]).unwrap();
        assert_eq!(body, r.body);

        let text = rust(&r).unwrap();
        let from = text.find("let body = r").unwrap() + "let body = r".len();
        let hashes = text[from..].chars().take_while(|c| *c == '#').count();
        let open = from + hashes + 1;
        let close = format!("\"{};", "#".repeat(hashes));
        let body: Value = serde_json::from_str(&text[open..open + text[open..].find(&close).unwrap()]).unwrap();
        assert_eq!(body, r.body);
    }

    #[test]
    fn python_carries_each_part_of_the_search() {
        let r = request(&[HOSTILE]);
        let text = python(&r).unwrap();
        assert!(text.contains(&format!("collections=[{}]", super::super::history::quoted(HOSTILE))), "{text}");
        assert!(text.contains("bbox=[10.0, 45.0, 11.5, 46.25]"), "{text}");
        assert!(text.contains("datetime=\"2024-01-01T00:00:00Z/2024-02-01T23:59:59Z\""), "{text}");
        assert!(text.contains("\"eo:cloud_cover\"") && text.contains("\"lte\": 20.0"), "{text}");
        assert!(text.contains("\"field\": \"properties.datetime\"") && text.contains("\"direction\": \"desc\""), "{text}");
        assert!(text.contains("max_items=25,") && text.contains("Client.open(\"https://example.test/stac/v1\")"), "{text}");
        // The body's quote and newline are escapes in the literal, so no line of it is broken.
        assert!(!text.contains("a\"b"), "{text}");
    }

    #[test]
    fn a_field_the_scripts_dont_carry_is_refused() {
        let mut r = request(&["x"]);
        r.body["filter"] = json!({"op": "="});
        assert!(python(&r).unwrap_err().contains("filter"));
        assert!(notebook(&r).is_err());
    }

    /// pystac-client refuses to search an API that doesn't advertise Item Search, so both its
    /// scripts say so and name the ones that post anyway (#5960).
    #[test]
    fn the_pystac_scripts_say_what_they_need_of_the_api() {
        let r = request(&["x"]);
        let text = python(&r).unwrap();
        let header: Vec<&str> = text.lines().take_while(|l| !l.is_empty()).collect();
        assert!(header.iter().all(|l| l.starts_with("# ")), "{text}");
        assert!(header.iter().any(|l| l.contains("DoesNotConformTo")), "{text}");
        let nb: Value = serde_json::from_str(&notebook(&r).unwrap()).unwrap();
        assert!(nb["cells"][0]["source"].to_string().contains("DoesNotConformTo"));
        assert!(!bash(&r).unwrap().contains("DoesNotConformTo"));
    }

    #[test]
    fn the_notebook_is_a_valid_nbformat_4_5_notebook() {
        let r = request(&[HOSTILE]);
        let nb: Value = serde_json::from_str(&notebook(&r).unwrap()).unwrap();
        assert_eq!((nb["nbformat"].as_u64(), nb["nbformat_minor"].as_u64()), (Some(4), Some(5)));
        let cells = nb["cells"].as_array().unwrap();
        let ids: std::collections::HashSet<&str> = cells.iter().filter_map(|c| c["id"].as_str()).collect();
        assert_eq!(ids.len(), cells.len(), "unique cell ids");
        let source = |i: usize| cells[i]["source"].as_array().unwrap().iter().filter_map(Value::as_str).collect::<String>();
        assert!(source(1).starts_with("%pip install pystac-client"));
        assert_eq!(source(2).trim_end(), python_code(&r).unwrap().trim_end());
        assert!(cells[2]["outputs"].as_array().unwrap().is_empty());
    }

    fn run(p: Value) -> (Result<Value, String>, Vec<String>) {
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let r = s.run("stac.exportScript", &p);
        let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        (r, said)
    }

    #[test]
    fn the_command_writes_every_kind_from_the_same_search() {
        for (kind, needle) in [
            ("python", "pystac_client"),
            ("notebook", "nbformat"),
            ("bash", "curl"),
            ("cmd", "@echo off"),
            ("r", "library(httr2)"),
            ("rust", "ureq::post"),
        ] {
            let (r, said) = run(json!({"as": kind, "bbox": [10, 45, 11, 46], "limit": 5, "maxCloud": 10, "collections": "sentinel-2-l2a"}));
            let a = r.unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert!(a["text"].as_str().unwrap().contains(needle), "{kind}");
            assert_eq!(a["url"], "https://earth-search.aws.element84.com/v1/search", "{kind}");
            assert!(said.is_empty(), "{kind}: {said:?}");
        }
        assert!(run(json!({"as": "fortran"})).0.unwrap_err().contains("unknown kind"));
    }

    #[test]
    fn a_login_or_a_catalog_without_a_search_is_refused_not_left_out() {
        let why = |p: Value| run(p).0.unwrap_err();
        assert!(why(json!({"connection": "work"})).contains("no login"));
        assert!(why(json!({"url": "https://user:secret@example.test/stac"})).contains("login"));
        assert!(why(json!({"url": "https://example.test/stac?token=abc123secret"})).contains("login"));
        assert!(why(json!({"url": "https://example.test/catalog.json"})).contains("no search"));
    }

    #[test]
    fn a_parameter_a_script_cant_use_is_said() {
        let (r, said) = run(json!({"bbox": [10, 45, 11, 46], "footprints": true, "phase": "x"}));
        r.unwrap();
        assert!(said.iter().any(|t| t.starts_with("footprints is not used")), "{said:?}");
        assert!(said.iter().any(|t| t.starts_with("phase is not used")), "{said:?}");
    }

    #[test]
    fn a_file_has_the_extension_its_kind_says() {
        let dir = std::env::temp_dir().join(format!("rustgis-stac-script-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wrong = dir.join("search.py");
        let (r, _) = run(json!({"as": "bash", "path": wrong, "bbox": [10, 45, 11, 46]}));
        assert!(r.unwrap_err().contains(".sh file"), "a bash script is not written to a .py file");
        assert!(!wrong.exists());
        let right = dir.join("search.R");
        let (r, _) = run(json!({"as": "r", "path": right, "bbox": [10, 45, 11, 46]}));
        let a = r.unwrap();
        assert!(a.get("text").is_none() && a["path"].is_string(), "{a}");
        assert!(std::fs::read_to_string(&right).unwrap().contains("httr2"));
        let (r, _) = run(json!({"as": "cmd", "path": dir.join("project.rustgis"), "bbox": [10, 45, 11, 46]}));
        assert!(r.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The scripts hold the body the app sends: the one a search with a drawn area posts.
    #[test]
    fn an_area_goes_in_as_intersects_and_replaces_the_bbox() {
        let shape = json!({"type": "Polygon", "coordinates": [[[10, 45], [11, 45], [11, 46], [10, 45]]]});
        let (r, said) = run(json!({"as": "bash", "intersects": shape, "bbox": [0, 0, 1, 1]}));
        let text = r.unwrap()["text"].as_str().unwrap().to_string();
        let body: Value = serde_json::from_str(between(&text, "<<'RUSTGIS_SEARCH'\n", "\nRUSTGIS_SEARCH\n")).unwrap();
        assert_eq!(body["intersects"]["type"], "Polygon");
        assert!(body.get("bbox").is_none());
        assert!(said.iter().any(|t| t.contains("bbox")), "{said:?}");
    }

    /// What a batch file's comment line holds is never more than text: `rem x & calc` would run `calc`.
    #[test]
    fn an_address_with_a_command_in_it_leaves_no_command_in_the_comment() {
        let mut r = request(&["x"]);
        r.api = "https://example.test/a&calc|b<c>d^e\"f%PATH%".into();
        r.post = "https://example.test/stac/v1/search".into();
        let text = cmd(&r).unwrap();
        let rem = text.split("\r\n").find(|l| l.starts_with("rem A STAC search")).unwrap();
        assert!(!rem.contains(['&', '|', '<', '>', '^', '"']), "{rem}");
        assert!(rem.contains("%%PATH%%"), "a percent sign is doubled: {rem}");
    }

    /// cmd cuts a line past 8191 characters, so a value no line can hold is refused, not cut.
    #[test]
    fn a_value_too_long_for_a_batch_line_is_refused_and_a_long_one_that_fits_is_kept() {
        // Each emoji is 12 characters once escaped: 700 of them are 8,400 in one string.
        let mut r = request(&["x"]);
        r.body["collections"] = json!(["\u{1f30d}".repeat(700)]);
        assert!(cmd(&r).unwrap_err().contains("too long"));
        r.body["collections"] = json!(["\u{1f30d}".repeat(400)]);
        let text = cmd(&r).unwrap();
        assert!(text.split("\r\n").all(|l| l.len() < 8191), "no line passes what cmd reads");
    }

    #[test]
    fn an_address_with_an_exclamation_mark_is_refused_for_cmd() {
        let mut r = request(&["x"]);
        r.post = "https://example.test/a!b/search".into();
        assert!(cmd(&r).unwrap_err().contains("exclamation mark"));
    }

    /// A run of the script reserves a folder of its own for its body before the first write, and
    /// every way out after that removes it.
    #[test]
    fn a_batch_script_reserves_a_folder_for_its_body_and_removes_it() {
        let text = cmd(&request(&["x"])).unwrap();
        let (made, named, first) = (
            text.find("mkdir \"%WORK%\" 2>nul || goto reserve").unwrap(),
            text.find("set \"BODY=%WORK%\\search.json\"").unwrap(),
            text.find(">\"%BODY%\" echo").unwrap(),
        );
        assert!(made < named && named < first, "the folder is made, the file named, then written: {text}");
        assert!(text.contains("if %TRIES% gtr 20 "), "the tries are bounded: {text}");
        assert!(text.split("\r\n").filter(|l| l.contains("\"%BODY%\" echo")).all(|l| l.ends_with(CMD_FAIL)));
        assert!(text.ends_with("del \"%BODY%\"\r\nrmdir \"%WORK%\"\r\nexit /b %CODE%\r\n"), "{text}");
    }

    /// curl reads `[1-2]` and `{a,b}` in an address as several addresses unless told not to.
    #[test]
    fn curl_is_told_to_take_the_address_as_it_is() {
        let mut r = request(&["x"]);
        r.post = "https://example.test/[1-2]/{a,b}/search".into();
        for text in [bash(&r).unwrap(), cmd(&r).unwrap()] {
            assert!(text.contains("curl --globoff ") && text.contains(&r.post), "{text}");
        }
    }

    /// The script as cmd runs it: the body arrives whole at the address as given, and neither that
    /// run nor one that can't reach its server leaves anything in the temporary folder.
    #[cfg(windows)]
    #[test]
    fn cmd_runs_the_script_and_leaves_nothing_behind() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("rustgis-cmd-script-{} (a)", std::process::id()));
        let temp = dir.join("temp");
        std::fs::create_dir_all(&temp).unwrap();
        let run = |r: &Request| {
            let script = dir.join("search.cmd");
            std::fs::write(&script, cmd(r).unwrap()).unwrap();
            let done = std::process::Command::new(&script).env("TEMP", &temp).env("NO_PROXY", "*").output().unwrap();
            assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0, "nothing is left in the temporary folder");
            done
        };
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut r = request(&[HOSTILE, "sentinel-2-l2a"]);
        r.post = format!("http://{}/[1-2]/search", server.local_addr().unwrap());
        let serving = std::thread::Builder::new()
            .spawn(move || {
                let (mut c, _) = server.accept().unwrap();
                let (mut got, mut chunk) = (Vec::new(), [0u8; 4096]);
                loop {
                    let n = c.read(&mut chunk).unwrap();
                    got.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8(got.clone()).unwrap();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(str::to_string));
                    if n == 0 || body.len() >= length.unwrap().parse::<usize>().unwrap() {
                        c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                        return (head.to_string(), body.to_string());
                    }
                }
            })
            .unwrap();
        let done = run(&r);
        assert!(done.status.success(), "{done:?}");
        let (head, body) = serving.join().unwrap();
        assert!(head.starts_with("POST /[1-2]/search "), "{head}");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), r.body);
        // The server is gone: curl's failure is the script's.
        assert!(!run(&r).status.success());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every kind refuses a search field the scripts don't carry, not only Python.
    #[test]
    fn every_kind_refuses_a_field_it_doesnt_carry() {
        let mut r = request(&["x"]);
        r.body["filter"] = json!({"op": "="});
        for kind in [Kind::Python, Kind::Notebook, Kind::Bash, Kind::Cmd, Kind::R, Kind::Rust] {
            assert!(render(kind, &r).unwrap_err().contains("filter"), "{kind:?}");
        }
    }

    /// A selection area is read from a layer, so the command binds it: the active one when no layer
    /// is named, as a replay of an approved command then refuses another layer's selection.
    #[test]
    fn a_selection_area_is_bound_to_the_layer_it_is_read_from() {
        let s = Session::new(crate::Project::default());
        let spec = crate::cmd::all().into_iter().find(|c| c.id == "stac.exportScript").unwrap();
        let ctx = crate::cmd::InputSource::input_context(&s);
        let bind = |p: Value| spec.inputs.unwrap()(&ctx, &p).unwrap();
        assert!(bind(json!({"intersects": "selection"})).uses_default);
        assert!(bind(json!({"intersects": " Selection "})).uses_default);
        assert!(!bind(json!({"bbox": [10, 45, 11, 46]})).uses_default);
        assert!(!bind(json!({"intersects": {"type": "Point", "coordinates": [10, 45]}})).uses_default);
    }

    #[test]
    fn an_address_too_long_for_the_curl_line_is_refused_for_cmd() {
        let mut r = request(&["x"]);
        r.post = format!("https://example.test/{}/search", "a".repeat(6000));
        assert!(cmd(&r).unwrap_err().contains("address is too long"));
    }

    /// A key that isn't text is refused, not read as absent: `{"as": 5}` is not Python.
    #[test]
    fn a_key_that_isnt_text_is_refused_not_left_out() {
        for (key, v) in [("as", json!(5)), ("url", json!(5)), ("datetime", json!(1)), ("sortby", json!(true))] {
            let (got, _) = run(json!({key: v, "collections": ["x"]}));
            assert!(got.unwrap_err().contains("is text"), "{key}");
        }
        assert!(run(json!({"as": null, "collections": ["x"]})).0.is_ok());
    }

    /// What the request cuts is said with a code: collections past 50, a limit past 200.
    #[test]
    fn collections_past_fifty_and_a_limit_past_the_most_are_said() {
        let many: Vec<String> = (0..60).map(|i| format!("c{i}")).collect();
        let (got, said) = run(json!({"as": "bash", "collections": many, "limit": 500}));
        let text = got.unwrap()["text"].as_str().unwrap().to_string();
        assert!(!text.contains("\"c50\"") && text.contains("\"c49\""), "the first 50 are in the script");
        assert!(said.iter().any(|m| m.contains("10 collection(s) past the first 50")), "{said:?}");
        assert!(said.iter().any(|m| m.contains("300 item(s) past the most")), "{said:?}");
        // The notices spell the caps in words: they fail here, not silently, if a cap changes.
        assert_eq!((tiles::MOST_COLLECTIONS, tiles::MAX_ITEMS), (50, 200), "reword the two notices of export");
        let (_, clean) = run(json!({"as": "bash", "collections": ["a", "b"], "limit": 20}));
        assert!(clean.iter().all(|m| !m.contains("past the")), "{clean:?}");
    }

    /// A selection area names its layer for a replay, an absent one too.
    #[test]
    fn a_selection_of_a_layer_not_made_yet_is_bound_by_name() {
        let s = Session::new(crate::Project::default());
        let spec = crate::cmd::all().into_iter().find(|c| c.id == "stac.exportScript").unwrap();
        let ctx = crate::cmd::InputSource::input_context(&s);
        let inputs = spec.inputs.unwrap()(&ctx, &json!({"intersects": "selection", "layer": "later"})).unwrap();
        assert_eq!(inputs.future_layers, vec!["later".to_string()]);
    }

    /// rustc takes at most 255 hashes in a raw string: 254 after a quote still writes, 255 is refused.
    #[test]
    fn a_rust_script_refuses_a_value_that_needs_more_than_255_hashes() {
        let mut r = request(&["x"]);
        r.body["collections"] = json!([format!("a\"{}", "#".repeat(254))]);
        assert!(rust(&r).unwrap().contains(&"#".repeat(255)));
        r.body["collections"] = json!([format!("a\"{}", "#".repeat(255))]);
        assert!(rust(&r).unwrap_err().contains("255 hashes"));
    }

    /// A login saved for the address, though no connection is named, is refused, not left out.
    #[test]
    fn a_saved_login_the_pane_would_send_is_refused() {
        let mut s = Session::new(crate::Project::default());
        let origin = "https://login-export.example.invalid";
        let id = s
            .run("connection.new", &json!({"kind": "wms", "name": "A", "address": origin, "auth": "header", "keyName": "X-Key"}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.run("connection.login", &json!({"id": id, "apiKey": "RGSYNTH_export_key"})).unwrap();
        let err = s.run("stac.exportScript", &json!({"url": origin, "collections": ["x"]})).unwrap_err();
        assert!(err.contains("a login is saved"), "{err}");
        assert!(!err.contains("RGSYNTH_export_key"));
    }

    /// The search for a raw-string length is bounded, and a body over the size limit is refused unread.
    #[test]
    fn the_raw_string_search_is_bounded_and_an_oversized_body_is_refused_first() {
        let closes_all: String = (0..=MOST_RAW).map(|n| format!("){}\"", "-".repeat(n))).collect();
        let lit = |t: &str| raw(t, |n| format!("r\"{}(", "-".repeat(n)), |n| format!("){}\"", "-".repeat(n)));
        assert!(lit(&closes_all).unwrap_err().contains("raw string"));
        assert!(lit("plain").unwrap().starts_with("r\"("));
        let mut r = request(&["x"]);
        r.body["collections"] = json!(["a".repeat(MOST_BYTES + 1)]);
        for kind in [Kind::Python, Kind::R, Kind::Rust] {
            assert!(render(kind, &r).unwrap_err().contains("too large"), "{kind:?}");
        }
    }

    /// A key of the wrong type is refused, not read as absent, and a bound moved to the nearest is said.
    #[test]
    fn numbers_and_collection_ids_of_the_wrong_type_are_refused_and_clamps_are_said() {
        for p in [
            json!({"collections": 5}),
            json!({"collections": {"a": 1}}),
            json!({"collections": ["a", 5]}),
            json!({"maxCloud": "abc"}),
            json!({"maxCloud": true}),
            json!({"limit": "abc"}),
            json!({"limit": [3]}),
        ] {
            let err = run(p.clone()).0.unwrap_err();
            assert!(err.contains("is a number") || err.contains("collections is"), "{p}: {err}");
        }
        let (ok, said) = run(json!({"as": "bash", "collections": "a,b", "limit": "20", "maxCloud": 30}));
        assert!(ok.is_ok() && said.is_empty(), "{said:?}");
        let (ok, said) = run(json!({"as": "bash", "limit": 0, "maxCloud": 150}));
        assert!(ok.is_ok());
        assert!(said.iter().any(|m| m.contains("limit 0 is below 1")), "{said:?}");
        assert!(said.iter().any(|m| m.contains("maxCloud 150")), "{said:?}");
    }

    /// The login check reads the saved connections only: it opens no login and asks for no choice.
    #[test]
    fn the_login_check_changes_nothing() {
        let mut s = Session::new(crate::Project::default());
        let origin = "https://readonly-export.example.invalid";
        for name in ["A", "B"] {
            let id = s
                .run("connection.new", &json!({"kind": "wms", "name": name, "address": origin, "auth": "header", "keyName": "X-Key"}))
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string();
            s.run("connection.login", &json!({"id": id, "apiKey": format!("RGSYNTH_ro_{name}")})).unwrap();
        }
        let mark = s.notice_mark();
        assert!(crate::service_logins::may_carry_login(&s, origin));
        assert!(!crate::service_logins::may_carry_login(&s, "https://another.example.invalid"));
        assert!(s.notices_since(mark).is_empty());
        // Several saved connections and none chosen: refused, with no chooser queued by the export.
        let err = s.run("stac.exportScript", &json!({"url": origin, "collections": ["x"]})).unwrap_err();
        assert!(err.contains("a login is saved"), "{err}");
        // `anonymous` asks the search to send no login: nothing to refuse.
        assert!(s.run("stac.exportScript", &json!({"url": origin, "collections": ["x"], "anonymous": true})).is_ok());
    }

    /// An address past the 300 characters a comment holds is cut and says so, in the header of a
    /// script and in the notebook's intro; the request itself keeps the whole address.
    #[test]
    fn a_long_address_in_a_comment_says_it_was_cut() {
        let mut r = request(&["x"]);
        r.api = format!("https://example.test/{}", "a".repeat(400));
        r.post = format!("{}/search", r.api);
        for text in [python(&r).unwrap(), notebook(&r).unwrap(), bash(&r).unwrap(), cmd(&r).unwrap()] {
            assert!(text.contains("... (cut)"), "{text}");
        }
        assert!(bash(&r).unwrap().contains(&r.post), "the request keeps the whole address");
        let short = request(&["x"]);
        assert!(!python(&short).unwrap().contains("(cut)"));
    }

    /// A text-direction control in the address or a value is refused for every kind, not written.
    #[test]
    fn a_text_direction_control_is_refused_for_every_kind() {
        for bad in ["\u{202E}", "\u{2066}", "\u{200F}"] {
            let mut r = request(&["x"]);
            r.api = format!("https://example.test/a{bad}b");
            r.post = format!("{}/search", r.api);
            for kind in [Kind::Python, Kind::Notebook, Kind::Bash, Kind::Cmd, Kind::R, Kind::Rust] {
                assert!(render(kind, &r).unwrap_err().contains("text-direction"), "{kind:?} {bad:?}");
            }
            let mut r = request(&["x"]);
            r.body["collections"] = json!([format!("a{bad}b")]);
            assert!(render(Kind::Bash, &r).unwrap_err().contains("text-direction"));
        }
        assert!(render(Kind::Bash, &request(&["x"])).is_ok());
    }

    /// The search command says the same cuts as the export, from one helper.
    #[test]
    fn the_shared_helper_says_what_a_search_cuts_for_stac_search_too() {
        let mut s = Session::new(crate::Project::default());
        let many: Vec<String> = (0..60).map(|i| format!("c{i}")).collect();
        let p = json!({"collections": many, "limit": 500});
        let search = stac::search_params(&s, &p).unwrap();
        let mark = s.notice_mark();
        stac::say_cuts(&mut s, &p, &search);
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|m| m.contains("10 collection(s) past the first 50")), "{said:?}");
        assert!(said.iter().any(|m| m.contains("300 item(s) past the most")), "{said:?}");
        let clean = json!({"collections": ["a"], "limit": 20});
        let search = stac::search_params(&s, &clean).unwrap();
        let mark = s.notice_mark();
        stac::say_cuts(&mut s, &clean, &search);
        assert!(s.notices_since(mark).is_empty());
    }
}
