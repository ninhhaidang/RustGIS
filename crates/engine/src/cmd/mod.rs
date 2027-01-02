//! Every command, grouped by ribbon tab.

pub mod arcgis;
pub(crate) mod arcgis_pro;
pub(crate) mod block_ground;
pub(crate) mod block_model;
pub mod catalogs;
mod check_colors;
pub mod clipboard;
pub(crate) mod clipboard_source;
pub mod connections;
pub mod copernicus;
pub mod cube;
pub mod cube_catalog;
pub mod cube_mask;
pub mod deeplearning;
pub mod design;
pub mod diagram;
pub mod directions;
pub mod earthdata;
pub mod edit;
pub mod ee;
pub mod effects;
pub mod elevation_tiles;
pub mod embeddings;
pub mod exports;
pub mod extensions;
pub mod field;
pub(crate) mod field_changes;
pub mod geocode;
pub mod geolens;
pub mod geolibre;
pub mod given_paths;
pub mod gp;
pub mod gpkg;
pub mod graphics;
pub mod group;
pub(crate) mod group_file;
pub mod history;
pub mod imagery;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod in_blocks;
mod info_chart;
pub mod items;
pub(crate) mod join;
pub(crate) mod kept_read;
pub(crate) mod label_report;
pub mod labels;
pub mod layer;
pub mod layer_copy;
#[cfg(not(target_arch = "wasm32"))]
pub mod layer_picks;
pub mod layout;
mod missing_codes;
pub mod navigate;
pub mod nldi;
pub mod notebook;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod packages;
pub mod pg;
pub mod plugins;
pub mod portals;
pub mod presentation;
pub mod project;
pub mod publish;
pub mod qgis;
pub mod raster;
pub mod reads;
pub mod relief_presets;
pub mod repair;
pub mod report;
pub mod roads;
pub mod s3;
mod scale_ranges;
pub mod search;
pub mod select;
pub mod server_wait;
pub mod service;
pub mod service_added;
pub mod session_script;
pub mod share;
pub mod sharing;
pub mod shown;
mod similar;
pub mod sources;
pub mod sql;
pub mod stac;
pub mod stac_area;
pub mod stac_bands;
pub mod stac_download;
pub mod stac_mosaic;
pub mod stac_script;
pub mod surface;
pub mod symbology_copy;
pub mod table_stats;
pub(crate) mod terrain_blocks;
pub(crate) mod themes;
pub mod tile_export;
pub mod tiles;
pub mod time;
pub mod view;
pub mod webdata;
pub mod whole;
pub mod workflows;
pub mod workspace;
pub mod zarr;
pub(crate) mod zip_range;

use std::collections::HashMap;
use std::sync::OnceLock;

use rustgis_data::error::ErrorCode;
use serde_json::Value;

use crate::{CommandSpec, Session};

/// Collects the engine command registry, including project importers, for every front end.
pub fn all() -> Vec<CommandSpec> {
    let mut v = Vec::new();
    v.extend(project::commands());
    v.extend(qgis::commands());
    v.push(arcgis_pro::command());
    v.extend(geolibre::commands());
    v.extend(navigate::commands());
    v.extend(themes::commands());
    v.extend(geocode::commands());
    v.extend(directions::commands());
    v.extend(search::commands());
    v.extend(tiles::commands());
    v.extend(service::commands());
    v.extend(s3::commands());
    v.extend(sources::commands());
    v.extend(connections::commands());
    v.extend(layer::commands());
    v.push(roads::command());
    v.extend(join::commands());
    v.extend(diagram::commands());
    v.extend(group::commands());
    v.extend(layer_copy::commands());
    v.extend(symbology_copy::commands());
    v.extend(raster::commands());
    v.extend(relief_presets::commands());
    v.extend(repair::commands());
    v.extend(zarr::commands());
    v.extend(cube::commands());
    v.extend(cube_catalog::commands());
    v.extend(select::commands());
    v.extend(edit::commands());
    v.extend(elevation_tiles::commands());
    v.extend(clipboard::commands());
    v.extend(labels::commands());
    v.extend(graphics::commands());
    v.extend(layout::commands());
    v.extend(report::commands());
    v.extend(presentation::commands());
    v.extend(notebook::commands());
    v.extend(items::commands());
    v.extend(design::commands());
    v.extend(workflows::commands());
    v.extend(effects::commands());
    v.extend(imagery::commands());
    v.extend(deeplearning::commands());
    v.extend(view::commands());
    v.push(check_colors::command());
    v.extend(scale_ranges::commands());
    v.extend(workspace::commands());
    v.extend(gp::commands());
    v.extend(history::commands());
    v.extend(session_script::commands());
    v.extend(share::commands());
    v.extend(sql::commands());
    v.extend(pg::commands());
    v.extend(gpkg::commands());
    v.extend(publish::commands());
    v.extend(plugins::commands());
    v.extend(extensions::commands());
    v.extend(sharing::commands());
    v.extend(geolens::commands());
    v.extend(stac::commands());
    v.extend(stac_area::commands());
    v.extend(stac_bands::commands());
    v.extend(stac_download::commands());
    v.extend(stac_script::commands());
    v.extend(stac_mosaic::commands());
    v.extend(portals::commands());
    v.extend(catalogs::commands());
    v.extend(webdata::commands());
    v.extend(embeddings::commands());
    v.extend(earthdata::commands());
    v.extend(copernicus::commands());
    v.extend(arcgis::commands());
    v.extend(ee::commands());
    v.extend(nldi::commands());
    v.extend(time::commands());
    v
}

