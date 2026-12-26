//! RustGIS on the command line. Every command the ribbon runs is available here by id.
//!
//! ```text
//! rustgis-cli commands                                  # list command ids and parameters
//! rustgis-cli tools                                     # list geoprocessing tools
//! rustgis-cli explain changed.rounded                   # what an error or loss code means and what to do, offline
//! rustgis-cli info data.geojson                         # layer summary as JSON
//! rustgis-cli render data.geojson out.png [--basemap ocean] [--tiles URL] [--width 1600 --height 900]
//! rustgis-cli run [--sample | --project p.rgis | --data f.geojson …] \
//!     --cmd 'gp.run={"tool":"buffer","params":{"input":"Cities","distance":100}}' \
//!     --cmd 'share.exportMap={"path":"out.png"}' [--save out.rgis]
//! rustgis-cli run … --use-saved-secrets            # use what the desktop app saved in the system keychain
//! rustgis-cli run … --strict [--allow dropped.ring]   # exit 3 when a command loses data (see the guide's loss codes)
//! rustgis-cli run … --threads 4                    # the most threads one piece of work uses (default: the cores, up to 16)
//! rustgis-cli ask [--sample | --project p.rgis | --data f.geojson …] "Which cities have over 10 million people?" \
//!     [--provider anthropic|openai|chatgpt|gemini|openrouter|ollama|custom|requesty|trustedrouter|opper|mistral|ollama-cloud|bedrock|bedrock-mantle] [--model M] [--base-url URL] [--yes] [--save out.rgis] [--trace log.txt]
//! rustgis-cli ask --sample "Style the countries like this map" --image reference.png   # pictures go with the request (up to 4)
//! rustgis-cli ask --models [--provider P]                # list the provider's models
//! rustgis-cli ask --accounts | --account CLIENT_ID       # list or select a saved registration
//! rustgis-cli ask --remove-account CLIENT_ID             # sign out and forget a saved registration
//! rustgis-cli ask --login [--another-account]            # sign in with ChatGPT to use your ChatGPT plan
//! rustgis-cli ask --logout
//! rustgis-cli mcp [--sample | --project p.rgis | --data f.geojson …] [--yes | --access ask|project|full | --folder DIR] [--save out.rgis]   # an MCP server on stdio
//! rustgis-cli mcp --attach [PORT] [--yes]   # the same, on the desktop app already open (its MCP Relay)
//! rustgis-cli mcp-register [--client claude] [--name N] [--port P]   # register the open app's MCP over HTTP
//! rustgis-cli plugins [install <file|folder> | uninstall <id> | enable <id> | disable <id>
//!                      | browse | get <id> | prepare <id>] [--registry URL]
//! ```
//!
//! Installed plugins are loaded first (`--no-plugins` skips them); `--plugin <file|folder>`
//! loads one more for this run only, so its commands (`plugin:<id>/<command>`) and tools can
//! be run with `--cmd`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// `println!` that ignores a closed pipe (`rustgis-cli commands | head`).
macro_rules! out {
    ($($t:tt)*) => {{
        let _ = writeln!(std::io::stdout(), $($t)*);
    }};
}

use rustgis_assistant::{Config, provider};
use rustgis_engine::cmd::given_paths::{from_working_folder, in_shell};
use rustgis_engine::data::loss::{LossCode, LossKind};
use rustgis_engine::data::secrets::SecretStore;
use rustgis_engine::{Project, Session};
use serde_json::{Map, Value, json};

#[cfg(any(unix, windows))]
mod mcp_input;

fn usage() -> u8 {
    eprintln!(
        "usage:\n  rustgis-cli commands | tools\n  rustgis-cli explain [CODE]\n  rustgis-cli plugins [install <file|folder> | uninstall <id> | enable <id> | disable <id> | browse | get <id> | prepare <id>] [--registry URL]\n  rustgis-cli skills [add <SKILL.md|folder|.zip> | remove <name> | enable <name> | disable <name>]\n  rustgis-cli info <data>\n  rustgis-cli logo <out.png|out.ico|out.bmp> [--size N] [--canvas WxH --at X,Y (.bmp only)]\n  rustgis-cli render <data|project> <out.png> [--basemap NAME] [--tiles URL] [--width N] [--height N] [--dpi N] [--worldview auto|default|CODE] [--worldview-detail simplified|original]\n  rustgis-cli run [--sample] [--project P] [--data F]… --cmd 'id={{json}}'… [--save P] [--strict [--allow KIND|CODE]…] [--worldview auto|default|CODE] [--worldview-detail simplified|original]\n  rustgis-cli ask [--sample] [--project P] [--data F]… \"request\" [--image PICTURE]… [--provider P] [--model M] [--base-url URL] [--yes] [--save P]\n  rustgis-cli ask --models [--provider P]\n  rustgis-cli ask --login [--another-account] [--account CLIENT_ID] | --logout\n  rustgis-cli ask --accounts | --account CLIENT_ID | --remove-account CLIENT_ID\n  common options: --use-saved-secrets (use the connections, passwords, keys, ChatGPT sign-in and Earthdata Login token the RustGIS app saved; reads the system keychain), --threads N (the most threads one piece of work uses, 1-1024; default: the cores, up to 16), --read-budget-mib N (memory cap for complete chunked feature reads)\n  rustgis-cli mcp [--sample] [--project P] [--data F]… [--yes | --access ask|project|full | --folder DIR] [--save P]\n  rustgis-cli mcp --attach [PORT] [--yes] [--token-file FILE] [--timeout SECONDS (5-600)]\n  rustgis-cli mcp-register [--client claude] [--name NAME] [--port PORT]"
    );
    2
}

/// `explain [CODE]`: what an error or loss code means and what to do about it, from the text built into
/// RustGIS, so it reads offline, as a compiler explains its error codes; with no code, every code.
fn explain(code: Option<&str>) -> Result<(), String> {
    let Some(id) = code else {
        for code in LossCode::ALL {
            let spec = code.spec();
            out!("{:<28} {}", spec.id, spec.meaning);
        }
        for code in rustgis_engine::data::error::ErrorCode::ALL {
            let spec = code.spec();
            out!("{:<28} {}", spec.id, spec.meaning);
        }
        return Ok(());
    };
    if let Some(code) = rustgis_engine::data::error::ErrorCode::from_id(id) {
        let spec = code.spec();
        out!("{}: error\n\n{}\n\nWhat to do: {}\n\nMore: {}", spec.id, spec.meaning, spec.action, code.doc_url());
        return Ok(());
    }
    let code =
        LossCode::from_id(id).ok_or_else(|| format!("explain {id}: not an error or loss code (`rustgis-cli explain` lists them)"))?;
    let spec = code.spec();
    out!("{}: {}\n\n{}\n\nWhat to do: {}\n\nMore: {}", spec.id, spec.kind.id(), spec.meaning, spec.action, code.doc_url());
    Ok(())
}

/// The value after `name`. A flag that takes one is in [`VALUE_FLAGS`], which [`check_values`]
/// checks before anything runs, so the value is there and isn't another option.
fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|s| s.as_str())
}

fn print(v: &Value) {
    out!("{}", serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string()));
}

// The progress line's state, for the one command `run` runs at a time (and resets after it).

/// Whether a progress line is left without its end (a run that failed partway).
static PROGRESS_OPEN: AtomicBool = AtomicBool::new(false);
/// The tenth of a run last told where standard error isn't a terminal (a log, CI).
static TOLD_TENTH: AtomicUsize = AtomicUsize::new(usize::MAX);

/// A long run's progress on standard error, one line rewritten (`cube.trend: 42%`); in a log, a
/// line every tenth and at the end.
fn progress(what: &str, share: f64) {
    let percent = (share * 100.0).clamp(0.0, 100.0);
    let ended = share >= 1.0;
    if !std::io::stderr().is_terminal() {
        let tenth = (percent / 10.0) as usize;
        if TOLD_TENTH.swap(if ended { usize::MAX } else { tenth }, Ordering::Relaxed) != tenth || ended {
            eprintln!("{what}: {percent:.0}%");
        }
        return;
    }
    eprint!("\r{what}: {percent:.0}%");
    if ended {
        eprintln!();
    }
    PROGRESS_OPEN.store(!ended, Ordering::Relaxed);
}

/// Runs a command; what it said beside its result (the app's status bar) goes to standard error.
fn run(s: &mut Session, id: &str, p: Value) -> Result<Value, String> {
    let mark = s.notice_mark();
    let r = s.run(id, &p);
    // A progress line a failure cut short ends here, so what follows starts a line of its own.
    if PROGRESS_OPEN.swap(false, Ordering::Relaxed) {
        eprintln!();
    }
    TOLD_TENTH.store(usize::MAX, Ordering::Relaxed);
    // A failure is noted too, redacted; it's printed once, by the caller.
    let told = r.as_ref().err().map(|e| rustgis_engine::data::diagnostics::redact(e));
    for n in s.notices_since(mark).iter().filter(|n| r.as_ref().err() != Some(&n.text) && told.as_ref() != Some(&n.text)) {
        eprintln!("rustgis-cli: {}{}", if n.error { "error: " } else { "" }, n.text);
    }
    r.map_err(|e| format!("{id}: {e}"))
}

/// Makes a Python plugin's environment, saying what it's doing as it goes.
fn prepare_env(id: &str) -> Result<String, String> {
    eprintln!("rustgis-cli: preparing {id}'s Python environment (the first time downloads Python and its packages)");
    let python = rustgis_engine::plugins::pyenv::prepare(id, &mut |line| eprintln!("rustgis-cli: {line}"))?;
    Ok(python.display().to_string())
}

/// The exit status of a run `--strict` stopped because a command lost data it doesn't allow.
const LOSS_EXIT: u8 = 3;

/// `run --strict`: the run stops after the first command that reports a loss of a kind or code
/// no `--allow` accepts, before the commands after it and the final save.
struct Strict {
    allow: Vec<String>,
    /// Whether a loss stopped the run, so it exits with [`LOSS_EXIT`].
    stopped: std::cell::Cell<bool>,
}

impl Strict {
    /// Reads `--strict` and each `--allow <kind or code>`: `None` without `--strict`.
    fn from_args(cmd: &str, args: &[String]) -> Result<Option<Strict>, String> {
        if args.iter().any(|a| a.starts_with("--strict=")) {
            return Err("--strict takes no value; accept losses with --allow".into());
        }
        let strict = args.iter().any(|a| a == "--strict");
        let mut allow = Vec::new();
        // `--allow X`, or `--allow=X` as `--threads=N` is read.
        for (i, a) in args.iter().enumerate() {
            let v = match a.strip_prefix("--allow=") {
                Some(v) => Some(v),
                None if a == "--allow" => args.get(i + 1).map(String::as_str).filter(|v| !v.starts_with("--")),
                None => continue,
            };
            let Some(v) = v.filter(|v| !v.is_empty()) else {
                return Err("--allow needs a loss kind or code, such as dropped or dropped.ring".into());
            };
            if LossKind::from_id(v).is_none() && LossCode::from_id(v).is_none() {
                let kinds: Vec<&str> = LossKind::ALL.iter().map(|k| k.id()).collect();
                return Err(format!(
                    "--allow {v}: not a loss kind ({}) or code (listed at {})",
                    kinds.join(", "),
                    rustgis_engine::data::loss::GUIDE
                ));
            }
            allow.push(v.to_string());
        }
        if (strict || !allow.is_empty()) && cmd != "run" {
            return Err("--strict and --allow apply to run".into());
        }
        if !strict {
            return if allow.is_empty() { Ok(None) } else { Err("--allow needs --strict".into()) };
        }
        Ok(Some(Strict { allow, stopped: std::cell::Cell::new(false) }))
    }

    /// Whether an `--allow` names this code or its kind (`dropped` allows `dropped.ring`).
    fn allows(&self, code: LossCode) -> bool {
        let spec = code.spec();
        self.allow.iter().any(|a| a == spec.id || a == spec.kind.id())
    }

    /// Stops the run when `id` reported a loss this run doesn't allow: `before` is
    /// [`Session::losses_given`] from before it ran, so no loss escapes however much it said.
    fn check(&self, s: &Session, before: &[(LossCode, u64)], id: &str) -> Result<(), String> {
        let lost: Vec<(LossCode, u64)> = s
            .losses_given()
            .iter()
            .filter(|(code, _)| !self.allows(*code))
            .filter_map(|&(code, n)| {
                let was = before.iter().find(|(c, _)| *c == code).map_or(0, |(_, n)| *n);
                (n > was).then_some((code, n - was))
            })
            .collect();
        if lost.is_empty() {
            return Ok(());
        }
        self.stopped.set(true);
        let mut said = format!("--strict: stopped after {id}, which reported a loss no --allow accepts:");
        for (code, n) in lost {
            let spec = code.spec();
            // A counted notice says how many it lost in its text; this counts the notices.
            let notices = if n == 1 { "1 notice".to_string() } else { format!("{n} notices") };
            said.push_str(&format!("\n  {} ({notices}): {}\n    {}", spec.id, spec.action, code.doc_url()));
        }
        Err(said)
    }
}

/// Why [`run_strict`] stops the run: the message, and the result of the command when it ran but
/// [`Strict::check`] stopped the run after it (its effect happened, so a `--cmd` prints it).
struct Stop {
    /// The result of a command that succeeded before the run was stopped.
    kept: Option<Value>,
    message: String,
}

impl From<String> for Stop {
    /// A failure with no result kept.
    fn from(message: String) -> Self {
        Stop { kept: None, message }
    }
}

impl From<Stop> for String {
    /// The message alone, where the result isn't printed (a load, `--save`).
    fn from(stop: Stop) -> Self {
        stop.message
    }
}

/// [`run`], then [`Strict::check`] when the run is strict: after a failure too, as a failed
/// command still reports the losses that outlive its rollback (a counted omission).
fn run_strict(s: &mut Session, strict: Option<&Strict>, id: &str, p: Value) -> Result<Value, Stop> {
    let before = strict.map(|_| s.losses_given().to_vec());
    let out = run(s, id, p);
    if let (Some(strict), Some(before)) = (strict, before)
        && let Err(said) = strict.check(s, &before, id)
    {
        return Err(match out {
            Err(e) => Stop::from(format!("{e}\n{said}")),
            Ok(kept) => Stop { kept: Some(kept), message: said },
        });
    }
    Ok(out?)
}

