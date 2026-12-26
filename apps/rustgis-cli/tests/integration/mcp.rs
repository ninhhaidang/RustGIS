use super::{TempDir, command};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Stdio};

#[test]
fn mcp_saves_the_project_on_eof() {
    saves_changed_project("mcp-save", |child| drop(child.stdin.take()));
}

#[cfg(unix)]
#[test]
fn mcp_saves_the_project_on_sigterm() {
    saves_changed_project("mcp-save-sigterm", |child| {
        // Leave stdin open when sending SIGTERM.
        assert!(std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    });
}

#[test]
fn mcp_saves_the_project_when_a_reply_cannot_be_written() {
    let dir = TempDir::new("mcp-save-broken-pipe");
    let mut child = start_server(&dir);
    // Make the rename's reply fail while stdin is still open.
    drop(child.stdout.take());
    writeln!(child.stdin.as_mut().unwrap(), "{}", rename_request()).unwrap();
    assert_saved(child, &dir);
}

#[cfg(unix)]
#[test]
fn mcp_saves_on_sigterm_while_the_client_stops_reading() {
    let dir = TempDir::new("mcp-save-full-pipe");
    let mut child = start_server(&dir);
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    // Standard error on a thread: the signal goes once the server says it is ready (its stop
    // handling is set up by then), and the rest is read after it exits.
    let (lines, err) = std::sync::mpsc::channel();
    let stderr = child.stderr.take().unwrap();
    let _err = std::thread::Builder::new()
        .spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = lines.send(line);
            }
        })
        .unwrap();
    let mut seen = Vec::new();
    while !seen.iter().any(|l: &String| l.contains("MCP server ready")) {
        seen.push(err.recv_timeout(std::time::Duration::from_secs(30)).unwrap());
    }
    let mut stdin = child.stdin.take().unwrap();
    // The rename is applied (its reply read) before the client stops reading.
    writeln!(stdin, "{}", rename_request()).unwrap();
    let mut renamed = String::new();
    stdout.read_line(&mut renamed).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&renamed).unwrap()["id"], 2, "{renamed}");
    // From here stdout stays open but unread: the replies fill the pipe and the reply queue.
    // From another thread: a server waiting on replies stops reading too, and these writes would block.
    let feed = std::thread::Builder::new()
        .spawn(move || {
            let list = json!({"jsonrpc":"2.0","id":3,"method":"tools/list"});
            for _ in 0..400 {
                if writeln!(stdin, "{list}").is_err() {
                    break;
                }
            }
            let _ = stdin.flush();
            stdin // kept open: the signal, not end of input, must stop the server
        })
        .unwrap();
    // The server is blocked on replies nobody reads once the feed itself blocks; it must still stop and save.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !feed.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50)); // test-wait: the feed blocks once the server waits on replies.
    }
    std::thread::sleep(std::time::Duration::from_secs(1)); // test-wait: let the server reach the reply it can't hand over.
    assert!(std::process::Command::new("kill").args(["-TERM", &child.id().to_string()]).status().unwrap().success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("server did not stop: {seen:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: bound the wait for a child that failed to stop.
    }
    let status = child.wait().unwrap();
    seen.extend(err.iter());
    assert!(status.success(), "{seen:?}");
    assert!(seen.iter().any(|l| l.contains("Saved out.rgis")), "{seen:?}");
    // The stop came while replies waited behind the full pipe, not after they were all written.
    assert!(seen.iter().any(|l| l.contains("replies were not delivered")), "{seen:?}");
    let project = rustgis_engine::Project::load(&dir.0.join("out.rgis")).unwrap();
    assert_eq!(project.map().layers[0].name, "Renamed records");
}

#[test]
fn mcp_save_keeps_a_change_made_in_an_empty_session() {
    let dir = TempDir::new("mcp-save-empty-changed");
    let mut child =
        command(&dir, &["mcp", "--save", "new.rgis"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let crs = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"run_command","arguments":{"command":"project.coordinateSystem","params":{"crs":"EPSG:3857"}}
    }});
    writeln!(child.stdin.as_mut().unwrap(), "{crs}").unwrap();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Saved new.rgis"), "{err}");
    let saved = std::fs::read_to_string(dir.0.join("new.rgis")).unwrap();
    assert!(saved.contains(r#""coordinate_system":"WebMercator""#), "{saved}");
}

#[test]
fn mcp_save_delivers_queued_replies_when_the_save_fails() {
    let dir = TempDir::new("mcp-save-fails");
    let folder = dir.0.join("gone");
    std::fs::create_dir(&folder).unwrap();
    let mut child = start_server_saving(&dir, "gone/out.rgis");
    let mut stdin = child.stdin.take().unwrap();
    for id in 1..21 {
        writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})).unwrap();
    }
    // The save's folder disappears once the session has started (its first reply is out; --save
    // checks the folder before then), before the end of input, so the save fails.
    let mut replies = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().unwrap()));
    let first = replies.next().expect("a first reply").unwrap();
    std::fs::remove_dir(&folder).unwrap();
    drop(stdin);
    let rest: Vec<String> = replies.map(Result::unwrap).collect();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    let ids: Vec<Value> = std::iter::once(first).chain(rest).map(|l| serde_json::from_str::<Value>(&l).unwrap()["id"].clone()).collect();
    assert_eq!(ids, (1..21).map(Value::from).collect::<Vec<_>>(), "{err}");
}