/// Looks up a built-in command by id without a session.
pub fn spec(id: &str) -> Option<&'static CommandSpec> {
    static SPECS: OnceLock<HashMap<&'static str, CommandSpec>> = OnceLock::new();
    SPECS
        .get_or_init(|| {
            let commands = all();
            let mut by_id = HashMap::with_capacity(commands.len());
            for command in commands {
                by_id.entry(command.id).or_insert(command);
            }
            by_id
        })
        .get(id)
}

/// A required parameter that its parser could not read. Null is supplied input too;
/// choosing the code from the original value avoids calling a wrong type missing.
pub(crate) fn required_parameter(p: &Value, key: &str, detail: &str) -> String {
    let code = if p.get(key).is_none() { ErrorCode::MissingParameter } else { ErrorCode::InvalidParameter };
    code.message(detail)
}

/// Preserves a [`rustgis_data::DataError`]'s typed code at the front of a plain command error.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn data_error_message(e: &rustgis_data::DataError) -> String {
    e.code().map_or_else(|| e.to_string(), |code| code.message(e))
}

/// Parse a user-supplied CRS and report an explicit WKT compatibility choice, or a shift its WKT
/// gives that isn't applied.
pub(crate) fn parse_crs(s: &mut Session, text: &str) -> Result<rustgis_data::raster::Crs, String> {
    let crs = rustgis_data::raster::Crs::parse_coded(text)?;
    if let Some(note) = rustgis_data::raster::wkt::typed_crs_note(text, crs) {
        s.say_warning(note.prefixed("crs"));
    }
    Ok(crs)
}

/// Counts a coordinate system a command is given against those typed in commands, before a reader
/// that takes it as a file's: limit and length errors are returned, and any other is left to the
/// reader to report.
pub(crate) fn count_typed_crs(text: &str) -> Result<(), String> {
    let text = text.trim();
    let read = if text.contains('[') {
        rustgis_data::raster::wkt::read_wkt_noted_as(text, true).map(drop)
    } else {
        rustgis_data::raster::Crs::parse_typed(text).map(drop)
    };
    match read {
        Err(e) if e.starts_with("too many") || e.starts_with("coordinate system definition is too long") => Err(e),
        _ => Ok(()),
    }
}

/// `text`, given as a command's `key`, when it has at most `limit` characters; else an error
/// saying how long it is and what `of` takes. A name or a text a command is given is refused rather
/// than cut without a word (#1888), as `layer.rename` refuses a long name (#1817). Characters are
/// counted, not bytes.
pub(crate) fn within(key: &str, of: &str, text: &str, limit: usize) -> Result<String, String> {
    let n = text.chars().count();
    if n > limit {
        return Err(ErrorCode::InvalidParameter.message(format!("{key} is {n} characters: {of} takes at most {limit}")));
    }
    Ok(text.to_string())
}

/// The `name` a command is given, trimmed, when it has at most `max` characters; else an error, as
/// [`within`] gives. None when no name or a blank one is given.
pub(crate) fn name_given(p: &Value, of: &str, max: usize) -> Result<Option<String>, String> {
    ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(|n| within("name", of, n, max)).transpose()
}

/// `items`, given as a command's `key`, when there are at most `limit`; else an error saying how
/// many there are and how many `of` takes, rather than the rest dropped without a word (#1888).
pub(crate) fn at_most<T>(key: &str, of: &str, items: &[T], limit: usize) -> Result<(), String> {
    if items.len() > limit {
        return Err(ErrorCode::InvalidParameter.message(format!("{key} has {} entries: {of} takes at most {limit}", items.len())));
    }
    Ok(())
}

/// Report a CRS already validated by a pure options parser, after its options were applied.
pub(crate) fn say_crs_note(s: &mut Session, text: &str) {
    if let Ok(crs) = rustgis_data::raster::Crs::parse_typed(text)
        && let Some(note) = rustgis_data::raster::wkt::typed_crs_note(text, crs)
    {
        s.say_warning(note.prefixed("crs"));
    }
}

/// What a save to a database table calls itself in a notice: the layer and the table, or the one
/// name when they are the same (`wells: 1 date-time…`, not `wells: wells: 1 date-time…`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn saved_target(layer: &str, table: &str) -> String {
    if layer == table { layer.to_string() } else { format!("{layer}: {table}") }
}

/// What a save to `target`'s table says of the `n` features whose heights or measures it left out,
/// as the table holds none, or only its `z` or its `m`, or (both true) one of the two in each row.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn saved_zm_note(n: usize, (z, m): (bool, bool), target: &str) -> Option<rustgis_data::loss::Note> {
    let (what, holds) = match (z, m) {
        (true, true) => ("Z or M values (heights or measures)", "one of the two in each row"),
        (true, false) => ("M values (measures)", "x, y and heights only"),
        (false, true) => ("Z values (heights)", "x, y and measures only"),
        (false, false) => ("Z or M values (heights or measures)", "x and y only"),
    };
    (n > 0).then(|| {
        rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedZm,
            format!("{target}: {n} feature(s) had {what}, which weren't saved and stay in the project's layer: the table holds {holds}"),
        )
    })
}

