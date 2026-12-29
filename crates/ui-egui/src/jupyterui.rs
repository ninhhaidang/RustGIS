//! Open in JupyterLab (Analyze › Notebook, desktop): starts JupyterLab on this computer with what
//! `rustgis.connect()` needs to reach this app in its environment, and opens a starter notebook in
//! the browser (#1056). It runs the JupyterLab installed here, else one uv fetches; it listens on
//! 127.0.0.1 only, with a token made for the run, and stops when the app closes.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::RustGisApp;

/// The environment variable naming the `jupyter-lab` to run instead of the one on the PATH.
const JUPYTER_ENV: &str = "RUSTGIS_JUPYTER";
/// The starter notebook, and the name it is written under.
const STARTER: &str = include_str!("jupyterui/welcome.ipynb");
const STARTER_NAME: &str = "Welcome to RustGIS.ipynb";
/// How long JupyterLab may take to answer: an installed one, and one uv may have to download.
const STARTS_WITHIN: Duration = Duration::from_secs(90);
const FETCHED_WITHIN: Duration = Duration::from_secs(20 * 60);
/// How often its thread looks at Stop, and whether it answers.
const LOOK: Duration = Duration::from_millis(200);
/// How long it may take to stop its kernels before it is ended.
const STOPS_WITHIN: Duration = Duration::from_secs(3);
/// The last lines of its log kept, for why it ended.
const LOG_LINES: usize = 8;

/// A JupyterLab started here. Dropping it stops it, with its kernels.
pub struct Jupyter {
    shared: Arc<Shared>,
    worker: Option<std::thread::JoinHandle<()>>,
    /// Whether the browser was sent to it.
    opened: bool,
    /// Who was let in before it started, which is put back when it ends.
    before: crate::connectui::Before,
}

struct Shared {
    state: Mutex<State>,
    stop: AtomicBool,
    /// Whether a program is started, or about to be: closing the app waits for its end only then.
    runs: AtomicBool,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Starting, with what it is doing.
    Starting(String),
    /// Answering: this page opens the starter notebook. Its address holds the run's token, which
    /// other users of this computer could read in the arguments of a browser given it.
    Running(PathBuf),
    /// Ended, with why unless it was stopped.
    Ended(Option<String>),
}

/// The variable that holds the app's token for a notebook's `rustgis.connect()`.
const KEY_ENV: &str = "RUSTGIS_MCP_TOKEN";