fn is_project(path: &str) -> bool {
    rustgis_engine::project::opens_as_project(path)
}

/// The projects the inputs open: `--project`, and each `--data` that is a project
/// ([`open_inputs`]). Any of them may be saved over.
fn opened_projects(args: &[String]) -> Vec<&str> {
    let data = args.iter().zip(args.iter().skip(1)).filter(|(a, p)| *a == "--data" && is_project(p)).map(|(_, p)| p.as_str());
    opt(args, "--project").into_iter().chain(data).collect()
}

/// Whether `ask` is given an option that asks no model: listing models, signing in or out, or
/// managing accounts. [`ask`] returns after doing what it asks.
fn ask_setup_option(args: &[String]) -> bool {
    args.iter().any(|a| ["--models", "--login", "--logout", "--accounts", "--remove-account"].contains(&a.as_str()))
}

/// Whether `ask` asks a model: it has a request and no [`ask_setup_option`].
fn ask_asks_model(args: &[String]) -> bool {
    ask_request(args).is_some() && !ask_setup_option(args)
}

/// The `--save` value, trimmed once so the file checked is the file saved (commands trim their
/// paths too).
fn save_arg(args: &[String]) -> Option<&str> {
    opt(args, "--save").map(str::trim)
}

/// Refuses a `--save` path that can't be saved to before anything is read, downloaded or run
/// (#4603), though after the other options' checks: `run`'s commands, `ask`'s model and `mcp`'s agent would otherwise work for nothing.
/// `run` saves over an existing file, as a script rerun with the same `--save` does; `ask` and
/// `mcp`, an agent's session, over none but a project the inputs opened. An `ask` call that asks
/// no model is checked just before its save, after its own message; `mcp --attach` saves nothing.
fn early_save_check(cmd: &str, args: &[String]) -> Result<(), String> {
    let Some(path) = save_arg(args) else { return Ok(()) };
    match cmd {
        "run" => save_target("run", path, &opened_projects(args), true),
        "ask" if ask_asks_model(args) => save_target("ask", path, &opened_projects(args), false),
        "mcp" if !args.iter().any(|a| a == "--attach") => save_target("mcp", path, &opened_projects(args), false),
        _ => Ok(()),
    }
}

/// The options that take exactly one value. Left out: `--allow` (checked by [`Strict::from_args`],
/// just before), `--attach` (its port is optional) and the `--threads=N` form, which has no separate
/// value. `--threads`, `--image` ([`ask_pictures`]) and `mcp-register`'s `--client`, `--name` and
/// `--port` keep their checks further on, as guards for what a value may be.
const VALUE_FLAGS: &[&str] = &[
    "--project",
    "--data",
    "--cmd",
    "--save",
    "--plugin",
    "--registry",
    "--worldview",
    "--worldview-detail",
    "--basemap",
    "--tiles",
    "--width",
    "--height",
    "--dpi",
    "--provider",
    "--model",
    "--base-url",
    "--trace",
    "--account",
    "--remove-account",
    "--size",
    "--canvas",
    "--at",
    "--token-file",
    "--timeout",
    "--access",
    "--folder",
    "--threads",
    "--read-budget-mib",
    "--image",
    "--client",
    "--name",
    "--port",
];

/// The [`VALUE_FLAGS`] whose `--name=value` form is handled further on: the first two are read in
/// `cli`, and `--folder=` is refused with messages of its own.
const JOINED_ELSEWHERE: &[&str] = &["--threads", "--read-budget-mib", "--folder"];

/// Refuses an option from [`VALUE_FLAGS`] with no value, an empty one, or another option where the
/// value goes (`run --save --cmd x` would save a project named `--cmd`), and a `render` size that
/// isn't a finite number above 0. Every occurrence is checked, as `--data` and `--cmd` repeat. One
/// joined to its value (`--save=out.rgis`) would be ignored, so it is refused too, `mcp --attach=`
/// included. No message here repeats a joined value, as it may hold a secret. One where the
/// subcommand goes (`args[0]`) is no option of it: it is refused as an unknown subcommand.
fn check_values(cmd: &str, args: &[String]) -> Result<(), String> {
    for (i, flag) in args.iter().enumerate() {
        if i > 0
            && let Some((name, _)) = flag.split_once('=')
            && (VALUE_FLAGS.contains(&name) || (cmd == "mcp" && name == "--attach"))
            && !JOINED_ELSEWHERE.contains(&name)
        {
            return Err(format!("{cmd} {name}: give the value after a space, as {name} VALUE"));
        }
        if !VALUE_FLAGS.contains(&flag.as_str()) {
            continue;
        }
        let value = match args.get(i + 1).map(String::as_str) {
            None | Some("") => return Err(format!("{cmd} {flag}: expected a value")),
            Some(next) if next.starts_with("--") => {
                let name = next.split_once('=').map_or(next, |(name, _)| name);
                return Err(format!("{cmd} {flag}: expected a value, found the option {name}"));
            }
            Some(value) => value,
        };
        if cmd == "render"
            && matches!(flag.as_str(), "--width" | "--height" | "--dpi")
            && !value.parse::<f64>().is_ok_and(|v| v.is_finite() && v > 0.0)
        {
            return Err(format!("{cmd} {flag} {value}: expected a positive number"));
        }
    }
    Ok(())
}

/// A `render` size in points (pixels at 96 DPI): `--width` or `--height`, else `default`, kept
/// within 16 to 8000. One moved is said, as a notice that is also printed. [`check_values`] has
/// seen that a given one is a positive number.
fn side(s: &mut Session, args: &[String], name: &str, default: f64) -> f64 {
    let (Some(given), Some(text)) = (num(args, name), opt(args, name)) else { return default };
    let kept = given.clamp(16.0, 8000.0);
    let which = if kept > given {
        "least"
    } else if kept < given {
        "most"
    } else {
        return kept;
    };
    let mark = s.notice_mark();
    s.notify(format!("{name} {text}: using {kept} points, the {which} a side takes (16 to 8000)"), false);
    for n in s.notices_since(mark) {
        eprintln!("rustgis-cli: {}", n.text);
    }
    kept
}

fn num(args: &[String], name: &str) -> Option<f64> {
    opt(args, name).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite())
}

/// A path typed in the shell, for a command: a relative one is read from the shell's working
/// folder, not from the folder of a project opened before it (#3390). As typed while no project
/// is open, since the command then reads it from that same folder, so messages name it as written.
fn typed(s: &Session, path: &str) -> String {
    if s.path.is_some() { from_working_folder(path) } else { path.to_string() }
}

/// Opens a project, or adds any other file as a layer; `strict` only from `run`.
fn load(s: &mut Session, strict: Option<&Strict>, path: &str) -> Result<(), String> {
    let path = &typed(s, path);
    if is_project(path) {
        run_strict(s, strict, "project.open", json!({"path": path}))?;
    } else {
        run_strict(s, strict, "layer.addData", json!({"path": path}))?;
    }
    Ok(())
}

/// Opens `--sample`, `--project` and every `--data`.
fn open_inputs(s: &mut Session, strict: Option<&Strict>, args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "--sample") {
        run_strict(s, strict, "project.sample", Value::Null)?;
    }
    if let Some(p) = opt(args, "--project") {
        load(s, strict, p)?;
    }
    for (a, p) in args.iter().zip(args.iter().skip(1)) {
        if a == "--data" {
            load(s, strict, p)?;
        }
    }
    Ok(())
}

/// `skills`: the assistant's skills, and adding, removing and switching them (see
/// `rustgis_assistant::skills`).
fn skills(args: &[String]) -> Result<(), String> {
    use rustgis_assistant::skills::{self, Places, Source};
    let places = Places::here();
    let arg = |what: &str| args.get(2).filter(|a| !a.starts_with("--")).cloned().ok_or(format!("skills {what} needs an argument"));
    match args.get(1).map(String::as_str) {
        None | Some("list") => {
            let (listed, problems) = skills::list(&places);
            for p in problems {
                eprintln!("rustgis-cli: {p}");
            }
            let rows: Vec<Value> = listed
                .iter()
                .map(|l| {
                    let (source, folder) = match &l.skill.source {
                        Source::BuiltIn => ("built-in", None),
                        Source::Plugin(_) => ("plugin", None),
                        Source::User(d) => ("user", Some(d.display().to_string())),
                        Source::Shared(d) => ("shared", Some(d.display().to_string())),
                    };
                    json!({"name": l.skill.name, "description": l.skill.description, "source": source, "folder": folder, "on": l.on})
                })
                .collect();
            print(&json!(rows));
        }
        Some("add") => print(&json!({"added": skills::add(&places, std::path::Path::new(&arg("add")?))?})),
        Some("remove") => {
            let name = arg("remove")?;
            skills::remove(&places, &name)?;
            print(&json!({"removed": name}));
        }
        Some(on @ ("enable" | "disable")) => {
            let name = arg(on)?;
            skills::set_enabled(&places, &name, on == "enable")?;
            print(&json!({"name": name, "on": on == "enable"}));
        }
        Some(other) => return Err(format!("unknown skills subcommand '{other}'")),
    }
    Ok(())
}

/// What `--use-saved-secrets` gave this run: the desktop app's preferences (read once, when it
/// opted in) and its system keychain, which is asked only when a request needs a secret.
struct Saved {
    prefs: Map<String, Value>,
    store: std::sync::Arc<dyn SecretStore>,
}

/// What `ask` takes from the process environment; tests supply their own.
struct Environment {
    /// `RUSTGIS_ASSISTANT_PROVIDER`.
    provider: Option<String>,
    /// `RUSTGIS_ASSISTANT_MODEL`.
    model: Option<String>,
    /// `RUSTGIS_ASSISTANT_PAUSE_AFTER` ([`provider::PAUSE_ENV`]).
    pause: Option<String>,
    /// A provider's defaults with the environment's key and address (`Config::from_env`).
    config: fn(&str) -> Config,
}

impl Environment {
    fn process() -> Self {
        Environment {
            provider: std::env::var("RUSTGIS_ASSISTANT_PROVIDER").ok(),
            model: std::env::var("RUSTGIS_ASSISTANT_MODEL").ok(),
            pause: std::env::var(provider::PAUSE_ENV).ok(),
            config: Config::from_env,
        }
    }
}

/// The note a run that paused after its steps ends with (`rustgis_assistant::agent`).
const PAUSED_AFTER_STEPS: &str = "Paused after {steps} steps.";

/// What the command line says when a run paused after its steps: the command line has no
/// Continue, so the way on is a longer or no pause.
fn paused_hint() -> String {
    format!(
        "the run paused after its steps, and the command line can't continue it: set {} to a larger number of steps (up to {}) or off for a longer run",
        provider::PAUSE_ENV,
        provider::MAX_PAUSE
    )
}

/// The notice for a pause set in the environment that isn't one, as the app gives it.
fn pause_not_understood(asked: &str) -> String {
    format!("{} is {asked}, not a number of steps from 1 to {} or off: the default is used.", provider::PAUSE_ENV, provider::MAX_PAUSE)
}

/// The provider to use: `--provider`, `RUSTGIS_ASSISTANT_PROVIDER`, the first provider with an
/// environment key and, with `--use-saved-secrets`, the one the desktop app uses, else `ollama`.
fn choose_provider(args: &[String], env: &Environment, saved: Option<&Saved>) -> String {
    provider::choose(opt(args, "--provider"), env.provider.as_deref(), provider::first_keyed(env.config), saved.map(|s| &s.prefs))
}

/// Builds a request's configuration without reading unrelated credentials during management.
/// A prompt may use the desktop's API key for its provider and address; model listing uses
/// only environment API keys, so `--models` never prompts for a saved API key.
fn configuration(provider: &str, args: &[String], env: &Environment, saved: Option<&Saved>) -> Result<Config, String> {
    let mut cfg = (env.config)(provider);
    if cfg.login() {
        let (credentials, warning) = rustgis_assistant::chatgpt::load_any_report();
        if let Some(warning) = warning {
            return Err(format!("could not read saved ChatGPT sign-ins: {warning}"));
        }
        if let Some(c) = credentials {
            cfg.sign_in(&c);
        }
    }
    if let Some(m) = opt(args, "--model").map(str::to_string).or_else(|| env.model.clone()) {
        cfg.model = m;
    }
    if let Some(u) = opt(args, "--base-url") {
        cfg.base_url = u.to_string();
    }
    // An `Err` is ignored: the keychain's wrapper has already said once that it can't be used.
    if !args.iter().any(|arg| arg == "--models")
        && let Some(saved) = saved
        && let Ok(Some(key)) = provider::saved_key(&cfg, &saved.prefs, saved.store.as_ref())
    {
        cfg.key = key.expose().to_string();
    }
    Ok(cfg)
}

const NEEDS_REQUEST: &str = "ask needs a request, e.g. rustgis-cli ask --sample \"Which countries have the largest GDP?\"";

/// The request `ask` is given: its first argument that is neither an option nor an option's value.
fn ask_request(args: &[String]) -> Option<String> {
    let takes_value = [
        "--provider",
        "--model",
        "--base-url",
        "--project",
        "--data",
        "--save",
        "--trace",
        "--image",
        "--plugin",
        "--registry",
        "--worldview",
        "--worldview-detail",
        "--threads",
        "--read-budget-mib",
        "--account",
        "--remove-account",
    ];
    args.iter()
        .enumerate()
        .skip(1)
        .find(|(i, a)| !a.starts_with("--") && !args.get(i - 1).is_some_and(|p| takes_value.contains(&p.as_str())))
        .map(|(_, a)| a.clone())
}