/// An opaque colour under `k`: absent `None`, null `Some(None)`, `"#RRGGBB"` `Some(Some(colour))`;
/// anything else, a translucent `#RRGGBBAA` included, refused.
pub(crate) fn opaque_color(p: &Value, k: &str) -> Result<Option<Option<rustgis_map::Rgba>>, String> {
    match p.get(k) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(c)) => rustgis_map::Rgba::from_opaque_hex(c)
            .map(|rgba| Some(Some(rgba)))
            .ok_or_else(|| ErrorCode::InvalidParameter.message(format!("{k} must be \"#RRGGBB\" (opaque), not '{c}'"))),
        Some(_) => Err(ErrorCode::InvalidParameter.message(format!("{k} must be \"#RRGGBB\" or null"))),
    }
}

pub(crate) fn ps<'a>(p: &'a Value, k: &str) -> Option<&'a str> {
    p.get(k).and_then(Value::as_str)
}

/// An optional field name: absent or null is none, text is its name, and another type is refused.
pub(crate) fn field_param<'a>(p: &'a Value, k: &str) -> Result<Option<&'a str>, String> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) => Ok(Some(name)),
        Some(other) => Err(ErrorCode::InvalidParameter.message(format!("{k} must be text, not {other}"))),
    }
}

pub(crate) fn f(p: &Value, k: &str) -> Option<f64> {
    p.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).filter(|x: &f64| x.is_finite())
}

/// Refuses `k` when it is given (and not null) and isn't `took`, what the command takes of it: a
/// value past its range, held to it, or one that isn't a number. `range` says what it takes.
pub(crate) fn kept(p: &Value, k: &str, took: Option<f64>, range: &str) -> Result<(), String> {
    match p.get(k).filter(|v| !v.is_null()) {
        Some(v) if f(p, k).is_none() || f(p, k) != took => Err(format!("{k} {v}: {range}")),
        _ => Ok(()),
    }
}

/// A whole number from an integer, a float with no fraction, or a numeric string (forms send
/// numbers as floats).
pub(crate) fn uint(p: &Value, k: &str) -> Option<u64> {
    f(p, k).filter(|x| *x >= 0.0 && x.fract() == 0.0 && *x <= u64::MAX as f64).map(|x| x as u64)
}

pub(crate) use rustgis_analysis::whole_u64;

/// Moves item `from` of `items` to `p`'s `to` (0: first; past the end: last) for `map.move` and
/// `layout.move`, and gives where it went. A move to where the item is changes nothing and leaves
/// no undo step.
pub(crate) fn move_item<T>(s: &mut Session, items: impl Fn(&mut Session) -> &mut Vec<T>, from: usize, p: &Value) -> Result<usize, String> {
    let to = uint(p, "to").ok_or_else(|| required_parameter(p, "to", "to is required (an index)"))?;
    let v = items(s);
    if from >= v.len() {
        return Err("no such item".into());
    }
    let to = usize::try_from(to).unwrap_or(usize::MAX).min(v.len() - 1);
    if to == from {
        s.request_only = true;
    } else {
        let item = v.remove(from);
        v.insert(to, item);
    }
    Ok(to)
}

/// Where the item at `at` is after [`move_item`] took the one at `from` to `to`.
pub(crate) fn after_move(at: usize, from: usize, to: usize) -> usize {
    match at {
        a if a == from => to,
        a if from < a && a <= to => a - 1,
        a if to <= a && a < from => a + 1,
        a => a,
    }
}

/// The longest name a map or a layout keeps.
pub(crate) const MAX_NAME: usize = 200;

/// `base` (cut to [`MAX_NAME`] characters), or the first of `base 2`, `base 3`… that `taken`
/// doesn't claim; the number fits in the [`MAX_NAME`] characters.
pub(crate) fn numbered(base: &str, taken: impl Fn(&str) -> bool) -> String {
    numbered_within(base, MAX_NAME, taken)
}

pub(crate) use rustgis_map::layout::numbered_within;

/// [`numbered_within`] for an item's name, with the notice to give when the number that tells it
/// apart cuts the name. It is the same notice `task.new` gives (#1888). `command` is the command's
/// title, such as "New Report", and `item` is what has that name already, such as "a report".
/// `whose` says where the name came from: "the name given", or another phrase for a name the
/// command made or read from a file. `base` is within `max` characters.
pub(crate) fn numbered_saying(
    command: &str,
    item: &str,
    whose: &str,
    base: &str,
    max: usize,
    taken: impl Fn(&str) -> bool,
) -> (String, Option<String>) {
    let name = numbered_within(base, max, taken);
    // The number cut the name when less of `base` is left before it than was given.
    let cut = match name.rsplit_once(' ') {
        Some((kept, number)) if name != base && kept.chars().count() < base.chars().count() => Some(format!(
            "{command}: {item} has that name already, so {whose} is cut to {} characters to fit \" {number}\"",
            kept.chars().count()
        )),
        _ => None,
    };
    (name, cut)
}

