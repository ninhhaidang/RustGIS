# MCP Server

`rustgis-cli mcp` runs RustGIS as a [Model Context Protocol](https://modelcontextprotocol.io)
server, so an AI agent such as Claude Code, Claude Desktop, Cursor, VS Code or Codex can make
maps with it. The agent opens data, runs RustGIS commands and geoprocessing tools within the
access policy below, reads attribute tables, looks at the map as an image and searches this
documentation. RustGIS needs no model API key in this mode: the MCP client supplies the model.

```sh
rustgis-cli mcp --sample                # the World Atlas sample
rustgis-cli mcp --data parcels.geojson  # your own data (--data more than once, or --project p.rgis)
rustgis-cli mcp --access project        # use the saved project's folder
rustgis-cli mcp --folder ~/maps         # Project folder access in ~/maps, without a saved project
rustgis-cli mcp --access full           # Full access in a private session
rustgis-cli mcp --yes                   # file, network and plugin calls within the original --yes grant
rustgis-cli mcp --attach                # the desktop app that is already open (its MCP Relay)
```

The server talks over standard input and output, so you don't start it yourself: you tell your
agent how to start it (below), and the agent runs it. Each agent gets its own project, held in
memory. With `--save <path>`, the standalone server saves that project when the client disconnects
or stops the server (SIGTERM or SIGINT on Unix, Ctrl+C on Windows). A session started without
`--sample`, `--project` or `--data` saves only after a project change. The server reports the saved
path or that there is nothing to save on standard error, and exits with an error if saving fails. Once another project has been started in the session (`project.new`, for one), it doesn't save it over an existing file, unless that file is the current project's own.
It refuses at the start a path that isn't a `.rgis` file, or an existing file other than the one
`--project` opened. After the save, replies the client hasn't read yet get up to five seconds to reach it. A stop that comes while a request runs takes effect when that request returns.
`--sample`, `--project` and repeated `--data` options initialize a private project.
These options and `--save` cannot be combined with `--attach`, which uses the desktop app's existing project.
Use absolute paths for data, projects and executables in client configurations: clients may
start the server in a different working directory.


## Adding it to an agent

Claude Code:

```sh
claude mcp add rustgis -- rustgis-cli mcp --sample
```

Codex:

```sh
codex mcp add rustgis -- rustgis-cli mcp --sample
```

Claude Desktop (`claude_desktop_config.json`), Cursor (`~/.cursor/mcp.json`) and other clients
that use an `mcpServers` object:

```json
{
  "mcpServers": {
    "rustgis": {
      "command": "rustgis-cli",
      "args": ["mcp", "--sample"]
    }
  }
}
```

VS Code (`.vscode/mcp.json`):

```json
{
  "servers": {
    "rustgis": {
      "type": "stdio",
      "command": "rustgis-cli",
      "args": ["mcp", "--sample"]
    }
  }
}
```

If the agent can't find `rustgis-cli`, give its full path (see [Installation](installation.md)).

### Without installing RustGIS

The `rustgis-mcp` Python package gives the same server as a `rustgis-mcp` command, with the options
of `rustgis-cli mcp`, so an agent can start it with [uv](https://docs.astral.sh/uv/) and nothing
else installed. It runs the server built into the `rustgis` package of the same version, which it
installs. `uvx` fetches both the first time and reuses them afterwards; `rustgis` has wheels for
Linux, macOS and Windows on x86-64 and ARM64.

```sh
claude mcp add rustgis -- uvx rustgis-mcp --sample
codex mcp add rustgis -- uvx rustgis-mcp --sample
```

In an `mcpServers` or `servers` configuration, the command is `uvx` and the arguments are
`["rustgis-mcp", "--sample"]`. After `pip install rustgis-mcp`, `rustgis-mcp` runs without `uvx`.
Its notes on standard error still begin `rustgis-cli:`.

Claude Desktop and other clients that install MCP bundles can also add RustGIS without installing
it first. Download the `.mcpb` file for your computer from the
[latest release](https://github.com/opengeos/RustGIS/releases/latest)
(`rustgis-mcp-<version>-macos-aarch64.mcpb` for a Mac with Apple silicon, `-windows-x86_64` for
most Windows PCs) and open it in Claude Desktop. The bundle holds `rustgis-cli` and starts
`rustgis-cli mcp --sample --folder <data folder>`: the agent works on the World Atlas sample, with
Project folder access in the **Data folder** you choose during setup. It adds data from files there
and exports to new files there, and can't overwrite a file, open a hidden one, or reach your other
files or the internet through RustGIS. Like any `rustgis-cli mcp`, it offers the agent the
[skills](user-guide/assistant.md#skills) you have turned on. For another access level, install
RustGIS and configure `rustgis-cli mcp` as above.

Then ask, for example:

- "Which 5 countries have the largest GDP? Show them on the map."
- "Buffer the cities by 200 km, colour the result by population and show me the map."
- "Load ~/data/parcels.geojson, label the parcels with their owner and export the map to
  parcels.png." (this reads and writes files, so it needs `--access full`, or `--folder` or
  `--access project` for files in that folder; see [What the agent may do](#what-the-agent-may-do))

### From the MCP Registry, in Docker

From the release after 0.11.0, RustGIS is listed in the
[MCP Registry](https://registry.modelcontextprotocol.io) as `io.github.opengeos/rustgis`, so
clients that browse the registry can install it without `rustgis-cli` on your machine. The listing runs the
[command line image](installation.md#the-command-line-in-docker) with
[Docker](https://docs.docker.com/get-docker/), and the client asks for one setting:

- **data_folder**: the folder of data RustGIS may use, as an absolute path without commas (Docker's
  `--mount` reads a comma as the start of another setting). It is mounted at `/data` in the container,
  so the agent opens `/data/parcels.geojson`, not the path on your machine. The container sees no
  other folder of yours.

The listing runs `rustgis-cli mcp --folder /data`, so the agent has
[Project folder access](#project-folder-without-a-project) in `/data`: it adds data from files
there and exports to new files there (on Linux, the container runs as user ID 1000, which needs
permission on the folder), and can't overwrite a file or use the internet.

The listing also names the release's [MCP bundles](#adding-it-to-an-agent), one per platform,
and the [`rustgis-mcp` package](#without-installing-rustgis), which clients run with `uvx`
`rustgis-mcp --sample --access <access_level>` (`ask` by default; `full` lets the agent read and
write any file you can and use the internet), for clients that install those instead of running
Docker.

The agent can still load the World Atlas sample on request. Set up by hand with Full access, so
the agent can also overwrite files in `/data` and use the internet, the server is:

```json
{
  "mcpServers": {
    "rustgis": {
      "command": "docker",
      "args": ["run", "-i", "--rm", "--mount", "type=bind,src=/absolute/path/to/data,dst=/data",
               "ghcr.io/opengeos/rustgis-cli", "mcp", "--access", "full"]
    }
  }
}
```

With `"--folder", "/data"` in place of `"--access", "full"`, it is the listing's server.

The container can't reach the desktop app: `--attach` needs the app's relay on this computer's
loopback address and its token file, and the container has neither. To work in the open app,
register the native `rustgis-cli mcp --attach` (below), or point the client at the app itself
with [MCP over HTTP](#mcp-over-http). The image also lacks the optional GDAL, DuckDB and
GeoLibre programs.

## Managing the open desktop app

By default each agent gets its own project in memory. To drive the project that is open in the
desktop app instead, open **Analyze › AI Assistant**, choose **Connect my agent**
on its first page or in the **AI** menu at the top of the conversation
(if a page to set up an AI opened, click **Back to choices** first)
and click **Let your Agents Control RustGIS**. The view is part of the AI Assistant
pane, so it's there while the
[AI Assistant extension](user-guide/assistant.md#turning-the-assistant-off) is on
(the MCP Relay command runs either way). The click starts
the relay and shows what an agent needs to connect: **Copy setup prompt**, a request to paste into
Claude Code or Codex, and under **Detailed instructions** the MCP server configuration and the
`claude mcp add` / `codex mcp add` commands. You need no model or API key set up in RustGIS for
this. The agent's own shell, files and web access follow that agent's permissions; RustGIS
controls only what it does through RustGIS.

The view also shows who is connected (the name each agent gives itself) and the last call an agent
made. Under **Not connecting?**, **Test RustGIS** runs the installed `rustgis-cli` and pings the open app on its active
relay port. It looks beside RustGIS, and on macOS it also checks `~/.local/bin` and the
standard Homebrew installation of `rustgis-cli`. See [Installation](installation.md) for the CLI.
A passed test confirms that RustGIS answers through the CLI. Give the copied configuration
to your agent to connect it. If it still can't connect, restart it or set it up again.

RustGIS remembers whether agents can connect and starts the relay with the app. The **MCP Relay**
command (Help menu, or Command Search with Ctrl+K) also starts the relay.
The relay is off until you let agents in or that command runs. While it runs, the status bar shows `MCP relay · n attached`,
where n is the number of authenticated agents. The connection test is excluded from that count.
For ten seconds after an attached agent runs a
tool, the label also names it (`MCP relay · 1 attached · layer.addSample`, in red when it failed);
hovering shows `Stop MCP relay` and the last call with its parameters, and clicking it stops the
relay. Agents attached through the relay are told, when they connect, that this is the project you
have open and that you watch the map change as they work.

**Connected agent access** applies to the relay and the file bridge. Choose **Ask**, **Project
folder**, or **Full access**. RustGIS starts at Project folder when no choice is saved and
remembers Ask or Project folder. Full access lasts until RustGIS closes or you turn agents off.
These are the same
[levels the built-in assistant uses](user-guide/assistant.md#access). At Full access, SQL,
protected files, file operations with unresolved paths and app settings still need approval.
When an operation needs approval, answer in the **Connected agent approval** window in RustGIS.
Existing attach commands with `--yes` still connect and the desktop setting sets what they can do.
Agent windows use their own level. An agent's own shell, files and web access follow that agent's permissions.

```sh
rustgis-cli mcp --attach                 # the open app on 127.0.0.1:8767
rustgis-cli mcp --attach 9000            # another port
rustgis-cli mcp --attach --timeout 300   # wait up to 5 minutes for each call (5 to 600 seconds)
```

The port is 8767 unless the `RUSTGIS_MCP_PORT` environment variable names another, for the app
and for `--attach` alike (a second copy of RustGIS, or a port another program holds). When the
app uses 8767, the copied configuration leaves the port out. If the agent's environment sets
`RUSTGIS_MCP_PORT` to another port, put `8767` immediately after `--attach` in its command or
arguments to connect to this app. When the port is taken, the relay's error names that variable.
A value that isn't a port number is also an error. While the relay runs, the app
publishes `endpoint.json` in the relay's private folder: `schema`, `host`, `port`, `url`, `pid`,
`started_at`, the app `version`, the `token_file` path (not the token), the `attach` command, and
once MCP over HTTP runs, its `http_url` and `http_token_file`.
Setup scripts can read it instead of hard-coding the port. It's removed when the relay stops. With
two copies of RustGIS on different ports it describes the one started last, and a crash can leave
it behind: check that its `pid` is still running before trusting it.

```json
{
  "mcpServers": {
    "rustgis-app": {
      "command": "rustgis-cli",
      "args": ["mcp", "--attach"]
    }
  }
}
```

Attached calls run on the open app's session through the same tools as the private server. `snapshot` additionally supports a real window capture with `mode: "screen"`.
If the map is not on screen, it falls back to an offscreen render and explains why in `note`.
The relay holds a screen request until the app has taken the picture, and runs nothing else
meanwhile. Direct `run_command` calls to `map.reloadTiles` and `map.repairTiles` validate local
PMTiles/MBTiles archives on the desktop's existing background-read worker after admission and,
when required, approval. Their replies and audit entries wait for the command to actually land;
later entries in the same JSON-RPC batch and later relay requests wait too. Cancelling, revoking
the caller or changing the original archive target prevents installation. The original agent
still owns the resulting undo step. Arbitrary `run` scripts and file-bridge scripts retain their
existing synchronous execution contract; this does not move their child commands to the worker.
Notebook cells, task steps and Script pane scripts validate reload and repair inline on the window
thread, without reload status or cancellation during validation.
The default raster style (`raster.setDefaultStyle`) is an app-wide setting and needs approval.
Replacing the open project also needs approval. Commands are recorded in your undo history as
`agent 1`, `agent 2`… with the relay run's identity. At every access level, an agent's
`edit.undo` and `edit.redo` work only on its own top step. They run on their own through
`run_command`, or as a one-line `run` script. You can still undo anything.

Undo ownership and the active layer are scoped to a token, not a client connection.
Ordinary `--attach` clients share the relay's token, so they share one agent identity and
active layer; local agents with separate grants are kept apart. Selecting a layer through
an agent (`layer.select`, or a command that makes a layer active) does not change your Layers
pane selection. Once that token has chosen a layer, commands that omit `layer` use it while
you select others; until then they use your current selection.

Every tool call an attached agent makes is written to an audit log, one JSON line per call in a
file per day (`2026-10-18.jsonl`) in the `mcp-audit` folder of the app-data folder
(`~/.local/share/rustgis/mcp-audit` on Linux, `~/Library/Application Support/RustGIS/mcp-audit` on
macOS, `%LOCALAPPDATA%\RustGIS\mcp-audit` on Windows). Each line holds `ts`, `source` (`mcp` for the relay and MCP over HTTP, `file` for the file
bridge),
`tool`, `command` or `script` when there is one, `args`, `success`, `duration_s` and `error`.
Passwords, keys and tokens in the arguments, a `run` script's lines included, are replaced before
they are written. On Linux and macOS the folder and files are readable by you only; on Windows they're protected by
your user profile's permissions. A batch's calls share the batch's
`duration_s` and are marked `"batch": true`. An error whose text mentions a credential (a token, a
password, a bearer…) is logged as withheld rather than risk keeping the credential. Log days older
than 30 days are pruned when a logged call creates a new day's file, not by a timer; older files
can remain while logging is idle. You can remove unwanted day files from this folder yourself.
Updating does not rewrite old logs. If an older log exposed a credential, rotate it with its
service before sharing the log.

### MCP over HTTP

While **Let your Agents Control RustGIS** is on, the app also serves MCP over HTTP ("Streamable
HTTP", stateless, JSON replies) on `http://127.0.0.1:8768/mcp`, beside the relay. The
`RUSTGIS_MCP_HTTP_PORT` environment variable names another port. Clients that speak HTTP connect
without `rustgis-cli`. Every request needs `Authorization: Bearer <token>`. The token is made once
and kept in `mcp-http.token` in the settings folder (readable by you only), so a client registered
with it keeps working across launches; delete the file to make a new one. Requests that name
another host, or that come from a web page (an `Origin` header), are refused before the token is
read. Calls go through the same queue, refusals and one-at-a-time rule as the relay's. HTTP clients count
as agents attached with the relay's own token: they share that agent's access, active layer and
name in the undo history, and the token lasts across launches where the relay's lasts one run.

`rustgis-cli mcp-register --client claude` registers it with Claude Code (`claude mcp add
--transport http rustgis-live http://127.0.0.1:8768/mcp --header "Authorization: Bearer …"`), and
**Detailed instructions** in the **Connect my agent** view copies that command. Without `--client` it prints the configuration for any
HTTP client. `--name` and `--port` change the registration's name and port. Either way the token
leaves its file: `claude mcp add` takes it as an argument (other users of the computer can see a
running program's arguments for the moment it runs), and the printed configuration shows it, so
keep it out of shared logs. Whoever holds the token can do, while agents are on, what an attached agent can, files and the
network included. If it leaks, stop the relay, delete `mcp-http.token`, and turn agents on again
to create and load a new token; each registered client then needs registering again. Deleting
the file alone does not revoke the token already loaded by a running listener. On Windows the
token file is protected by your user profile's permissions, not by a mode of its own.

Two extras are for programs rather than models (`rustgis.connect()` [in
Python](python.md#the-open-desktop-app) uses both). A `RustGIS-Timeout` header, 5 to 600 seconds,
sets how long the app may take to start the request and then to finish it, 60 without it. And
`"_meta": {"rustgis/program": true}` in the `params` of a `tools/call` request (beside `name` and
`arguments`) for `run_command` or `run_tool` gives its result whole, as `{"result", "notices",
"losses"}`, where a model's is cut to its budget; a result of more than 64 MB is left out, with
`tooLarge` in its place. For `view_map` it adds the `notices` and `losses` of drawing the picture as
`structuredContent`. A server that reads it lists `rustgis/program` among its `experimental`
capabilities. Neither changes what a call may do.

An agent the app starts itself gets a run-scoped token instead of the relay's own:
`rustgis-cli mcp --attach PORT --token-file FILE`. Each such grant carries its own file and network
permission, and the app revokes it when it's done with the agent; that closes its connections and
removes its file.

### The file bridge

For an agent that can't use MCP, or when the relay's port is taken, the app also runs scripts
written to a file. It's on while **Let your Agents Control RustGIS** is on, even if the relay
couldn't start: agents then stay on, and the status bar says only the file bridge is running.

1. Write a script to `bridge-command.txt` in the relay's private folder
   (`$XDG_RUNTIME_DIR/rustgis` on Linux, a `rustgis-mcp-<user>` folder in the temporary folder
   elsewhere). **Detailed instructions** in the **Connect my agent** view shows the full path. The script is in the `script.run` format:
   one `command-id {json}` per line, `#` for comments.
2. Once the file has stopped changing for half a second, RustGIS runs it on the open project. (To be
   sure a half-written script never runs, write it to another file in the folder and rename it to
   `bridge-command.txt`.) It runs as one undo step, with
   the same rules as the `run` tool: a refused or failing line stops it, and nothing it did to the
   project is kept. Files written by an earlier line stay written.
3. The outcome is written to `bridge-result.json` in the same folder: `{success, result, lines,
   layersAdded, notices, losses, error, duration_s, timestamp}`. The status bar says whether it worked.

Only one RustGIS at a time runs the bridge: a second copy's is refused while the first's runs
(it holds `bridge.lock`). The bridge runs a script each time the file changes. Whatever the file held when the bridge started
isn't run. While the bridge is on, `bridge-ready.json` there holds its `pid`, the two files' paths,
`started_at`, the app `version` and a `schema` number. The folder is readable by this user only,
like the relay's token. Scripts run through the bridge are written to the audit log (`source:
"file"`). They use **Connected agent access**. A script that needs approval waits in RustGIS
and is superseded if the command file changes. The bridge is named `file bridge` in your undo
history. A script's `edit.undo` (alone on its line) takes back only the bridge's own steps. It
also keeps its own active layer.

### Relay requirements

- **Off until asked.** Only `ui.mcpRelay` starts a listener: run directly, or by clicking **Let your
  Agents Control RustGIS** (also at launch, when it was left on). `ui.mcpRelay` with no parameters
  or with the same port reports the address it already listens on. A different explicit `port`
  is refused until the relay is stopped. `ui.mcpRelay {"stop": true}` stops it and is
  idempotent. The default port is 8767.
- **Loopback only.** `Relay::bind` refuses any non-loopback address before a socket is opened; the
  app's `ui.mcpRelay` binds 127.0.0.1.
- **Private token.** Each run draws 16 bytes from the operating system's random source,
  written as 32 hex characters. The token file is `{port}.token` in `$XDG_RUNTIME_DIR/rustgis`
  when that is an absolute folder, otherwise in a per-user folder under the system temporary
  folder. The folder must be owned by the current user and not accessible to others. The file
  must be a regular file owned by the current user, without group or other access. A file
  that is a symlink is refused. `rustgis-cli mcp --attach` reads it with `read_token(port)`.
  The token never appears on a command line. The file is removed when the relay stops.
- **App-granted access.** **Let your Agents Control RustGIS** starts the relay and file bridge.
  Each request using the desktop relay's own token follows **Connected agent access**. Any process
  running as the same user that can read that token uses the same level.
  Turning the setting off stops the relay and disconnects its clients, including a relay started
  manually. If the relay fails but the file bridge starts, the saved setting stays on and the
  app reports the relay error; if both fail, the setting is cleared.
- **Grants.** `Relay::grant(access)` writes a run-scoped token to `{port}-{run}-{n}.token` in the
  same private folder (`run` is random per relay run). A grant asked for after the relay stopped is
  refused. A connection that attaches with it gets the grant's permission. Dropping the grant
  removes the file, forgets the token and closes its connections. Stopping the relay removes every
  grant's file.
- **Attach first.** A connection's first non-empty line must be a `rustgis/attach` message
  carrying the token. It must arrive within 5 seconds, measured from connection, and be at most
  4096 bytes including its newline. The token is compared without early exit. A connection that fails
  this is closed. The desktop relay's own token uses **Connected agent access**. A local agent's
  token uses its run grant's **Agent access**. The legacy `access` flag applies only to
  relays embedded without an access level, where a repeat attach may change it.
- **Handshake and idle limits.** Attached clients that send nothing for 300 seconds are closed.
  `rustgis-cli mcp --attach` sends an empty line every 60 seconds, which the relay ignores, so a
  pause between calls doesn't end its connection. If the relay closes before a call is answered,
  or its reply is over 64 MiB or not UTF-8, the call (each call of a batch) gets error `-32003`;
  it isn't sent again. A reply write that takes longer than 10 seconds closes the connection.
- **Connection caps.** At most 16 open connections, and at most 4 that have not attached. A
  connection beyond either cap is dropped without a reply.
- **Queue cap.** Up to 64 ordinary messages wait for the app's frame; messages held for
  local-agent approval have a separate cap of 64. A request beyond either cap gets error
  `-32001` (`the app is busy; try again`) if it expects a reply.
- **Bounded request waits.** A request waits up to 60 seconds for the app to run it, or as long
  as the client's attach asks (`timeout_s`, 5 to 600 seconds; `--timeout` on the command line).
  If it is still pending then, it is cancelled and never runs; the client gets error `-32002`. If
  it is already running, the client waits one more interval of the same length. If the reply
  still has not come, the client gets error `-32003` (`its outcome is unknown`), and the command
  may still complete later.
- **Busy app.** When the app has drawn no frame for 10 seconds since a request was queued (a file
  dialog is open, a long tool is running, or the window is minimized or hidden and the system has
  stopped drawing it), the request is cancelled at once and the client gets
  error `-32004` saying RustGIS is busy (apart from the full queue's `-32001`). It never runs, and the connection stays open. An app that
  was only idle before the request isn't busy: the request wakes it. This comes before a long
  `timeout_s`: a stalled app answers after 10 seconds whatever the client's wait, and a client
  waiting less than 10 seconds gets `-32002` instead. A `timeout_s` outside 5 to 600 is clamped to
  that range, and one that isn't a number is ignored (the 60-second default).
- **Stop.** Stopping the relay, or dropping its last owner, closes the listener and every
  client, drops queued messages unrun, and removes the token file. A waiting request ends at
  once, checked every 25 milliseconds.
- **Wake.** A queued message or a change in the attached-client count wakes the UI thread so
  it draws a frame. A relay started before the first frame installs its wake on the first
  logic call after that frame exists.
- **Shared framing.** Each message is one JSON-RPC message per line. After attach, messages and
  replies are read with `read_message_max` at 64 MiB (`MAX_LINE`), the limit counting the newline.
  The attach line is read at most 4096 bytes including its newline (see Attach first). After an
  oversized line on a socket the relay sends a -32700 error and closes that connection. On standard
  input the reader skips the rest of the line and continues. IO errors name neither standard input
  nor a socket.

### Tests

These behavioral tests in `crates/assistant/src/relay.rs` check the requirements above:

- Loopback bind and command run: `relay_runs_a_command_on_the_target_session`
- Token required: `relay_drops_connections_without_the_token`
- Parse error after attach: `relay_returns_parse_error_after_attach_and_stays_usable`
- File commands need `--yes`: `relay_refuses_file_commands_without_yes`
- Separate active layers: `relay_keeps_the_agents_active_layer_apart_from_the_users`
- Agents undo only their own steps: `relay_agents_undo_only_their_own_steps`
- Agents of an earlier relay run aren't this run's: `relay_agents_of_another_run_cant_undo_earlier_steps`
- Busy app: `relay_says_the_app_is_busy_early`
- Client-chosen waits: `relay_waits_as_long_as_the_client_asks`
- Endpoint file and port variable: `relay_publishes_its_endpoint_and_names_the_port_variable`
- Full access, for the relay's own token only: `relay_full_access_lifts_the_refusals_for_its_own_token_only`
- Screen snapshots go to the app: `relay_hands_screen_snapshots_to_the_app`
- Snapshots without the screen: `relay_draws_snapshots_offscreen_without_the_screen`
- Saved snapshots need access: `relay_refuses_a_saved_snapshot_without_access`
- The agent's last call, for the status bar: `relay_records_the_agents_last_call`
- MCP over HTTP with the token: `relay::http::tests::http_clients_with_the_token_drive_the_session`
- HTTP refusals (no token, other host, web page, method, size): `relay::http::tests::http_refuses_requests_without_the_token_or_from_elsewhere`
- Stable, private HTTP token: `relay::http::tests::http_token_is_stable_and_private`
- Audit log: `relay_writes_each_call_to_the_audit_log`
- The open project stays the user's: `relay_keeps_project_commands_for_the_user`
- Timed-out command never runs: `relay_cancels_a_timed_out_command_so_it_never_runs`
- Stop cleanup: `relay_stop_closes_clients_and_removes_the_token`
- Last owner drop: `relay_last_owner_drop_closes_the_listener`
- Unauthenticated cap: `relay_caps_unauthenticated_connections`
- Oversized pre-attach line: `relay_refuses_an_oversized_unauthenticated_line`
- Token random and private: `relay_token_is_random_and_private`
- Client count and wake: `relay_counts_authenticated_clients_and_wakes_on_change`
- Stop ends a reply wait: `relay_stop_ends_a_reply_wait_and_the_command_never_runs`
- Running command reported as unknown: `relay_reports_a_running_command_past_its_wait_as_unknown`
- Handshake deadline: `relay_closes_a_trickling_handshake_at_its_deadline`
- App-granted access: `relay_app_lets_agents_use_files_without_yes`
- Grants are scoped and revocable: `relay_grants_are_scoped_and_revocable`


## Tools

| Tool | What it does |
| --- | --- |
| `list_layers` | The whole project in one call: path and unsaved changes, the view (centre, longitude/latitude extent, scale, projection), the active layer, layers in table-of-contents order (group, type, source, extent (rounded outwards to six decimals, so it still holds every coordinate), feature count (`extent` and the feature count are the whole table's; a layer with a definition query adds `shown`, the features it lets through, and `shownExtent`, their box (`null` when it lets none through), by the definition query alone (read with no map scale, time window or display filters), as Zoom to Layer frames; for a layer read in place `shown` counts the features loaded now and the entry adds `"shownOf": "loaded"`, and `shownExtent` is the source's whole extent), `heights` and `measures` (whether `"none"`, `"some"` or `"all"` of its features with a geometry have Z and M values; for a layer read in place, of those loaded, `null` when none are), selection, definition query, renderer, labels, fields, visibility, transparency), web tile layers, basemap, tables and layouts with their page size in millimetres and their map frames. `name_filter` keeps the layers and tables whose name holds it; `include_fields: false` leaves fields out |
| `view_map` | The map as a PNG image at the current view; `width` and `height` default to 1024 × 640, each clamped to 64–2048 pixels. A picture over 3.75 MiB (a satellite basemap near 2048 pixels) is drawn again smaller, and its caption gives the size drawn and the size asked. `layout` (a layout's name) draws its page instead, fitted to `width` (and `height` when given); `region` draws part of either at full detail: `[x, y, w, h]` in mm on a layout (up to 600 dpi), `[west, south, east, north]` in degrees on the map. What drawing it said (texts cut off, layers without their cast shadows) follows the caption |
| `snapshot` | The map as a PNG with JSON metadata: `mode`, `width`, `height`, `extent` (longitude/latitude), `center`, `scale`, `projection`, `render_settled`, `saved` and `note`, and, when a render drawn offscreen says something of what it drew, `notices` and `losses` (as `run_command` gives them). `mode: "screen"` captures the RustGIS window through the relay, once the map has finished drawing or after `wait_s` seconds (default 5, clamped to 0–30); `overlays: false` leaves out the map's controls, scale bar, north arrow and sketches. `mode: "render"` draws offscreen at `max_width` (default 1024, clamped to 64–2048 pixels); height follows the view's shape, with each side capped at 2048. It works while the window is hidden. `mode: "auto"` (default) takes the screen when the map is on it. Unavailable screen captures fall back to render. `save_path` also writes the PNG to a file, which needs file access |
| `search_commands` | Finds RustGIS commands by words (8 by default, `limit` up to 40) and says how many match. Each hit is brief: `id`, `label`, `keys` (the parameter keys, an optional one ending in `?`, cut at about 160 characters with `…`; empty when the help names none) and `changesProject`. A match in a command's id or label ranks above one only in its parameter help. `ids` (up to 5 command ids) gives those commands' full parameter help under `help`, with or instead of `query`; ids that name no command are listed under `unknown` |
| `run_command` | Runs a command by id with JSON parameters; each run that changes the project is one undo step. The result names the layers it added (`layersAdded`) and what the command said beside it (`notices`). A call with a parameter the command doesn't read is refused and changes nothing: `layer.moveDown doesn't read 'steps', so nothing was run; its parameters: …` lists the parameters it takes, so the agent can correct the call. A notice that reports lost data with a [loss code](user-guide/loss-codes.md) is also in `losses`, as `{code, kind, text, action}`, so an agent can match the code: for an `assumed.*` code it can ask instead of guessing. A loss that has no code yet is only in `notices`. When the list doesn't fit the output budget beside the result, it is shortened (each entry's `code` and `kind`, then one entry per code with its `count`, then the codes alone) and `lossesTrimmed` is `true`; with the tightest budgets `losses` is left out and only `lossesTrimmed` says so. A failed command's error ends with a `losses:` line of JSON: one entry per code with its `kind`, `action` and `count`, then the counts alone, then the codes alone, or `lossesTrimmed: true` |
| `run` | Runs several commands in one call, as one undo step (none when its lines only read the project, moved the view, exported, left a request, or ran a command that reports it changed nothing, such as a move to where the layers already are; a line that sets a value to the one it has still counts): a script in the `script.run` format (one `command-id {json}` per line, `#` comments). A failing line stops it, nothing it did to the project is kept, and the error names the line; files an earlier line wrote (an export) stay written. Answers `{success, result, lines, layersAdded, notices, losses, error, duration_s}`, where `result` is the last command's. Each line follows `run_command`'s rules, checked before any line runs |
| `search_tools` | Finds geoprocessing tools by words; each hit lists its parameters in brief (`params`: `input:layer distance:number=100 units?:Kilometers\|Meters…`, `?` when it may be left out, `=` its default) |
| `describe_tool` | A geoprocessing tool's parameters in full, with each one's help |
| `run_tool` | Runs a geoprocessing tool; its output is added to the map as a new layer (with `layersAdded`, `notices` and `losses` as for `run_command`), or to the project as a standalone table, which the result names (`table`) |
| `read_features` | A vector layer's or a standalone table's attribute rows: `layer` (name or id) or `table` (a standalone table's name or id; a `layer` name that no layer has reads the table of that name), optional `where`, `fields`, `order_by`, `descending` and `selected` (layers only); `limit` defaults to 20, capped at 200. `expressions` (a list of `{name, expression}` in the [expression language](user-guide/expressions.md), such as `area('km2')`) computes values without changing the project; they come back under `_computed`, and `order_by` takes an expression's name as well as a field's (empty values sort last). Returns the matching count and rows with `_row`, and a layer's `_lon` and `_lat` |
| `search_docs` | Searches this documentation and the enabled skills and returns the best matching sections |
| `read_doc` | Reads a documentation page or section as Markdown, or an enabled skill as page `skills/<name>`; `offset` (1-based line) and `limit` (default 2000 lines) page through long results using `next_offset` |

MCP exposes these twelve tools: the eleven shared with the [AI Assistant](user-guide/assistant.md),
plus `snapshot`. The assistant-only `delegate` and `load_skill` tools are
not exposed through MCP. Instead, enabled [skills](user-guide/assistant.md#skills) are offered
as MCP prompts (`prompts/list` and `prompts/get`) and as resources
(`rustgis://skills/<name>`), and `search_docs` and `read_doc` reach them too, for a client
with tools only. Every built-in documentation page is a
resource (`rustgis://docs/cli.md`, `rustgis://docs/user-guide/maps.md`…) that a client can attach
to a conversation. The server's instructions list the command namespaces with how many commands
each has, tell the model to run a command it knows and search for others, to give file paths in
full and to read skills with `read_doc`; they stay under 3,500 characters, since some clients cut
a server's instructions at 4,096. `list_layers`, `view_map`, `search_commands`, `run_command` and
`run` carry `_meta: {"anthropic/alwaysLoad": true}`, so a client that loads tool definitions only
when needed (Claude Code) loads these at the start; other clients ignore it.
A command's `path` (and `coverage` in `layout.publication`, `dir` in a QGIS or GeoLibre import) may be `~` or start with `~/`, the
home folder, or be relative: it is then read from the saved project's folder, and refused while
the project isn't saved. The access level is checked against the full path. Used as given, so
give them in full: other file parameters (a mosaic's `inputs`, a tool's `output`). Not paths to
resolve, and used as given: `sourcecoop.list`'s `path` (a prefix in the bucket),
`gp.setGeolibre`'s `path` (a program) and a plugin command's parameters.
For a script that does again what the agent did, `gp.historyScript` with a `path` writes the
geoprocessing history as a Python script for the [`rustgis` package](python.md), and
`gp.historyCode` writes one run as Python, a Script pane line or a `rustgis-cli` command. Writing
it is a file write, so the access level applies. A notebook (`notebook.open`, `notebook.editCell`,
`notebook.save`) holds code the agent writes itself. `project.sessionScript` returns every command
the session ran that changed the project or wrote a file, as Python or as `run` lines, from the
[session log](user-guide/workspace.md#session-log), and writes it to a file when given a `path`.
What the log no longer holds isn't in it, and a command it can't run as it ran (one that failed,
an undo in the `run` format) is a comment saying why. In the standalone server's own session it is
an ordinary file command; in the desktop app's it reads the user's log, so it asks at every level.
Without a `path`, its answer includes `{fileName, text, commands, comments}`. With a `path`, the
file holds the script and the answer is `{fileName, commands, comments, path}` without `text`, so a
large script is not copied into the tool result (in the browser nothing is written at `path`:
the command answers with a pending download, and the answer once it is delivered keeps `text`).
An agent that can't read files there leaves `path` out to get the script in the answer.
An agent's call (`run_command`, each line of `run`, `run_tool`) with a key the command or tool
doesn't read is refused before it runs, at every access level: run without that key, it could make
part of a change that then needs Undo, on the desktop in the user's own history. A `run` script with
such a line is refused before its first line runs, so an earlier line never writes a file or changes
the project. The command line, Python, plugins and scripts
the user runs still run without the key and say which it ignores. A failed call also
returns `structuredContent` with its `message` and, when they are known, its `code` (an
[error code](user-guide/error-codes.md)), its `subject` (`{"kind": "layer", "id": 3}`, the one layer
of the active map the call names) and its `outcome`: `unchanged` (the project is as it was, and the
command reaches nothing else) or `projectUnchanged` (the project is as it was; a file, service or
setting the command reaches may not be). For a `run` that fails as its
script runs it is the JSON of the answer, whose message is `error`, with the same parts in it. Without an `outcome`,
check the project state before retrying. Successful JSON tool results use the default
[tool-output budget](user-guide/assistant.md#tool-output-limits): an estimated 10,000 tokens
per result. Read large documentation results in sections or continue with `next_offset`.

## What the agent may do

The standalone stdio server starts at **Ask**. Choose a level with `--access ask`,
`--access project` or `--access full`. Start it with `--project path/to/atlas.rgis` to give
Project folder a saved project, or with `--folder DIR` for Project folder access in `DIR` without
one (see [Project folder without a project](#project-folder-without-a-project)). At Full access, adding a local file when RustGIS can list the
files its read opens in advance (a GeoTIFF with its `.aux.xml`, world file and `.prj`, a
Shapefile with its `.shx`, `.dbf`, `.prj` and `.cpg`, a CSV, a GeoJSON, a GeoPackage), and saving
to a new `.rgis`, or to the open project's own, run without approval, as in `rustgis-cli run`.
Those files include the QGIS style (`.qml`) Add Data reads beside the file; for the agent it
reads only the pictures embedded in that style, not those it names by file, which could be
anywhere (`"qgisStyle": false` leaves the style unread). Exporting a map or a layout
(`share.exportMap`, `layout.export`) runs without approval too when its layers are held in memory
or read in place from files on this computer, unless one of those files, or the file it writes, is
in RustGIS's own settings. One that draws a layer read in place from the web, tiles from a local
archive or a source whose files RustGIS can't list asks, as does a map export still waiting for the
opening view of a hidden tile layer. A save that would replace another
existing file asks. The standalone server can't ask for approval, so it returns an error
wherever the level still requires it. The error says what held the call back and what lets it
run. At Full access it names the file when RustGIS can identify it (not, for example, a raster
or Shapefile in a folder of more than 10,000 entries). It can start a new project or load the sample in its own
session at any level. Use the desktop relay to approve requests to replace the open desktop project.
An Import QGIS Style call by an MCP agent likewise reads only marker pictures embedded in a
style. A QGIS project import from an attached agent with an explicit full grant follows the same
rule. A marker whose picture this leaves unread is drawn as a circle and reported as
`dropped.style-picture`.
For `layer.addDataText` or `layer.addDataBytes`, a style supplied as `qgisStyleText` has no folder.
A picture it names by file is unread for every caller and is reported as
`dropped.marker-picture`; an embedded picture is read.

### Project folder without a project

`--folder DIR` gives the server Project folder access with `DIR` as the folder, by the same rules
as a saved project's folder at `--access project` (see
[the assistant's access levels](user-guide/assistant.md#access)). In `DIR` and the folders below
it, the agent adds data from CSV, TSV, text, Excel, GeoJSON, FlatGeobuf, GeoParquet, GeoPackage,
GPX, Shapefile and GeoTIFF files, and exports maps, features, tables and history scripts to new
files. A Shapefile's parts and a GeoTIFF's world file, `.aux.xml`, `.ovr` and `.prj` must be plain
files beside it too, and each is checked again as it is opened, also when a linked layer reads it
later. Anything else needs approval, which the standalone server can't ask for, so those calls
return an error: overwriting a file, hidden files and folders, links, other formats (a VRT, other
rasters), files elsewhere and the internet. Give the agent full paths inside `DIR`; the server names the folder in
its instructions.

- `DIR` must be a folder that exists, inside your home folder or beside it: not the home folder
  itself, one above it, a filesystem's root, or a hidden folder (or one inside one). `~` and
  relative paths are read as in your shell. Links on the way to `DIR` are resolved at the start to
  record the target folder and checked again on each file operation; while `DIR` is gone, no longer
  a folder, or a link leads elsewhere, files ask again.
- It sets the level, so it can't be combined with `--yes` or another `--access` (`--access project`
  is allowed), nor with `--attach`, where the desktop app's own setting holds.
- `--sample`, `--project` and `--data` open what they name as before, from anywhere. With
  `--project`, `DIR` takes the place of that project's folder, and stays the folder if the agent
  opens or saves another project.
- `--save` follows its usual rules and may name a file outside `DIR`.

The older standalone `--yes` option still works. It grants file, network and plugin access in a
private session with the same file and SQL checks as `--access full`, and keeps the original
restrictions on automation and app settings. Use `--access full` for new registrations. `ui.*`
commands that open panes and dialogs are unavailable to MCP tools.

Installed [plugins](plugins.md) load first, as with the other subcommands (`--no-plugins` skips
them). Notes such as "MCP server ready" go to standard error; standard output carries only the
protocol.


### Local-agent approvals

These rules govern requests authenticated with the run's token. Local agent programs run with
your operating-system account and their own tool permissions; a program allowed to read the main
relay token can use its native-client access described above.

Local agents launched from the chat pane or by the assistant get a run grant with the
**Agent access** level. A gated call waits in the agent's conversation for approval, including at Full access when the
operation still asks. The grant and the exact message identify what is approved.
Revoking the grant, stopping the relay or letting the approval expire cancels pending work.
The approval wait has a separate 15-minute bound. Other clients can keep working while it waits.

The displayed batch is frozen with its effective parameters, targets and runtime loads. If
those change while it waits, RustGIS refuses it and the agent must request it again. Delayed
downloads, tool results and screenshots retain the original grant, check it before starting
another stage and before landing, and can be completed only once by their owner.

Stopping the relay through its command or status-bar control also turns off its remembered
agent-control choice. Copyable setup commands are labelled for POSIX shells or PowerShell and
quote the executable path literally; use the matching shell.