#[test]
fn mcp_save_stops_waiting_for_a_client_that_never_reads() {
    let dir = TempDir::new("mcp-save-drain-limit");
    let mut child = start_server(&dir);
    // stdout stays open and unread: more replies than the pipe holds, fewer than the queue holds,
    // so the server reaches end of input, saves, then waits for the client only so long.
    let _unread = child.stdout.take();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", rename_request()).unwrap();
    for id in 3..15 {
        writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})).unwrap();
    }
    drop(stdin);
    assert_saved_within(child, &dir, std::time::Duration::from_secs(30));
}

#[test]
fn mcp_save_stops_a_session_whose_client_stalls() {
    let dir = TempDir::new("mcp-save-stall");
    let mut child = start_server_with_env(&dir, "out.rgis", &[("RUSTGIS_MCP_STALL_MS", "1000")]);
    // More replies than the pipe and the queue hold, stdin closed behind them, stdout never read:
    // the server can't see the end of input, so it takes the client as stalled, saves and stops.
    let _unread = child.stdout.take();
    let mut stdin = child.stdin.take().unwrap();
    let _feed = std::thread::Builder::new()
        .spawn(move || {
            let _ = writeln!(stdin, "{}", rename_request());
            for id in 3..400 {
                if writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})).is_err() {
                    break;
                }
            }
        })
        .unwrap();
    let out = assert_saved_within(child, &dir, std::time::Duration::from_secs(90));
    assert!(out.contains("hasn't read a reply"), "{out}");
    assert!(out.contains("replies were not delivered"), "{out}");
}

#[test]
fn mcp_save_delivers_queued_replies_after_end_of_input() {
    let dir = TempDir::new("mcp-save-drain");
    let mut child = start_server(&dir);
    // Send everything and close stdin at once, then read: every reply must still arrive.
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", rename_request()).unwrap();
    for id in 3..43 {
        writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":id,"method":"tools/list"})).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Saved out.rgis"), "{err}");
    let ids: Vec<Value> =
        String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["id"].clone()).collect();
    assert_eq!(ids, (2..43).map(Value::from).collect::<Vec<_>>());
}

fn start_server(dir: &TempDir) -> Child {
    start_server_saving(dir, "out.rgis")
}

fn start_server_saving(dir: &TempDir, save: &str) -> Child {
    start_server_with_env(dir, save, &[])
}

fn start_server_with_env(dir: &TempDir, save: &str, envs: &[(&str, &str)]) -> Child {
    std::fs::write(
        dir.0.join("records.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0,0]}}]}"#,
    )
    .unwrap();
    let mut cmd = command(dir, &["mcp", "--data", "records.geojson", "--save", save]);
    cmd.env_remove("RUSTGIS_MCP_STALL_MS");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()
}

fn rename_request() -> Value {
    json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
        "name":"run_command","arguments":{"command":"layer.rename","params":{"layer":"records","name":"Renamed records"}}
    }})
}

fn saves_changed_project(name: &str, stop: impl FnOnce(&mut Child)) {
    let dir = TempDir::new(name);
    let mut child = start_server(&dir);
    let stdin = child.stdin.as_mut().unwrap();
    for message in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        rename_request(),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    let mut replies = BufReader::new(child.stdout.take().unwrap()).lines();
    let initialized: Value = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
    assert!(initialized["result"]["protocolVersion"].is_string(), "{initialized}");
    let renamed: Value = serde_json::from_str(&replies.next().unwrap().unwrap()).unwrap();
    assert_eq!(renamed["id"], 2, "{renamed}");
    assert_eq!(renamed["result"]["isError"], false, "{renamed}");
    stop(&mut child);
    assert_saved(child, &dir);
    assert!(replies.next().is_none());
}