/// A copy's name: the one `given` (trimmed; the caller refuses one past [`MAX_NAME`]), else
/// `<original> copy` with the original cut so " copy" fits; then [`numbered`] by `taken`. With the
/// notice to give when that cut part of the name ([`name_cut`]); `command` is the command's title.
pub(crate) fn copy_name(command: &str, given: Option<&str>, original: &str, taken: impl Fn(&str) -> bool) -> (String, Option<String>) {
    const COPY: &str = " copy";
    let (base, whole, whose) = match given.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => (n.to_string(), n.to_string(), "the name given"),
        None => {
            (original.chars().take(MAX_NAME - COPY.len()).chain(COPY.chars()).collect(), format!("{original}{COPY}"), "the copy's name")
        }
    };
    let name = numbered(&base, taken);
    let cut = name_cut(command, whose, &whole, &name);
    (name, cut)
}

/// The notice to give when `name`, the name a command kept, doesn't keep all of `given`, the name
/// it was making (#2639): cut to a limit, or cut to fit what follows it (" copy", " 2"), as
/// [`numbered`] and [`copy_name`] do. `command` is the command's title, such as "Duplicate Map",
/// and `whose` says where the name came from ("the name given", "the copy's name"). None when the
/// whole of `given` is kept.
pub(crate) fn name_cut(command: &str, whose: &str, given: &str, name: &str) -> Option<String> {
    let kept = given.chars().zip(name.chars()).take_while(|(a, b)| a == b).count();
    if kept >= given.chars().count() {
        return None;
    }
    let after: String = name.chars().skip(kept).collect();
    Some(if after.is_empty() {
        format!("{command}: {whose} is cut to {kept} characters")
    } else {
        format!("{command}: {whose} is cut to {kept} characters to fit \"{after}\"")
    })
}

/// Gives the [`name_cut`] notice, if any.
pub(crate) fn say_name_cut(s: &mut Session, command: &str, whose: &str, given: &str, name: &str) {
    if let Some(cut) = name_cut(command, whose, given, name) {
        s.notify(cut, false);
    }
}

/// The most unread true/false parameters one command names in its notice.
const MAX_UNREAD_BOOLS: usize = 8;
/// The most further unread parameters one command counts after those it names.
const MAX_UNREAD_BOOLS_COUNTED: usize = 256;
/// The longest value a notice quotes for an unread true/false parameter; a longer one is said by
/// its length, so no part of it (a key pasted by mistake) shows.
const MAX_UNREAD_BOOL_TEXT: usize = 40;

/// The true/false parameters the running command could not read: each distinct parameter and
/// value (by a hash of both) with what the notice says of it, then the hashes of those past
/// [`MAX_UNREAD_BOOLS`], counted once each.
/// `open` counts the [`UnreadBoolsScope`]s open, so only the outermost one says them.
#[derive(Default)]
struct UnreadBools {
    named: Vec<(u64, String)>,
    more: Vec<u64>,
    open: u32,
}

thread_local! {
    /// What [`b`] could not read while the outermost command runs on this thread; said by
    /// [`take_unread_bools`] once the command is done.
    static UNREAD_BOOLS: std::cell::RefCell<UnreadBools> = std::cell::RefCell::default();
}

