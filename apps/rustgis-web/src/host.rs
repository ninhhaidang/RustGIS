//! The page that hosts the web app supplying Open and Save (`window.rustgisHost`): the decisions,
//! kept apart from the JavaScript calls (`host_js.rs`) so they are tested natively.
//!
//! The host page defines `window.rustgisHost` (same-origin script on the page itself) before the
//! module starts, with any of: `pick({purpose, extensions, multiple})` (Open and Add Data),
//! `save({name, bytes})` (Save, Save As and every export) and `onReady(api)` (a handle to add a web
//! address or open a project by its address). The members are read at each call; a missing one
//! leaves the browser's own dialog and download as they are, and under `?embed` all are ignored
//! ([`members_allowed`]). The contract is in
//! `docs/installation.md`.

use std::collections::VecDeque;

use rustgis_ui_egui::{i18n, tl};
use serde_json::{Value, json};

/// The most entries of a host's answer to `pick` that are looked at.
pub(crate) const MAX_ENTRIES: usize = 256;
/// The longest web address taken from the host page.
pub(crate) const MAX_URL_BYTES: usize = 8 * 1024;
/// The most UTF-16 units of a name read from the host page before it is copied: a path may lead
/// to the file name, which is what is kept.
#[cfg(target_arch = "wasm32")]
pub(crate) const MAX_NAME_INPUT: u32 = 4096;
/// The longest file name taken from the host page.
pub(crate) const MAX_NAME_BYTES: usize = 255;
/// The most host commands waiting for the next frame.
pub(crate) const MAX_QUEUE: usize = 64;
/// The longest reason from the host page put into a notice.
pub(crate) const MAX_REASON_CHARS: usize = 200;

/// What the host page gave for one picked file; its bytes never enter this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Bytes {
    /// No `bytes` member.
    Missing,
    /// A `Uint8Array` or an `ArrayBuffer` of this many bytes.
    Len(usize),
    /// A `bytes` member of another type.
    Bad,
}

/// One entry of the host's answer to `pick`: `{name, bytes}` or `{name, url}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Raw {
    pub name: Option<String>,
    pub bytes: Bytes,
    /// A `url` that isn't text is given as an empty one.
    pub url: Option<String>,
}

/// A command the host page asked for: one of two fixed `ui.*` commands, with none of the
/// parameters that would widen what they do. Neither is in `embed::UI_EMBED`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostCommand {
    /// `ui.addUrl`: data by its web address.
    AddUrl { url: String, name: Option<String> },
    /// `ui.openUrl`: a project by its web address.
    OpenProject { url: String },
}

impl HostCommand {
    /// `ui.addUrl` on `url`, when it is a usable address.
    pub(crate) fn add_url(url: &str, name: Option<&str>) -> Option<HostCommand> {
        Some(HostCommand::AddUrl { url: clean_url(url)?, name: name.and_then(clean_name) })
    }

    /// `ui.openUrl` on `url`, when it is a usable address.
    pub(crate) fn open_project(url: &str) -> Option<HostCommand> {
        Some(HostCommand::OpenProject { url: clean_url(url)? })
    }

    /// The web address.
    pub(crate) fn url(&self) -> &str {
        match self {
            HostCommand::AddUrl { url, .. } | HostCommand::OpenProject { url } => url,
        }
    }

    /// The command to run and its parameters.
    pub(crate) fn command(&self) -> (&'static str, Value) {
        match self {
            HostCommand::AddUrl { url, name } => {
                let mut params = json!({"url": url, "zoom": true});
                if let Some(name) = name {
                    params["name"] = json!(name);
                }
                ("ui.addUrl", params)
            }
            HostCommand::OpenProject { url } => ("ui.openUrl", json!({"url": url})),
        }
    }

    /// The same command with its address made absolute by `resolve` (the page's, for a relative one).
    pub(crate) fn resolved(self, resolve: impl Fn(&str) -> String) -> HostCommand {
        match self {
            HostCommand::AddUrl { url, name } => HostCommand::AddUrl { url: resolve(&url), name },
            HostCommand::OpenProject { url } => HostCommand::OpenProject { url: resolve(&url) },
        }
    }
}