/// The pictures `--image` attaches to the request, each read and made ready to send
/// ([`rustgis_assistant::attach::prepare`]). One that can't be is an error, so the request isn't
/// sent without it.
fn ask_pictures(args: &[String]) -> Result<Vec<rustgis_assistant::attach::Picture>, String> {
    use rustgis_assistant::attach::{MAX_PER_MESSAGE, prepare, read};
    // Refused before any is read: a request takes at most four.
    let given = args.iter().filter(|a| *a == "--image").count();
    if given > MAX_PER_MESSAGE {
        return Err(format!("--image: a request takes at most {MAX_PER_MESSAGE} pictures, {given} given"));
    }
    let mut pictures = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if a != "--image" {
            continue;
        }
        let path = args.get(i + 1).filter(|p| !p.starts_with("--")).ok_or("--image needs a picture file")?;
        pictures.push(prepare(path, &read(path)?).map_err(|e| e.to_string())?);
    }
    Ok(pictures)
}

/// `ask "<request>"`: one conversation turn with the AI assistant, which acts on the project.
fn ask(s: &mut Session, args: &[String], saved: Option<&Saved>, env: &Environment) -> Result<(), String> {
    use rustgis_assistant::{Agent, Entry, agent, http};
    // The first value that isn't an option's.
    let prompt = ask_request(args);
    let provider = choose_provider(args, env, saved);
    if provider::preset(&provider).is_none() {
        let ids: Vec<&str> = provider::PRESETS.iter().map(|p| p.id).collect();
        return Err(format!("unknown provider '{provider}' (one of {})", ids.join(", ")));
    }
    if args.iter().any(|a| a == "--accounts") {
        for c in rustgis_assistant::chatgpt::accounts()? {
            out!("{}\t{}", c.client_id, c.label());
        }
        return Ok(());
    }
    if let Some(id) = opt(args, "--account") {
        let accounts = rustgis_assistant::chatgpt::accounts()?;
        let matches: Vec<_> = accounts.iter().filter(|c| c.client_id == id).collect();
        if matches.len() != 1 {
            return Err("--account needs an unambiguous client id from --accounts".into());
        }
        if let Some(c) = matches.first() {
            rustgis_assistant::chatgpt::select(&c.client_id, &c.subject)?;
        }
        if prompt.is_none() && !args.iter().any(|a| a == "--login" || a == "--models") {
            return Ok(());
        }
    }
    if let Some(id) = opt(args, "--remove-account") {
        use rustgis_assistant::chatgpt;
        let accounts = chatgpt::accounts()?;
        let matches: Vec<_> = accounts.iter().filter(|c| c.client_id == id).collect();
        let [c] = matches.as_slice() else {
            return Err("--remove-account needs an unambiguous client id from --accounts".into());
        };
        if let Some(r) = chatgpt::remove(&c.client_id, &c.subject)?
            && let Err(e) = chatgpt::revoke(&r)
        {
            eprintln!(
                "removed on this computer, but OpenAI didn't confirm the sign-out ({e}); disconnect RustGIS in ChatGPT's settings if needed"
            );
            return Ok(());
        }
        eprintln!("removed {}", c.label());
        return Ok(());
    }
    let models = args.iter().any(|a| a == "--models");
    if args.iter().any(|a| a == "--logout") {
        use rustgis_assistant::chatgpt;
        let out = chatgpt::sign_out()?;
        if let Some(e) = &out.unrevoked {
            eprintln!(
                "signed out on this computer, but OpenAI wasn't asked to end the session ({e}); disconnect RustGIS in ChatGPT's settings if needed"
            );
            return Ok(());
        }
        let Some(r) = out.revocation else {
            // No token here to end a session with (none, or a command-line sign-in that has ended).
            eprintln!("signed out on this computer; no session could be ended at OpenAI from here");
            return Ok(());
        };
        if let Err(e) = chatgpt::revoke(&r) {
            eprintln!(
                "signed out on this computer, but OpenAI didn't confirm it ({e}); disconnect RustGIS in ChatGPT's settings if needed"
            );
            return Ok(());
        }
        eprintln!("signed out of ChatGPT");
        return Ok(());
    }
    if args.iter().any(|a| a == "--login") {
        use rustgis_assistant::chatgpt;
        let login = chatgpt::login(args.iter().any(|a| a == "--another-account"))?;
        eprintln!("Open this page in your browser to continue with ChatGPT:\n{}", login.url);
        let c = loop {
            if let Some(r) = login.poll() {
                break r?;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        if !c.plan_allowed() {
            return Err(rustgis_assistant::Error::new(rustgis_assistant::Recovery::Consent, "").to_string());
        }
        let who = if c.email.is_empty() { "your ChatGPT account" } else { c.email.as_str() };
        eprintln!("signed in as {who}; RustGIS now uses your ChatGPT plan (manage usage at {})", chatgpt::USAGE_URL);
        if c.kept == chatgpt::Kept::Session {
            if saved.is_none() {
                eprintln!(
                    "this sign-in isn't remembered: it lasts for this command only (pass --use-saved-secrets to keep it in the system keychain)"
                );
            } else {
                eprintln!("the system keychain didn't keep this sign-in, so it lasts for this command only");
            }
        }
        return Ok(());
    }
    // Account management is done. Read a saved API key only for a prompt, not model listing.
    if !models && prompt.is_none() {
        return Err(NEEDS_REQUEST.into());
    }
    let mut cfg = configuration(&provider, args, env, saved)?;
    // A signed-in account's requests renew its tokens as needed.
    // Without a usable sign-in, say how to sign in before asking for anything.
    if cfg.login()
        && cfg.key.is_empty()
        && (prompt.is_some() || args.iter().any(|a| a == "--models"))
        && let Some(why) = cfg.missing()
    {
        return Err(format!("{provider}: {why} (run rustgis-cli ask --login)"));
    }
    let login = cfg.login().then(|| cfg.binding());
    let signed_in = login.is_some();
    let transport = move |req: &rustgis_assistant::HttpRequest| match &login {
        Some(account) => rustgis_assistant::chatgpt::send(req, account),
        None => http::send(req),
    };
    if signed_in && !args.iter().any(|a| a == "--models") && prompt.is_some() {
        let r = transport(&provider::models_request(&cfg))?;
        let models = provider::parse_catalog(&r)?;
        if models.is_empty() {
            return Err("no models are available for this account".into());
        }
        let explicit = opt(args, "--model").is_some() || env.model.is_some();
        if !explicit {
            cfg.model.clear();
        }
        provider::use_catalog(&mut cfg, &models, explicit);
    }
    if models {
        if let Some(why) = cfg.models_missing() {
            return Err(format!("{provider}: {why}"));
        }
        let r = transport(&provider::models_request(&cfg))?;
        if signed_in {
            for m in provider::parse_catalog(&r)? {
                out!("{}\t{}", m.id, m.name);
            }
        } else {
            let (ids, notice) = provider::parse_models_with_notice(cfg.api(), &r)?;
            if let Some(why) = notice {
                eprintln!("rustgis-cli: {why}");
            }
            for m in ids {
                out!("{m}");
            }
        }
        return Ok(());
    }
    let prompt = prompt.ok_or(NEEDS_REQUEST)?;
    if let Some(why) = cfg.missing() {
        let hint = match provider::preset(&provider) {
            Some(p) if p.login => "run rustgis-cli ask --login".to_string(),
            Some(p) => format!(
                "set {}{}",
                p.key_env.join(" or "),
                if saved.is_none() { ", or pass --use-saved-secrets to use the key saved in the RustGIS app" } else { "" }
            ),
            None => String::new(),
        };
        return Err(format!("{provider}: {why} ({hint})"));
    }
    let pictures = ask_pictures(args)?;
    eprintln!("[{} · {}]", cfg.provider, cfg.model);
    // A level asked for that the model doesn't take isn't sent: said.
    if cfg.effort_dropped() {
        let mark = s.notice_mark();
        s.notify(format!("the effort {:?} isn't offered for {}; {} is used", cfg.effort.trim(), cfg.model, cfg.effort_sent()), false);
        for n in s.notices_since(mark) {
            eprintln!("rustgis-cli: {}", n.text);
        }
    }
    if let Some(asked) = env.pause.as_deref()
        && !asked.trim().is_empty()
        && !provider::Pause::understood(asked)
    {
        // A notice, as the app gives it, printed here.
        let mark = s.notice_mark();
        s.notify(pause_not_understood(asked), true);
        for n in s.notices_since(mark) {
            eprintln!("rustgis-cli: {}", n.text);
        }
    }
    let yes = args.iter().any(|a| a == "--yes");
    let trace_key = cfg.key.clone();
    let mut a = Agent::new(cfg, s);
    a.set_skills(rustgis_assistant::skills::installed());
    let mut shown = 0;
    let mut show = |a: &Agent| {
        for e in a.transcript.iter().skip(shown) {
            match e {
                Entry::User(_) => {}
                Entry::Assistant(t) => out!("{t}"),
                Entry::Tool { summary, result, error, .. } => {
                    let r: String = result.chars().take(200).collect();
                    eprintln!("  {} {summary} → {r}", if *error { "✗" } else { "✓" });
                }
                Entry::Error(e) => eprintln!("rustgis-cli: {e}"),
                Entry::Note(n) => eprintln!("({n})"),
            }
        }
        shown = a.transcript.len();
    };
    // `--trace FILE`: each request and response body (never the headers, which carry the key).
    let trace = opt(args, "--trace").map(std::path::PathBuf::from);
    let send = |req: &rustgis_assistant::HttpRequest| {
        let r = transport(req);
        if let Some(path) = &trace {
            let entry = format_trace_entry(req, &r, &trace_key);
            if let Err(e) = append_trace(path, &entry) {
                eprintln!("rustgis-cli: {}: {e}", path.display());
            }
        }
        r
    };
    // `--yes` allows file and network access; actions reserved to the user (plugins, scripts,
    // tasks, models, replacing the project) are never run from here.
    agent::run_blocking_with(&mut a, &prompt, pictures, s, send, |what, why, access| {
        let allow = yes && access;
        if !allow {
            let hint = if access { "; pass --yes to allow" } else { "" };
            eprintln!("  declined: {what} ({why}{hint})");
        }
        allow
    });
    show(&a);
    // A run paused after its steps ends here: say how to let the next one go on.
    if matches!(a.transcript.last(), Some(Entry::Note(n)) if n.template == PAUSED_AFTER_STEPS) {
        eprintln!("rustgis-cli: {}", paused_hint());
    }
    if let Some(u) = a.usage() {
        let least = if u.partial { "at least " } else { "" };
        eprintln!("(tokens: {least}{} in, {} out)", u.input, u.output);
    }
    if a.transcript.iter().any(|e| matches!(e, Entry::Error(_))) {
        return Err("the assistant couldn't finish".into());
    }
    Ok(())
}

/// Scrubs active service login values and the assistant's own API key (raw and JSON-escaped)
/// from trace text.
fn mask_trace_secrets(text: &str, key: &str) -> String {
    let mut scrubbed = rustgis_engine::render::rustgis_tiles::logins::scrub(text);
    if !key.is_empty() {
        scrubbed = scrubbed.replace(key, "[redacted]");
        if let Ok(quoted) = serde_json::to_string(key)
            && let Some(escaped) = quoted.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
            && escaped != key
        {
            scrubbed = scrubbed.replace(escaped, "[redacted]");
        }
    }
    scrubbed
}

/// Recursively redacts decoded JSON string values and object keys (bounded to `depth`) so
/// JSON-escaped active credentials and API keys (for example containing `\` or `"`) match before
/// re-serialization.
fn scrub_json_value(value: &mut Value, key: &str, depth: usize) {
    if depth == 0 {
        *value = Value::String("[redacted]".into());
        return;
    }
    match value {
        Value::String(s) => {
            *s = mask_trace_secrets(&rustgis_engine::data::diagnostics::redact_parameter(s), key);
        }
        Value::Array(items) => {
            for item in items {
                scrub_json_value(item, key, depth - 1);
            }
        }
        Value::Object(map) => {
            // Signed rounds must be replayed verbatim. Their text can also
            // contain private sections split across several sibling blocks.
            if map.get("role").and_then(Value::as_str) == Some("assistant")
                && let Some(content) = map.get_mut("content")
                && content.as_array().is_some_and(|blocks| blocks.iter().any(|b| b.get("reasoningContent").is_some()))
            {
                *content = Value::String("[redacted]".into());
            }
            let entries = std::mem::take(map);
            for (k, mut v) in entries {
                // The native Converse replay and the next request's signed blocks are private.
                let sensitive = matches!(k.as_str(), "converseContent" | "reasoningContent" | "reasoning_content")
                    || rustgis_engine::data::address::log_sensitive(&k);
                let k = mask_trace_secrets(&rustgis_engine::data::diagnostics::redact_parameter(&k), key);
                if sensitive {
                    v = Value::String("[redacted]".into());
                } else {
                    scrub_json_value(&mut v, key, depth - 1);
                }
                map.insert(k, v);
            }
        }
        _ => {}
    }
}

/// Scrubs a request or response body for `--trace`: decodes JSON payloads (whole bodies and SSE
/// `data:` lines) so escaped credentials match active logins and the API key, while keeping raw
/// redaction for non-JSON text.
fn scrub_trace_body(body: &str, key: &str) -> String {
    const MAX_JSON_DEPTH: usize = 64;
    let decoded = if let Ok(mut value) = serde_json::from_str::<Value>(body) {
        scrub_json_value(&mut value, key, MAX_JSON_DEPTH);
        serde_json::to_string(&value).unwrap_or_else(|_| body.to_string())
    } else if body.lines().any(|line| line.starts_with("data:")) {
        body.lines()
            .map(|line| {
                if let Some(rest) = line.strip_prefix("data:")
                    && let Ok(mut value) = serde_json::from_str::<Value>(rest.trim())
                {
                    scrub_json_value(&mut value, key, MAX_JSON_DEPTH);
                    if let Ok(serialized) = serde_json::to_string(&value) {
                        return format!("data: {serialized}");
                    }
                }
                line.to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        body.to_string()
    };
    mask_trace_secrets(&rustgis_engine::data::diagnostics::redact_parameter(&decoded), key)
}

/// Formats a `--trace` entry for an assistant request and its response, redacting URL
/// credentials, secret fields, active service logins, and the configured API key.
fn format_trace_entry<E: std::fmt::Display>(
    req: &rustgis_assistant::HttpRequest,
    resp: &Result<rustgis_assistant::HttpResponse, E>,
    key: &str,
) -> String {
    let url = mask_trace_secrets(&rustgis_engine::sources::redact(&req.url), key);
    let body = scrub_trace_body(req.body.as_deref().unwrap_or(""), key);
    let answer = match resp {
        Ok(r) => format!("HTTP {}\n{}", r.status, scrub_trace_body(&String::from_utf8_lossy(&r.body), key)),
        Err(e) => mask_trace_secrets(&rustgis_engine::data::diagnostics::redact(&e.to_string()), key),
    };
    format!("> {} {url}\n{body}\n< {answer}\n\n", req.method)
}

/// Appends `entry` to the `--trace` file, restricting new files to owner-only permissions on Unix.
fn append_trace(path: &std::path::Path, entry: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(entry.as_bytes())
}

/// `--attach [PORT]` as `mcp` takes it: the port that follows when it isn't another flag, else
/// the app's default.
fn attach_port(args: &[String]) -> Result<Option<u16>, String> {
    let Some(i) = args.iter().position(|a| a == "--attach") else { return Ok(None) };
    match args.get(i + 1).filter(|a| !a.starts_with("--")) {
        Some(p) => p.parse::<u16>().map(Some).map_err(|_| format!("mcp --attach {p}: expected a port number")),
        None => rustgis_assistant::relay::default_port().map(Some),
    }
}

/// `mcp --attach [PORT]`: the same MCP server, on the desktop app that is already open. The
/// app's session runs the calls (its MCP Relay command started the listener on 127.0.0.1); this
/// process relays the protocol only. The desktop app applies its configured access level.
/// The attach flag is sent for compatibility with legacy relays.
fn attach(port: u16, allow_access: bool, token_file: Option<&str>, timeout: Option<f64>) -> Result<(), String> {
    // The relay wrote the run's token where only this user can read it; carrying it in the
    // attach message is what proves this is the user's own client, so nothing is pasted. An
    // agent the app starts itself gets a token file of its own (`--token-file`).
    let token = match token_file {
        Some(f) => rustgis_assistant::relay::read_token_file(std::path::Path::new(f))?,
        None => rustgis_assistant::relay::read_token(port)?,
    };
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("nothing is listening on 127.0.0.1:{port} ({e}); start RustGIS's MCP Relay command first"))?;
    let mut hello = json!({"jsonrpc": "2.0", "method": "rustgis/attach", "params": {"access": allow_access, "token": token}});
    // How long each call may wait for the app (5 to 600 seconds; 60 unless asked).
    if let (Some(secs), Some(params)) = (timeout, hello.get_mut("params").and_then(Value::as_object_mut)) {
        params.insert("timeout_s".into(), json!(secs));
    }
    writeln!(stream, "{hello}").map_err(|e| format!("sending the attach request to the relay: {e}"))?;
    if allow_access {
        eprintln!("rustgis-cli: --yes applies only to legacy relays. The desktop app uses its Connected agent access setting.");
    }
    eprintln!("rustgis-cli: MCP server ready (the open RustGIS app at 127.0.0.1:{port})");
    let keepalive = rustgis_assistant::relay::IDLE_TIMEOUT / 5;
    bridge(stream, &mut std::io::stdin().lock(), &mut std::io::stdout().lock(), keepalive, rustgis_assistant::framing::MAX_LINE)
}

/// The error for each call in `line` that will get no reply, in the shape `line` was sent: an
/// array for a non-empty batch, one object otherwise (`[]` included). The calls aren't sent
/// again: the app may have run them.
fn unknown_outcome(line: &str, message: &str) -> Value {
    let error = |call: &Value| {
        let id = call.get("id").cloned().unwrap_or(Value::Null);
        json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32003, "message": message}})
    };
    let sent = serde_json::from_str::<Value>(line).unwrap_or(Value::Null);
    if let Value::Array(batch) = &sent {
        let calls = batch.iter().filter(|m| !m.is_object() || rustgis_assistant::mcp::expects_reply(&m.to_string()));
        let errors: Vec<Value> = calls.map(error).collect();
        if !errors.is_empty() {
            return Value::Array(errors);
        }
    }
    error(&sent)
}