/// Text read as a true/false parameter: true, false, yes, no, on, off, 1 or 0, in any case and
/// with spaces around it; anything else is `None`.
pub fn bool_text(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" | "1" => Some(true),
        "false" | "no" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// A true/false parameter's value: a JSON boolean, the number 1 or 0, or text [`bool_text`]
/// reads; anything else is `None`.
pub fn bool_value(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(x) => Some(*x),
        Value::String(s) => bool_text(s),
        Value::Number(n) => match n.as_f64() {
            Some(1.0) => Some(true),
            Some(0.0) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The true/false keys a download request carries to how it is read: a service's features, a
/// coverage, and an anonymous read. Each is read with [`read_flag`], and a queued request keeps
/// them as JSON booleans, so text such as `"true"` means what `true` does all the way through.
pub const READ_FLAGS: [&str; 3] = ["service", "coverage", "anonymous"];

/// One of [`READ_FLAGS`] in `p`, as [`bool_value`] reads it: `"true"` as text counts as `true` does.
pub fn read_flag(p: &Value, key: &str) -> bool {
    p.get(key).and_then(bool_value) == Some(true)
}

/// Whether parameters ask for an anonymous read ([`read_flag`]). Everything that reads the key
/// decides with this, so no path attaches a stored login to a read asked anonymously.
pub fn asks_anonymous(p: &Value) -> bool {
    read_flag(p, "anonymous")
}

/// How [`b`] reads a true/false parameter without recording an unread-value notice: `None` for
/// null, [`bool_value`] first, then any other text as `false`, and any other value as `None`.
pub(crate) fn bool_param_value(v: &Value) -> Option<bool> {
    if v.is_null() {
        return None;
    }
    bool_value(v).or_else(|| v.is_string().then_some(false))
}

/// A true/false parameter, as [`bool_value`] reads it. Other text (such as `"auto"`) is read as
/// false, as before; another number, a list or an object is `None` (left as it was), as before;
/// either way the command's notice names it (#1600). A missing or null parameter is `None`.
pub(crate) fn b(p: &Value, k: &str) -> Option<bool> {
    let v = p.get(k).filter(|v| !v.is_null())?;
    let read = bool_value(v);
    if read.is_none() {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (k, v.to_string()).hash(&mut h);
        let id = h.finish();
        UNREAD_BOOLS.with(|u| {
            let mut u = u.borrow_mut();
            if u.named.iter().any(|(n, _)| *n == id) || u.more.contains(&id) {
                return;
            }
            if u.named.len() < MAX_UNREAD_BOOLS {
                let quoted = |t: &str, q: &str| {
                    let n = t.chars().count();
                    if n <= MAX_UNREAD_BOOL_TEXT { format!("{q}{t}{q}") } else { format!("a value of {n} characters") }
                };
                let shown = match v {
                    Value::String(t) => format!("{} (read as false)", quoted(t, "\"")),
                    Value::Array(_) => "a list (ignored)".to_string(),
                    Value::Object(_) => "an object (ignored)".to_string(),
                    other => format!("{} (ignored)", quoted(&other.to_string(), "")),
                };
                u.named.push((id, format!("{k} = {shown}")));
            } else if u.more.len() < MAX_UNREAD_BOOLS_COUNTED {
                u.more.push(id);
            }
        });
    }
    bool_param_value(v)
}

/// Reads the true/false parameter `k` of `p` now, on the command's thread (where an unreadable
/// value is said), and puts what was read back as a JSON boolean, for work done on another
/// thread to read without a word. A value read as nothing (null, or ignored) is left as it is.
pub(crate) fn settle_bool(p: &mut Value, k: &str) {
    if let Some(v) = b(p, k)
        && let Some(o) = p.as_object_mut()
    {
        o.insert(k.to_string(), Value::Bool(v));
    }
}

/// Forgets unread true/false parameters left from outside a command.
pub(crate) fn clear_unread_bools() {
    UNREAD_BOOLS.with(|u| {
        let mut u = u.borrow_mut();
        *u = UnreadBools { open: u.open, ..UnreadBools::default() };
    });
}

/// A stretch of work (a command, a script, a background start) whose unread true/false
/// parameters are said together when it ends: opened by [`UnreadBoolsScope::open`]; only the
/// outermost one collects and says them, so one opened inside another changes nothing. Dropping
/// it (a panic included) closes it.
pub(crate) struct UnreadBoolsScope {
    outermost: bool,
}

impl UnreadBoolsScope {
    pub(crate) fn open() -> Self {
        let outermost = UNREAD_BOOLS.with(|u| {
            let mut u = u.borrow_mut();
            u.open = u.open.saturating_add(1);
            u.open == 1
        });
        if outermost {
            clear_unread_bools();
        }
        Self { outermost }
    }

    /// Closes it: the notice for what it couldn't read when it is the outermost one.
    pub(crate) fn close(self) -> Option<String> {
        if self.outermost { take_unread_bools() } else { None }
    }
}

impl Drop for UnreadBoolsScope {
    fn drop(&mut self) {
        UNREAD_BOOLS.with(|u| {
            let mut u = u.borrow_mut();
            u.open = u.open.saturating_sub(1);
        });
    }
}

/// The notice for the true/false parameters the command just run could not read, if any.
pub(crate) fn take_unread_bools() -> Option<String> {
    let (named, more) = UNREAD_BOOLS.with(|u| {
        let mut u = u.borrow_mut();
        (std::mem::take(&mut u.named), std::mem::take(&mut u.more))
    });
    if named.is_empty() {
        return None;
    }
    let mut list: Vec<String> = named.into_iter().map(|(_, said)| said).collect();
    match more.len() {
        0 => {}
        n if n >= MAX_UNREAD_BOOLS_COUNTED => list.push(format!("{n} or more others")),
        n => list.push(format!("{n} more")),
    }
    Some(format!("Not read as true or false: {} (a true/false parameter takes true, false, yes, no, on, off, 1 or 0)", list.join(", ")))
}

/// Shared absence reported by layer conditions before command execution.
pub(crate) const NO_ACTIVE_LAYER: &str = "select a layer in the Layers pane first";
pub(crate) const NO_ACTIVE_RASTER: &str = "select a raster layer in the Layers pane first";
pub(crate) const FEATURE_LAYER_REQUIRED: &str = "this works on feature layers, not rasters";
pub(crate) const RASTER_LAYER_REQUIRED: &str = "this works on raster layers";
pub(crate) const NO_ACTIVE_POLYGONS: &str = "select a layer containing polygons in the Layers pane first";

pub(crate) fn need_layer(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(_) => None,
        None => Some(NO_ACTIVE_LAYER),
    }
}

/// A layer is active, or the command's parameters name a standalone table (`"table"`,
/// [`Session::named_table`]).
pub(crate) fn need_layer_or_table(s: &Session) -> Option<&'static str> {
    if s.condition_table.is_some() { None } else { need_layer(s) }
}

/// A feature (vector) layer is active.
pub(crate) fn need_feature_layer(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if !l.is_raster() => None,
        Some(_) => Some(FEATURE_LAYER_REQUIRED),
        None => Some(NO_ACTIVE_LAYER),
    }
}