/// Host commands waiting for the next frame, oldest first.
#[derive(Default)]
pub(crate) struct HostQueue {
    waiting: VecDeque<HostCommand>,
}

impl HostQueue {
    /// Queues a command; the command is given back when [`MAX_QUEUE`] are already waiting.
    pub(crate) fn push(&mut self, command: HostCommand) -> Result<(), HostCommand> {
        if self.waiting.len() >= MAX_QUEUE {
            return Err(command);
        }
        self.waiting.push_back(command);
        Ok(())
    }

    /// Everything waiting, oldest first.
    pub(crate) fn take(&mut self) -> Vec<HostCommand> {
        self.waiting.drain(..).collect()
    }
}

/// What to do with a host's answer to `pick`.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Plan {
    /// Entries (their index in the answer, and their cleaned name) to read as files.
    pub files: Vec<(usize, String)>,
    /// Web addresses to add or open.
    pub urls: Vec<HostCommand>,
    /// What to say: the text, and whether it is an error.
    pub notes: Vec<(String, bool)>,
}

/// The app's purpose for a pick in the words the host page is given: the id after `dxf:`,
/// `text:` and `marker:` is the app's own, and a tool file's extensions come out separately.
pub(crate) fn host_purpose(purpose: &str) -> (&str, Vec<String>) {
    if let Some(exts) = purpose.strip_prefix(rustgis_ui_egui::TOOL_FILE_PURPOSE) {
        let exts = exts.split(',').map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase()).filter(|e| !e.is_empty());
        return ("toolfile", exts.collect());
    }
    for kind in ["dxf", "text", "marker", "georefPoints"] {
        if purpose.strip_prefix(kind).is_some_and(|rest| rest.starts_with(':')) {
            return (kind, Vec::new());
        }
    }
    (purpose, Vec::new())
}

/// The extensions the browser's dialog would offer for `purpose`, lowercase and without dots, for
/// the host's own picker; empty where the app has no list (the host shows every file).
pub(crate) fn host_extensions(purpose: &str) -> Vec<String> {
    let (word, tool) = host_purpose(purpose);
    let list: Vec<&str> = match word {
        "toolfile" => return tool,
        "data" => crate::picker::data_extensions(),
        other => crate::picker::fixed_extensions(other)
            .or_else(|| crate::picker::filter_extensions(other))
            .map(<[_]>::to_vec)
            .unwrap_or_default(),
    };
    list.into_iter().map(str::to_ascii_lowercase).collect()
}

/// A file name from the host page: its last path component, when that is a name.
fn clean_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let usable = !base.is_empty() && base != "." && base != ".." && base.len() <= MAX_NAME_BYTES && !base.chars().any(char::is_control);
    usable.then(|| base.to_string())
}

/// A web address from the host page: trimmed, not empty, not longer than [`MAX_URL_BYTES`], no
/// control characters.
pub(crate) fn clean_url(url: &str) -> Option<String> {
    let url = url.trim();
    let usable = !url.is_empty() && url.len() <= MAX_URL_BYTES && !url.chars().any(char::is_control);
    usable.then(|| url.to_string())
}