/// Passes `input`'s messages to the relay on `stream`, already attached, and its replies to
/// `output`, until `input` ends. The relay closes a client silent for its idle limit and ignores
/// empty lines, so one is sent every `keepalive` (#4967). A reply is read within `max_reply` bytes.
fn bridge(
    stream: std::net::TcpStream,
    input: &mut impl std::io::BufRead,
    output: &mut impl Write,
    keepalive: std::time::Duration,
    max_reply: u64,
) -> Result<(), String> {
    let mut replies = std::io::BufReader::new(stream.try_clone().map_err(|e| format!("opening the app's replies: {e}"))?);
    let stream = Arc::new(Mutex::new(stream));
    // Dropping `_hold`, on any return, ends the thread. It isn't joined: exit doesn't wait.
    let (_hold, stop) = std::sync::mpsc::channel::<()>();
    let writer = Arc::clone(&stream);
    let started = std::thread::Builder::new().name("rustgis-mcp-keepalive".into()).spawn(move || {
        while stop.recv_timeout(keepalive) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            if writer.lock().unwrap_or_else(PoisonError::into_inner).write_all(b"\n").is_err() {
                break;
            }
        }
    });
    if let Err(e) = started {
        eprintln!("rustgis-cli: couldn't keep the connection open through pauses ({e}); RustGIS closes it after 5 minutes without a call");
    }
    loop {
        let line = match rustgis_assistant::framing::read_message(input, rustgis_assistant::framing::Oversize::Skip) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(why) => {
                let e = json!({"jsonrpc": "2.0", "id": Value::Null, "error": {"code": -32700, "message": read_error(why, "reading standard input")}});
                let _ = writeln!(output, "{e}").and_then(|()| output.flush());
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let sent = {
            let mut stream = stream.lock().unwrap_or_else(PoisonError::into_inner);
            writeln!(stream, "{line}").and_then(|()| stream.flush())
        };
        let expects = rustgis_assistant::mcp::expects_reply(&line);
        // What ended the call: the reason for stderr, and whether the relay sent a reply that
        // can't be passed on.
        let reply = match sent {
            Ok(()) if !expects => continue,
            Ok(()) => {
                match rustgis_assistant::framing::read_message_max(&mut replies, max_reply, rustgis_assistant::framing::Oversize::Stop) {
                    // A reply the relay closed in the middle of is read as a line too.
                    Ok(Some(reply)) if serde_json::from_str::<&serde_json::value::RawValue>(&reply).is_ok() => Ok(reply),
                    Ok(_) => Err(("the RustGIS app closed the relay".to_string(), None)),
                    Err(why @ rustgis_assistant::framing::Error::Io(_)) => Err((format!("the app's reply: {why}"), None)),
                    Err(why) => Err((format!("the app's reply: {why}"), Some(why))),
                }
            }
            Err(e) => Err((format!("sending to the app: {e}"), None)),
        };
        let reply = match reply {
            Ok(reply) => reply,
            Err((ended, unusable)) => {
                if expects {
                    let message = match unusable {
                        Some(why) => format!("the RustGIS app's reply can't be passed on ({why}); the call may or may not have run"),
                        None => "the RustGIS app closed the relay before answering; the call may or may not have run. \
                                 Check that RustGIS is open with its MCP Relay running and agent access is on, then reconnect"
                            .to_string(),
                    };
                    let e = unknown_outcome(&line, &message);
                    let _ = writeln!(output, "{e}").and_then(|()| output.flush());
                }
                return Err(ended);
            }
        };
        writeln!(output, "{reply}").and_then(|()| output.flush()).map_err(|e| format!("writing to standard output: {e}"))?;
    }
    Ok(())
}

/// `mcp-register`: registers the desktop app's MCP over HTTP with an agent (and makes the token
/// file when there is none yet, as the app would; the app needn't be running). The address is the
/// app's HTTP port (`--port`, else `RUSTGIS_MCP_HTTP_PORT` or 8768), the token the stable one in
/// the settings folder, the same file the app reads. `--client claude` runs `claude mcp add`;
/// without it the configuration is printed for any client.
fn mcp_register(args: &[String]) -> Result<(), String> {
    use rustgis_assistant::relay::{HTTP_PATH, default_http_port, http_token, http_token_path};
    // A flag given without its value is an error, not the default (a bare --client would print
    // the token instead of registering it).
    for flag in ["--client", "--name", "--port"] {
        if args.iter().position(|a| a == flag).is_some_and(|i| args.get(i + 1).is_none_or(|v| v.starts_with("--"))) {
            return Err(format!("mcp-register {flag}: expected a value"));
        }
    }
    let port = match opt(args, "--port") {
        Some(p) => p
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| format!("mcp-register --port {p}: expected a port number (1 to 65535)"))?,
        None => default_http_port(),
    };
    let name = opt(args, "--name").unwrap_or("rustgis-live");
    // Passed to claude as an argument: a name that looks like an option is refused.
    if name.starts_with('-') || name.trim().is_empty() {
        return Err(format!("mcp-register --name {name}: expected a name, not an option"));
    }
    let url = format!("http://127.0.0.1:{port}{HTTP_PATH}");
    let token = http_token()?;
    let header = format!("Authorization: Bearer {token}");
    match opt(args, "--client") {
        Some("claude") => {
            eprintln!(
                "rustgis-cli: passing the MCP token to `claude mcp add` (other users of this computer can see a running program's arguments for that moment)"
            );
            let add = ["mcp", "add", "--transport", "http", name, &url, "--header", &header];
            // An npm install on Windows provides only claude.cmd.
            let run = |program: &str| std::process::Command::new(program).args(add).status();
            let status = match run("claude") {
                Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => run("claude.cmd"),
                other => other,
            }
            .map_err(|e| format!("running claude: {e} (is Claude Code installed?)"))?;
            if !status.success() {
                return Err(format!("claude mcp add failed ({status})"));
            }
            eprintln!("rustgis-cli: registered {name} ({url}) with Claude Code; RustGIS serves it while agents are turned on in the app");
            Ok(())
        }
        Some(other) => {
            Err(format!("mcp-register --client {other}: only claude is run for you; leave --client out to print the configuration"))
        }
        None => {
            print(&json!({"mcpServers": {name: {"type": "http", "url": url, "headers": {"Authorization": format!("Bearer {token}")}}}}));
            eprintln!(
                "rustgis-cli: the token is kept in {}; deleting it makes a new one (re-register then)",
                http_token_path().map(|p| p.display().to_string()).unwrap_or_default()
            );
            Ok(())
        }
    }
}

/// The complaint for a message that could not be read: the protocol's own words about the
/// message, or the failing reader named by its caller (the framing helper's I/O text is
/// neutral and names no source).
fn read_error(why: rustgis_assistant::framing::Error, source: &str) -> String {
    match why {
        rustgis_assistant::framing::Error::Io(e) => format!("{source}: {e}"),
        other => other.to_string(),
    }
}

/// `mcp --folder DIR`: the folder Project folder access works in, in place of a saved project's
/// folder ([`rustgis_engine::policy::GrantedFolder`]). It gives that level, so it is refused with
/// `--yes` or another `--access`, and with `--attach`, where the app's own setting holds. `None`
/// without it.
fn mcp_folder(args: &[String]) -> Result<Option<rustgis_engine::policy::GrantedFolder>, String> {
    if args.iter().any(|a| a.starts_with("--folder=")) {
        return Err("mcp --folder: give the folder after a space, as --folder DIR".into());
    }
    let Some(given) = opt(args, "--folder") else { return Ok(None) };
    if args.iter().filter(|a| *a == "--folder").count() > 1 {
        return Err("mcp --folder: give one folder".into());
    }
    if args.iter().any(|a| a == "--attach") {
        return Err("mcp --attach uses the desktop app's Connected agent access setting; --folder is for a server's own project".into());
    }
    if args.iter().any(|a| a == "--yes") {
        return Err("mcp: choose either --yes or --folder".into());
    }
    if let Some(level) = opt(args, "--access").filter(|level| *level != "project") {
        return Err(format!("mcp --folder gives Project folder access in that folder; leave out --access {level}"));
    }
    rustgis_engine::policy::GrantedFolder::new(std::path::Path::new(&in_shell(given)))
        .map(Some)
        .map_err(|e| format!("mcp --folder {given}: {e}"))
}