/// A feature (vector) layer is active, or the command names a standalone table (by `"table"` or
/// as `"layer"`: [`table_given_as_layer`]).
pub(crate) fn need_feature_layer_or_table(s: &Session) -> Option<&'static str> {
    if s.condition_table.is_some() { None } else { need_feature_layer(s) }
}

/// The standalone table, as its position among the project's tables, that `p["layer"]` names where
/// no layer has that name or id. `None` when it names a layer, or nothing at all.
pub(crate) fn table_given_as_layer(s: &Session, p: &Value) -> Option<usize> {
    let Some(Value::String(name)) = p.get("layer") else { return None };
    if given_layer(s.map(), p, "layer").is_some_and(|l| l.is_ok()) {
        return None;
    }
    crate::project::find_table(&s.project.tables, name)
}

/// The map has layers, or the project has a standalone table (Select By Attributes takes either).
pub(crate) fn need_layers_or_tables(s: &Session) -> Option<&'static str> {
    if s.map().layers.is_empty() && s.project.tables.is_empty() { Some("the map has no layers or tables") } else { None }
}

pub(crate) fn need_layers(s: &Session) -> Option<&'static str> {
    if s.map().layers.is_empty() { Some("the map has no layers") } else { None }
}

/// Whether the map holds nothing but its basemap: no layer and no data tile layer (a cloud-optimised
/// GeoTIFF, a PMTiles or MBTiles archive, or an overlay). `layers` is the source of truth: a group only
/// holds ids of layers in `layers`, so a group with no live layers (an empty one, or one whose layers
/// were removed) does not count as content. Hidden content counts, a layer or a tile layer the
/// user hid alike: the map holds data and a view the user chose, so adding a layer leaves that view
/// alone. A data archive counts even when it draws as a basemap: it carries no overlay flag, so it
/// cannot be told from a basemap archive (a deliberate choice). The first content added to such a map
/// is framed; adding to a map that holds something leaves the view where the user put it.
pub(crate) fn map_is_empty(s: &Session) -> bool {
    let m = s.map();
    m.layers.is_empty() && !holds_tile_data(m)
}

/// Why a grid isn't drawn in a local engineering system (#1971).
pub(crate) const ENGINEERING_GRID: &str =
    "crs: a grid is drawn on the globe, where a local engineering drawing has no place; a drawing's frame has no grid";

/// Whether `m` has web tiles that are data rather than its basemap: an overlay, or tiles of a
/// file or archive (COG, PMTiles, MBTiles).
pub(crate) fn holds_tile_data(m: &rustgis_map::Map) -> bool {
    m.tiles.iter().any(|t| {
        t.overlay || matches!(t.kind, rustgis_map::TileKind::Cog | rustgis_map::TileKind::PmTiles | rustgis_map::TileKind::MbTiles)
    })
}

/// The condition a command that needs a selection gives without one, coded as such when it fails.
pub(crate) const NOTHING_SELECTED: &str = "nothing is selected";

pub(crate) fn need_selection(s: &Session) -> Option<&'static str> {
    if s.map().selection_count() == 0 { Some(NOTHING_SELECTED) } else { None }
}

/// Something is selected: features of a layer, or rows of a standalone table.
pub(crate) fn need_any_selection(s: &Session) -> Option<&'static str> {
    if s.map().selection_count() == 0 && s.project.tables.iter().all(|t| t.selection.is_empty()) { Some(NOTHING_SELECTED) } else { None }
}