/// What a run needs.
struct Launch {
    /// The program and its first arguments; `None` for the one uv fetches.
    program: Option<Vec<std::ffi::OsString>>,
    /// Where its notebooks are.
    folder: PathBuf,
    /// Where the settings that go before the user's own Jupyter ones are written.
    settings: PathBuf,
    /// The page it writes to open them, there while it runs.
    page: PathBuf,
    /// For its kernels: the app's address and token.
    env: Vec<(&'static str, String)>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Jupyter settings that hold a server to the token in its environment, whatever the user's own
/// say: read from a folder that goes before theirs, under each name a JupyterLab reads.
const SETTINGS: &str = "import os\nc = get_config()  # noqa\nc.IdentityProvider.token = os.environ[\"JUPYTER_TOKEN\"]\nc.ServerApp.token = os.environ[\"JUPYTER_TOKEN\"]\n";
const SETTINGS_NAMES: [&str; 3] = ["jupyter_config.py", "jupyter_server_config.py", "jupyter_lab_config.py"];

/// The page that opens a running JupyterLab, this app's own. The temporary folder is the user's
/// alone on Windows and macOS; on Linux it isn't, and a browser kept to the user's documents reads
/// only those, so there the page goes beside the notebooks.
fn page_of(notebooks: &Path) -> PathBuf {
    let name = format!("Open JupyterLab {}.html", std::process::id());
    if cfg!(any(windows, target_os = "macos")) { std::env::temp_dir().join(name) } else { notebooks.with_file_name(name) }
}

/// `ui.jupyterLab`: starts JupyterLab, or opens the browser on the one running; with `"stop"`,
/// stops it.
pub fn run(app: &mut RustGisApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        return Err(crate::tl!("JupyterLab needs RustGIS on a computer").to_string());
    }
    let stop = match p.get("stop") {
        None | Some(serde_json::Value::Null) => false,
        Some(v) => v.as_bool().ok_or("stop must be true or false")?,
    };
    if stop {
        // Off the frame, as it waits for the kernels: the thread ends it, and `poll` says so.
        if let Some(j) = &app.jupyter {
            j.shared.stop.store(true, Ordering::Release);
        }
        return Ok(serde_json::Value::Null);
    }
    if let Some(j) = &mut app.jupyter {
        if j.shared.stop.load(Ordering::SeqCst) {
            return Err(crate::tl!("JupyterLab is still stopping. Try again in a moment.").to_string());
        }
        // Running: the next frame opens the browser again. Starting: it opens when it is ready.
        j.opened = false;
        return Ok(serde_json::Value::Null);
    }
    let program = installed().map(|p| vec![p.into_os_string()]);
    let settings = rustgis_engine::plugins::store::dir()
        .ok_or_else(|| crate::tl!("There is no folder for JupyterLab's settings").to_string())?
        .join("jupyter");
    // Absolute: JupyterLab starts in the notebooks' folder.
    let settings = std::path::absolute(&settings).map_err(|e| format!("{}: {e}", settings.display()))?;
    let folder = notebooks_folder()?;
    let key = rustgis_assistant::relay::http_token()?;
    let said = if program.is_some() {
        crate::tl!("Starting JupyterLab. It opens in your browser.").to_string()
    } else {
        crate::tl!(
            "JupyterLab isn't installed here, so RustGIS downloads one of its own the first time (about 1 GB on disk). It opens in your browser."
        )
        .to_string()
    };
    // Programs are let in last, and not left so when it can't start.
    let before = crate::connectui::who_is_in(app);
    let started = crate::connectui::let_in_for_now(app).and_then(|port| {
        let env = vec![("RUSTGIS_MCP_URL", format!("http://127.0.0.1:{port}/mcp")), (KEY_ENV, key)];
        let page = page_of(&folder);
        Jupyter::start(Launch { program, folder, settings, page, env }, app.frame_ctx.clone())
    });
    match started {
        Ok(mut j) => {
            j.before = before;
            app.jupyter = Some(j);
        }
        Err(e) => {
            crate::connectui::let_in_as(app, before);
            return Err(e);
        }
    }
    app.session.notify(said, false);
    Ok(serde_json::Value::Null)
}

/// Each frame: opens the browser once JupyterLab answers, and says when it ended.
pub fn poll(app: &mut RustGisApp) {
    let Some(j) = &mut app.jupyter else { return };
    let state = lock(&j.shared.state).clone();
    match state {
        State::Starting(_) => {}
        State::Running(page) => {
            if !std::mem::replace(&mut j.opened, true)
                && let Err(e) = crate::open_with_system(&page)
            {
                app.session.notify(e, true);
            }
        }
        State::Ended(why) => {
            let before = j.before;
            app.jupyter = None;
            // It was let in for its notebooks: whoever wasn't in before is out again.
            crate::connectui::let_in_as(app, before);
            match why {
                Some(why) => app.session.notify(crate::i18n::fmt("JupyterLab stopped: {error}", &[("error", &why)]), true),
                None => app.session.notify(crate::tl!("JupyterLab stopped").to_string(), false),
            }
        }
    }
}

/// What the status bar says of it, and whether it runs (or is starting).
pub fn status(app: &RustGisApp) -> Option<(String, bool)> {
    let j = app.jupyter.as_ref()?;
    match &*lock(&j.shared.state) {
        State::Starting(doing) => Some((doing.clone(), false)),
        State::Running(_) => Some((crate::tl!("JupyterLab").to_string(), true)),
        State::Ended(_) => None,
    }
}

/// The JupyterLab installed here.
fn installed() -> Option<PathBuf> {
    let named = std::env::var_os(JUPYTER_ENV).filter(|p| !p.is_empty()).map(PathBuf::from);
    // It is run in the notebooks' folder, so one named from here is made whole first.
    let named = named.map(|p| if p.components().count() > 1 { std::path::absolute(&p).unwrap_or(p) } else { p });
    named.or_else(|| rustgis_assistant::acp::find_program("jupyter-lab"))
}

/// `Documents/RustGIS/Notebooks`, beside the agents' work, with the starter notebook in it.
fn notebooks_folder() -> Result<PathBuf, String> {
    let folder = crate::localagents::documents()?.join("RustGIS").join("Notebooks");
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    write_starter(&folder)?;
    Ok(folder)
}

/// Writes the starter notebook unless one is there: the user's changes to it are kept.
fn write_starter(folder: &Path) -> Result<(), String> {
    let path = folder.join(STARTER_NAME);
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut f) => f.write_all(STARTER.as_bytes()).map_err(|e| {
            // Not left in part, which the next start would take for the user's own.
            let _ = std::fs::remove_file(&path);
            format!("{}: {e}", path.display())
        }),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Writes the page that goes on to `url`, readable by this user only.
fn write_page(page: &Path, url: &str) -> Result<(), String> {
    let _ = std::fs::remove_file(page); // One left by a killed app that had this process id.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let html =
        format!("<!doctype html><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"0; url={url}\"><title>JupyterLab</title>");
    options.open(page).and_then(|mut f| f.write_all(html.as_bytes())).map_err(|e| format!("{}: {e}", page.display()))
}

/// Writes [`SETTINGS`] in `folder`: `JUPYTER_CONFIG_PATH`, with that folder before the user's.
fn config_path(folder: &Path) -> Result<std::ffi::OsString, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for name in SETTINGS_NAMES {
        let path = folder.join(name);
        // Whole or not at all: another copy of the app may be starting a JupyterLab that reads it.
        if std::fs::read(&path).ok().as_deref() != Some(SETTINGS.as_bytes()) {
            rustgis_engine::data::io::write_atomic(&path, SETTINGS.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    let theirs = std::env::var_os("JUPYTER_CONFIG_PATH").filter(|p| !p.is_empty());
    let all = std::iter::once(folder.to_path_buf()).chain(theirs.iter().flat_map(std::env::split_paths));
    std::env::join_paths(all).map_err(|e| e.to_string())
}

impl Jupyter {
    fn start(launch: Launch, ctx: Option<egui::Context>) -> Result<Jupyter, String> {
        let token = rustgis_assistant::relay::random_token()?;
        let doing = crate::tl!("Starting JupyterLab…").to_string();
        let shared =
            Arc::new(Shared { state: Mutex::new(State::Starting(doing)), stop: AtomicBool::new(false), runs: AtomicBool::new(false) });
        let theirs = shared.clone();
        let worker = std::thread::Builder::new()
            .name("rustgis-jupyter".into())
            .spawn(move || {
                let repaint = || {
                    if let Some(ctx) = &ctx {
                        ctx.request_repaint();
                    }
                };
                let key = launch.env.iter().find(|(name, _)| *name == KEY_ENV).map(|(_, key)| key.clone());
                let page = launch.page.clone();
                let ended = serve(&theirs, launch, &token, &repaint);
                let _ = std::fs::remove_file(page);
                // Its log holds the run's token, and may hold the app's: neither is said.
                let secrets = [Some(token), key].into_iter().flatten().filter(|secret| !secret.is_empty());
                let why = ended.err().map(|e| secrets.fold(e, |e, secret| e.replace(&secret, "…")));
                *lock(&theirs.state) = State::Ended(why);
                repaint();
            })
            .map_err(|e| crate::i18n::fmt("The system refused a thread for JupyterLab ({error})", &[("error", &e.to_string())]))?;
        Ok(Jupyter { shared, worker: Some(worker), opened: false, before: Default::default() })
    }
}

impl Drop for Jupyter {
    /// Waits for its thread, which ends the program within [`STOPS_WITHIN`]: the app closing (or
    /// the thread already done) is the only one to drop it. Not for a download of uv, which starts
    /// no program once stopped.
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        // Either this sees that a program is about to start, or its thread sees Stop before that.
        let Some(worker) = self.worker.take().filter(|_| self.shared.runs.load(Ordering::SeqCst)) else { return };
        let asked = Instant::now();
        while !worker.is_finished() && asked.elapsed() < STOPS_WITHIN * 2 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Runs JupyterLab until it ends or is stopped; an error is why it ended by itself.
fn serve(shared: &Shared, launch: Launch, token: &str, repaint: &dyn Fn()) -> Result<(), String> {
    let stopped = || shared.stop.load(Ordering::SeqCst);
    let fetched = launch.program.is_none();
    let mut c = match &launch.program {
        Some(program) => {
            let (program, args) = program.split_first().ok_or("no JupyterLab to run")?;
            let mut c = Command::new(program);
            c.args(args);
            c
        }
        None => {
            *lock(&shared.state) = State::Starting(crate::tl!("Downloading JupyterLab…").to_string());
            repaint();
            fetched_jupyter()?
        }
    };
    shared.runs.store(true, Ordering::SeqCst);
    if stopped() {
        return Ok(());
    }
    // Reads the log to its end, so that a full pipe can't stall it. Without the thread there is no
    // log, only less said if it fails.
    let log = Arc::new(Mutex::new(VecDeque::new()));
    let (pipe, piped) = std::sync::mpsc::sync_channel::<std::process::ChildStderr>(1);
    let kept = log.clone();
    let reader = std::thread::Builder::new().name("rustgis-jupyter-log".into()).spawn(move || {
        if let Ok(err) = piped.recv() {
            keep_last(err, &kept);
        }
    });
    // A port free now; JupyterLab says so and ends when another program took it meanwhile.
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
    c.arg("--no-browser")
        .arg(format!("--ServerApp.root_dir={}", launch.folder.display()))
        // Arguments, as the user's own Jupyter settings go before the environment.
        .args(["--ServerApp.ip=127.0.0.1".to_string(), format!("--ServerApp.port={port}"), "--ServerApp.port_retries=0".to_string()])
        .current_dir(&launch.folder)
        .envs(launch.env)
        // The token isn't an argument, which other users of this computer could list, but in the
        // settings read last; `guarded` looks whether it holds.
        .env("JUPYTER_CONFIG_PATH", config_path(&launch.settings)?)
        .env("JUPYTER_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if reader.is_ok() { Stdio::piped() } else { Stdio::null() });
    // A process group of its own, so stopping it stops what it started (Unix).
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, crate::localagents::CREATE_NO_WINDOW);
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", c.get_program().to_string_lossy()))?;
    if let Some(err) = child.stderr.take() {
        let _ = pipe.send(err);
    }
    let began = Instant::now();
    let limit = if fetched { FETCHED_WITHIN } else { STARTS_WITHIN };
    let mut running = false;
    loop {
        if stopped() {
            end(&mut child);
            return Ok(());
        }
        // What it started and left (a kernel, a wrapper's server) ends with it, while its id is
        // still its own.
        #[cfg(unix)]
        let polled = match group_of(&child).map(|group| (group, has_ended(group))) {
            // Waited for only once it was seen to end: one that ends after this look is seen at the
            // next.
            Some((_, Ok(false))) => Ok(None),
            Some((group, Ok(true))) => {
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
                child.try_wait()
            }
            // Not to be looked at: its id may not be its own.
            Some((_, Err(_))) | None => child.try_wait(),
        };
        #[cfg(not(unix))]
        let polled = child.try_wait();
        let polled = polled.inspect_err(|_| end(&mut child));
        if let Some(status) = polled.map_err(|e| e.to_string())? {
            // Its Shut Down menu ends it well, once it ran.
            if running && status.success() {
                return Ok(());
            }
            std::thread::sleep(LOOK); // The log's last lines.
            let lines: Vec<String> = log.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
            return Err(if lines.is_empty() {
                status.to_string()
            } else {
                crate::i18n::fmt("{lines}\n(the end of its log)", &[("lines", &lines.join("\n"))])
            });
        }
        if let Some(guarded) = if running { None } else { guarded(port, token) } {
            running = true;
            let file = STARTER_NAME.replace(' ', "%20");
            let url = format!("http://127.0.0.1:{port}/lab/tree/{file}?token={token}");
            if let Err(e) = guarded.and_then(|()| write_page(&launch.page, &url)) {
                end(&mut child);
                return Err(e);
            }
            *lock(&shared.state) = State::Running(launch.page.clone());
            repaint();
        } else if !running && began.elapsed() > limit {
            end(&mut child);
            return Err(crate::i18n::fmt("it didn't answer within {n} seconds", &[("n", &limit.as_secs().to_string())]));
        }
        std::thread::sleep(LOOK);
    }
}

/// JupyterLab with `rustgis`, run by the uv that prepares plugins' environments (downloaded when
/// there is none), in uv's own cache.
fn fetched_jupyter() -> Result<Command, String> {
    use rustgis_engine::plugins::pyenv;
    let mut c = Command::new(pyenv::uv(&mut |_| {})?);
    for (name, folder) in pyenv::uv_folders()? {
        c.env(name, folder);
    }
    c.env("UV_NO_PROGRESS", "1").env("UV_PYTHON_PREFERENCE", "only-managed");
    // This version of RustGIS or later, which has what the starter notebook calls: without one
    // named, uv would go on using the package it fetched for an earlier RustGIS.
    let package = concat!("rustgis[jupyter,geopandas]>=", env!("CARGO_PKG_VERSION"));
    // `pip`, for a notebook's `%pip install`.
    c.args(["tool", "run", "--python", "3.13", "--with", package, "--with", "pip", "--from", "jupyterlab", "jupyter-lab"]);
    Ok(c)
}

/// Keeps the last [`LOG_LINES`] lines of `from`, each cut to 300 characters.
fn keep_last(from: impl Read, log: &Mutex<VecDeque<String>>) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    // Bounded reads: a line without an end is taken in pieces.
    while (&mut from).take(4096).read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let text: String = String::from_utf8_lossy(&line).trim().chars().take(300).collect();
        line.clear();
        if text.is_empty() {
            continue;
        }
        let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(text);
    }
}

/// The status a server on `port` answers a request for `path` with.
fn ask(port: u16, path: &str, token: Option<&str>) -> Option<u16> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), LOOK).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(1))).ok()?;
    let with = token.map(|t| format!("Authorization: token {t}\r\n")).unwrap_or_default();
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n{with}\r\n").as_bytes()).ok()?;
    let mut head = Vec::new();
    s.take(64).read_to_end(&mut head).ok()?;
    String::from_utf8_lossy(&head).split_whitespace().nth(1)?.parse().ok()
}