/// `mcp`: a Model Context Protocol server on standard input and output, one JSON-RPC message per
/// line, until the client closes its end. Only messages go to standard output; notes go to
/// standard error. `--attach [PORT]` serves the same protocol on the desktop app's session
/// instead of a private one.
/// `folder` is the one [`mcp_folder`] checked at start.
fn mcp(s: &mut Session, args: &[String], folder: Option<rustgis_engine::policy::GrantedFolder>) -> Result<(), String> {
    use rustgis_assistant::AssistantAccess;
    let allow_access = args.iter().any(|a| a == "--yes");
    let level = opt(args, "--access");
    // Checked before the session starts ([`early_save_check`]).
    let save = save_arg(args);
    if allow_access && level.is_some() {
        return Err("mcp: choose either --yes or --access".into());
    }
    let has_inputs = args.iter().any(|a| matches!(a.as_str(), "--sample" | "--project" | "--data"));
    if let Some(port) = attach_port(args)? {
        if level.is_some() {
            return Err("mcp --attach uses the desktop app's Connected agent access setting".into());
        }
        if has_inputs {
            return Err("mcp --attach manages the project open in the app; --sample, --project and --data make a private one".into());
        }
        if save.is_some() {
            return Err("mcp --attach uses the desktop app's project and cannot be combined with --save".into());
        }
        let timeout = match opt(args, "--timeout") {
            Some(t) => Some(
                t.parse::<f64>()
                    .ok()
                    .filter(|s| (5.0..=600.0).contains(s))
                    .ok_or_else(|| format!("mcp --timeout {t}: expected seconds from 5 to 600"))?,
            ),
            None => None,
        };
        return attach(port, allow_access, opt(args, "--token-file"), timeout);
    }
    if args.iter().any(|a| a == "--timeout") {
        return Err("mcp --timeout sets how long calls wait for the open app; use it with --attach".into());
    }
    let mut server = rustgis_assistant::mcp::Server::new(allow_access);
    server.skills = rustgis_assistant::skills::installed();
    server.access_level = match level {
        None if folder.is_some() => Some(AssistantAccess::ProjectFolder),
        Some("ask") | None if !allow_access => Some(AssistantAccess::Ask),
        Some("project") => Some(AssistantAccess::ProjectFolder),
        Some("full") => Some(AssistantAccess::Full),
        Some(_) => return Err("mcp --access expects ask, project or full".into()),
        None => None,
    };
    #[cfg(any(unix, windows))]
    let (mut interruptible, mut detached, finish) = match save.map(|_| mcp_input::interruptible_io()).transpose()? {
        Some((read, write, finish)) => (Some(read), Some(write), Some(finish)),
        None => (None, None, None),
    };
    let access = match &folder {
        Some(folder) => format!("project, in {}", folder.real().display()),
        None => level.unwrap_or(if allow_access { "--yes" } else { "ask" }).to_string(),
    };
    if let Some(folder) = folder {
        s.grant_assistant_folder(folder);
    }
    eprintln!("rustgis-cli: MCP server ready ({} layers; access: {access})", s.map().layers.len());
    if level == Some("project") && s.assistant_project_folder().is_err() {
        eprintln!("rustgis-cli: the project has no saved folder of its own, so files and the internet ask (and are refused here)");
    }
    let initial_history = s.history_position();
    let inputs = s.project_generation();
    let mut stdin = None;
    let mut stdout = None;
    mcp_stdio(
        s,
        &server,
        || {
            #[cfg(any(unix, windows))]
            if let Some(read) = &mut interruptible {
                return read();
            }
            rustgis_assistant::framing::read_message(
                stdin.get_or_insert_with(|| std::io::stdin().lock()),
                rustgis_assistant::framing::Oversize::Skip,
            )
        },
        |reply| {
            #[cfg(any(unix, windows))]
            if let Some(write) = &mut detached {
                return write(reply);
            }
            let out = stdout.get_or_insert_with(|| std::io::stdout().lock());
            writeln!(out, "{reply}").and_then(|()| out.flush()).is_ok()
        },
    );
    let saved = match save {
        Some(path) if has_inputs || s.history_position() != initial_history => {
            switched_save_check("mcp", s, path, inputs).and_then(|()| run(s, "project.saveAs", json!({"path": typed(s, path)})).map(|_| ()))
        }
        Some(_) => {
            eprintln!("rustgis-cli: nothing to save");
            Ok(())
        }
        None => Ok(()),
    };
    // Replies still queued reach a client that is still reading, whether or not the save worked.
    #[cfg(any(unix, windows))]
    if let Some(finish) = finish {
        finish();
    }
    saved
}

/// Whether two paths name one file that is there.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Refuses `sub`'s `--save` path before the session starts, rather than after the commands or the
/// agent's work (#4603): one that names a folder rather than a file (#4045), one that isn't a
/// project file, one in a folder that doesn't exist, and, unless `overwrite`, an existing file
/// other than a project the inputs opened (`--project`, `--data`), which the save would overwrite.
fn save_target(sub: &str, path: &str, opened: &[&str], overwrite: bool) -> Result<(), String> {
    // A folder (`.`, `..`, `out/`, `out/.`, `~`) names no file. Its last part is read as typed,
    // since `Path` drops a trailing `.`; `out/~` is a file named `~`.
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let last = path.rsplit(separators).next().unwrap_or(path);
    if matches!(last, "" | "." | "..") || path == "~" {
        let folder = path.trim_end_matches(separators);
        let folder = if folder.is_empty() && !path.is_empty() {
            ""
        } else if folder.is_empty() {
            "."
        } else {
            folder
        };
        return Err(format!("{sub} --save {path}: name the project file to save to, such as {folder}/session.rgis"));
    }
    // The file the save will write: `~` is the home folder (#3390).
    let (path_given, opened) = (path, opened.iter().map(|o| in_shell(o)).collect::<Vec<_>>());
    let full = in_shell(path_given);
    let given = std::path::Path::new(&full);
    let folder = |folder: &std::path::Path| {
        format!(
            "{sub} --save {path}: {} is a folder; name the project file to save to, such as {}",
            folder.display(),
            folder.join("session.rgis").display()
        )
    };
    // A folder named as it is: `out`, not `out.rgis` beside it.
    if given.is_dir() {
        return Err(folder(given));
    }
    // The file `project.saveAs` writes, refused with its message when it is another kind of file.
    let target = rustgis_engine::cmd::project::project_path(given.to_path_buf()).map_err(|e| format!("{sub} --save {path}: {e}"))?;
    // A folder named like a project file (`folder.rgis`), which the save can't write over.
    if target.is_dir() {
        return Err(folder(&target));
    }
    // Said now, not once the session's work is done and the save fails.
    if let Some(folder) = target.parent().filter(|f| !f.as_os_str().is_empty())
        && !folder.is_dir()
    {
        return Err(format!(
            "{sub} --save {path}: the folder {} doesn't exist; make it first, or name a file in a folder that does",
            folder.display()
        ));
    }
    let path = path_given;
    if !overwrite && target.exists() && !opened.iter().any(|o| same_file(std::path::Path::new(o), &target)) {
        return Err(format!(
            "{sub} --save {path}: that file exists and the session didn't open it; name a new file, or open it with --project to save over it"
        ));
    }
    Ok(())
}

/// Refuses to save `sub`'s session over a file once another project has been opened or started in
/// it (#5183), unless that project is the file's own: the inputs' projects may be saved over, but
/// not by another one. `inputs` is the project's generation once the inputs were read.
fn switched_save_check(sub: &str, s: &Session, path: &str, inputs: u64) -> Result<(), String> {
    if s.project_generation() == inputs {
        return Ok(());
    }
    let Ok(target) = rustgis_engine::cmd::project::project_path(std::path::PathBuf::from(in_shell(path))) else {
        // Not a project file: the save says so.
        return Ok(());
    };
    if target.exists() && !s.path.as_deref().is_some_and(|open| same_file(open, &target)) {
        return Err(format!(
            "{sub} --save {path}: not saved: another project was opened or started in this session, and saving would write it over this file"
        ));
    }
    Ok(())
}

fn mcp_stdio(
    s: &mut Session,
    server: &rustgis_assistant::mcp::Server,
    mut read: impl FnMut() -> Result<Option<String>, rustgis_assistant::framing::Error>,
    mut write: impl FnMut(&str) -> bool,
) {
    loop {
        let mut refuse = |why: &str| {
            let e = json!({"jsonrpc": "2.0", "id": Value::Null, "error": {"code": -32700, "message": why}});
            write(&e.to_string())
        };
        let line = match read() {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(why) => {
                if !refuse(&read_error(why, "reading standard input")) {
                    break;
                }
                continue;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        // A last resort: a panic answers that request with an error instead of ending the server.
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| server.handle(s, &line))).unwrap_or_else(|_| {
            // The panic message is already on standard error; the id lets the client match the error.
            eprintln!("rustgis-cli: a request failed unexpectedly; the project may be partly changed");
            let id = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|v| v.get("id").cloned())
                .filter(|id| id.is_string() || id.is_number())
                .unwrap_or(Value::Null);
            Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "internal error"}}).to_string())
        });
        if let Some(reply) = reply {
            // The client hung up.
            if !write(&reply) {
                break;
            }
        }
    }
}

/// Runs the command line on `args` (the program's arguments without its name, such as
/// `["mcp", "--sample"]`), stops the session plugins' programs its commands started, and returns
/// the exit status. The `rustgis-cli` program and the Python package's `rustgis-mcp` both call
/// it, so the two take the same options. It reads standard input, writes standard output and
/// error, and installs the process's panic hook: it is meant to be the whole of a process's work.
pub fn main_with(args: Vec<String>) -> u8 {
    // A bug caught in a command says so, with a reference to its details.
    rustgis_engine::data::incident::install();
    let code = cli(args);
    // Session plugins' programs a command started end with the command line.
    rustgis_engine::plugins::session::stop_all();
    code
}