/// Borrowed executor selectors for a known ordered map activation. Project data is never cloned.
#[derive(Clone, Copy)]
pub(crate) struct InputContext<'a> {
    session: &'a Session,
    pub project: &'a crate::Project,
    pub active_map: usize,
    pub active_layer: Option<u32>,
}
/// Shared by live executors and their pure input resolvers, preserving the same selector rules.
pub(crate) trait InputSource {
    fn input_context(&self) -> InputContext<'_>;
}
impl InputSource for Session {
    fn input_context(&self) -> InputContext<'_> {
        InputContext { session: self, project: &self.project, active_map: self.project.active_map, active_layer: self.active_layer }
    }
}
impl InputSource for InputContext<'_> {
    fn input_context(&self) -> InputContext<'_> {
        *self
    }
}
impl std::ops::Deref for InputContext<'_> {
    type Target = Session;
    fn deref(&self) -> &Session {
        self.session
    }
}
impl<'a> InputContext<'a> {
    /// Views live data with only the approved map/default scalar transition applied.
    pub fn at(session: &'a Session, selection: Selection) -> Self {
        Self { session, project: &session.project, active_map: selection.map, active_layer: selection.layer }
    }
    /// The real map, selected by the same valid index convention as Session::map.
    pub fn map(&self) -> &'a rustgis_map::Map {
        self.project.maps.get(self.active_map).or_else(|| self.project.maps.first()).unwrap_or_else(|| self.session.map())
    }
    /// Captures only map/default scalars; layer-selection bookkeeping is left exactly as stored.
    pub fn selection(&self) -> Selection {
        Selection { map: self.active_map, layer: self.active_layer, names_changed: false }
    }
    /// Resolves numeric, name-before-id and default layer choices for both planner and executor.
    pub fn layer_id(&self, p: &Value) -> Result<u32, String> {
        let map = self.map();
        match given_layer(map, p, "layer") {
            Some(layer) => layer.map(|l| l.id),
            None => self
                .active_layer
                .filter(|id| map.layer(*id).is_some())
                .ok_or_else(|| rustgis_data::error::ErrorCode::NoActiveLayer.message(NO_ACTIVE_LAYER)),
        }
    }
    /// Uses the original raw selection fields, including their behavior after map activation.
    pub fn selected_layers(&self) -> Vec<u32> {
        let picked: &[u32] = if self.session.layer_selection_of == self.active_layer { &self.session.layer_selection } else { &[] };
        self.map().layers.iter().map(|l| l.id).filter(|id| picked.contains(id) || self.active_layer == Some(*id)).collect()
    }
}
/// The layer of `map` that `p[key]` gives by its id, its name, or its id as text, as
/// [`InputContext::layer_id`] reads `layer` (#3509); `None` when `key` gives neither.
pub(crate) fn given_layer<'a>(map: &'a rustgis_map::Map, p: &Value, key: &str) -> Option<Result<&'a rustgis_map::Layer, String>> {
    Some(match p.get(key)? {
        Value::Number(n) => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .and_then(|id| map.layer(id))
            .ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer with id {n}"))),
        Value::String(s) => map
            .layer_by_name(s)
            .or_else(|| s.parse::<u32>().ok().and_then(|id| map.layer(id)))
            .ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{s}'"))),
        _ => return None,
    })
}
/// The name of the layer `p[key]` gives, for a command that looks a layer up by name: an id, or
/// an id as text, reads as that layer's name (#3509); other text is passed on as given.
pub(crate) fn given_layer_name<'a>(map: &'a rustgis_map::Map, p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        Some(Value::String(s)) if map.layer_by_name(s).is_none() => {
            s.parse::<u32>().ok().and_then(|id| map.layer(id)).map_or(Ok(Some(s.as_str())), |l| own_name(map, l).map(Some))
        }
        Some(Value::String(s)) => Ok(Some(s)),
        Some(v) if !v.is_null() && !v.is_number() => Err(format!("{key} is a layer's name or id")),
        _ => given_layer(map, p, key).transpose()?.map(|l| own_name(map, l)).transpose(),
    }
}
/// `layer`'s name, for a command that finds its layer again by name: refused when an earlier
/// layer of `map` has the same name, as the name would find that one instead (#3509).
pub(crate) fn own_name<'a>(map: &rustgis_map::Map, layer: &'a rustgis_map::Layer) -> Result<&'a str, String> {
    match map.layer_by_name(&layer.name) {
        Some(found) if found.id != layer.id => {
            Err(format!("two layers are named '{}': rename one, or give a layer whose name is its own", layer.name))
        }
        _ => Ok(&layer.name),
    }
}
/// Only scalar choices a pure owner transition can model without running a handler.
#[derive(Clone, Copy)]
pub(crate) struct Selection {
    pub map: usize,
    pub layer: Option<u32>,
    /// A prior rename preserves defaults, but subsequent named/stored map selectors need a new review.
    pub names_changed: bool,
}

/// Why a resolver couldn't list the files an operation reads or writes ([`Inputs::file_places`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Unlisted {
    /// Nothing more is known.
    #[default]
    Unknown,
    /// A save would replace this existing file, which isn't the open project's.
    Replaces(std::path::PathBuf),
    /// This file couldn't be checked against the open project's (an error other than not found).
    Unchecked(std::path::PathBuf),
    /// The call itself is refused, for this reason.
    Refused(String),
    /// A raster's or Shapefile's companion files weren't listed: its folder has more entries than RustGIS looks through.
    LargeFolder(std::path::PathBuf),
    /// An Arc/Info grid's folder couldn't be listed (it can be searched, not read): nothing more is known of its files, but
    /// the folder is bound, so the files read there are checked as they are opened.
    UnlistedFolder(std::path::PathBuf),
}

/// Pure references selected by an executor, before it loads data or changes the session.
/// Stored selector state is private equality data; output roles are not consulted here.
pub(crate) struct Inputs {
    pub layers: Vec<(u64, u32)>,
    pub maps: Vec<u64>,
    /// What drawing the maps selected by [`tiles::render_inputs`] reads: from each map as it is
    /// drawn, which a frame that follows a map theme shows with other layers than the map (#4887).
    pub reach: crate::policy::Effects,
    pub tables: Vec<u32>,
    pub future_layers: Vec<String>,
    pub state: serde_json::Value,
    pub unresolved: bool,
    /// Public destination data, separately sanitized for review; never private selector state.
    pub review_places: Vec<String>,
    /// Complete local file inputs and outputs for Full access. Unknown or partial bindings are `None`.
    pub file_places: Option<Vec<std::path::PathBuf>>,
    /// The file the call names, when it names one: Full access checks it whether or not it's there.
    pub file_given: Option<std::path::PathBuf>,
    /// A local file the call reads whole, bound only by its run's open guard; it does not affect
    /// the decision or its message.
    pub file_read: Option<std::path::PathBuf>,
    /// Why `file_places` is `None`, when the resolver knows: the policy's refusal says so.
    pub unlisted: Unlisted,
    /// This owner actually selected the ordinary active/default layer.
    pub uses_default: bool,
}
impl Inputs {
    /// Captures existing layer identities, including their owning maps.
    pub fn layers<'a>(layers: impl IntoIterator<Item = (&'a rustgis_map::Map, &'a rustgis_map::Layer)>) -> Self {
        Self {
            layers: layers.into_iter().map(|(m, l)| (m.instance_id(), l.id)).collect(),
            maps: Vec::new(),
            reach: crate::policy::Effects::NONE,
            tables: Vec::new(),
            future_layers: Vec::new(),
            state: serde_json::Value::Null,
            unresolved: false,
            review_places: Vec::new(),
            file_places: None,
            file_given: None,
            file_read: None,
            unlisted: Unlisted::Unknown,
            uses_default: false,
        }
    }
}