/// Whether the server on `port` lets in who has `token` and nobody else, once it answers: the
/// user's own Jupyter settings can turn the token off, or set another.
fn guarded(port: u16, token: &str) -> Option<Result<(), String>> {
    const STATUS: &str = "/api/status";
    let open = ask(port, STATUS, None)? == 200;
    let ours = ask(port, STATUS, Some(token))? == 200;
    Some(match (open, ours) {
        (false, true) => Ok(()),
        (true, _) => {
            Err(crate::tl!("your Jupyter settings let anyone in without a token. Remove the empty token from them, then try again.")
                .to_string())
        }
        (false, false) => {
            Err(crate::tl!("your Jupyter settings set a token of their own. Remove it from them, then try again.").to_string())
        }
    })
}

/// The process group `child` leads. It isn't waited for yet, so the id is still its own; 0 is
/// refused, never this app's group.
#[cfg(unix)]
fn group_of(child: &Child) -> Option<rustix::process::Pid> {
    i32::try_from(child.id()).ok().and_then(rustix::process::Pid::from_raw)
}

/// Whether the child `id` has ended, without waiting for it, which keeps the id its own.
#[cfg(unix)]
fn has_ended(id: rustix::process::Pid) -> rustix::io::Result<bool> {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    waitid(WaitId::Pid(id), WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT).map(|ended| ended.is_some())
}