/// The command line: loads the plugins, then runs the subcommand the arguments name.
fn cli(args: Vec<String>) -> u8 {
    // Datum grids: RustGIS's own folder, then those PROJ uses on this computer (#2032 A4).
    rustgis_engine::data::raster::crs::use_grid_folders();
    // A RUSTGIS_MEMORY_BYTES left set would change every memory limit; say so on each run.
    if rustgis_engine::data::memory::source() == "override"
        && let Some(m) = rustgis_engine::data::memory::physical()
    {
        eprintln!(
            "rustgis-cli: memory limits follow RUSTGIS_MEMORY_BYTES ({:.1} GiB), not this computer's memory",
            m as f64 / (1u64 << 30) as f64
        );
    }
    let Some(cmd) = args.first().map(|s| s.as_str()) else { return usage() };
    let strict = match Strict::from_args(cmd, &args) {
        Ok(strict) => strict,
        Err(e) => {
            eprintln!("rustgis-cli: {e}");
            return 2;
        }
    };
    // Before plugins load or anything is read or downloaded.
    if cmd != "mcp" && args.iter().any(|a| a == "--folder" || a.starts_with("--folder=")) {
        eprintln!("rustgis-cli: --folder belongs to mcp");
        return 2;
    }
    if let Err(e) = check_values(cmd, &args) {
        eprintln!("rustgis-cli: {e}");
        return 2;
    }
    // Checked and bound once, before plugins load: the server works in this folder, not in
    // whatever the path leads to later.
    let mut granted = match if cmd == "mcp" { mcp_folder(&args) } else { Ok(None) } {
        Ok(granted) => granted,
        Err(e) => {
            eprintln!("rustgis-cli: {e}");
            return 2;
        }
    };
    let attaching = cmd == "mcp" && args.iter().any(|a| a == "--attach");
    if let Some(value) = args.iter().find_map(|a| a.strip_prefix("--read-budget-mib=")).or_else(|| opt(&args, "--read-budget-mib")) {
        use rustgis_engine::data::source::read_budget;
        if attaching {
            eprintln!(
                "rustgis-cli: --read-budget-mib applies to local reads. Set it in the open app under Settings › Performance › Whole-Read Memory."
            );
            return 2;
        }
        if !value.parse::<u32>().is_ok_and(|n| read_budget::set(Some(n)).is_ok()) {
            eprintln!("rustgis-cli: --read-budget-mib {value}: expected a whole number from 1 to {}", read_budget::MOST_MIB);
            return 2;
        }
        if let Some(note) = read_budget::lowered_note() {
            eprintln!("rustgis-cli: {note}");
        }
    }
    if !args.iter().any(|a| a == "--no-plugins") {
        for e in rustgis_engine::cmd::plugins::load_installed() {
            eprintln!("rustgis-cli: warning: {e}");
        }
    }
    for (a, p) in args.iter().zip(args.iter().skip(1)) {
        if a == "--plugin" {
            let loaded =
                rustgis_engine::plugins::Package::from_path(std::path::Path::new(p)).and_then(|pkg| rustgis_engine::plugins::load(pkg, p));
            if let Err(e) = loaded {
                eprintln!("rustgis-cli: {p}: {e}");
                return 1;
            }
        }
    }
    // Whose borders the built-in countries and world outline show: the system's by default, at
    // the simplified detail unless `--worldview-detail original`. A view other than the built-in
    // one is downloaded (once: it is kept in the cache folder) by the subcommands that draw or
    // open maps.
    let worldview = opt(&args, "--worldview").unwrap_or("auto");
    if worldview != "auto" && rustgis_engine::sample::Worldview::from_code(worldview).is_none() {
        eprintln!("rustgis-cli: --worldview {worldview}: expected auto, default or a worldview's code (such as chn, ind or usa)");
        return 2;
    }
    let detail = opt(&args, "--worldview-detail").unwrap_or("simplified");
    if rustgis_engine::sample::Detail::from_code(detail).is_none() {
        eprintln!("rustgis-cli: --worldview-detail {detail}: expected simplified or original");
        return 2;
    }
    let wanted = rustgis_engine::sample::wanted_view(worldview, detail);
    // `mcp --attach` relays to the running app, which shows its own worldview; `ask`'s model,
    // sign-in and account options draw nothing.
    let ask_setup = cmd == "ask"
        && (ask_setup_option(&args)
            // Without a request, nothing is drawn by `--account`, nor unless a project is read or saved.
            || (ask_request(&args).is_none()
                && (args.iter().any(|a| a == "--account")
                    || !args.iter().any(|a| ["--sample", "--project", "--data", "--save"].contains(&a.as_str())))));
    // After the options' own checks, before the download and the work.
    if let Err(e) = early_save_check(cmd, &args) {
        eprintln!("rustgis-cli: {e}");
        return 1;
    }
    if matches!(cmd, "render" | "run" | "ask" | "mcp")
        && !attaching
        && !ask_setup
        && let Err(e) = rustgis_engine::sample::download_blocking(wanted)
    {
        // Asked for by name, it is needed; the system's choice falls back to the built-in borders.
        if worldview != "auto" {
            eprintln!("rustgis-cli: --worldview {worldview}: {e}");
            return 1;
        }
        if opt(&args, "--worldview-detail").is_some() {
            eprintln!("rustgis-cli: --worldview-detail {detail}: {e}");
            return 1;
        }
        eprintln!("rustgis-cli: warning: {e}; the map shows the default borders");
    }
    rustgis_engine::sample::apply_view(worldview, detail);
    // `--threads N` (or `--threads=N`): the most threads one piece of work uses (#1562), as
    // `gp.threads` sets it.
    let joined = args.iter().find_map(|a| a.strip_prefix("--threads="));
    if joined.is_some() || args.iter().any(|a| a == "--threads") {
        let t = joined.or_else(|| opt(&args, "--threads")).unwrap_or("");
        // `mcp --attach` runs the calls in the open app, whose own setting holds.
        if cmd == "mcp" && args.iter().any(|a| a == "--attach") {
            eprintln!("rustgis-cli: --threads doesn't reach the open app; set it there (Settings › Performance › Threads)");
            return 2;
        }
        let n = t.trim().parse::<usize>().ok();
        if n.is_none_or(|n| rustgis_engine::data::threads::set_max(Some(n)).is_err()) {
            eprintln!("rustgis-cli: --threads {t}: expected a whole number from 1 to {}", rustgis_engine::data::threads::MOST);
            return 2;
        }
    }
    let mut s = Session::new(Project::default());
    // `--use-saved-secrets`: the desktop app's saved connections, and the passwords, keys and
    // ChatGPT sign-in it keeps in the system keychain. Without it, nothing reads the keychain.
    // Opting in reads the preferences once and touches no secret; the keychain is asked only when
    // a command needs one, and a keychain that can't be used is warned about once.
    let saved: Option<Saved> = if args.iter().any(|a| a == "--use-saved-secrets") {
        let prefs =
            rustgis_engine::prefs::opt_in(&mut s, rustgis_keychain::Keychain::default(), |w| eprintln!("rustgis-cli: warning: {w}"));
        // The ChatGPT sign-in shares the session's store.
        s.database_logins.secret_store().cloned().map(|store| {
            rustgis_assistant::chatgpt::set_secret_store(Some(store.clone()));
            Saved { prefs, store }
        })
    } else {
        None
    };
    let res: Result<(), String> = (|| match cmd {
        "plugins" => {
            let registry = opt(&args, "--registry").map(|u| json!(u)).unwrap_or(Value::Null);
            let arg = |what: &str| args.get(2).filter(|a| !a.starts_with("--")).cloned().ok_or(format!("plugins {what} needs an argument"));
            let out = match args.get(1).map(String::as_str) {
                None | Some("list") => run(&mut s, "plugin.list", Value::Null)?,
                Some("install") => run(&mut s, "plugin.install", json!({"path": arg("install")?}))?,
                Some("uninstall") => run(&mut s, "plugin.uninstall", json!({"id": arg("uninstall")?}))?,
                Some("enable") => run(&mut s, "plugin.enable", json!({"id": arg("enable")?, "enabled": true}))?,
                Some("disable") => run(&mut s, "plugin.enable", json!({"id": arg("disable")?, "enabled": false}))?,
                Some("browse") => run(&mut s, "plugin.registry", json!({"url": registry}))?,
                Some("get") => run(&mut s, "plugin.installFromRegistry", json!({"id": arg("get")?, "url": registry}))?,
                Some("prepare") => json!({"python": prepare_env(&arg("prepare")?)?}),
                Some(other) => return Err(format!("unknown plugins subcommand '{other}'")),
            };
            // A Python plugin just installed gets its environment now, so it runs.
            if matches!(args.get(1).map(String::as_str), Some("install" | "get"))
                && let Some(id) = out.get("id").and_then(Value::as_str)
                && rustgis_engine::plugins::pyenv::status(id) == Some(false)
            {
                prepare_env(id)?;
            }
            print(&out);
            Ok(())
        }
        "explain" => {
            let words = explain_words(&args)?;
            match words.as_slice() {
                [] => explain(None),
                [code] => explain(Some(code)),
                _ => Err("explain takes one error or loss code, or none to list them all".into()),
            }
        }
        "skills" => skills(&args),
        "mcp-register" => mcp_register(&args),
        "commands" => {
            print(&run(&mut s, "info.commands", Value::Null)?);
            Ok(())
        }
        "tools" => {
            print(&run(&mut s, "gp.tools", Value::Null)?);
            Ok(())
        }
        "info" => {
            let path = args.get(1).ok_or("info needs a file")?;
            load(&mut s, None, path)?;
            print(&run(&mut s, "info.project", Value::Null)?);
            Ok(())
        }
        "logo" => {
            // The app icon as a PNG (or an .ico for the Windows installers), for installers and
            // desktop entries.
            let out = args.get(1).filter(|a| !a.starts_with("--")).ok_or("logo needs <out.png> first")?;
            let lower = out.to_ascii_lowercase();
            let size = match opt(&args, "--size") {
                Some(v) => v.parse::<u32>().map_err(|_| format!("--size {v}: expected a whole number"))?,
                None => 512,
            }
            .clamp(16, 1024);
            if !lower.ends_with(".bmp") && (opt(&args, "--canvas").is_some() || opt(&args, "--at").is_some()) {
                return Err("--canvas and --at apply to a .bmp only".into());
            }
            if lower.ends_with(".ico") {
                // Every icon size from 16 to 256 px: --size does not apply.
                let ico = rustgis_engine::render::logo::ico().ok_or("could not draw the logo")?;
                std::fs::write(out, ico).map_err(|e| format!("{out}: {e}"))?;
                return Ok(());
            }
            if lower.ends_with(".bmp") {
                // An installer wizard image: the logo on a white canvas (--canvas WxH, default
                // the logo's size), at --at X,Y (default centred).
                let pair = |name: &str, sep: char| -> Result<Option<(i64, i64)>, String> {
                    let Some(v) = opt(&args, name) else { return Ok(None) };
                    let bad = || format!("{name} {v}: expected two whole numbers like 10{sep}20");
                    let (a, b) = v.split_once(sep).ok_or_else(bad)?;
                    Ok(Some((a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?)))
                };
                let (w, h) = pair("--canvas", 'x')?.unwrap_or((i64::from(size), i64::from(size)));
                let (w, h) = (w.clamp(1, 2048) as u32, h.clamp(1, 2048) as u32);
                let (x, y) = pair("--at", ',')?.unwrap_or(((i64::from(w) - i64::from(size)) / 2, (i64::from(h) - i64::from(size)) / 2));
                let (x, y) = (x.clamp(-4096, 4096) as i32, y.clamp(-4096, 4096) as i32);
                let bmp = rustgis_engine::render::logo::bmp(size, w, h, x, y).ok_or("could not draw the logo")?;
                std::fs::write(out, bmp).map_err(|e| format!("{out}: {e}"))?;
                return Ok(());
            }
            let png =
                rustgis_engine::render::logo::pixmap(size).ok_or("could not draw the logo")?.encode_png().map_err(|e| e.to_string())?;
            std::fs::write(out, png).map_err(|e| format!("{out}: {e}"))?;
            Ok(())
        }
        "render" => {
            let (Some(input), Some(out)) = (args.get(1), args.get(2)) else { return Err("render needs <input> <out.png>".into()) };
            load(&mut s, None, input)?;
            if let Some(b) = opt(&args, "--basemap") {
                run(&mut s, "map.basemap", json!({"name": b}))?;
            }
            // A web tile basemap: raster tiles, vector tiles or a MapLibre style by address.
            if let Some(u) = opt(&args, "--tiles") {
                run(&mut s, "map.addTiles", json!({"url": u}))?;
            }
            let w = side(&mut s, &args, "--width", 1600.0);
            let h = side(&mut s, &args, "--height", 900.0);
            s.view_size = (w, h);
            if !is_project(input) {
                run(&mut s, "map.zoomFull", Value::Null)?;
            }
            let dpi = num(&args, "--dpi").unwrap_or(96.0);
            let out = typed(&s, out);
            print(&run(&mut s, "share.exportMap", json!({"path": out, "dpi": dpi}))?);
            Ok(())
        }
        "ask" => {
            // A call that asks a model was checked before anything ran ([`early_save_check`]);
            // one that asks none is checked just before its save, after its own message.
            let save = save_arg(&args).filter(|_| !args.iter().any(|a| a == "--models"));
            open_inputs(&mut s, None, &args)?;
            let inputs = s.project_generation();
            // What the assistant did is saved even when it couldn't finish.
            let asked = ask(&mut s, &args, saved.as_ref(), &Environment::process());
            if let Some(p) = save {
                let checked = if ask_asks_model(&args) { Ok(()) } else { save_target("ask", p, &opened_projects(&args), false) };
                if let Err(e) = checked.and_then(|()| switched_save_check("ask", &s, p, inputs)) {
                    // Both said: the call's own message, and why nothing was saved.
                    if let Err(a) = asked {
                        eprintln!("rustgis-cli: {a}");
                    }
                    return Err(e);
                }
                let path = typed(&s, p);
                run(&mut s, "project.saveAs", json!({"path": path}))?;
            }
            asked
        }
        "mcp" => {
            if !args.iter().any(|a| a == "--attach") {
                open_inputs(&mut s, None, &args)?;
            }
            mcp(&mut s, &args, granted.take())
        }
        "run" => {
            // Nothing waits on `run` but the shell (an assistant or an MCP client does, and has a
            // timeout): long runs take the app's bounds, their progress on stderr. A person at the
            // terminal can stop a run with Ctrl-C, so there tools take no work cap; a program
            // calling it may have a timeout, and keeps the caps.
            s.long_runs = Some(progress);
            s.stoppable = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
            let strict = strict.as_ref();
            // Checked before anything ran ([`early_save_check`]).
            let save = save_arg(&args);
            open_inputs(&mut s, strict, &args)?;
            for (a, c) in args.iter().zip(args.iter().skip(1)) {
                if a == "--cmd" {
                    let (id, p) = match c.split_once('=') {
                        Some((id, json)) => (id, serde_json::from_str(json).map_err(|e| format!("{id}: bad JSON: {e}"))?),
                        None => (c.as_str(), Value::Null),
                    };
                    // A command that ran before a strict stop has its result printed too: its
                    // effect (a file written) happened.
                    let (out, stop) = match run_strict(&mut s, strict, id, p) {
                        Ok(out) => (Some(out), None),
                        Err(stop) => (stop.kept, Some(stop.message)),
                    };
                    if let Some(out) = out.filter(|out| !out.is_null()) {
                        print(&out);
                    }
                    if let Some(stop) = stop {
                        return Err(stop);
                    }
                }
            }
            if let Some(p) = save {
                let path = typed(&s, p);
                run_strict(&mut s, strict, "project.saveAs", json!({"path": path}))?;
            }
            Ok(())
        }
        _ => Err(format!("unknown subcommand '{cmd}'")),
    })();
    match res {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("rustgis-cli: {e}");
            if strict.is_some_and(|strict| strict.stopped.get()) { LOSS_EXIT } else { 1 }
        }
    }
}