impl Inputs {
    /// Keeps scalar names and evolving defaults on the planner's existing in-run target paths.
    pub fn single_layer(s: &InputContext<'_>, p: &serde_json::Value) -> Result<Self, String> {
        match p.get("layer") {
            Some(serde_json::Value::String(name)) => Self::primary(s, p).or_else(|_| Self::named(s.map(), [name.as_str()])),
            Some(serde_json::Value::Number(_)) => Self::primary(s, p),
            _ => {
                let mut inputs = Self::layers(std::iter::empty());
                inputs.uses_default = true;
                Ok(inputs)
            }
        }
    }

    /// Literal names, exactly as map.layer_by_name resolves them (no numeric/default fallback).
    pub fn named<'a>(map: &rustgis_map::Map, names: impl IntoIterator<Item = &'a str>) -> Result<Self, String> {
        let mut inputs = Self::layers(std::iter::empty());
        for name in names {
            match map.layer_by_name(name) {
                Some(l) => inputs.layers.push((map.instance_id(), l.id)),
                None => inputs.future_layers.push(name.to_string()),
            }
        }
        Ok(inputs)
    }

    /// Binds the layer `p[key]` gives, as [`given_layer`] reads it: a name may also be a layer
    /// a batch has yet to add, as [`Inputs::named`] binds it; an id names a layer already there.
    pub fn given(map: &rustgis_map::Map, p: &serde_json::Value, key: &str) -> Result<Option<Self>, String> {
        match (given_layer(map, p, key), p.get(key)) {
            (Some(Err(_)), Some(serde_json::Value::String(name))) => Self::named(map, [name.as_str()]).map(Some),
            (found, _) => found.transpose().map(|l| l.map(|l| Self::layers([(map, l)]))),
        }
    }

    /// The ordinary primary selector uses Session's exact numeric/name/default semantics.
    pub fn primary(s: &impl InputSource, p: &serde_json::Value) -> Result<Self, String> {
        let context = s.input_context();
        let s = &context;
        let id = s.layer_id(p)?;
        Ok(Self {
            layers: vec![(s.map().instance_id(), id)],
            maps: Vec::new(),
            reach: crate::policy::Effects::NONE,
            tables: Vec::new(),
            future_layers: Vec::new(),
            state: serde_json::Value::Null,
            unresolved: false,
            review_places: Vec::new(),
            file_places: None,
            file_given: None,
            file_read: None,
            unlisted: Unlisted::Unknown,
            uses_default: !matches!(p.get("layer"), Some(serde_json::Value::String(_) | serde_json::Value::Number(_))),
        })
    }
}

impl Inputs {
    /// A file-held or missing reference that an exact Ask cannot resolve without doing work.
    pub fn unresolved() -> Self {
        let mut inputs = Self::layers(std::iter::empty());
        inputs.unresolved = true;
        inputs
    }
    /// Lists the files an export of `maps` to `p`'s `path` reads and writes, when they can all be
    /// listed ([`whole::drawn_file_places`]), or keeps why not.
    pub fn list_export<'a>(&mut self, maps: impl IntoIterator<Item = &'a rustgis_map::Map>, p: &serde_json::Value) {
        match whole::drawn_file_places(maps) {
            Ok(places) => {
                self.file_places = places.zip(ps(p, "path")).map(|(mut places, path)| {
                    places.push(path.into());
                    places
                });
            }
            Err(unlisted) => self.unlisted = unlisted,
        }
    }
    /// Combines operation-owned dependency selections without widening to unrelated namespaces.
    pub fn extend(&mut self, other: Self) {
        self.layers.extend(other.layers);
        self.maps.extend(other.maps);
        self.reach = self.reach.union(other.reach);
        self.tables.extend(other.tables);
        self.future_layers.extend(other.future_layers);
        self.unresolved |= other.unresolved;
        self.review_places.extend(other.review_places);
        self.file_places = self.file_places.take().zip(other.file_places).map(|(mut ours, theirs)| {
            ours.extend(theirs);
            ours
        });
        self.file_given = self.file_given.take().or(other.file_given);
        self.file_read = self.file_read.take().or(other.file_read);
        if self.unlisted == Unlisted::Unknown {
            self.unlisted = other.unlisted;
        }
        self.uses_default |= other.uses_default;
        if !other.state.is_null() {
            self.state = if self.state.is_null() { other.state } else { serde_json::json!([self.state, other.state]) };
        }
    }
}