/// Sorts a host's answer to `pick` for `purpose` (as [`host_purpose`] names it). `raw` holds the
/// entries read, `total` how many the answer has.
pub(crate) fn plan(raw: &[Raw], total: usize, purpose: &str, multiple: bool) -> Plan {
    enum Item {
        File(usize, String),
        Url(HostCommand),
    }
    let mut notes: Vec<(String, bool)> = Vec::new();
    let mut error = |text: String| notes.push((text, true));
    let mut usable = Vec::new();
    let taken = raw.len().min(MAX_ENTRIES);
    for (index, entry) in raw.iter().take(taken).enumerate() {
        let Some(name) = entry.name.as_deref().and_then(clean_name) else {
            error(tl!("A file from the host page has no usable name, so it was left out").to_string());
            continue;
        };
        let with = |template: &str| i18n::fmt(template, &[("name", &name)]);
        match (&entry.bytes, &entry.url) {
            (Bytes::Bad, _) => error(with("{name}: bytes must be a Uint8Array or an ArrayBuffer, so it was left out")),
            (Bytes::Len(_), Some(_)) => error(with("{name}: the host page gave both bytes and a url, so it was left out")),
            (Bytes::Missing, None) => error(with("{name}: the host page gave neither bytes nor a url, so it was left out")),
            // Host bytes must be copied into a File on the page. Local picker
            // handles can instead be passed straight to the worker for streaming.
            (Bytes::Len(n), None) if purpose == "toolfile" && *n > rustgis_engine::plugins::tools::MAX_FILE => {
                let mb = (rustgis_engine::plugins::tools::MAX_FILE >> 20).to_string();
                error(i18n::fmt("{name} is larger than {mb} MB", &[("name", &name), ("mb", &mb)]));
            }
            (Bytes::Len(_), None) => usable.push(Item::File(index, name)),
            (Bytes::Missing, Some(address)) => {
                if !matches!(purpose, "data" | "project") {
                    error(with(
                        "{name}: a web address from the host page can only be added as data or opened as a project, so it was left out",
                    ));
                    continue;
                }
                let command =
                    if purpose == "data" { HostCommand::add_url(address, Some(&name)) } else { HostCommand::open_project(address) };
                match command {
                    Some(command) => usable.push(Item::Url(command)),
                    None => error(with("{name}: the host page's url is empty, too long or not text, so it was left out")),
                }
            }
        }
    }
    if !multiple && usable.len() > 1 {
        let more = usable.len() - 1;
        usable.truncate(1);
        notes.push((
            i18n::fmt("Only the first file from the host page is opened ({n} more were left out)", &[("n", &more.to_string())]),
            false,
        ));
    }
    let over = total.saturating_sub(taken);
    if over > 0 {
        let template = if over == 1 {
            "{n} file from the host page was left out: at most {max} are taken at once"
        } else {
            "{n} files from the host page were left out: at most {max} are taken at once"
        };
        notes.push((i18n::fmt(template, &[("n", &over.to_string()), ("max", &MAX_ENTRIES.to_string())]), false));
    }
    let mut plan = Plan { notes, ..Plan::default() };
    for item in usable {
        match item {
            Item::File(index, name) => plan.files.push((index, name)),
            Item::Url(command) => plan.urls.push(command),
        }
    }
    plan
}

/// A reason from the host page for a notice: its first [`MAX_REASON_CHARS`] characters.
pub(crate) fn short(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        return tl!("unknown error").to_string();
    }
    let mut chars = reason.chars();
    let head: String = chars.by_ref().take(MAX_REASON_CHARS).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

/// The host's `pick` was refused or threw.
pub(crate) fn pick_failed(reason: &str) -> String {
    i18n::fmt("The host page couldn't pick files: {reason}", &[("reason", &short(reason))])
}

/// The host's answer to `pick` is neither a list nor `null`.
pub(crate) fn bad_answer() -> String {
    tl!("The host page's answer to pick must be a list of files, or null").to_string()
}

/// Web addresses from the host page that found [`MAX_QUEUE`] commands already waiting.
pub(crate) fn queue_full(n: usize) -> String {
    let template = if n == 1 {
        "{n} web address from the host page was left out: {max} are already waiting"
    } else {
        "{n} web addresses from the host page were left out: {max} are already waiting"
    };
    i18n::fmt(template, &[("n", &n.to_string()), ("max", &MAX_QUEUE.to_string())])
}

/// The host's `save` was refused or threw.
pub(crate) fn save_failed(name: &str, reason: &str) -> String {
    i18n::fmt("The host page couldn't save {name}: {reason}", &[("name", name), ("reason", &short(reason))])
}

/// What follows the host's `save`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveStep {
    /// The host stored the file; this is said.
    Stored(String),
    /// The host left it to the browser: download it.
    Fallthrough,
    /// The host failed; this is said, and the file is downloaded instead.
    Failed(String),
}

/// Reads the host's answer to `save`: its value when `true` or `false` (`None` for anything else),
/// or the reason it was refused. Only `true` means stored.
pub(crate) fn save_step(answer: Result<Option<bool>, String>, name: &str) -> SaveStep {
    match answer {
        Ok(Some(true)) => SaveStep::Stored(i18n::fmt("Saved by the host page: {name}", &[("name", name)])),
        Ok(_) => SaveStep::Fallthrough,
        Err(reason) => SaveStep::Failed(save_failed(name, &reason)),
    }
}