/// The words `explain` is given (`args` from the subcommand on): the common options
/// (`--threads 2`, `--threads=2`, `--use-saved-secrets`, `--no-plugins`) are taken, and their
/// values; any other option is refused, so a typo isn't passed over without a word.
fn explain_words(args: &[String]) -> Result<Vec<&str>, String> {
    const COMMON: &[&str] = &["--use-saved-secrets", "--no-plugins"];
    let mut words = Vec::new();
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let joined = arg.split_once('=').is_some_and(|(flag, _)| VALUE_FLAGS.contains(&flag));
        if VALUE_FLAGS.contains(&arg.as_str()) {
            rest.next();
        } else if !arg.starts_with("--") {
            words.push(arg.as_str());
        } else if !joined && !COMMON.contains(&arg.as_str()) {
            return Err(format!("explain: unknown option {arg}"));
        }
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_assistant::framing::MAX_LINE;
    use rustgis_assistant::relay::{Relay, read_token, read_token_file};
    use std::io::{BufRead, BufReader, Read};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    /// The bridge's standard input, fed line by line by the test.
    struct Input(Receiver<String>, std::collections::VecDeque<u8>);

    impl Read for Input {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv() {
                    Ok(line) => self.1.extend(line.bytes()),
                    Err(_) => return Ok(0),
                }
            }
            self.1.read(buf)
        }
    }

    /// The bridge's standard output, each write sent to the test.
    struct Output(Sender<Vec<u8>>);

    impl Write for Output {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.send(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn attach_to(relay: &Relay, token: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", relay.port())).unwrap();
        let hello = json!({"jsonrpc": "2.0", "method": "rustgis/attach", "params": {"access": false, "token": token}});
        writeln!(stream, "{hello}").unwrap();
        stream
    }

    /// A bridge attached to a real relay, running on a thread of its own.
    struct Bridge {
        relay: Relay,
        session: Session,
        send: Sender<String>,
        got: Receiver<Vec<u8>>,
        ended: std::thread::JoinHandle<Result<(), String>>,
    }

    impl Bridge {
        fn start(idle: Duration, keepalive: Duration) -> Bridge {
            let relay = Relay::start(0).unwrap();
            let token = read_token(relay.port()).unwrap();
            Bridge::attached(relay, &token, idle, keepalive)
        }

        fn attached(relay: Relay, token: &str, idle: Duration, keepalive: Duration) -> Bridge {
            relay.set_idle_timeout(idle);
            let stream = attach_to(&relay, token);
            let (send, lines) = channel();
            let (writes, got) = channel();
            let ended = std::thread::Builder::new()
                .spawn(move || {
                    let mut input = BufReader::new(Input(lines, Default::default()));
                    bridge(stream, &mut input, &mut Output(writes), keepalive, MAX_LINE)
                        .inspect_err(|why| eprintln!("the bridge ended: {why}"))
                })
                .unwrap();
            Bridge { relay, session: Session::new(Project::default()), send, got, ended }
        }

        /// Sends a `ping` and answers the relay's queue until the bridge writes its reply.
        fn ping(&mut self, id: u64) -> Value {
            self.send.send(format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "ping"}))).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut reply = Vec::new();
            while reply.last() != Some(&b'\n') {
                assert!(Instant::now() < deadline, "no reply to ping {id}");
                self.relay.poll(&mut self.session);
                if let Ok(bytes) = self.got.recv_timeout(Duration::from_millis(5)) {
                    reply.extend(bytes);
                }
            }
            BufReader::new(reply.as_slice()).lines().next().map(|l| serde_json::from_str(&l.unwrap()).unwrap()).unwrap()
        }
    }

    /// #4967: the relay closes a client silent past its idle limit, so the bridge says something
    /// while its own client pauses.
    #[test]
    fn bridge_keeps_an_idle_client_attached() {
        let mut b = Bridge::start(Duration::from_secs(1), Duration::from_millis(100));
        assert_eq!(b.ping(1)["id"], 1);
        std::thread::sleep(Duration::from_millis(2500)); // test-wait: the pause outlasts the relay's idle limit
        let reply = b.ping(2);
        assert_eq!(reply["id"], 2, "{reply}");
        assert!(reply["result"].is_object(), "{reply}");
        drop(b.send);
        assert_eq!(b.ended.join().unwrap(), Ok(()));
    }

    /// #4967: a call the relay closes on gets an answer saying its outcome is unknown.
    #[test]
    fn bridge_answers_a_call_the_closed_relay_never_did() {
        let mut b = Bridge::start(Duration::from_secs(60), Duration::from_secs(60));
        assert_eq!(b.ping(1)["id"], 1);
        b.relay.stop();
        let reply = b.ping(3);
        assert_eq!((&reply["id"], &reply["error"]["code"]), (&json!(3), &json!(-32003)), "{reply}");
        assert!(b.ended.join().unwrap().is_err());
    }

    /// How a call's connection fails: one for each way the bridge can be left without its reply.
    #[derive(Clone, Copy, Debug)]
    enum Failure {
        Send,
        Read,
        Closed,
        CutShort,
        TooLong,
        NotUtf8,
    }

    const FAILURES: [Failure; 6] = [Failure::Send, Failure::Read, Failure::Closed, Failure::CutShort, Failure::TooLong, Failure::NotUtf8];

    /// Bridges `call` to a stand-in relay that fails it: how the bridge ended, what it wrote, and
    /// every line the relay got that wasn't empty.
    fn fail(call: &str, how: Failure) -> (Result<(), String>, String, Vec<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        match how {
            Failure::Send => stream.shutdown(Shutdown::Write).unwrap(),
            Failure::Read => stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap(),
            _ => {}
        }
        let (peer, _) = listener.accept().unwrap();
        let relay = std::thread::Builder::new()
            .spawn(move || {
                let mut lines = BufReader::new(peer.try_clone().unwrap());
                let mut got = String::new();
                lines.read_line(&mut got).unwrap();
                let mut peer = peer;
                let answer: &[u8] = match how {
                    Failure::CutShort => b"{\"jsonrpc\":\"2.0\",\"id\":",
                    Failure::TooLong => &[b'a'; 100],
                    Failure::NotUtf8 => b"\xff\n",
                    _ => b"",
                };
                let _ = peer.write_all(answer);
                if !matches!(how, Failure::Read) {
                    let _ = peer.shutdown(Shutdown::Write);
                }
                let _ = lines.read_to_string(&mut got);
                got.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
            })
            .unwrap();
        let mut input = std::io::Cursor::new(format!("{call}\n"));
        let mut output = Vec::new();
        let ended = bridge(stream, &mut input, &mut output, Duration::from_secs(60), 64);
        (ended, String::from_utf8(output).unwrap(), relay.join().unwrap())
    }

    /// #4967: however the reply is lost, each call gets one answer by its own id, in the shape it
    /// was sent, and isn't sent again.
    #[test]
    fn bridge_answers_every_call_it_cannot_pass_a_reply_for() {
        let single = r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#;
        let batch = concat!(
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/initialized"},"#,
            r#"{"jsonrpc":"2.0","id":"b","method":"tools/call"}]"#
        );
        for how in FAILURES {
            for (call, ids) in [(single, vec![json!(3)]), (batch, vec![json!(1), json!("b")])] {
                let (ended, output, got) = fail(call, how);
                assert!(ended.is_err(), "{how:?}: {ended:?}");
                assert_eq!(output.lines().count(), 1, "{how:?}: {output}");
                let reply: Value = serde_json::from_str(&output).unwrap_or_else(|e| panic!("{how:?}: {e}: {output}"));
                assert_eq!(reply.is_array(), call.starts_with('['), "{how:?}: {reply}");
                let errors = reply.as_array().cloned().unwrap_or_else(|| vec![reply.clone()]);
                assert_eq!(errors.iter().map(|e| e["id"].clone()).collect::<Vec<_>>(), ids, "{how:?}: {reply}");
                assert!(errors.iter().all(|e| e["error"]["code"] == -32003), "{how:?}: {reply}");
                let sent = if matches!(how, Failure::Send) { Vec::new() } else { vec![call.to_string()] };
                assert_eq!(got, sent, "{how:?}");
            }
        }
    }

    /// The relay answers a batch member that isn't an object too, so its error stays in the array.
    #[test]
    fn a_batch_member_that_is_no_object_keeps_its_error_in_the_array() {
        let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
        let note = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        for (batch, ids) in [
            ("[null]".to_string(), vec![Value::Null]),
            (format!("[{ping},7]"), vec![json!(1), Value::Null]),
            (format!("[[{note}]]"), vec![Value::Null]),
            (format!("[{ping},[{note}]]"), vec![json!(1), Value::Null]),
        ] {
            let reply = unknown_outcome(&batch, "gone");
            let errors = reply.as_array().unwrap_or_else(|| panic!("{batch}: {reply}"));
            assert_eq!(errors.iter().map(|e| e["id"].clone()).collect::<Vec<_>>(), ids, "{batch}: {reply}");
        }
        assert!(unknown_outcome("[]", "gone").is_object(), "an empty batch gets one error");
    }

    /// A batch of notifications awaits nothing, so a failed send writes nothing.
    #[test]
    fn bridge_answers_no_notification_it_cannot_send() {
        let (ended, output, _) = fail(r#"[{"jsonrpc":"2.0","method":"notifications/initialized"}]"#, Failure::Send);
        assert!(ended.is_err());
        assert_eq!(output, "");
    }

    /// #4967: revoking a run's grant ends its bridge, and attaching again doesn't bring it back.
    #[test]
    fn bridge_is_refused_once_its_grant_is_revoked() {
        let relay = Relay::start(0).unwrap();
        let grant = relay.grant(false).unwrap();
        let token = read_token_file(grant.token_file()).unwrap();
        let mut b = Bridge::attached(relay, &token, Duration::from_secs(60), Duration::from_secs(60));
        assert!(b.ping(1)["result"].is_object());
        let file = grant.token_file().to_path_buf();
        drop(grant);
        assert!(!file.exists());
        assert_eq!(b.ping(2)["error"]["code"], -32003);
        assert!(b.ended.join().unwrap().is_err());

        let mut input = std::io::Cursor::new(format!("{}\n", json!({"jsonrpc": "2.0", "id": 3, "method": "ping"})));
        let mut output = Vec::new();
        let ended = bridge(attach_to(&b.relay, &token), &mut input, &mut output, Duration::from_secs(60), MAX_LINE);
        assert!(ended.is_err());
        assert_eq!(serde_json::from_slice::<Value>(&output).unwrap()["error"]["code"], -32003);
        assert_eq!(b.relay.poll(&mut b.session), 0, "nothing of the refused client is queued");
    }

    #[test]
    fn explain_refuses_an_unknown_option_and_takes_the_common_ones() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(explain_words(&args(&["explain", "--strcit", "dropped.value"])), Err("explain: unknown option --strcit".into()));
        assert_eq!(explain_words(&args(&["explain", "--threads", "2", "dropped.value"])), Ok(vec!["dropped.value"]));
        assert_eq!(explain_words(&args(&["explain", "--threads=2", "--use-saved-secrets", "--no-plugins"])), Ok(vec![]));
    }

    #[test]
    fn ask_takes_up_to_four_pictures_and_says_what_it_refuses() {
        // A 1 × 1 PNG.
        const PNG: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
            0xAE, 0x42, 0x60, 0x82,
        ];
        let dir = std::env::temp_dir().join(format!("rustgis-cli-image-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("map.png");
        std::fs::write(&png, PNG).unwrap();
        let png = png.display().to_string();
        let ask = |images: &[&str]| {
            let mut args = vec!["ask".to_string(), "Style it like this".into()];
            for i in images {
                args.extend(["--image".to_string(), i.to_string()]);
            }
            ask_pictures(&args)
        };
        let pictures = ask(&[&png]).unwrap();
        assert_eq!((pictures[0].name.as_str(), pictures[0].width, pictures[0].height), ("map.png", 1, 1));
        assert_eq!(ask_request(&["ask".into(), "--image".into(), png.clone(), "Style it".into()]).as_deref(), Some("Style it"));
        // A fifth is refused before any is read; so is a file that isn't there.
        let five = ask(&[&png, &png, &png, &png, "missing.png"]).unwrap_err();
        assert!(five.contains("at most 4 pictures, 5 given"), "{five}");
        assert!(ask(&["missing.png"]).unwrap_err().starts_with("missing.png: "));
        let _ = std::fs::remove_dir_all(&dir);
    }
    use rustgis_engine::data::secrets::{MemorySecrets, Secret, SecretError};
    use std::sync::{Arc, Mutex};

    /// A store that records the accounts it is asked for.
    struct Asked {
        inner: MemorySecrets,
        accounts: Mutex<Vec<String>>,
    }

    impl Asked {
        fn with(inner: MemorySecrets) -> Arc<Asked> {
            Arc::new(Asked { inner, accounts: Mutex::new(Vec::new()) })
        }

        fn accounts(&self) -> Vec<String> {
            self.accounts.lock().unwrap().clone()
        }
    }

    impl SecretStore for Asked {
        fn load(&self, account: &str) -> Result<Option<Secret>, SecretError> {
            self.accounts.lock().unwrap().push(account.to_string());
            self.inner.load(account)
        }

        fn save(&self, account: &str, value: &Secret) -> Result<(), SecretError> {
            self.inner.save(account, value)
        }

        fn delete(&self, account: &str) -> Result<(), SecretError> {
            self.inner.delete(account)
        }
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn check_values_refuses_a_missing_value_an_option_in_its_place_and_a_bad_size() {
        let check = |list: &[&str]| check_values(list.first().copied().unwrap_or(""), &args(list));
        for (list, said) in [
            (&["run", "--save"][..], "run --save: expected a value"),
            (&["run", "--save", ""], "run --save: expected a value"),
            (&["run", "--save", "--cmd", "x"], "run --save: expected a value, found the option --cmd"),
            (&["run", "--data", "a.geojson", "--data"], "run --data: expected a value"),
            (&["run", "--plugin"], "run --plugin: expected a value"),
            (&["run", "--threads"], "run --threads: expected a value"),
            (&["ask", "x", "--image"], "ask --image: expected a value"),
            (&["mcp-register", "--client", "--name", "x"], "mcp-register --client: expected a value, found the option --name"),
            (&["mcp-register", "--name"], "mcp-register --name: expected a value"),
            (&["mcp-register", "--port"], "mcp-register --port: expected a value"),
            (&["mcp", "--attach", "5000", "--timeout"], "mcp --timeout: expected a value"),
            (&["render", "a", "b.png", "--width", "abc"], "render --width abc: expected a positive number"),
            (&["render", "a", "b.png", "--height", "1e400"], "render --height 1e400: expected a positive number"),
            (&["render", "a", "b.png", "--dpi", "0"], "render --dpi 0: expected a positive number"),
            (&["render", "a", "b.png", "--dpi", "-5"], "render --dpi -5: expected a positive number"),
            (&["render", "a", "b.png", "--width", "NaN"], "render --width NaN: expected a positive number"),
            (&["run", "--save=out.rgis"], "run --save: give the value after a space, as --save VALUE"),
            (&["run", "--save="], "run --save: give the value after a space, as --save VALUE"),
            (&["run", "--cmd=x={\"a\":\"b=c\"}"], "run --cmd: give the value after a space, as --cmd VALUE"),
            (&["run", "--worldview=chn"], "run --worldview: give the value after a space, as --worldview VALUE"),
            (&["ask", "x", "--base-url=https://k@e.example"], "ask --base-url: give the value after a space, as --base-url VALUE"),
            (&["mcp", "--attach=5000"], "mcp --attach: give the value after a space, as --attach VALUE"),
            // Where a value goes, it is an option in the value's place, and named without its value.
            (&["run", "--save", "--x=y"], "run --save: expected a value, found the option --x"),
            (&["run", "--save", "--data=a"], "run --save: expected a value, found the option --data"),
        ] {
            assert_eq!(check(list).unwrap_err(), said);
        }
        // Well-formed input, an option that isn't this check's, a lone `--attach`, a value with one dash,
        // and a size where the subcommand doesn't read one.
        for list in [
            &["run", "--save", "out.rgis", "--cmd", "gp.threads", "--cmd", "gp.threads"][..],
            &["render", "a", "b.png", "--width", "64.5", "--dpi", "96"],
            &["logo", "l.png", "--canvas", "10x10", "--at", "-5,-5"],
            &["mcp", "--attach"],
            &["run", "--threads=4", "--read-budget-mib=64", "--allow=dropped"],
            // Refused with its own message, in `cli` and `mcp_folder`.
            &["mcp", "--folder=data"],
            &["run", "--allow"],
            // Where the subcommand goes, it is refused as an unknown one.
            &["--save=out.rgis", "run"],
            // An option no subcommand has, and an equals sign in a value.
            &["run", "--colour=red"],
            &["run", "--data", "a=b.geojson", "--cmd", "x={\"where\":\"--save=1\"}"],
            &["run", "--width", "abc"],
        ] {
            assert_eq!(check(list), Ok(()), "{list:?}");
        }
    }

    #[test]
    fn every_option_read_with_opt_num_or_side_is_checked_by_check_values() {
        let source = include_str!("lib.rs");
        let mut missing = Vec::new();
        for call in ["opt(&args, \"", "opt(args, \"", "num(&args, \"", "num(args, \"", "side(&mut s, &args, \""] {
            for part in source.split(call).skip(1) {
                let flag = format!("--{}", part.trim_start_matches('-').split('"').next().unwrap_or(""));
                if !VALUE_FLAGS.contains(&flag.as_str()) {
                    missing.push(flag);
                }
            }
        }
        assert!(missing.is_empty(), "read with opt, num or side but not in VALUE_FLAGS: {missing:?}");
    }

    /// The pause notes the command line reads are the assistant's own, and its notice of a pause
    /// that isn't one says the same as the app's (with the range of steps).
    #[test]
    fn pause_wording_matches_the_assistant() {
        assert!(rustgis_assistant::provider::NOTE_TEMPLATES.contains(&PAUSED_AFTER_STEPS));
        assert_eq!(
            pause_not_understood("lots"),
            "RUSTGIS_ASSISTANT_PAUSE_AFTER is lots, not a number of steps from 1 to 10000 or off: the default is used."
        );
        assert!(paused_hint().contains("RUSTGIS_ASSISTANT_PAUSE_AFTER"));
    }

    /// An environment with no keys.
    fn bare() -> Environment {
        fn config(provider: &str) -> Config {
            let mut c = Config::from_env(provider);
            c.key.clear();
            c
        }
        Environment { provider: None, model: None, pause: None, config }
    }

    /// An environment with an OpenAI key.
    fn with_openai_key() -> Environment {
        fn config(provider: &str) -> Config {
            let mut c = Config::from_env(provider);
            c.key = if provider == "openai" { "env-key".into() } else { String::new() };
            c
        }
        Environment { provider: None, model: None, pause: None, config }
    }

    fn desktop(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()
    }

    fn saved(prefs: Map<String, Value>, store: &Arc<Asked>) -> Saved {
        Saved { prefs, store: store.clone() }
    }

    fn remembered() -> Map<String, Value> {
        desktop(&[(provider::PROVIDER_PREF, "anthropic"), (provider::REMEMBER_KEY_PREF, "on")])
    }

    fn anthropic_key() -> Arc<Asked> {
        let memory = MemorySecrets::new();
        memory.save("assistant/anthropic", &Secret::new("stored-sentinel")).unwrap();
        Asked::with(memory)
    }

    #[test]
    fn a_saved_provider_is_used_only_with_the_opt_in_and_after_explicit_and_environment_choices() {
        let store = anthropic_key();
        let opted_in = saved(remembered(), &store);
        let none: [&str; 1] = ["ask"];
        // Without --use-saved-secrets the desktop's choice is never consulted.
        assert_eq!(choose_provider(&args(&none), &bare(), None), "ollama");
        assert_eq!(choose_provider(&args(&none), &bare(), Some(&opted_in)), "anthropic");
        assert_eq!(choose_provider(&args(&["ask", "--provider", "gemini"]), &bare(), Some(&opted_in)), "gemini");
        let environment = Environment { provider: Some("openrouter".into()), ..bare() };
        assert_eq!(choose_provider(&args(&none), &environment, Some(&opted_in)), "openrouter");
        // A provider with a key in the environment is a more specific choice than a saved one.
        assert_eq!(choose_provider(&args(&none), &with_openai_key(), Some(&opted_in)), "openai");
        // Choosing a provider reads no secret.
        assert!(store.accounts().is_empty());
    }

    #[test]
    fn a_prompt_uses_the_saved_key_but_model_listing_does_not_read_it() {
        let store = anthropic_key();
        let opted_in = saved(remembered(), &store);
        let list = configuration("anthropic", &args(&["ask", "--models"]), &bare(), Some(&opted_in)).unwrap();
        let request = provider::models_request(&list);
        assert!(request.headers.iter().all(|(_, value)| !value.contains("stored-sentinel")));
        assert!(store.accounts().is_empty());
        let environment_list = configuration("openai", &args(&["ask", "--models"]), &with_openai_key(), Some(&opted_in)).unwrap();
        assert_eq!(environment_list.key, "env-key");
        assert!(store.accounts().is_empty());
        let prompt = configuration("anthropic", &args(&["ask", "--provider", "anthropic", "hi"]), &bare(), Some(&opted_in)).unwrap();
        assert_eq!(prompt.key, "stored-sentinel");
        assert_eq!(store.accounts(), ["assistant/anthropic"]);
    }

    #[test]
    fn without_the_opt_in_or_consent_no_key_is_read_and_the_environment_key_wins() {
        let store = anthropic_key();
        // No --use-saved-secrets: the model list goes out without the saved key.
        let request = provider::models_request(&configuration("anthropic", &args(&["ask", "--models"]), &bare(), None).unwrap());
        assert!(request.headers.iter().all(|(_, value)| !value.contains("stored-sentinel")));
        // Opted in, but the desktop does not remember keys.
        let off = saved(desktop(&[(provider::REMEMBER_KEY_PREF, "off")]), &store);
        assert_eq!(configuration("anthropic", &args(&["ask", "hi"]), &bare(), Some(&off)).unwrap().key, "");
        // A key from the environment is the one used, and nothing is read.
        let opted_in = saved(remembered(), &store);
        assert_eq!(configuration("openai", &args(&["ask", "hi"]), &with_openai_key(), Some(&opted_in)).unwrap().key, "env-key");
        // The desktop sends its key to its own address only: another one gets no key.
        let elsewhere = args(&["ask", "--base-url", "https://elsewhere.example/v1", "hi"]);
        assert_eq!(configuration("anthropic", &elsewhere, &bare(), Some(&opted_in)).unwrap().key, "");
        assert!(store.accounts().is_empty());
    }

    /// Runs the test `name` again in a child process whose settings folder is a fresh temporary
    /// one, so the ChatGPT sign-in operations never touch the developer's own. Gives whether
    /// this is the child, which runs the test's body.
    fn in_isolated_settings(name: &str) -> bool {
        if std::env::var_os("RUSTGIS_TEST_ISOLATED").is_some() {
            return true;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-cli-{}-{}", name.rsplit("::").next().unwrap_or(name), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env("RUSTGIS_TEST_ISOLATED", "1")
            .env(rustgis_engine::data::dirs::CONFIG_ENV, &dir)
            .output()
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed"), "the isolated run didn't run {name}:\n{stdout}");
        false
    }

    /// A refused store is an actionable CLI error, while no store is a clean signed-out state.
    #[test]
    fn a_refused_chatgpt_store_is_reported_before_a_cli_request() {
        if !in_isolated_settings("tests::a_refused_chatgpt_store_is_reported_before_a_cli_request") {
            return;
        }
        let path = rustgis_assistant::chatgpt::auth_path().unwrap();
        let text = "{\"version\":3,\"accounts\":[]}";
        std::fs::write(&path, text).unwrap();
        let error = configuration("chatgpt", &args(&["ask", "hi"]), &bare(), None).err().unwrap();
        assert!(error.contains("could not read saved ChatGPT sign-ins") && error.contains("newer RustGIS"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_file(&path).unwrap();
        assert!(configuration("chatgpt", &args(&["ask", "hi"]), &bare(), None).unwrap().key.is_empty());
    }

    #[test]
    fn managing_the_chatgpt_sign_in_never_reads_an_api_key() {
        if !in_isolated_settings("tests::managing_the_chatgpt_sign_in_never_reads_an_api_key") {
            return;
        }
        let store = anthropic_key();
        let opted_in = saved(remembered(), &store);
        let mut s = Session::new(Project::default());
        let env = bare();
        let management: [&[&str]; 4] =
            [&["ask", "--accounts"], &["ask", "--logout"], &["ask", "--remove-account", "nobody"], &["ask", "--account", "nobody"]];
        for management in management {
            let _ = ask(&mut s, &args(management), Some(&opted_in), &env);
        }
        assert!(store.accounts().is_empty(), "asked for {:?}", store.accounts());
    }

    #[test]
    fn trace_omits_signed_assistant_text_even_when_tags_span_blocks() {
        let body = serde_json::json!({"messages":[
            {"role":"user","content":[{"text":"visible question"}]},
            {"role":"assistant","content":[
                {"reasoningContent":{"reasoningText":{"text":"private","signature":"opaque"}}},
                {"text":"<think"},{"text":"ing>secret</thinking>answer"}
            ]},
            {"role":"assistant","content":[{"text":"ordinary answer"}]}
        ]});
        let trace = scrub_trace_body(&body.to_string(), "");
        assert!(trace.contains("visible question") && trace.contains("ordinary answer"));
        assert!(!trace.contains("private") && !trace.contains("opaque") && !trace.contains("secret"));
    }

    #[test]
    fn trace_hides_bedrock_reasoning_on_both_turns() {
        for body in [
            r#"{"converseContent":[{"reasoningContent":{"reasoningText":{"text":"private","signature":"opaque"}}}],"content":"visible"}"#,
            r#"{"messages":[{"content":[{"reasoningContent":{"redactedContent":"opaque"}},{"text":"visible"}]}]}"#,
            r#"data: {"choices":[{"delta":{"reasoning_content":"private","content":"visible"}}]}"#,
        ] {
            let trace = scrub_trace_body(body, "");
            assert!(trace.contains("visible"));
            assert!(!trace.contains("private") && !trace.contains("opaque"));
        }
    }

    #[test]
    fn trace_entry_scrubs_secrets_and_urls() {
        let origin = "https://trace-login.example.test";
        let binding = rustgis_engine::render::rustgis_tiles::logins::activate(
            origin,
            "trace",
            rustgis_engine::render::rustgis_tiles::logins::Method::Header("X-Key".into()),
            "active-login-secret-999",
            false,
        )
        .unwrap();
        let req = rustgis_assistant::HttpRequest {
            method: "POST",
            url: "https://user:urlpw@api.example.test/v1/chat?key=sk-test-key-12345&model=m".into(),
            headers: Vec::new(),
            body: Some(r#"{"prompt":"check postgres://dbu:dbpw@db.example/gis and sk-test-key-12345 and active-login-secret-999"}"#.into()),
        };
        let resp: Result<_, &str> = Ok(rustgis_assistant::HttpResponse {
            status: 400,
            headers: Vec::new(),
            body: br#"{"error":"invalid key sk-test-key-12345 at https://u:respw@api.example.test?token=resptok"}"#.to_vec(),
        });
        let entry = format_trace_entry(&req, &resp, "sk-test-key-12345");
        let err_entry = format_trace_entry(
            &req,
            &Err("failed calling https://u:errpw@api.example.test?api_key=errkey with sk-test-key-12345 and active-login-secret-999"),
            "sk-test-key-12345",
        );
        assert!(rustgis_engine::render::rustgis_tiles::logins::deactivate(&binding));
        for secret in ["urlpw", "sk-test-key-12345", "dbpw", "respw", "resptok", "active-login-secret-999"] {
            assert!(!entry.contains(secret), "leaked {secret} in: {entry}");
        }
        assert!(entry.contains("HTTP 400") && entry.contains("\"prompt\""), "{entry}");
        for secret in ["urlpw", "sk-test-key-12345", "errpw", "errkey", "active-login-secret-999"] {
            assert!(!err_entry.contains(secret), "leaked {secret} in: {err_entry}");
        }

        // JSON-escaped credentials containing backslashes and double quotes are redacted in JSON bodies.
        let slash_secret = r"login\slash-secret-42";
        let quote_secret = r#"login"quote-secret-42"#;
        let escaped_key = r#"sk\key"escape-42"#;
        let b_slash = rustgis_engine::render::rustgis_tiles::logins::activate(
            "https://trace-slash.example.test",
            "slash",
            rustgis_engine::render::rustgis_tiles::logins::Method::Header("X-Key".into()),
            slash_secret,
            false,
        )
        .unwrap();
        let b_quote = rustgis_engine::render::rustgis_tiles::logins::activate(
            "https://trace-quote.example.test",
            "quote",
            rustgis_engine::render::rustgis_tiles::logins::Method::Header("X-Key".into()),
            quote_secret,
            false,
        )
        .unwrap();
        let req_json = rustgis_assistant::HttpRequest {
            method: "POST",
            url: "https://api.example.test/v1/chat".into(),
            headers: Vec::new(),
            body: Some(json!({"prompt": format!("req {slash_secret} {quote_secret} {escaped_key}")}).to_string()),
        };
        let resp_json: Result<_, &str> = Ok(rustgis_assistant::HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: json!({"output": format!("resp {slash_secret} {quote_secret} {escaped_key}")}).to_string().into_bytes(),
        });
        let json_entry = format_trace_entry(&req_json, &resp_json, escaped_key);
        let plain_resp: Result<_, &str> = Ok(rustgis_assistant::HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: format!("plain {slash_secret} {quote_secret} {escaped_key}").into_bytes(),
        });
        let plain_entry = format_trace_entry(&req_json, &plain_resp, escaped_key);
        assert!(rustgis_engine::render::rustgis_tiles::logins::deactivate(&b_slash));
        assert!(rustgis_engine::render::rustgis_tiles::logins::deactivate(&b_quote));
        for leaked in
            [slash_secret, r"login\\slash-secret-42", quote_secret, r#"login\"quote-secret-42"#, escaped_key, r#"sk\\key\"escape-42"#]
        {
            assert!(!json_entry.contains(leaked), "leaked {leaked} in JSON trace: {json_entry}");
            assert!(!plain_entry.contains(leaked), "leaked {leaked} in plain trace: {plain_entry}");
        }

        // An active login whose value equals a sensitive field name must not bypass value redaction.
        let b_field = rustgis_engine::render::rustgis_tiles::logins::activate(
            "https://trace-field.example.test",
            "field",
            rustgis_engine::render::rustgis_tiles::logins::Method::Header("X-Key".into()),
            "password",
            false,
        )
        .unwrap();
        let req_sensitive = rustgis_assistant::HttpRequest {
            method: "POST",
            url: "https://api.example.test/v1/chat".into(),
            headers: Vec::new(),
            body: Some(json!({"password": "my-db-secret", "prompt": "safe"}).to_string()),
        };
        let resp_sensitive: Result<_, &str> = Ok(rustgis_assistant::HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: json!({"password": "my-resp-secret", "output": "ok"}).to_string().into_bytes(),
        });
        let sensitive_entry = format_trace_entry(&req_sensitive, &resp_sensitive, "");
        assert!(rustgis_engine::render::rustgis_tiles::logins::deactivate(&b_field));
        assert!(!sensitive_entry.contains("my-db-secret"), "leaked request secret in: {sensitive_entry}");
        assert!(!sensitive_entry.contains("my-resp-secret"), "leaked response secret in: {sensitive_entry}");
        assert!(sensitive_entry.contains("\"prompt\":\"safe\""), "{sensitive_entry}");
    }

    #[cfg(unix)]
    #[test]
    fn trace_file_uses_private_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("rustgis-cli-trace-mode-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        append_trace(&path, "entry\n").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let _ = std::fs::remove_file(&path);
        assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");
    }
}