/// Ends it: asked first on Unix, so that it shuts its kernels down, then with everything it started.
/// A kernel has a process group of its own there, and ends by itself once its server is gone
/// (ipykernel watches for its parent).
fn end(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Signal, kill_process_group};
        if let Some(group) = group_of(child) {
            let _ = kill_process_group(group, Signal::TERM);
            let asked = Instant::now();
            while asked.elapsed() < STOPS_WITHIN {
                // A wrapper may end before the server it started, which the signal below then ends.
                if has_ended(group) != Ok(false) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
    #[cfg(windows)]
    {
        let mut kill = Command::new("taskkill");
        std::os::windows::process::CommandExt::creation_flags(&mut kill, crate::localagents::CREATE_NO_WINDOW);
        let _ = kill.args(["/T", "/F", "/PID", &child.id().to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The argument that makes this test binary the fake JupyterLab.
    const FAKE: &str = "rustgis-fake-jupyter";

    /// The fake: answers on the port it is given to who has its token (or anyone, or nobody), or
    /// ends at once with a reason.
    #[test]
    fn fake_jupyter() {
        if !std::env::args().any(|a| a == FAKE) {
            return;
        }
        let var = |name: &str| std::env::var(name).unwrap();
        let how = var("RUSTGIS_MCP_URL");
        if how == "fail" {
            eprintln!("no kernel here, token={} key={}.", var("JUPYTER_TOKEN"), var(KEY_ENV));
            std::process::exit(3);
        }
        let given = |name: &str| std::env::args().find_map(|a| Some(a.strip_prefix(name)?.to_string())).unwrap();
        let listener = TcpListener::bind((given("--ServerApp.ip=").as_str(), given("--ServerApp.port=").parse::<u16>().unwrap())).unwrap();
        let key = format!("Authorization: token {}\r\n", var("JUPYTER_TOKEN"));
        for s in listener.incoming() {
            let mut s = s.unwrap();
            let mut asked = [0; 512];
            let n = s.read(&mut asked).unwrap_or(0);
            let lets_in = how == "anyone" || (how != "nobody" && String::from_utf8_lossy(&asked[..n]).contains(&key));
            let _ = s.write_all(if lets_in { b"HTTP/1.0 200 OK\r\n\r\n" } else { b"HTTP/1.0 403 Forbidden\r\n\r\n" });
        }
    }

    fn started(how: &str) -> Jupyter {
        static PAGES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        // `--no-browser` and the rest come after these: `--` keeps the test runner from them.
        let exe = std::env::current_exe().unwrap().into_os_string();
        let program = ["jupyterui::tests::fake_jupyter", FAKE, "--exact", "--nocapture", "--"].map(std::ffi::OsString::from);
        let program = Some(std::iter::once(exe).chain(program).collect());
        let folder = std::env::temp_dir();
        let page = folder.join(format!("rustgis-jupyter-{}-{}.html", std::process::id(), PAGES.fetch_add(1, Ordering::Relaxed)));
        let env = vec![("RUSTGIS_MCP_URL", how.into()), (KEY_ENV, "the-apps-own".into())];
        Jupyter::start(Launch { program, settings: folder.join("rustgis-jupyter-settings"), folder, page, env }, None).unwrap()
    }

    fn until(j: &Jupyter, what: impl Fn(&State) -> bool) -> State {
        let began = Instant::now();
        loop {
            let state = lock(&j.shared.state).clone();
            if what(&state) {
                return state;
            }
            assert!(began.elapsed() < Duration::from_secs(60), "{state:?}");
            std::thread::sleep(Duration::from_millis(20)); // test-wait: another process
        }
    }

    /// The browser gets an address on this computer once the server answers there, and the
    /// server is gone when the app lets go of it.
    #[test]
    fn jupyterlab_is_opened_once_it_answers_and_stops_with_the_app() {
        let j = started("http://127.0.0.1:1/mcp");
        let State::Running(page) = until(&j, |s| !matches!(s, State::Starting(_))) else { panic!("it runs") };
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&page).unwrap().permissions()) & 0o777, 0o600);
        let html = std::fs::read_to_string(&page).unwrap();
        let url = html.split_once("url=http://127.0.0.1:").unwrap().1.split('"').next().unwrap();
        let (port, path) = url.split_once('/').unwrap();
        let token = path.strip_prefix("lab/tree/Welcome%20to%20RustGIS.ipynb?token=").unwrap();
        let port = port.parse().unwrap();
        assert_eq!((ask(port, "/", Some(token)), ask(port, "/", None)), (Some(200), Some(403)));
        drop(j);
        assert!(ask(port, "/", None).is_none() && !page.exists());
    }

    /// The app closes at once while no program was started yet, as when uv is still being
    /// downloaded (the thread here waits in its place), and none starts after it.
    #[test]
    fn closing_waits_for_no_download() {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::Starting(String::new())),
            stop: AtomicBool::new(false),
            runs: AtomicBool::new(false),
        });
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let theirs = shared.clone();
        let worker = std::thread::Builder::new().spawn(move || {
            let _ = wait.recv();
            // Starting this would be an error, as there is no such program.
            let launch = Launch {
                program: Some(vec!["no-such-jupyter".into()]),
                folder: std::env::temp_dir(),
                settings: std::env::temp_dir().join("rustgis-jupyter-settings"),
                page: std::env::temp_dir().join("none.html"),
                env: Vec::new(),
            };
            let ended = serve(&theirs, launch, "", &|| {});
            *lock(&theirs.state) = State::Ended(ended.err());
        });
        let began = Instant::now();
        drop(Jupyter { shared: shared.clone(), worker: Some(worker.unwrap()), opened: false, before: Default::default() });
        assert!(began.elapsed() < STOPS_WITHIN);
        go.send(()).unwrap();
        while matches!(*lock(&shared.state), State::Starting(_)) {
            std::thread::sleep(Duration::from_millis(5)); // test-wait: another thread
        }
        assert_eq!(*lock(&shared.state), State::Ended(None));
    }

    /// One that ends by itself says why from its log, without the run's token or the app's.
    #[test]
    fn a_jupyterlab_that_fails_says_why() {
        let j = started("fail");
        let State::Ended(Some(why)) = until(&j, |s| matches!(s, State::Ended(_))) else { panic!("it failed") };
        assert!(why.contains("no kernel here, token=… key=…."), "{why}");
    }

    /// One whose own settings let anyone in, or not the browser, is ended and says so.
    #[test]
    fn a_jupyterlab_without_the_runs_token_is_not_opened() {
        for (how, said) in [("anyone", "without a token"), ("nobody", "token of their own")] {
            let j = started(how);
            let state = until(&j, |s| !matches!(s, State::Starting(_)));
            assert!(matches!(&state, State::Ended(Some(why)) if why.contains(said)), "{state:?}");
        }
    }

    /// Agents let in for its notebooks are out again once it ends, unless they were in before.
    #[test]
    fn agents_are_let_in_only_while_it_runs() {
        use crate::connectui::Before;
        for (on, relay) in [(false, false), (false, true), (true, true)] {
            let mut app = RustGisApp::with_sample();
            app.services.load_pref = None;
            app.connect.on = Some(on);
            if relay {
                app.run("ui.mcpRelay", serde_json::json!({"port": 0})).unwrap();
            }
            let before = crate::connectui::who_is_in(&app);
            assert_eq!(before, Before { on: Some(on), relay, http: false });
            if !relay {
                app.run("ui.mcpRelay", serde_json::json!({"port": 0})).unwrap();
            }
            // As `let_in_for_now` leaves it, on a port of its own.
            app.connect.on = Some(true);
            let level = crate::connectui::relay_access(&app);
            assert_ne!(level, rustgis_assistant::AssistantAccess::Ask);
            app.relay.as_ref().unwrap().set_connected_access(level);
            let mut j = started("fail");
            j.before = before;
            app.jupyter = Some(j);
            until(app.jupyter.as_ref().unwrap(), |s| matches!(s, State::Ended(_)));
            poll(&mut app);
            assert!(app.jupyter.is_none());
            assert_eq!((app.connect.on, app.relay.is_some()), (Some(on), relay));
            let stored = app.relay.as_ref().and_then(|r| r.connected_access());
            assert_eq!(stored, relay.then_some(if on { level } else { rustgis_assistant::AssistantAccess::Ask }));
        }
        // Agents turned off while it ran stay off, whoever was in before.
        let mut app = RustGisApp::with_sample();
        app.services.load_pref = None;
        app.connect.on = Some(false);
        crate::connectui::let_in_as(&mut app, Before { on: Some(true), relay: true, http: true });
        assert_eq!(app.connect.on, Some(false));
    }

    /// What a wrapper started ends with it, though it ended first.
    #[cfg(unix)]
    #[test]
    fn what_a_wrapper_leaves_behind_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let script = format!("sleep 60 & echo $! > '{}'; exit 3", pid.display());
        let launch = Launch {
            program: Some(["/bin/sh", "-c", script.as_str(), "--"].map(std::ffi::OsString::from).to_vec()),
            folder: dir.path().into(),
            settings: dir.path().join("settings"),
            page: dir.path().join("page.html"),
            env: Vec::new(),
        };
        let j = Jupyter::start(launch, None).unwrap();
        until(&j, |s| matches!(s, State::Ended(_)));
        let left = std::fs::read_to_string(&pid).unwrap().trim().parse().ok().and_then(rustix::process::Pid::from_raw).unwrap();
        let began = Instant::now();
        while rustix::process::test_kill_process(left).is_ok() {
            assert!(began.elapsed() < Duration::from_secs(10), "it is still there");
            std::thread::sleep(Duration::from_millis(50)); // test-wait: another process ends, which gives no signal here
        }
    }

    /// The starter is a notebook, and one the user changed is left alone.
    #[test]
    fn the_starter_notebook_is_written_once() {
        let nb: serde_json::Value = serde_json::from_str(STARTER).unwrap();
        assert_eq!(nb["nbformat"], 4);
        assert!(STARTER.contains("rustgis.connect()"));
        let dir = tempfile::tempdir().unwrap();
        write_starter(dir.path()).unwrap();
        let path = dir.path().join(STARTER_NAME);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTER);
        std::fs::write(&path, "mine").unwrap();
        write_starter(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine");
    }
}