fn assert_saved(child: Child, dir: &TempDir) {
    assert_saved_within(child, dir, std::time::Duration::from_secs(10));
}

fn assert_saved_within(mut child: Child, dir: &TempDir, wait: std::time::Duration) -> String {
    // Wait without closing stdin so a signal or failed reply must stop the server on its own.
    let deadline = std::time::Instant::now() + wait;
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("server did not stop");
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: bound the wait for a child that failed to stop.
    }
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{err}");
    assert!(err.contains("Saved out.rgis"), "{err}");

    let project = rustgis_engine::Project::load(&dir.0.join("out.rgis")).unwrap();
    assert_eq!(project.map().layers[0].name, "Renamed records");
    err
}

/// An agent that starts or opens another project doesn't have it saved over the file the session
/// was opened from (#5183); a file that isn't there yet takes it.
#[test]
fn mcp_save_leaves_the_input_alone_after_the_agent_switches_project() {
    let dir = TempDir::new("mcp-save-switched");
    let out = command(&dir, &["run", "--sample", "--save", "atlas.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let path = dir.0.join("atlas.rgis");
    let original = std::fs::read(&path).unwrap();
    let serve = |save: &str| {
        let mut child = command(&dir, &["mcp", "--project", "atlas.rgis", "--save", save, "--access", "full"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        for message in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_command","arguments":{"command":"project.new","params":{}}}}),
        ] {
            writeln!(stdin, "{message}").unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let replies = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(replies.contains(r#""isError":false"#), "{replies}");
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };

    let (code, err) = serve("atlas.rgis");
    assert_eq!(code, Some(1), "{err}");
    assert!(err.contains("mcp --save atlas.rgis: not saved: another project was opened or started"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), original);

    let (code, err) = serve("empty.rgis");
    assert_eq!(code, Some(0), "{err}");
    assert!(err.contains("Saved empty.rgis"), "{err}");
}

#[test]
fn mcp_save_refuses_an_existing_file_the_session_did_not_open() {
    let dir = TempDir::new("mcp-save-untouched");
    let out =
        command(&dir, &["run", "--cmd", r#"project.coordinateSystem={"crs":"EPSG:3857"}"#, "--save", "existing.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let path = dir.0.join("existing.rgis");
    let original = std::fs::read(&path).unwrap();

    for args in [&["mcp", "--save", "existing.rgis"][..], &["mcp", "--sample", "--save", "existing.rgis"][..]] {
        let out = command(&dir, args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
        assert!(err.contains("that file exists"), "{args:?}: {err}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
    // `~` is the home folder, so `~/existing.rgis` names that same file (#3390).
    std::fs::create_dir_all(dir.0.join("elsewhere")).unwrap();
    let out = command(&dir, &["mcp", "--sample", "--save", "~/existing.rgis"])
        .env("HOME", &dir.0)
        .env("USERPROFILE", &dir.0)
        .current_dir(dir.0.join("elsewhere"))
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("mcp --save ~/existing.rgis: that file exists"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    // A folder names no file: refused before serving, not after the session (#4045).
    for folder in [".", "..", "elsewhere/", "elsewhere/.", "~", "elsewhere/ ", "   "] {
        // Home is the test's folder, so a `~` that slipped through couldn't save into the real one.
        let out = command(&dir, &["mcp", "--sample", "--save", folder]).env("HOME", &dir.0).env("USERPROFILE", &dir.0).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{folder}: {err}");
        assert!(err.contains(&format!("mcp --save {}: name the project file", folder.trim())), "{folder}: {err}");
        assert!(!err.contains("MCP server ready"), "{folder}: {err}");
    }
    // The project the session opened may be saved over.
    let out = command(&dir, &["mcp", "--project", "existing.rgis", "--save", "existing.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn mcp_save_leaves_no_file_after_a_read_only_empty_session() {
    let dir = TempDir::new("mcp-save-nothing");
    let mut child =
        command(&dir, &["mcp", "--save", "new.rgis"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let info = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"run_command","arguments":{"command":"info.project"}
    }});
    writeln!(child.stdin.as_mut().unwrap(), "{info}").unwrap();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("nothing to save"), "{err}");
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(!dir.0.join("new.rgis").exists());
}

#[test]
fn mcp_save_without_requests_reports_success_or_failure() {
    let dir = TempDir::new("mcp-save-idle");
    let out = command(&dir, &["run", "--save", "source.rgis"]).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let out = command(&dir, &["mcp", "--project", "source.rgis", "--save", "idle.rgis"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    // With a project open, a relative path is read from its folder, and said in full (#3390).
    let idle = dir.0.join("idle.rgis").canonicalize().unwrap();
    let said = err.lines().find_map(|l| l.strip_prefix("rustgis-cli: Saved ")).unwrap_or_else(|| panic!("{err}"));
    assert_eq!(std::path::Path::new(said.trim()).canonicalize().unwrap(), idle, "{err}");
    assert!(out.stdout.is_empty());
    assert!(dir.0.join("idle.rgis").is_file());

    let out = command(&dir, &["mcp", "--project", "source.rgis", "--save", "out.csv"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    // Refused before the session starts, not after the agent's work.
    assert!(err.contains("mcp --save out.csv: a project saves to a .rgis file"), "{err}");
    assert!(!err.contains("MCP server ready"), "{err}");
    assert!(out.stdout.is_empty());
}

/// A save into a folder that doesn't exist is refused before the session starts, not once the
/// agent's work is done and the save fails.
#[test]
fn mcp_save_refuses_a_missing_folder_before_the_session() {
    let dir = TempDir::new("mcp-save-missing-folder");
    let out = command(&dir, &["mcp", "--save", "missing/out.rgis"]).stdin(Stdio::null()).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("mcp --save missing/out.rgis: the folder ") && err.contains("missing doesn't exist"), "{err}");
    assert!(!err.contains("MCP server ready"), "{err}");
    assert!(out.stdout.is_empty());
    assert!(!dir.0.join("missing").exists());
}

#[test]
fn mcp_save_refuses_attach() {
    let dir = TempDir::new("mcp-save-attach");
    let out = command(&dir, &["mcp", "--attach", "--save", "out.rgis"]).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("cannot be combined with --save"), "{err}");
    assert!(!dir.0.join("out.rgis").exists());
}

/// `--folder` gives Project folder access, so it is refused with another level, with `--attach`,
/// twice, and for a folder that is missing, is a file or is the home folder, before serving.
#[test]
fn mcp_folder_refuses_conflicts_and_unusable_folders() {
    let dir = TempDir::new("mcp-folder-refused");
    std::fs::create_dir_all(dir.0.join("data")).unwrap();
    std::fs::create_dir_all(dir.0.join(".hidden")).unwrap();
    std::fs::create_dir_all(dir.0.join(".config/sub")).unwrap();
    std::fs::write(dir.0.join("file.geojson"), "{}").unwrap();
    for (args, said) in [
        (&["mcp", "--folder", "data", "--yes"][..], "mcp: choose either --yes or --folder"),
        (
            &["mcp", "--folder", "data", "--access", "full"],
            "mcp --folder gives Project folder access in that folder; leave out --access full",
        ),
        (&["mcp", "--access", "ask", "--folder", "data"], "leave out --access ask"),
        (&["mcp", "--attach", "--folder", "data"], "mcp --attach uses the desktop app's Connected agent access setting"),
        (&["mcp", "--folder", "data", "--folder", "data"], "mcp --folder: give one folder"),
        (&["mcp", "--folder", "missing"], "mcp --folder missing: that folder doesn't exist"),
        (&["mcp", "--folder", "file.geojson"], "mcp --folder file.geojson: that is a file, not a folder"),
        (&["mcp", "--folder", "~"], "mcp --folder ~: that is the home folder, one above it or a filesystem's root"),
        (&["mcp", "--folder", ".hidden"], "mcp --folder .hidden: that is a hidden folder, or inside one"),
        (&["mcp", "--folder", ".config/sub"], "mcp --folder .config/sub: that is a hidden folder, or inside one"),
        (&["mcp", "--folder=data", "--access", "full"], "give the folder after a space"),
        (&["mcp", "--folder=data"], "give the folder after a space"),
        (&["ask", "--folder", "data", "hi"], "--folder belongs to mcp"),
        (&["run", "--folder", "data"], "--folder belongs to mcp"),
        (&["explain", "--folder", "data"], "--folder belongs to mcp"),
        (&["mcp", "--folder", "--sample"], "mcp --folder: expected a value, found the option --sample"),
    ] {
        let out = command(&dir, args).env("HOME", &dir.0).env("USERPROFILE", &dir.0).stdin(Stdio::null()).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(said), "{args:?}: {err}");
        assert!(!err.contains("MCP server ready"), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    // `--access project` says the same as `--folder`.
    let out = command(&dir, &["mcp", "--access", "project", "--folder", "data"]).stdin(Stdio::null()).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && err.contains("access: project, in "), "{err}");
}

/// With `--folder`, an agent adds data from the folder (a GeoJSON, a GeoPackage, a Shapefile and a
/// GeoTIFF) and exports new files there without asking; a file outside it and an export outside
/// are refused, as nothing can approve them over stdio.
#[test]
fn mcp_folder_reads_and_exports_inside_the_folder_only() {
    let dir = TempDir::new("mcp-folder-inside");
    // Not `data`: that is the test's app data folder, which RustGIS protects.
    let data = dir.0.join("maps");
    std::fs::create_dir_all(&data).unwrap();
    let point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(data.join("inside.geojson"), point).unwrap();
    std::fs::write(dir.0.join("outside.geojson"), point).unwrap();
    let gpkg = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/map/testdata/qgis/generated/data/sample.gpkg");
    std::fs::copy(&gpkg, data.join("sample.gpkg")).unwrap();
    std::fs::copy(gpkg.with_file_name("dem.tif"), data.join("dem.tif")).unwrap();
    let shp = data.join("cities.shp");
    let export = format!("share.exportLayer={}", json!({"layer": "Cities", "path": shp}));
    let out = command(&dir, &["run", "--sample", "--cmd", &export]).output().unwrap();
    assert!(out.status.success() && shp.is_file(), "{}", String::from_utf8_lossy(&out.stderr));

    let real = data.canonicalize().unwrap();
    let call = |id: u32, command: &str, params: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_command","arguments":{"command":command,"params":params}}});
    let (made, outside) = (real.join("made.geojson"), dir.0.join("made.geojson"));
    let messages = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
        call(2, "layer.addData", json!({"path": real.join("inside.geojson")})),
        call(3, "layer.addData", json!({"path": real.join("sample.gpkg")})),
        call(4, "layer.addData", json!({"path": real.join("cities.shp")})),
        call(5, "layer.addData", json!({"path": real.join("dem.tif")})),
        call(6, "layer.addData", json!({"path": dir.0.join("outside.geojson")})),
        call(7, "share.exportLayer", json!({"layer": "inside", "path": made})),
        call(8, "share.exportLayer", json!({"layer": "inside", "path": outside})),
    ];
    let mut child =
        command(&dir, &["mcp", "--folder", "maps"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in messages {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains(&format!("access: project, in {}", real.display())), "{err}");
    let replies: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.len(), 8, "{replies:?}");
    // The agent is told the folder.
    let instructions = replies[0]["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains(&json!(real.to_string_lossy()).to_string()), "{instructions}");
    let outcome = |reply: &Value| {
        (reply["result"]["isError"] == true, reply["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
    };
    for reply in &replies[1..5] {
        let (failed, text) = outcome(reply);
        assert!(!failed, "{text}");
    }
    let (failed, text) = outcome(&replies[5]);
    assert!(failed && text.contains("approval"), "{text}");
    let (failed, text) = outcome(&replies[6]);
    assert!(!failed && made.is_file(), "{text}");
    let (failed, text) = outcome(&replies[7]);
    assert!(failed && text.contains("approval") && !outside.exists(), "{text}");
}

/// A folder given as a link to it works through that spelling too, as start-up accepted it; a
/// link below it still asks.
#[cfg(unix)]
#[test]
fn mcp_folder_given_as_a_link_reads_through_it_but_no_link_below() {
    let dir = TempDir::new("mcp-folder-link");
    // Spelled as the server's working folder is (on macOS the temporary folder is under `/var`, a
    // link to `/private/var`, #5217): the paths below go through the one link the test makes.
    let base = dir.0.canonicalize().unwrap();
    let real = base.join("maps");
    std::fs::create_dir_all(real.join("sub")).unwrap();
    let point =
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
    std::fs::write(real.join("a.geojson"), point).unwrap();
    std::fs::write(real.join("sub/b.geojson"), point).unwrap();
    std::os::unix::fs::symlink(&real, base.join("alias")).unwrap();
    std::os::unix::fs::symlink(real.join("sub"), real.join("inner")).unwrap();
    let alias = base.join("alias");
    let call = |id: u32, path: std::path::PathBuf| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"run_command","arguments":{"command":"layer.addData","params":{"path":path}}}});
    let mut child =
        command(&dir, &["mcp", "--folder", "alias"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in [call(1, alias.join("a.geojson")), call(2, alias.join("sub/b.geojson")), call(3, alias.join("inner/b.geojson"))] {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    let replies: Vec<Value> = String::from_utf8_lossy(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let failed: Vec<bool> = replies.iter().map(|r| r["result"]["isError"] == true).collect();
    assert_eq!(failed, [false, false, true], "{replies:?}");
}
