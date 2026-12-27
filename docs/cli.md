# Command Line

`rustgis-cli` runs RustGIS engine commands headlessly, using the same ids as the app.
Window and pane commands (`ui.*`) belong to the app and are not available in a private CLI session.

```sh
rustgis-cli commands                  # every command id with its parameters
rustgis-cli tools                     # geoprocessing tools
rustgis-cli info data.geojson         # project and layer summary as JSON
rustgis-cli render data.geojson map.png --basemap ocean --width 1600 --height 900
rustgis-cli render data.geojson map.png --tiles 'https://tile.openstreetmap.org/{z}/{x}/{y}.png'
rustgis-cli logo icon.png --size 256  # the app icon as a PNG
rustgis-cli plugins                   # installed plugins (also: browse, get, install, uninstall…)
rustgis-cli skills                    # the AI Assistant's skills (also: add, remove, enable, disable)
```

`commands` lists the engine commands and their JSON parameters; `tools` lists geoprocessing
tools and their parameters. See [Installation](installation.md) for the CLI packages, and
[The command line in Docker](installation.md#the-command-line-in-docker) for its image.

## Rendering

`render <data|project> <out.png>` opens a data file or saved project and exports its map.
It defaults to 1600 × 900 pixels at 96 DPI; `--width`, `--height` and `--dpi` change those.
A `--width` or `--height` outside 16 to 8000 points (pixels at 96 DPI; a higher `--dpi` draws more pixels) is moved to the nearest limit, and it says so.
A data file is zoomed to its full extent; a project keeps its saved view.
`--tiles` accepts an XYZ template, vector tiles or a MapLibre-style address.

`--worldview auto|default|CODE` chooses the disputed borders in the built-in countries and
world outline, for `render`, `run`, `ask` and `mcp`: the default borders, or a
[worldview](user-guide/maps.md#worldview)'s code, such as `chn`, `ind` or `usa`. A worldview
other than the default is downloaded once and kept in the cache folder; if the download fails,
a named one is an error. `auto` follows `RUSTGIS_WORLDVIEW`, else the system time zone and
locale (China's view in mainland China, falling back to the default borders with a warning when
it can't be downloaded). `--worldview-detail simplified|original` chooses how detailed: the
simplified borders (the default, about 250 KB) or Natural Earth's 1:10m ones (a 3 MB download),
which `--worldview default` also downloads. Given explicitly, it makes a failed download an
error even with `auto`. Nothing is downloaded by `ask`'s model and sign-in options, by `ask`
with no request unless it reads or saves a project (with `--account` and no request, not even
then), nor by `mcp --attach`.

`--threads N` sets the most threads one piece of work uses (1 to 1024, never more than the
cores), as [`gp.threads`](user-guide/analysis.md#analysis-workflows) sets it. With `mcp --attach` the
open app's own setting holds, so `--threads` is refused there. Without it, a run takes
the computer's cores, up to 16.

`--read-budget-mib N` caps the memory for complete chunked feature reads. The cap is given up to
three-quarters of the computer's memory less what RustGIS holds, and no more than is free; a
larger cap is lowered to that, with a note on standard error. Without the option, it chooses the
budget automatically.
`mcp --attach` uses the open app's setting and refuses this option.
See [Large files](user-guide/data.md#large-files).

An option that takes a value (`--save`, `--data`, `--cmd`, `--width` and the rest) and gets none, or
gets another option in its place, is refused with status 2 before anything runs, and so is a
`--width`, `--height` or `--dpi` of `render` that isn't a number above 0. A value that starts with
`--` is read as an option: put `./` in front of a file with such a name.
Give the value after a space: one joined with `=` (`--save=out.rgis`) is refused the same way,
except for `--threads=N`, `--read-budget-mib=N` and `--allow=KIND|CODE`, which work.

## Chaining commands

`run` starts with an empty project. `--sample` loads the World Atlas sample, `--project <path>`
opens a project, and repeatable `--data <path>` adds files, in that order. Repeat `--cmd` to run
commands in order; `--save <path>` saves the resulting project:

```sh
rustgis-cli run --sample \
  --cmd 'gp.run={"tool":"countPoints","params":{"polygons":"Countries","points":"Cities"}}' \
  --cmd 'layer.symbology={"layer":"Countries_Summarize","type":"graduated","field":"point_count"}' \
  --cmd 'bookmark.go={"name":"Europe"}' \
  --cmd 'share.exportMap={"path":"europe.png","dpi":192}' \
  --save atlas.rgis
```

The `--save` path is checked before anything runs: a folder (`out/`, and `out` too when that
folder is there, rather than `out.rgis` beside it), a file that isn't `.rgis` or a
folder that doesn't exist is refused before the first command, so no command's file is written for
a project that can't be saved. An existing `.rgis` file is saved over, so a script can run again
with the same `--save`.

A relative `path` in a command is read from the saved project's folder (`--project`); with no
saved project, from the folder you run `rustgis-cli` in, as `--project`, `--data` and `--save` are.
A `path` of `~`, `~/…` (or `~\…` on Windows) is in your home folder; `~alice/map.png` is used as
given. On Windows, `C:out.png` stays relative to drive C's working folder: give a full path.
Not paths to resolve, and used as given: `sourcecoop.list`'s `path` (a prefix in the bucket),
`gp.setGeolibre`'s `path` (a program) and a plugin command's parameters.

Each non-null command result goes to standard output as JSON. `--cmd 'id'` runs a command with
no parameters; otherwise use `--cmd 'id={json params}'`. What a command reports beside its result,
which the app shows in its status bar, goes to standard error.

Pass `--use-saved-secrets` to load the desktop app's saved connections and let
`connection.login` and project sources use their remembered database passwords, S3 keys and
web-service logins (Basic authentication or an API key in a header or query parameter).
It also lets `ask` use the API key the app remembers, only for the same provider and address
when the environment supplies no key, and the ChatGPT sign-in kept in the system keychain, and
lets files on NASA's Earthdata data servers use the Earthdata Login token the app remembers
(`earthdata.login` with `"remember": true` remembers one from here, too).
Command parameters and environment variables take precedence over saved secrets. Connection
changes aren't saved back to the desktop preferences. The flag applies to `run`, `ask`, `mcp`,
`render` and `info`; for example, `rustgis-cli run --use-saved-secrets --cmd connection.list`.
Without the flag, nothing reads the keychain or desktop preferences, including in CI. Reads are
lazy: a command that doesn't need a secret neither touches the keychain nor emits a keychain
warning. If the keychain is unavailable (a headless server or locked keyring, for example), the
run continues without that saved secret and warns once on standard error. An unreadable or
malformed preferences file produces a separate warning when opting in; missing preferences are
normal. On macOS, Keychain may ask once per item whether `rustgis-cli` may read it; **Always
Allow** stops that question for the executable and item.

Web-service logins are loaded only for the same connection ID, origin and login definition;
the flag never shares a login with another connection. `connection.login` keeps an entered
password or API key session-only unless `"remember": true` opts it into the OS store.
If saving fails, the session login still works and a warning says it was not remembered.
`connection.forgetLogin` deletes only the saved login, leaving the session login usable.
`connection.logout` retains the saved login but blocks automatic reuse for the rest of the
session until an explicit `connection.login`. See [Web-service logins](user-guide/data.md#web-service-logins)
for exact-origin matching and HTTP confirmation.

A GeoLens publish uses a saved connection with its remembered API key, and saves the project
that keeps the dataset's key ([Publishing to GeoLens](user-guide/sharing.md#publishing-to-geolens)).
The save after Analyze keeps the key even when Publish then fails and the run stops, so the next
run publishes to the same dataset:

```sh
rustgis-cli run --use-saved-secrets --project parcels.rgis \
  --cmd 'share.analyzeGeoLens={"layer":"parcels","connection":"GeoLens"}' \
  --cmd 'project.save' \
  --cmd 'share.publishGeoLens={"layer":"parcels","connection":"GeoLens"}' \
  --save parcels.rgis
```

With `"target":"webMap"` both commands take the whole map instead of a layer
([Publishing a whole map](user-guide/sharing.md#publishing-a-whole-map)):

```sh
rustgis-cli run --use-saved-secrets --project atlas.rgis \
  --cmd 'share.analyzeGeoLens={"target":"webMap","connection":"GeoLens"}' \
  --cmd 'project.save' \
  --cmd 'share.publishGeoLens={"target":"webMap","connection":"GeoLens"}' \
  --save atlas.rgis
```

An ArcGIS token is pasted with `connection.login {"id":"c1","token":"…"}`. A token made from a user
name and password (`connection.generateToken`) lands only when `connection.tokenStatus` asks, so it
suits a session that keeps asking, such as Python or the app, more than one `--cmd` per run.

Nothing waits on `run` the way a window does, so a long run takes the bounds the app's panes give
it on a thread: a trend over a data cube (`cube.trend`) may compare up to 20 billion pairs, ten
times what the Script pane allows, and a trend's or a summary's STAC search up to 10,000 items,
where the app takes 2,000. A trend or a summary over time (`cube.reduce`) prints its progress to
standard error (`cube.trend: 42%`; a line every tenth when standard error isn't a terminal).
`ask` and `mcp` keep the Script pane's bounds, as an assistant or an MCP client waits on them, and
so does Python. See [Trend analysis](user-guide/analysis.md).

Installed [plugins](plugins.md) load first (`--no-plugins` skips them), and `--plugin <file or
folder>` (repeatable) loads one more for this run only. Their commands and tools have ids like
`plugin:vector-toolkit/hexagon-grid`:

```sh
rustgis-cli run --sample --plugin vector-toolkit-0.1.0.rgplugin \
  --cmd 'gp.run={"tool":"plugin:vector-toolkit/hexagon-grid","params":{"input":"Countries","size":300}}' \
  --cmd 'share.exportMap={"path":"hexagons.png"}'
```

`plugins install` and `plugins get` also prepare a Python plugin's environment;
`plugins prepare <id>` prepares it on demand, reusing it if it is already ready.
`--registry <URL>` points `plugins browse` and `plugins get` at another registry.

Rasters work the same way:

```sh
rustgis-cli render dem.tif dem.png
rustgis-cli run --data dem.tif \
  --cmd 'raster.symbology={"type":"shadedRelief","ramp":"Terrain","zFactor":1.5}' \
  --cmd 'raster.info={}' \
  --cmd 'share.exportMap={"path":"relief.png","dpi":192}'
```

<figure markdown="span">
  ![A map of Europe exported by rustgis-cli](https://assets.rustgis.app/images/cli-export.webp)
  <figcaption>A map exported by <code>rustgis-cli</code>, with no window open.</figcaption>
</figure>

### Strict runs

Some notices that say a command lost data carry a loss code, such as `dropped.ring`, that stays
the same however their wording changes. `run --strict` stops after the first command that reports a
loss with a code that no `--allow` accepts, and exits with status 3, before the commands after it
and before `--save`. That command, including a failed one, has already run: a file it wrote, or the
project `--save` wrote when the save itself reported the loss, is already there. Standard error
lists each loss by code, with how many notices reported it (each notice says how much it lost)
and what to do about it. Other failures
still exit with status 1. The check runs after each top-level `--cmd`, and after each `--data` or
`--project` load and `--save`, so the steps inside one `script.run` or `model.run` aren't stopped
one by one: a script runs to its end, and the stop comes after it.

Repeat `--allow` to accept the losses a job expects, by kind (`dropped`, `changed`, `approximated`
or `assumed`) or by code:

```sh
rustgis-cli run --strict --allow dropped.ring --data storms.rss \
  --cmd 'share.exportMap={"path":"storms.png"}'
```

An `--allow` that names no kind or code is refused with status 2, as is `--allow` without
`--strict`. A code is never renamed or reused, so a job can match on it.

### Loss codes

Each code has an entry in [Data loss codes](user-guide/loss-codes.md): what it means, where it is
said and what to do about it. A strict run's message gives the address of each code's entry.

`rustgis-cli explain CODE` says what a code means and what to do, from the text built into
RustGIS, so it works offline; `rustgis-cli explain` lists every code:

```sh
rustgis-cli explain changed.rounded
```

Not every loss has a code yet: losses still reported without one don't stop a strict run.

### Ordinary error codes

Common command failures also have [error codes](user-guide/error-codes.md). The returned
message starts with `[CODE]` and retains the details, such as the missing layer's name.
The Messages pane explains coded errors and links to their guide entries. The same `explain`
command works offline:

```sh
rustgis-cli explain error.layer-not-found
```

Error codes describe failures, rather than losses in a successful result. `--allow` accepts
only loss codes; it cannot allow an ordinary error. Errors without codes keep their existing
messages. The first set covers unknown commands, missing layers and absent layer selections;
file, network and tool-specific failures are not yet coded.

## Asking the AI assistant

`ask` gives the [AI Assistant](user-guide/assistant.md) one request. It loads data like `run`,
then the model answers and acts on the project through commands; `--save` keeps the result. Its path
is checked before the model is asked, as `mcp` checks it: a new `.rgis` file, or
a project `--project` or `--data` opened:

```sh
export ANTHROPIC_API_KEY=…            # or OPENAI_API_KEY, GEMINI_API_KEY, OPENROUTER_API_KEY, …
rustgis-cli ask --sample "Which 5 countries have the largest GDP?"
rustgis-cli ask --sample "Buffer the cities by 200 km and label them" --save buffered.rgis
rustgis-cli ask --data parcels.geojson --provider ollama --model qwen3:8b "Summarise the fields"
rustgis-cli ask --sample --image reference.png "Style the countries like this map"
rustgis-cli ask --models --provider openai          # the provider's models
rustgis-cli ask --login                             # sign in with ChatGPT to use your ChatGPT plan
rustgis-cli ask --sample --provider chatgpt "Zoom to Tokyo"
```

Choose [Amazon Bedrock](user-guide/assistant.md#amazon-bedrock) explicitly.
Set `AWS_BEARER_TOKEN_BEDROCK` for a Bedrock key. Without a key, set
`RUSTGIS_BEDROCK_USE_AWS_CREDENTIALS=1` for environment or static profile
credentials, or `cli` for an AWS CLI profile such as SSO. Set `AWS_PROFILE`
to select a profile. These examples send billable requests in `us-east-1`.

```sh
AWS_REGION=us-east-1 rustgis-cli ask --sample --provider bedrock --model us.amazon.nova-lite-v1:0 "List the layers"
AWS_REGION=us-east-1 rustgis-cli ask --sample --provider bedrock-mantle --model openai.gpt-oss-20b "List the layers"
```

Use `rustgis-cli ask --provider bedrock --models` to list active text models
available on demand and their regional or global inference profile choices.
Pass the entire listed ID to `--model`. If profile listing fails or reaches
its limit, the CLI prints the available IDs to standard output and a warning
to standard error. You can still enter a known profile ID or ARN directly. See the
[Bedrock guide](user-guide/assistant.md#amazon-bedrock) for permissions,
map pictures and signed conversation history.

The provider is `--provider` (`anthropic`, `openai`, `chatgpt`, `gemini`, `openrouter`, `ollama`, `custom`, `requesty`, `trustedrouter`, `opper`, `mistral`, `ollama-cloud`, `bedrock`, `bedrock-mantle`),
else `RUSTGIS_ASSISTANT_PROVIDER`, else the first with a key in the environment (not Ollama Cloud,
which `OLLAMA_API_KEY` alone never selects), else the app's
saved provider when `--use-saved-secrets` is set, else Ollama. ChatGPT sign-in is used only when
that provider is selected. Account management and `--models` do not read saved API keys:
model listing uses environment API keys (or the selected ChatGPT sign-in), whereas a prompt
can use a remembered API key.
`--model` (or `RUSTGIS_ASSISTANT_MODEL`) and `--base-url` override the defaults. The answer goes to
standard output and each command the assistant ran to standard error. Commands that read or write
files or use the network are declined unless you pass `--yes`; plugin commands, scripts, tasks,
models and replacing the project are always declined here. `--trace log.txt` appends each request
and response body to a file. Headers and Bedrock's private reasoning fields are omitted or
redacted. The trace omits the whole content of a replayed assistant message
that carries Bedrock reasoning. The bodies can contain your data and prompts.
`--login` prints a browser sign-in URL so `--provider chatgpt` uses your ChatGPT
plan. `--another-account` starts a new registration, `--accounts` lists saved registrations,
`--account <client-id>` selects one, `--remove-account <client-id>` signs it out and forgets it,
and `--logout` signs out. Without `--use-saved-secrets`, the command line has no system keychain:
it uses a sign-in an earlier version saved in the settings folder, but not one the desktop app
keeps in the keychain, and its own sign-ins last for the command only. A later `--logout` or
`--remove-account` of such a sign-in clears it on this computer but can't end its session at
OpenAI (its token is gone); disconnect RustGIS in ChatGPT's settings for that. Without the flag,
those commands refuse an account whose token is in the keychain, and `--login` never replaces
such a sign-in. With `--use-saved-secrets`, the CLI uses, remembers, signs out and removes
keychain sign-ins as the app does. See
[Signing in with ChatGPT](user-guide/assistant.md#signing-in-with-chatgpt).

## Serving AI agents

`mcp` runs RustGIS as a Model Context Protocol server for agents such as Claude Code, Cursor and
VS Code, which then run commands, look at the map and search the documentation themselves:

```sh
claude mcp add rustgis -- rustgis-cli mcp --sample
```

The private server starts at Ask. Use `--access project` to use the saved project's folder,
`--folder DIR` for the same access in `DIR` without a saved project
([details](mcp.md#project-folder-without-a-project)), or `--access full` for Full access. The older `--yes` still works, with the file checks of
`--access full`. The server refuses actions that need interactive approval, and the error says
what held the call back and what lets it run.
See [What the agent may do](mcp.md#what-the-agent-may-do). It can start a new project or load the
sample in its own session at any level. Use `--save <path>` to save the project when the client
disconnects or stops the server (SIGTERM or SIGINT on Unix, Ctrl+C on Windows). A session started empty without input options saves only after a project change.
The path must be a new `.rgis` file, or a project `--project` or `--data` opened.

To use the already-open desktop project instead, enable its MCP Relay and register
`rustgis-cli mcp --attach`. Do not combine `--attach` with `--sample`, `--project`, `--data`, `--folder` or `--save`.
Attached commands follow the desktop app's **Connected agent access** setting. With
`--attach`, `--yes` applies only to legacy relays.

`mcp-register --client claude` registers the open desktop app's MCP over HTTP with Claude Code,
for when agents are turned on in the app. Without `--client`, it prints the configuration;
`--name` (default `rustgis-live`) and `--port` (default `RUSTGIS_MCP_HTTP_PORT`, else 8768)
change the entry:

```sh
rustgis-cli mcp-register --client claude
```

See [MCP Server](mcp.md).