/// Whether the host page's `window.rustgisHost` is used at all: never inside another page
/// (`?embed`), whose messages are the way in there. A host pick's web addresses would run
/// `ui.addUrl`, which `embed::UI_EMBED` and the startup links refuse an embedding page, and the
/// page that frames the app is not the page that hosts it. Every member (`pick`, `save`,
/// `onReady`) goes through this one gate (`host_js::member`).
pub(crate) const fn members_allowed(embedded: bool) -> bool {
    !embedded
}

/// What is said under `?embed` when the page's `window.rustgisHost` has a function member
/// (`present`) anyway: it is ignored. Nothing is said when it has none, or outside `?embed`.
pub(crate) fn ignored_under_embed(embedded: bool, present: bool) -> Option<String> {
    (!members_allowed(embedded) && present)
        .then(|| tl!("?embed ignores window.rustgisHost; the embedding page sends messages instead").to_string())
}

/// The host's `onReady` threw.
pub(crate) fn ready_failed(reason: &str) -> String {
    i18n::fmt("rustgisHost.onReady failed: {reason}", &[("reason", &short(reason))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(name: &str) -> Raw {
        Raw { name: Some(name.into()), bytes: Bytes::Len(10), url: None }
    }

    fn url(name: &str, url: &str) -> Raw {
        Raw { name: Some(name.into()), bytes: Bytes::Missing, url: Some(url.into()) }
    }

    fn texts(plan: &Plan) -> Vec<&str> {
        plan.notes.iter().map(|(text, _)| text.as_str()).collect()
    }

    #[test]
    fn url_entries_go_to_data_and_projects_only_and_bytes_to_the_inbox() {
        let raw = [bytes("a.geojson"), url("big.tif", "https://example.org/big.tif"), url("p.rgis", "https://example.org/p.rgis")];
        let data = plan(&raw, raw.len(), "data", true);
        assert_eq!(data.files, [(0, "a.geojson".to_string())]);
        assert_eq!(
            data.urls,
            [
                HostCommand::AddUrl { url: "https://example.org/big.tif".into(), name: Some("big.tif".into()) },
                HostCommand::AddUrl { url: "https://example.org/p.rgis".into(), name: Some("p.rgis".into()) },
            ]
        );
        assert!(data.notes.is_empty(), "{:?}", data.notes);

        let project = plan(&raw[2..], 1, "project", false);
        assert_eq!(project.urls, [HostCommand::OpenProject { url: "https://example.org/p.rgis".into() }]);

        for purpose in ["script", "shortcuts", "georefPoints"] {
            let refused = plan(&raw, raw.len(), purpose, true);
            assert_eq!(refused.files, [(0, "a.geojson".to_string())], "{purpose}");
            assert!(refused.urls.is_empty(), "{purpose}");
            let said = "a web address from the host page can only be added as data or opened as a project, so it was left out";
            assert_eq!(refused.notes, [(format!("big.tif: {said}"), true), (format!("p.rgis: {said}"), true)], "{purpose}");
        }
    }

    #[test]
    fn names_are_cut_to_the_last_path_component_and_hostile_ones_refused() {
        let raw = [bytes("dir/a.csv"), bytes("..\\x.csv"), bytes("  b.csv  ")];
        let p = plan(&raw, 3, "data", true);
        assert_eq!(p.files, [(0, "a.csv".to_string()), (1, "x.csv".to_string()), (2, "b.csv".to_string())]);
        assert!(p.notes.is_empty());

        let longest = "n".repeat(MAX_NAME_BYTES);
        let too_long = "n".repeat(MAX_NAME_BYTES + 1);
        for name in ["", " ", ".", "..", "dir/", "a\0b.csv", "a\nb.csv", too_long.as_str()] {
            let p = plan(&[bytes(name)], 1, "data", true);
            assert!(p.files.is_empty(), "{name:?}");
            assert_eq!(texts(&p), ["A file from the host page has no usable name, so it was left out"], "{name:?}");
            assert!(p.notes.iter().all(|(_, error)| *error));
        }
        assert_eq!(plan(&[bytes(&longest)], 1, "data", true).files.len(), 1);
        let nameless = Raw { name: None, bytes: Bytes::Len(1), url: None };
        assert!(plan(&[nameless], 1, "data", true).files.is_empty());
    }

    #[test]
    fn an_entry_needs_exactly_bytes_or_a_url_of_the_right_type() {
        let both = Raw { name: Some("a.csv".into()), bytes: Bytes::Len(1), url: Some("https://example.org/a.csv".into()) };
        let neither = Raw { name: Some("b.csv".into()), bytes: Bytes::Missing, url: None };
        let wrong = Raw { name: Some("c.csv".into()), bytes: Bytes::Bad, url: None };
        let p = plan(&[both, neither, wrong, bytes("ok.csv")], 4, "data", true);
        assert_eq!(p.files, [(3, "ok.csv".to_string())]);
        assert!(p.urls.is_empty());
        assert_eq!(
            texts(&p),
            [
                "a.csv: the host page gave both bytes and a url, so it was left out",
                "b.csv: the host page gave neither bytes nor a url, so it was left out",
                "c.csv: bytes must be a Uint8Array or an ArrayBuffer, so it was left out",
            ]
        );
    }

    #[test]
    fn a_url_is_trimmed_and_bounded() {
        let ok = "https://example.org/".to_string() + &"a".repeat(MAX_URL_BYTES - "https://example.org/".len());
        assert_eq!(ok.len(), MAX_URL_BYTES);
        assert_eq!(clean_url(&ok).as_deref(), Some(ok.as_str()));
        assert_eq!(clean_url(&format!("{ok}a")), None);
        assert_eq!(clean_url("  https://example.org/a.tif \n").as_deref(), Some("https://example.org/a.tif"));
        for bad in ["", "   ", "https://example.org/\u{0}", "https://example.org/a\tb"] {
            assert_eq!(clean_url(bad), None, "{bad:?}");
        }
        let p = plan(&[url("a.tif", "  ")], 1, "data", true);
        assert!(p.urls.is_empty());
        assert_eq!(texts(&p), ["a.tif: the host page's url is empty, too long or not text, so it was left out"]);
    }

    #[test]
    fn host_tool_bytes_are_bounded_before_copying_to_a_file() {
        let limit = rustgis_engine::plugins::tools::MAX_FILE;
        for n in [limit, limit + 1] {
            let input = Raw { bytes: Bytes::Len(n), ..bytes("streets.osm.pbf") };
            let result = plan(&[input], 1, "toolfile", false);
            assert_eq!(result.files.len(), usize::from(n == limit));
            assert_eq!(result.notes.len(), usize::from(n > limit));
        }
    }

    #[test]
    fn one_file_is_taken_when_one_is_asked_for_and_the_rest_counted() {
        let raw = [bytes("a.geojson"), bytes("b.geojson"), url("c.tif", "https://example.org/c.tif")];
        let one = plan(&raw, 3, "data", false);
        assert_eq!(one.files, [(0, "a.geojson".to_string())]);
        assert!(one.urls.is_empty());
        assert_eq!(texts(&one), ["Only the first file from the host page is opened (2 more were left out)"]);
        assert!(!one.notes[0].1, "a count of what was left out is not an error");
        // Exactly one: nothing is left out, nothing said.
        assert!(plan(&raw[..1], 1, "data", false).notes.is_empty());
    }

    #[test]
    fn entries_past_the_cap_are_left_out_with_their_count() {
        let raw: Vec<Raw> = (0..MAX_ENTRIES + 5).map(|i| bytes(&format!("f{i}.csv"))).collect();
        let at = plan(&raw[..MAX_ENTRIES], MAX_ENTRIES, "data", true);
        assert_eq!(at.files.len(), MAX_ENTRIES);
        assert!(at.notes.is_empty());
        // The glue reads only so many entries; a longer slice is cut the same way.
        let over = plan(&raw, MAX_ENTRIES + 5, "data", true);
        assert_eq!(over.files.len(), MAX_ENTRIES);
        assert_eq!(texts(&over), ["5 files from the host page were left out: at most 256 are taken at once"]);
        let unread = plan(&raw[..MAX_ENTRIES], MAX_ENTRIES + 1, "data", true);
        assert_eq!(texts(&unread), ["1 file from the host page was left out: at most 256 are taken at once"]);
    }

    #[test]
    fn host_commands_are_the_two_registered_ui_commands_and_not_embeddable() {
        let add = HostCommand::add_url(" https://example.org/a.tif ", Some("dir/a.tif")).unwrap();
        assert_eq!(add.command(), ("ui.addUrl", json!({"url": "https://example.org/a.tif", "zoom": true, "name": "a.tif"})));
        assert_eq!(
            HostCommand::add_url("https://example.org/a.tif", None).unwrap().command().1,
            json!({"url": "https://example.org/a.tif", "zoom": true})
        );
        let open = HostCommand::open_project("https://example.org/p.rgis").unwrap();
        assert_eq!(open.command(), ("ui.openUrl", json!({"url": "https://example.org/p.rgis"})));
        assert_eq!(open.url(), "https://example.org/p.rgis");
        assert_eq!(HostCommand::add_url("", None), None);
        assert_eq!(HostCommand::open_project(&"x".repeat(MAX_URL_BYTES + 1)), None);

        let registered: std::collections::HashSet<_> = rustgis_ui_egui::ui_command_ids().collect();
        for command in [&add, &open] {
            let (id, _) = command.command();
            assert!(registered.contains(id), "{id} is not a UI command");
            assert!(!crate::embed::runnable(id), "{id} must stay out of what an embedding page may run");
        }
        let resolved = open.resolved(|url| format!("http://localhost/{}", url.trim_start_matches("https://example.org/")));
        assert_eq!(resolved.url(), "http://localhost/p.rgis");
    }

    #[test]
    fn the_queue_is_bounded_and_first_in_first_out() {
        let mut queue = HostQueue::default();
        let command = |i: usize| HostCommand::OpenProject { url: format!("https://example.org/{i}.rgis") };
        for i in 0..MAX_QUEUE {
            assert!(queue.push(command(i)).is_ok());
        }
        assert_eq!(queue.push(command(MAX_QUEUE)), Err(command(MAX_QUEUE)));
        let taken = queue.take();
        assert_eq!(taken.len(), MAX_QUEUE);
        assert_eq!(taken.first(), Some(&command(0)));
        assert_eq!(taken.last(), Some(&command(MAX_QUEUE - 1)));
        assert!(queue.take().is_empty());
        assert!(queue.push(command(0)).is_ok(), "room again once taken");
        assert_eq!(queue_full(3), "3 web addresses from the host page were left out: 64 are already waiting");
        assert_eq!(queue_full(1), "1 web address from the host page was left out: 64 are already waiting");
    }

    #[test]
    fn the_host_page_is_ignored_under_embed_and_it_says_so_when_it_has_a_function() {
        // The one gate every member (pick, save, onReady) goes through: an embedding page's messages are
        // the way in there, and a host pick's web addresses would run `ui.addUrl` outside `UI_EMBED`.
        assert!(members_allowed(false));
        assert!(!members_allowed(true));
        let said = "?embed ignores window.rustgisHost; the embedding page sends messages instead";
        assert_eq!(ignored_under_embed(true, true).as_deref(), Some(said));
        // Nothing to say when no member is a function, and nothing is ignored outside ?embed.
        assert_eq!(ignored_under_embed(true, false), None);
        assert_eq!(ignored_under_embed(false, true), None);
        assert_eq!(ignored_under_embed(false, false), None);
        assert_eq!(ready_failed("boom"), "rustgisHost.onReady failed: boom");
    }

    #[test]
    fn only_true_means_the_host_stored_the_file() {
        assert_eq!(save_step(Ok(Some(true)), "a.rgis"), SaveStep::Stored("Saved by the host page: a.rgis".into()));
        // false, null, undefined and anything else leave it to the browser: the file is never lost.
        assert_eq!(save_step(Ok(Some(false)), "a.rgis"), SaveStep::Fallthrough);
        assert_eq!(save_step(Ok(None), "a.rgis"), SaveStep::Fallthrough);
        assert_eq!(save_step(Err("disk full".into()), "a.rgis"), SaveStep::Failed("The host page couldn't save a.rgis: disk full".into()));
        assert_eq!(pick_failed("no access"), "The host page couldn't pick files: no access");
        assert_eq!(bad_answer(), "The host page's answer to pick must be a list of files, or null");
    }

    #[test]
    fn a_reason_from_the_host_is_cut_on_a_character_boundary() {
        assert_eq!(short("  plain  "), "plain");
        assert_eq!(short(""), "unknown error");
        let at = "é".repeat(MAX_REASON_CHARS);
        assert_eq!(short(&at), at);
        assert_eq!(short(&format!("{at}é")), format!("{at}…"));
        assert!(save_failed("a.rgis", &"x".repeat(10_000)).chars().count() < MAX_REASON_CHARS + 60);
    }

    #[test]
    fn purposes_reach_the_host_in_the_apps_own_words() {
        assert_eq!(host_purpose("dxf:7"), ("dxf", vec![]));
        assert_eq!(host_purpose("text:3"), ("text", vec![]));
        assert_eq!(host_purpose("georefPoints:3"), ("georefPoints", vec![]));
        assert_eq!(host_purpose("marker:9"), ("marker", vec![]));
        assert_eq!(host_purpose("toolfile:tif,.TIFF,"), ("toolfile", vec!["tif".to_string(), "tiff".to_string()]));
        assert_eq!(host_purpose("toolfile:"), ("toolfile", vec![]));
        for plain in ["data", "project", "shapefile", "script", "assistantPicture", "something new", ""] {
            assert_eq!(host_purpose(plain), (plain, vec![]));
        }
        // "dxfs" is no dxf request: only the app's `dxf:<id>` is.
        assert_eq!(host_purpose("dxfs").0, "dxfs");
    }

    #[test]
    fn the_host_is_told_the_extensions_the_browsers_dialog_offers() {
        let project: Vec<String> = crate::picker::filter_extensions("project").unwrap().iter().map(|e| e.to_string()).collect();
        assert_eq!(host_extensions("project"), project);
        let data = host_extensions("data");
        for ext in ["geojson", "tif", "shp", "dbf"] {
            assert!(data.iter().any(|e| e == ext), "{ext} missing from {data:?}");
        }
        assert!(data.iter().all(|e| *e == e.to_ascii_lowercase() && !e.starts_with('.')));
        assert_eq!(host_extensions("toolfile:tif,tiff"), ["tif", "tiff"]);
        // Every picker whose browser dialog filters gives the host that dialog's list, pinned here as
        // literals so a wrong arm in `picker::fixed_extensions` shows.
        for (purpose, list) in [
            ("shortcuts", &["json", "rgisshortcuts"][..]),
            ("script", &["txt"]),
            ("georefPoints:3", &["points", "json", "jsonld", "csv", "txt"]),
            ("shapefile", &["shp", "dbf", "shx", "prj", "cpg", "cst", "zip"]),
            ("arcgisProject", &["lyrx", "mapx"]),
            ("qgisProject", &["qgs", "qgz"]),
            ("ramp", &["rgisramp", "xml", "qml", "txt", "clr", "cpt"]),
            ("layout", &["rgislayout"]),
            ("setup", &["rgissetup"]),
            ("plugin", &["rgplugin"]),
            ("text:3", &["csv", "tsv", "txt", "dat", "gz", "xlsx", "xlsm", "xlsb", "xls", "ods"]),
            ("dxf:2", &["dxf"]),
            ("picture", &["png", "jpg", "jpeg"]),
            ("assistantPicture", &["png", "jpg", "jpeg", "webp"]),
            ("marker:9", &["png", "jpg", "jpeg", "svg"]),
        ] {
            assert_eq!(host_extensions(purpose), list, "{purpose}");
        }
        // A purpose the app has no filter for gives none.
        assert!(host_extensions("something new").is_empty());
        assert!(host_extensions("toolfile:").is_empty());
    }
}
