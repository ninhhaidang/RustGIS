# Plugins

Plugins add commands, geoprocessing tools and assistant skills to RustGIS. A plugin has a
`plugin.json` manifest and is packaged as a `.rgplugin` file. WebAssembly plugins run sandboxed
in the desktop app, on the command line and in the web app. [Process plugins](#process-plugins)
run a local program instead and need the desktop app or command line.
Parts of RustGIS itself that you can turn on or off without installing anything are
[extensions](user-guide/index.md#extensions).

Browse the [plugin catalog](https://plugins.rustgis.app/catalog/).
[opengeos/rustgis-plugins](https://github.com/opengeos/rustgis-plugins) holds the registry,
blocklist and [`rustgis-plugin` SDK](https://github.com/opengeos/rustgis-plugins/tree/main/sdk),
not plugin source. Plugin sources live in their own repositories; start one from the
[Rust WebAssembly](https://github.com/opengeos/rustgis-plugin-template),
[Rust process](https://github.com/opengeos/rustgis-rust-process-plugin-template) or
[Python process](https://github.com/opengeos/rustgis-python-plugin-template) template.

## Using plugins

Open **Plugins › Plugin Manager**. The **Plugins** tab also has **Install From File** and
**Browse Plugins** buttons.

- **Browse** lists the plugins in the registry, with search and a category filter. **Install**
  downloads the plugin, checks its SHA-256 and id against the registry entry, and shows what
  the plugin may do before it loads.
  Descriptions stay on one line; hover over one to read its full text and, for a withdrawn
  plugin, the withdrawal reason in a single tooltip.
- **Installed** lists your plugins: turn them on or off, update them, or uninstall them.
- **Settings** has **Install From File…** for a `.rgplugin` file; you can also drop the file on
  the window. It also sets the registry address (empty means the RustGIS registry). On the
  desktop, **Add Plugin Folder…** loads an unpacked plugin while you develop it.

A plugin's commands and tools appear on the **Plugins** tab, in a group named after the
plugin, or on the plugin's own tab if it has one. Its commands are also in command search, and
its tools are in the **Tools** pane under **Plugins ›**.

The desktop app keeps installed packages in `plugins/` in its data folder (overridden by
`$RUSTGIS_PLUGINS_DIR`) and loads them at startup. The web app remembers the
plugins you installed from the registry and downloads them again on your next visit. Packages
installed from files are remembered when they are at most 1.5 MiB; larger ones last for the
current session only. When one of them can't be loaded on a visit (you're offline, the download
is gone or has changed), the web app says so once and lists it on the **Installed** tab as *Not
loaded*, with why. **Retry** downloads a plugin from the registry again; **Remove** forgets it, so
the web app stops trying at start. A plugin that fails to load is never forgotten on its own.

The iOS app installs no plugins, from the registry or from a file, and doesn't fetch the
registry: Apple's App Review doesn't let an app download code that adds to what it does
(guideline 2.5.2), and a plugin is such code. The **Browse** tab says so, and so does any way of
installing one.

On the command line:

```sh
rustgis-cli plugins                          # installed plugins
rustgis-cli plugins browse                   # the registry
rustgis-cli plugins get vector-toolkit       # install from the registry
rustgis-cli plugins install my.rgplugin      # install a file (or a plugin folder)
rustgis-cli plugins disable vector-toolkit   # enable / disable / uninstall <id>

rustgis-cli run --sample \
  --cmd 'gp.run={"tool":"plugin:vector-toolkit/hexagon-grid","params":{"input":"Countries","size":300}}' \
  --cmd 'share.exportMap={"path":"hex.png"}'
rustgis-cli run --plugin ./dev-plugin/ --sample --cmd 'plugin:my-plugin/hello'   # load for one run
```

Use `--no-plugins` to skip loading installed plugins. `plugins browse` and `plugins get` accept
`--registry https://…/registry.json` for another registry.

## Safety

Plugins run in a sandbox: an interpreter (`wasmi`) with no access to files, the network, the
clock or anything else outside the module. A plugin reaches RustGIS only through the requests
described below, and RustGIS checks each one:

- Every plugin can **read the map**: its layers, their features and the view.
- With the **`edit`** permission, it can change the project. It can run commands that edit it and
  add layers. A plugin command that changes the project is one undo step, and it is rolled back
  if the command fails.
- With the **`files`** permission, it can run commands that read or write files the user names,
  and its tools can take a file the user picks (a [`file` parameter](#file-parameters)).
  SQL, database and Zarr commands require both `files` and `network`, since they can reach
  local files or remote servers.
- With the **`network`** permission, it can reach the web: read a small document from a web
  address ([`host.fetch`](#fetching-a-document)) and run the commands that fetch (adding data
  or services by their address). With `edit` too, it can add web tile layers (`map.addTiles`).
  The addresses are the plugin's choice and can carry what it read from the project, so this is
  a permission of its own. A command that would bring in a tile layer some other way (importing
  a map file) has it taken out again without `network`.
- No plugin may run the user's scripts, tasks or models, create or save models, install or
  locate other software, manage plugins or connections and logins, replace the project, or
  step through undo history. It cannot call another plugin's command or tool. It may run its
  own tools through `gp.run`, with the usual `edit` and file requirements.

A [process plugin](#process-plugins) is the exception: it is a program on your computer, not
sandboxed, and the install prompt says so.

Commands, tool schemas and deferred results stay bound to the exact enabled plugin load that
started them. Disabling, removing or reloading it prevents further stages and result application.
Development process programs remain unsandboxed; this load binding does not attest their
executable bytes or prevent a program from changing on disk.

The install prompt lists these permissions. Each call has a fuel budget (500 million
instructions for a command, 30 billion for a tool; see [Heavy work](#heavy-work)), so a plugin
stuck in a loop is stopped. Memory is capped at 512 MB, and requests and replies are
size-limited. A plugin that traps, panics or returns garbage produces an error message, never a
crash.

The registry is curated: plugins are reviewed before they are listed, and packages are
hash-pinned. A `blocklist.json` beside a registry withdraws a plugin (every version, or one
package). RustGIS checks it when you browse that registry. Desktop and command-line startup
apply the cached blocklist; the web app fetches it when restoring plugins.

## Writing a plugin

Start from the [Rust WebAssembly template](https://github.com/opengeos/rustgis-plugin-template),
or the [Rust](https://github.com/opengeos/rustgis-rust-process-plugin-template) or
[Python](https://github.com/opengeos/rustgis-python-plugin-template) template for a
[process plugin](#process-plugins), and read the
[official plugins](https://official-plugins.rustgis.app) for examples, such as
[Hello RustGIS](https://github.com/opengeos/rustgis-official-plugins/tree/main/plugins/hello).
A WebAssembly plugin uses the `rustgis-plugin` SDK crate:

```rust
use rustgis_plugin::{Kind, Request, ToolOutput, Value, geojson, host, json};

fn handle(req: Request) -> Result<Value, String> {
    match (req.kind, req.id.as_str()) {
        (Kind::Command, "layer-report") => {
            let n = host::layers()?.as_array().map_or(0, Vec::len);
            host::notify(&format!("{n} layers"));
            Ok(json!({"layers": n}))
        }
        (Kind::Tool, "bounding-boxes") => {
            let boxes: Vec<Value> = req.features("input")?.iter().filter_map(|f| {
                let b = geojson::bbox(&geojson::positions(&f["geometry"]))?;
                Some(geojson::feature(geojson::polygon(&[[b[0], b[1]], [b[2], b[1]], [b[2], b[3]], [b[0], b[3]]]), json!({})))
            }).collect();
            Ok(ToolOutput::new().layer("Boxes", geojson::collection(boxes)).into())
        }
        (_, other) => Err(format!("unknown '{other}'")),
    }
}

rustgis_plugin::export!(handle);
```

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

### `plugin.json`

```json
{
  "id": "hello-rustgis",
  "name": "Hello RustGIS",
  "version": "0.1.0",
  "description": "What it does, in a sentence or two.",
  "author": "You",
  "homepage": "https://github.com/you/your-plugin",
  "license": "MIT",
  "entry": "plugin.wasm",
  "abi": 1,
  "minRustgisVersion": "0.1.0",
  "permissions": ["edit"],
  "commands": [
    { "id": "layer-report", "label": "Layer\nReport", "help": "Shown on hover.", "icon": "stats", "params": "{}" }
  ],
  "tools": [
    {
      "id": "bounding-boxes", "name": "Bounding Boxes", "summary": "One line.", "toolbox": "Hello",
      "params": [
        { "name": "input", "label": "Input features", "kind": "vectorLayer", "required": true },
        { "name": "whole", "label": "One box for the whole layer", "kind": "bool", "default": false }
      ]
    }
  ],
  "i18n": { "de": { "Layer\nReport": "Ebenen-\nbericht" } }
}
```

- `id`: 1 to 64 lower-case letters, digits and hyphens, starting with a letter. Command and tool
  ids follow the same rules. Their full ids are `plugin:<id>/<command-or-tool>`; run commands
  directly and tools through `gp.run`.
- `runtime`: `wasm` (the default), `process` or `skills`. For WebAssembly plugins, `entry`
  defaults to `plugin.wasm` and must name a `.wasm` file relative to the manifest, using
  forward slashes with no `.` or `..` path segments. `abi` defaults to `1` and must equal `1`.
- `version` and optional `minRustgisVersion` are numeric versions such as `1.2.3` or `1.2`,
  optionally with a pre-release (`1.2.3-beta.1`) and build metadata (`+build.5`). Plugin
  versions follow [SemVer](https://semver.org/) precedence: a pre-release comes before its
  release, pre-releases compare identifier by identifier (`beta.2` before `beta.11` before
  `rc.1`), and build metadata is ignored. So **Update** is offered from `1.0.0-beta.1` to
  `1.0.0-beta.2` and to `1.0.0`, never to an equal or older version. `minRustgisVersion`
  compares only the numbers: RustGIS refuses a plugin that needs a newer RustGIS, and a
  RustGIS pre-release such as `0.7.0-rc.1` runs plugins that need `0.7.0`. Browse lists a
  registry release that needs a newer RustGIS as *Needs RustGIS 0.7.0*, without downloading it
  or offering it as an update.
- `permissions`: `edit`, `files` and `network` (see [Safety](#safety)); empty by default.
  Ask only for what you use.
- `commands[].params`: a string describing the command's parameters for scripts and agents,
  not a JSON object or a form definition; it defaults to `"{}"`.
- `tools[].toolbox`: where the tool sits in the **Tools** pane, under **Plugins**. Separate levels
  with ` › `: `1. Grid and isolines › Variograms` makes a **1. Grid and isolines** group with a
  **Variograms** group in it, up to eight levels counting **Plugins**. A tool with no toolbox sits
  in a group named after the plugin. Groups are sorted by their toolbox text as written in
  `plugin.json`, with spaces at either end of a level trimmed, in whatever order the tools come
  (a level shown translated, as command search shows it, still sorts by that text); empty levels
  are skipped. The order is by character code: ASCII capitals
  come before lowercase letters, and accented or other non-ASCII letters after both. Numbered
  groups sort as text, so write the numbers with leading zeros (`01.`, `02.`, … `10.`) to keep
  their order.
- `commands[].icon`: the name of one of RustGIS's own icons (`stats`, `zoom_full`, `bookmark`,
  `buffer`…), or a puzzle piece when it isn't one.
- `commands[].form` (optional) gives the command a dialog of its own: its ribbon button (tab
  entry, panel button, Command Search entry, shortcut) opens a window with these fields instead of
  running it, and **Run** runs the command with their values as its parameters, by their `name`s.
  Fields are declared like tool parameters (below), with `rasterLayer` and `table` added and
  `file` left out, except in `"mode": "save"` (a command that reads a file asks for it with host
  calls, behind the `files` permission; a process plugin's `folder` and file to write are
  [below](#folders-and-files-to-write)). A `table` offers the standalone tables (a CSV or a
  spreadsheet without coordinates comes in as one, not as a layer) after the layers a
  `vectorLayer` offers, and sends the name picked; a table named like a layer, which the name
  would find instead, isn't offered.
  `host.features` reads layers only. RustGIS versions before `table` refuse a plugin with one, so
  set `minRustgisVersion` to the first version with it. A `field` or `numericField` lists the
  fields of the nearest layer or table field above it, which must be a `vectorLayer`,
  `polygonLayer`, `pointLayer`, `lineLayer` or `table`, and required when the field is. A required layer
  starts at the active layer when it is of the kind, an optional one offers `—` to
  leave it out (a `choice` with a `default` counts as required and offers no `—`), and **Run**
  waits until the required fields are filled in. An optional number left empty, or an optional
  checkbox without a `default` never ticked, is left out of the parameters; a required checkbox is
  sent unticked as `false`. A text box sends what it holds once typed in, empty text too. A
  field's `default` must be of its kind (a number, or a number written as text, for `number`;
  `true` or `false` for `bool`; one of its choices for `choice`; text for the others), or the
  plugin is refused. The dialog shows what the command answers: its `report` text when it answers
  `{"report": "…"}`, or else the answer itself without its `panel` state (which the plugin's panel
  takes in), up to its first 64 KB, saying how much more there is. Its values are kept, for each
  dialog, until RustGIS closes. Scripts and agents run the command as before, with the parameters
  they give, so describe the form's parameters in `commands[].params` too. RustGIS versions before
  dialogs ignore `form` and run the command when its button is clicked, without these parameters:
  set `minRustgisVersion` to the first version with them, or have the command answer what it needs
  then.
- `"tabs": true` on a `choice` field of `commands[].form` draws it as a row of tabs at the top of
  the dialog instead of a drop-down, for a dialog that shows a few parts of something, such as an
  About window's authors, data sources and how to contribute. The field's label isn't shown (its
  `help` is each tab's hover text), and one tab is always selected: the one kept from the last
  opening, else the `default`, else the first choice. Clicking a tab, the selected one too, runs
  the command with the dialog's values and shows its answer, so such a dialog has no **Run**;
  while required fields are empty, a click only selects the tab and the dialog says what to fill
  in, and a tab clicked while a run is going runs once that run has answered. On opening, a
  dialog with tabs runs once when its required fields have values (a dialog without tabs runs
  only from **Run**), so give tabs only to a command that shows something, not one that changes
  the project or writes files. Set `"runOnOpen": false` on the command to wait for a tab click
  instead (older RustGIS versions ignore `runOnOpen` and still run on opening). A form has at most
  one field with tabs, and only a `choice` may have them; tool parameters can't, or the plugin is
  refused.
  RustGIS versions before tabs ignore the key and show the drop-down and **Run**.

  ```json
  {"id": "about", "label": "About", "form": [
    {"name": "part", "label": "Part", "kind": "choice", "tabs": true,
     "choices": ["Authors", "Data sources", "How to contribute"]}
  ]}
  ```
- `commands[].timeout`: seconds the command may run, from 1 to 86400; unset is 120. It holds on
  the command line, in Python and in scripts. The desktop app runs commands on its window's own
  thread, which can't draw or cancel until a command answers, so there a `timeout` over 120
  seconds isn't given: a process plugin's command still stops after 120 seconds and its error says
  so, and a WebAssembly command has no clock limit, only its instruction budget. A `timeout` of
  120 seconds or less holds there as elsewhere. Long work such as downloading a dataset belongs in a
  tool, which the desktop app runs in the background with progress and Cancel.
  A `timeout` doesn't raise a command's instruction budget (see [Heavy work](#heavy-work)).
- `commands[].login`: the sign-in the command's data needs, one RustGIS keeps for the user:
  `earthdata` (an Earthdata Login token), `copernicus` (a Copernicus Data Space sign-in) or
  `arcgis` (an ArcGIS session). On the plugin's tab, the command's button and menu row show a key
  over their icon: green while that sign-in is kept (an Earthdata token or an ArcGIS session that
  hasn't expired or renews itself, a sign-in remembered on this computer included), red and
  struck through while it is missing; the tooltip says which sign-in and where to give it. The
  command still runs either way, so it should still say what's missing. Any other value refuses
  the plugin; RustGIS versions before it ignore the field.
- Tool parameter `kind`s: `layer`, `vectorLayer`, `polygonLayer`, `pointLayer`, `lineLayer`, `field`,
  `numericField`, `number`, `text`, `choice` (with 1 to 64 `choices`), `bool`, `file` and, for
  a process plugin, `folder` (see [File parameters](#file-parameters)). Each has `name`, `label`,
  optional `help`, `required` (default `false`) and an optional JSON `default`. Parameter names
  start with a lower-case letter and may also contain upper-case letters and underscores after it.
  In the tool's form, a required layer parameter starts at the active layer, or, when that isn't of
  the kind it takes (a `vectorLayer`, `polygonLayer`, `pointLayer` or `lineLayer`), at the first layer that is
  (empty when none is); an optional one stays empty until it's picked (its picker offers `—` to
  leave it out again), or shows the layer its `default` names, which a run without one uses; its
  picker then offers no `—`, which would leave the parameter out and run with that layer too.
- A tool's layer parameter can take a `crs`: the coordinate system the tool is given its features
  in, read as `host.features` reads its `crs` (see [Tool inputs in a coordinate system](#tool-inputs-in-a-coordinate-system)).
- A tool's layer parameter can ask for its features' measures (`"measures": true`) and for what its
  heights are in (`"verticalCrs": true`; see [Measures and vertical systems](#measures-and-vertical-systems)).
- `panel` (optional) gives the plugin a pane of its own, with widgets bound to its commands. See
  [A panel](#a-panel).
- `i18n` translates the plugin's own text into the interface language, by language code (`de`,
  `zh-CN`…). See [Translations](#translations).
- `skills` (optional) lists skills for the AI Assistant that the package carries. See
  [Skills](#skills).

A manifest can declare at most 256 commands, 1,024 tools and 64 parameters per tool or command dialog.

A package is a zip archive, conventionally named `<id>-<version>.rgplugin`. It holds
`plugin.json` at its root or inside one top-level folder; `entry` is relative to that manifest.
Packages are at most 64 MiB with at most 4,096 entries, modules at most 48 MiB, and the manifest
at most 512 KiB.

### File parameters

A tool can read a file the user picks, such as a NetCDF model run, with a `file` parameter.
The plugin needs the `files` permission:

```json
{ "name": "model", "label": "Model output", "kind": "file", "required": true, "extensions": ["nc", "nc4"] }
```

- The Tools pane shows a path box with a **Browse** button. `extensions` filters the picker:
  at most 16 extensions, each 1 to 16 letters or digits without the dot. Leave it out for any file.
- On the desktop and the command line the value is a path, and RustGIS reads the file. In the
  web app, which has no paths, the user picks the file and its contents go with the run. A
  script can do the same with `{"name": "run.nc", "data": base64}`.
- The tool gets the file in the request's `files`, by parameter name, as
  `{"name": "run.nc", "data": base64}`. The parameter itself holds just the file name.
- Files are at most 64 MB. The Geoprocessing history keeps the file's name, not its contents.
- A process plugin, which can open files itself, can take the file's path instead with
  `"mode": "path"`. RustGIS then checks the file is there but doesn't read it, so the 64 MB
  limit doesn't apply. The parameter holds the file's full path (a relative one is made full, as
  the program runs in its own folder), and there is no `files` entry:

  ```json
  { "name": "input", "label": "Input LAS file", "kind": "file", "mode": "path", "required": true, "extensions": ["las", "laz"] }
  ```

  `mode` is `"contents"` (the default), `"path"` or `"save"` (below); a WebAssembly plugin
  can use only `contents`.
  RustGIS versions before `mode` read the file anyway, so set `minRustgisVersion` to the first
  version with it.
- RustGIS versions before file parameters refuse a plugin that has one, so set
  `minRustgisVersion` to the first version with them.

#### Folders and files to write

A process plugin's tool, or the dialog of one of its commands (`commands[].form`), can also ask
for a folder, or for a file it will write. Both need the `files` permission and hand the program
only the full path (a tool's request gets no `files` entry). A WebAssembly plugin can't declare
them. A command's dialog takes no other `file`: `mode` `path` and `contents` are for tools.

```json
{ "name": "models", "label": "Model folder", "kind": "folder", "required": true },
{ "name": "output", "label": "Output GeoPackage", "kind": "file", "mode": "save", "extensions": ["gpkg"], "default": "result.gpkg" }
```

- `"kind": "folder"` shows a **Browse** button that opens the folder picker. The folder must
  exist, whether the tool reads from it or writes into it.
- `"mode": "save"` shows a **Save As** button. The file needn't exist, but its folder must.
  A run is refused when the file is the open project, one a layer or table is read from or one
  another parameter hands the tool, and when two `save` parameters name one file. Two names
  that differ only in letter case are refused on every platform, as macOS and Windows take them
  as one file by default.
  A hard link is the file it links to on Linux and macOS; on Windows, RustGIS can't tell a hard
  link from another file, so one to a file RustGIS reads or another file to write isn't refused
  there.
  `extensions` filters the picker; RustGIS doesn't check a typed path against it. Here
  `default` is only the file name the picker starts with: a run that leaves the parameter empty
  gets no path.
- The Save As dialog asks before replacing a file, and cancelling it leaves the box as it was.
  A path typed in, or given on the command line or by a script, may name an existing file, which
  is passed as it is: whether to replace it is the plugin's decision.
- `gp.batch` doesn't run a tool with a `save` parameter: every item would write the same file.
- A tool tells its user which path it expects in `label` and `help`: the AI assistant and MCP
  clients see `file`, `folder` and `save` parameters alike, as paths.
- On the command line each is a plain path, as in
  `rustgis-cli run --plugin ./my-plugin --cmd 'gp.run={"tool":"plugin:my-plugin/convert","params":{"models":"models","output":"result.gpkg"}}'`.
  A relative path is made full from the working folder.
- A command's dialog shows the same **Browse** and **Save As** buttons. The command's `params`
  are the dialog's fields by `name`, so a script, the command line and the AI assistant give the
  path as text, and RustGIS makes it full from the working folder and refuses it as above, for the
  fields the dialog declares, before the program starts. A field left empty sends no parameter.
  Describe them in `commands[].params` too. Panel widgets have no such field.

  ```json
  { "id": "convert", "label": "Convert", "form": [
    { "name": "models", "label": "Model folder", "kind": "folder", "required": true },
    { "name": "output", "label": "Output GeoPackage", "kind": "file", "mode": "save", "extensions": ["gpkg"], "default": "result.gpkg" }
  ] }
  ```
- RustGIS versions before these refuse a plugin that declares one, so set `minRustgisVersion`
  to the first version with them.

### Translations

A plugin speaks the interface language through its `i18n` table: for each language code, its
English strings and their translations, written exactly as they appear in `plugin.json`
(`\n` included):

```json
"i18n": {
  "de": { "Bounding Boxes": "Begrenzungsrahmen", "Input features": "Eingabe-Features" },
  "zh-CN": { "Bounding Boxes": "边界框", "Input features": "输入要素" }
}
```

- It covers the plugin's name and description, command labels and help, tool names, summaries
  and toolboxes, parameter labels and `choice` values, the tab, group and menu labels, and the
  panel's title, help and widget labels. A string with no translation shows in English.
- Alongside English (`en`), RustGIS's interface languages are `de`, `es`, `fr`, `it`, `nl`,
  `pt`, `ru`, `tr`, `az`, `id`, `vi`, `fa`, `zh`, `zh-tw`, `ja`, `ko` and `ka`. A code with a
  region matches its language: `zh-CN` serves `zh`. Chinese matches only within its script: a
  plugin's `zh-TW` or `zh-Hant` text serves `zh-tw`, and a Traditional interface shows English
  rather than a plugin's Simplified text (and the other way round).
- The registry copies the name and description translations into `registry.json`, so the
  Plugin Manager lists plugins in the interface language before they are installed.
- Messages a plugin builds while it runs can follow the interface language too: every request
  carries its code as `lang`. In the SDK that is `req.lang`, and `req.tr` looks a message up in
  `i18n`.
- Up to 64 languages and 20,000 translated strings in all.

### A tab of its own

By default a plugin's commands and tools get a group on the **Plugins** tab. A plugin can have a
ribbon tab of its own instead. The tab sits at the end of the tab strip, and **Settings › Customize › Ribbon**
can hide it, or single groups of it, like any other. Declare it in `plugin.json`:

```json
"tab": {
  "label": "Explorer",
  "groups": [
    {
      "label": "Go To",
      "items": [
        {
          "menu": "Continent",
          "icon": "zoom_world",
          "help": "Go to a continent.",
          "layout": "small",
          "items": [
            "go-africa",
            { "menu": "Europe", "items": ["go-europe", "go-france"] }
          ]
        },
        "random-place"
      ]
    },
    {
      "label": "Inspect",
      "layout": "small",
      "items": [
        "layer-report",
        "tool:field-summary",
        { "menu": "More", "items": ["feature-report", "tool:statistics"] },
        { "menu": "Overview", "layout": "large", "items": ["map-report"] }
      ]
    }
  ]
}
```

- `items` lists the buttons. An item is a command id, `tool:<id>` (which opens that tool in the
  Tools pane), `panel` (which opens the plugin's [panel](#a-panel)), or a dropdown `menu` whose
  `items` may also contain nested menus.
- A group's `layout` is `"large"` by default: full-height ribbon buttons, as in existing
  manifests. Use `"layout": "small"` for compact controls, stacked three per column.
  A menu's optional `layout` overrides its ribbon trigger's size; when omitted (or `null`),
  it inherits the group's layout. Consecutive small controls share three-row columns,
  including small menu triggers in a large group. A large trigger starts a new column.
  Column widths follow the translated labels; manifests neither need nor support pixel widths.
  Layout affects ribbon triggers only: all entries and nested submenu triggers inside a
  popup remain standard menu rows, regardless of any nested `layout`.
  Popup labels stay on one line: line breaks in labels or their translations become spaces.
- A tab has 1 to 8 groups. A large group has 1 to 16 direct items; a small group has 1 to 48.
  Each menu has 1 to 32 direct items. Menus may nest up to 4 levels, counting the outer menu
  as level 1. Across the entire tab there may be at most 16,384 items, counting every
  command/tool/panel entry and every menu at every level. Every entry must name one of the
  plugin's own commands or tools, or its panel.
- The label is one line of 1 to 32 characters and can't be the name of one of RustGIS's tabs
  (Home, Data, Style, Analyze, Plugins…), including their older names. The `i18n` translations
  apply to the tab, group and menu labels too.

[Map Explorer](https://github.com/opengeos/rustgis-official-plugins/tree/main/plugins/map-explorer) is
an example.

### A panel

A plugin can have a panel: a pane on the right of the map with texts, checkboxes, sliders,
buttons, trees, forms, dropdowns, tab rows, date pickers, range sliders and picks on the map bound
to its commands. The user can move it to a window of its own with **Detach** (see
[A pane in a window of its own](user-guide/workspace.md#a-pane-in-a-window-of-its-own)); a plugin
needs nothing for that. Declare it in `plugin.json`:

```json
"panel": {
  "title": "Historical Imagery",
  "icon": "history",
  "help": "Step through the archived releases of World Imagery.",
  "state": "panel-state",
  "items": [
    { "kind": "text", "id": "selected", "label": "Selected release" },
    { "kind": "checkbox", "id": "local", "label": "Only versions with local changes", "command": "panel-state" },
    { "kind": "slider", "id": "release", "label": "Release timeline", "steps": true, "command": "go-to-release" },
    { "kind": "button", "command": "older" },
    { "kind": "button", "command": "newer" },
    { "kind": "text", "id": "metadata", "label": "Location metadata" }
  ]
}
```

- `title` is the pane's tab and the label of the button that opens it: one line of 1 to 48
  characters. RustGIS puts the button first in the plugin's group on the **Plugins** tab.
  On a tab of its own, put `panel` among a group's items. Command search lists the panel too.
  `icon` and `help` are for that button.
- `items` lists the widgets, top to bottom (1 to 32). Buttons that follow each other share a
  row. Each has an `id` (lower-case letters, digits and hyphens; a button's is its command's
  unless given), and `label` and `help` (on hover) where they apply:
    - `text`: a caption (`label`) over text the plugin sets (`text` is what it shows first).
    - `checkbox`: a box with a `label`, `default` `false` unless given.
    - `slider`: whole numbers from `min` to `max`, both within ±1,000,000,000 (both default
      to `0`; `default` is `min` unless given), with a caption, the value's label, and its two
      ends' labels. `steps: true` adds ‹ and › buttons that move it by one.
    - `button`: runs its `command`; its `label` is the command's unless given.
    - `choice`: a dropdown. Its `options` (`[{"id": "dswx-hls", "label": "DSWx-HLS"}]`, at most
      1,000, each `id` unique) come from `plugin.json` or the plugin; `default` is one of their
      ids. Its value is the chosen option's id, or `null`. An option whose id and label are
      those of one declared in `plugin.json` shows its label translated with its `i18n` (whether
      the declaration or the plugin's answer gave it); any other label is shown as the plugin
      words it. Only the first 1,000 options given are looked at.
    - `tabs`: a tab row, the same as a `choice` (its `options`, `default`, value and
      translation) drawn as a row of labels with the chosen one marked, wrapping onto more rows
      when the pane is narrow. Every option is in view and switching is one click, so keep it to
      a few options and use a `choice` for a long list. Clicking the chosen tab does nothing.
    - `date`: a box for a date written `YYYY-MM-DD`, with a calendar button beside it. `default`
      is a date. Its value is the date, or `null`. A date typed runs the command when it is
      confirmed (Enter, or leaving the box); one that isn't a real date is put back.
    - `range`: a slider with two handles, low and high, over whole numbers from `min` to `max`,
      as a slider's (with its `labels` and `steps`, which move both handles). Each handle also
      takes the focus and moves with the arrow keys. `default` is `[low, high]` (both ends unless
      given). Its value is `[low, high]`, low first.
    - `tree`: nodes the plugin gives (themes, their datasets, say), each branch opened or closed
      with its triangle or a double click. `search: true` adds a box above it that keeps the
      nodes whose label holds every word typed (case and accents aside), with the branches
      above them open; a branch found with nothing found below it opens to all its children.
    - `form`: a grid of fields the plugin gives, one per parameter, with a label and its widget.
      A field's `kind` is `text`, `number` (a whole number when `integer` is true), `checkbox`,
      `select` (one of `choices`) or `multi` (several of them). A field has an `id` (unique in
      the form), a `label`, and optionally `help`, `choices`, `default`, `required` (shown with
      `*`) and `integer`. A form holds at most 64 fields, a field id 64 characters and 256
      choices. A label wraps in a narrow column so the value box stays reachable: keep a long
      description in `help`, which shows on hover.
    - `pick`: a button that asks for a place on the map ([below](#picking-a-place-on-the-map)):
      a point, or with `"shape": "box"` a box. Its `label` is its command's unless given.
- A checkbox runs its `command` when it changes, a slider or a range when it is let go, or
  stepped (never while it is dragged, while the pane shows the label of the value it would take),
  a tree, a dropdown or a tab row when a node or an option is chosen, a form's text and number fields when
  they lose focus (so the plugin is not run on every keystroke), its other fields at once, a date
  when one is picked, and a pick when the place is picked. Without a `command`, a widget's value
  just goes with the plugin's next request.
- `state` (optional) is a command RustGIS runs each time the panel is opened, to answer its
  state.
- Every `command` reference, including `state`, must name one of the plugin's own commands.
  Widget ids are independent of command ids. A plugin with a panel can't have a command
  called `panel`.

A plugin keeps nothing between calls, so RustGIS keeps the panel's state. Every request of a
plugin with a panel carries the widgets' values, whatever ran the command (the panel, a ribbon
button, a script or the command line):

```json
"panel": { "values": { "local": false, "release": 196 }, "changed": ["release"] }
```

`values` has each checkbox (`true` or `false`), slider (a whole number), range (`[low, high]`),
tree, dropdown and tab row (the chosen node's or option's id, or `null`), date (`"YYYY-MM-DD"`, or `null`),
form (an object of its fields' values, by field id) and pick (the place picked last, or `null`),
and `changed` the ones this call set: the widget the user just moved. A widget's command is run
with `{"panel": {"release": 196}}` as its parameters, which sets the values before the call and is
taken out of the request's `params`, so a script or `rustgis-cli` can do the same:

```sh
rustgis-cli run --sample --cmd 'plugin:historical-imagery/go-to-release={"panel": {"release": 40}}'
```

Any command can answer the panel's new state, beside the rest of its answer:

```json
{
  "panel": {
    "values": { "release": 196 },
    "items": {
      "selected": { "text": "2025-12-18\nRelease 13192" },
      "release": { "min": 0, "max": 196, "labels": ["2014-02-20", "…", "2025-12-18"] },
      "newer": { "enabled": false },
      "metadata": { "text": "Source: Maxar (Vivid)\nResolution: 0.3 m" }
    }
  }
}
```

- An item can set `label` (`null` brings back the declared one), `enabled` and `visible`; a text
  its `text`; a slider or a range its `min`, `max` and `labels`, one per value from `min` (the
  numbers when there are none); a tree its `nodes`; a dropdown or a tab row its `options`; a form its `fields`.
  What an answer leaves out stays as it was. Fields belonging to another widget kind are ignored
  and reported: `text` outside a text widget, `min`/`max`/`labels` outside a slider or range,
  `nodes` outside a tree, `options` outside a dropdown or a tab row, and `fields` outside a form. Unknown item
  ids and field names are also ignored and reported. Unknown panel-answer keys are reported too;
  echoed `changed` request metadata is accepted.
- `"open": true` asks for the panel to be shown, as its ribbon button shows it, when the user ran
  the command from the ribbon, the menu bar, a shortcut, Command Search, a dialog's Run or a panel
  button, it succeeded, and it answered at once. The rest of the answer is taken first; then the
  panel's state command, if it declares one, runs as on opening, and what it answers for the same
  widgets wins. A panel already in view stays as it is, and `"open": false` closes nothing. Runs by
  scripts, the Assistant, MCP, tasks and the command line that answer at once don't open it. A
  command that waited for the web before answering opens nothing, whoever ran it, and a notice
  says so unless the panel is in view: a `host.fetch` whose answer isn't kept yet (in the browser;
  on the desktop, one asking for more than 2 MiB with `maxBytes`), a download it left to the app, a
  service or cube read. A value other than `true`, `false` or `null` is reported. `open` is new
  after RustGIS 0.11.0, which reports it as an unknown panel-answer key.
- A tree's `nodes` are `[{"id": "env", "label": "Environment", "count": 67, "children": [...]}]`:
  `id` is the value the node gives when chosen, unique in the tree; `label` defaults to the id;
  `count` (a whole number) shows at the right of the row. The nodes come before the values in an
  answer, so one can give a tree and choose a node of it; a chosen node no longer among them
  leaves nothing chosen.
- A form's `fields` are `[{"id": "method", "kind": "select", "label": "Method", "choices":
  ["fast", "careful"], "default": "fast", "required": true}]`. A value is kept by field id: a
  field the new form does not have is dropped and a new one takes its default, so switching a
  module cannot carry a stale value into a run.
- RustGIS checks the answer like any other: unknown ids and fields and values of the wrong type
  are ignored with a warning, a slider's or a range's value stays within its ends, a tree's among
  its nodes, a dropdown's among its options (a repeated or missing id is left out), a form's among
  its fields and their choices, and a date is a real date. Texts are clipped to 4,000 characters,
  labels to 200, and a slider has at most 2,000 labels of 80 characters. A tree holds at most
  20,000 nodes (a country's municipalities with the levels above them), 8 levels deep; a node
  without an id, or with one longer than 200 characters or taken already, is left out with its
  children. A tree given more nodes keeps the first 20,000, in the order given, depth first: the
  warning names the tree and how many nodes it was given, and the panel says so under the tree,
  where a search can't find what was left out. Keep larger lists (France's 34,900 communes) in
  parts the user chooses, a level at a time.
- Malformed panel, `items` or `values` objects, invalid numeric bounds and non-string node or
  option labels produce counted warnings. So do values clamped or reordered to fit a widget,
  choices cleared after options change, text cut to 4,000 characters, labels cut to 200,
  slider labels cut to 80 characters or 2,000 entries, and wrong-type applicable item fields.
  A malformed bound leaves that bound unchanged while a valid companion bound is applied.
  Warnings name the plugin and affected widgets or fields; clean input stays quiet. Diagnostic
  field and rejected-value names retain only ten samples of at most 200 characters, while counts
  include every field and value. Null entries in `items` mean no update; null values for
  selectable widgets still clear their selection. Control characters, line separators and bidi
  formatting controls in diagnostic names become spaces. A manifest's dropdown labels must already
  be strings of at most 200 characters without control characters. Option objects allow only `id`
  and an optional `label`; declarations requiring fields to be discarded or labels to be changed
  are refused with the affected fields in the error.
- A plugin words what it sets in the request's `lang`; RustGIS translates only what the
  manifest declares.
- A command that fails leaves the values as they were. The panel's state command is no undo
  step when it changes nothing in the project (it only reads the map); other commands keep
  theirs.
- RustGIS asks for the state only when the panel opens, and takes in what the plugin's own
  commands answer. It doesn't run the plugin when the map changes in other ways: undo, another
  plugin, a project opened. A state command that reads what it shows from the map (which
  release is on it) puts the panel right when it is opened again.
- The values are kept while RustGIS runs, not saved with the project.
- `plugin.panel {"id": "<plugin>"}` answers a panel's state (`values` and `items`; a tree cut at
  20,000 nodes has `"cut"`, how many it was given), and sets
  `values` or, with `"refresh": true`, runs the state command first. On the command line, which
  has no panes, the commands still run with the values given.
- RustGIS versions before panels ignore `panel` (and refuse a tab that names it): keep the
  commands usable from the ribbon too, or set `minRustgisVersion`. Versions before dropdowns,
  tab rows, dates and ranges refuse a panel that has one, so set `minRustgisVersion` to the first version
  with them.

#### A place-search field

To ask for a place or address, put a single text field in a form. This example shows how
to pass a query to the plugin. The plugin chooses how to look up the place.

Declare the form and its two commands in `plugin.json`.

```json
{
  "id": "place-search-example",
  "name": "Place Search Example",
  "version": "0.1.0",
  "description": "A place-search panel example.",
  "author": "Example",
  "runtime": "wasm",
  "entry": "plugin.wasm",
  "abi": 1,
  "permissions": [],
  "commands": [
    { "id": "panel-state", "label": "Place Search State", "params": "{}" },
    { "id": "find", "label": "Find Place", "params": "{}" }
  ],
  "panel": {
    "title": "Place Search",
    "state": "panel-state",
    "items": [
      { "kind": "form", "id": "search", "label": "Query", "command": "find" }
    ]
  }
}
```

RustGIS runs `panel-state` when the panel opens or a script requests a refresh with
`plugin.panel`. This example returns the field and an empty initial value. On refresh,
omit `values` to keep the user's query.

```json
{
  "panel": {
    "values": { "search": { "place": "" } },
    "items": {
      "search": {
        "fields": [
          { "id": "place", "kind": "text", "label": "Place or address", "default": "" }
        ]
      }
    }
  }
}
```

After the user types `Damrak 1, Amsterdam` and confirms it by pressing Enter or leaving the
field, `find` receives this part of the request if the text changed.

```json
{
  "panel": {
    "values": { "search": { "place": "Damrak 1, Amsterdam" } },
    "changed": ["search"]
  }
}
```

Read the query from `panel.values.search.place`. The `changed` list names the form
(`search`). Pressing Escape discards the draft. Typing alone sends nothing.

To clear the field, return `{"panel":{"values":{"search":{"place":""}}}}` from the command.
A script can also use
`plugin.panel={"id":"place-search-example","values":{"search":{"place":""}}}`
once the state command has supplied the field. Use an empty string to clear text.
RustGIS ignores `null` for a text field and reports it.

#### Picking a place on the map

A `pick` lets the user show the plugin a place: where to grow a training sample from, a
site to report on, an area to download.

```json
{ "kind": "pick", "id": "seed", "label": "Grow a Sample", "command": "grow" },
{ "kind": "pick", "id": "area", "label": "Download Inside a Box", "shape": "box", "command": "download" }
```

- Clicked, the pick waits for the map, and the map's hint and the status bar say what for. The
  next click on the map is the point (dragging still pans the map); for a box, the next box
  dragged on it. Esc, choosing another tool, clicking the pick again or closing the panel stops
  it waiting, with nothing run. A pick turns the Explore tool on.
- The place is the pick's value, and its `command` runs with it, as any widget's:

  ```json
  "panel": {
    "values": {
      "seed": { "lon": -42.8, "lat": -5.09, "x": -4764474.2, "y": -567363.0, "crs": "EPSG:3857" },
      "area": null
    },
    "changed": ["seed"]
  }
  ```

  A point has `lon` and `lat` in degrees (WGS 84; on another body's map, that body's) and `x` and
  `y` in the map's coordinate system, `crs`: its EPSG or ESRI code (`EPSG:3857` for Web Mercator
  and the globe), or the PROJ definition of another projection (`+proj=robin …`). A box has `bbox`,
  `[west, south, east, north]` in degrees (a `bbox` whose west longitude is greater than its east
  crosses the antimeridian), and `extent`, `[xmin, ymin, xmax, ymax]`, the surrounding box in the
  map's coordinates, with `crs`. A box across the antimeridian is measured through it on Web
  Mercator and the globe, unwrapped: its `xmax` goes past the world's edge (20037508.34 m). On a
  projection whose edge it crosses (Robinson's at 180°, for one) its two parts sit at the map's two
  sides, and `extent` is the box around both, as wide as the map. A plugin that needs boxes inside
  the world splits `bbox` at the antimeridian. A place on another body's map, or one the projection
  can't show, has only its degrees, and on Web Mercator and the globe one past ±85.05° of latitude
  has its map coordinates at that edge, each with a warning. On a local engineering drawing's map,
  which has no place on the globe, a pick has only `x` and `y` (or `extent`) in the drawing's
  metres, with `crs` `ENGINEERING`, and no degrees. A place keeps the map coordinates of
  the map it was picked on, which its `crs` names, until it is picked again.
- The pane shows the place picked last under the pick, and the map marks it (a box's outline)
  while the panel is open.
- A plugin can clear a pick, `"values": {"seed": null}`, but not pick a place itself: another
  place in its answer is refused with a warning, and the place the pick holds, given back (an
  answer with the whole panel), is kept quietly. A script gives the degrees, and RustGIS works
  out the rest from the active map: `x`, `y`, `extent` or `crs` given other than the map's are
  replaced, with a warning. A place it can't read (degrees out of range, a `bbox` that isn't
  four numbers, south above north) is not taken, and a field it doesn't know is left out, each
  with a warning:

  ```sh
  rustgis-cli run --sample --cmd 'plugin:my-plugin/grow={"panel": {"seed": {"lon": -42.8, "lat": -5.09}}}'
  ```

- It works the same in the desktop app and the web app. On the command line, which has no map
  to click, the command still runs with the place given.
- RustGIS versions before picks refuse a manifest with one (its kind is unknown to them), so
  set `minRustgisVersion` to the first version with picks.

### What a plugin can ask for

Inside a request, `host::call(op, params)` sends one of these to RustGIS:

| Request | Answer |
|---|---|
| `host.info` | `{rustgis, abi, plugin, permissions}`: version, ABI, plugin id and permissions |
| `host.layers` | `[{id, name, raster, visible, geometry, features, loaded, streamed, selected, active, extent, transparency, group, crs, verticalCrs, heights, measures, fields: [{name, type}]}]`, top first: `verticalCrs` is what a vector layer's heights are in, or `null` when it doesn't say; `heights` and `measures` say how many of a vector layer's features with a geometry have them, `"none"`, `"some"` or `"all"` (of the features `loaded` for a layer read in place, `null` when none are; `null` for a raster); `features` is the layer's size (for a layer read in place, `streamed: true`, its source's total, or `null` when the source can't say, whatever a definition query keeps; an estimate for a large PostGIS table, the planner's row count, and `null` for a FlatGeobuf whose header says 0), `loaded` the features held in memory now (a layer read in place holds only its last view); `crs` is the layer's own coordinate system, `"EPSG:32637"` (its WKT when it has no EPSG code, else its PROJ definition; `null` only for a raster not yet read), the one `share.exportLayer` keeps. A vector layer that carries no coordinate system is reported as `"EPSG:4326"`: RustGIS assumes WGS 84 for it, as it does everywhere, so that is a fallback, not a system the file declared; `extent` is `[west, south, east, north]` in longitude/latitude, rounded outwards to six decimals so it still holds every coordinate (`null` when empty, a raster not yet read, or a local engineering drawing, whose `crs` is `"ENGINEERING"`: it has no place on the globe), `transparency` the layer's own, 0 (opaque) to 100 (its groups' transparency applies on top), `group` the name of the group it is in or `null`. The web tile layers, groups, tables and layouts (with their page size) are in `info.project` |
| `host.features` `{layer, selected?, limit?, crs?, measures?, verticalCrs?}` | the layer's features as GeoJSON; each feature has its `row`, and its `properties` come sorted by name (`host.layers` lists the fields in the layer's order). A vertex's height, when it has one, is the third number of its position, here and in what `host.addLayer` takes. With `measures: true` and `verticalCrs: true` it gives the measures and what the heights are in too (see [Measures and vertical systems](#measures-and-vertical-systems)). With `crs` omitted, null or empty, coordinates retain the default longitude/latitude response without a `crs` member: WGS 84 for Earth layers, but the source body’s degrees for planetary layers. An explicit `"EPSG:4326"` (or `"4326"`), or `"layer"` resolving to WGS 84, also uses that response without a `crs` member. This preserves the existing numeric coordinates for planetary layers; it does not convert them to Earth’s WGS 84. Other `crs` values ask for: `"layer"` (the layer's own, as `host.layers` gives it: metres for a UTM layer), `"map"` (the map's projection; Web Mercator on the globe, ENGINEERING on a local engineering drawing's map) or an EPSG code (`"EPSG:32637"`, or `"32637"`; WKT and PROJ text are refused, so a plugin can't add coordinate systems to the session). A non-default answer then has a GeoJSON `crs` member (`{"type": "name", "properties": {"name": "EPSG:32637"}}`), which `host.addLayer` reads back. A layer in a local engineering system (a drawing in local metres, with no place on the globe) always answers in its own coordinates, with the member `{"type": "name", "properties": {"name": "ENGINEERING"}}` (`"crs": "engineering"` asks for it), and any other `crs` is refused for it; `host.addLayer` reads that member as a local engineering drawing, which goes in a map of its own, and a plugin tool is given such a layer the same way; a tool's result in such a run that names no system is read in the drawing's metres, which is said (`assumed.engineering-crs`), and one naming a georeferenced system is refused. A `crs` that is unknown, not text (except null), an unsupported form, has no EPSG code (a layer or map in a custom system), is geocentric, belongs to another body than the layer, or can't hold a feature (outside its area, or beyond Web Mercator's latitude of 85.05°) is an error starting with `crs:` (naming the feature count where it applies); nothing is dropped silently or moved. The request runs on the calling thread (the window's, in the app) like every host request |
| `host.view` | `{center: [lon, lat], scale, projection, bearing, pitch}` (bearing and pitch in degrees, 0 for a flat north-up map; `center` is `null` on a local engineering drawing's map, `projection` `"engineering"`) |
| `host.notify` `{text, error?}` | shows a message in the status bar |
| `host.addLayer` `{name, geojson}` | adds a layer (`edit`), with its features' `measures` and the collection's `verticalCrs` when it has them (see [Measures and vertical systems](#measures-and-vertical-systems)) |
| `host.fetch` `{url, json?, maxBytes?, range?, tail?, encoding?, method?, body?, contentType?, wait?}` | `{url, text, json?}`, or `{url, bytes}` with `encoding: "base64"`: the document at a web address, a byte range of it, or the answer to a POST; `json: false` leaves out `json` (`network`; see [Fetching a document](#fetching-a-document)) |
| `host.settings` | the plugin's saved settings as an object, `{}` when it has none (commands only, no permission; see [Remembering settings](#remembering-settings)) |
| `host.setSettings` `{values}` | merges `values` into the saved settings and answers the whole object; a `null` value removes its key (commands only, no permission; see [Remembering settings](#remembering-settings)) |
| `map.addTiles` `{url, kind?, name?, attribution?, maxZoom?, overlay?, replace?, blend?, …}` | adds a tile layer (`edit` and `network`); accepts the built-in command's parameters |
| any command id (`layer.zoomTo`, `select.byAttributes`, `layer.symbology`…) | what the command returns, within the plugin's permissions |

In the apps a plugin's command (from the ribbon, command search or a panel's widget; not its
panel's state command) doesn't wait for a download, so where `layer.addUrl` has to download a file
whole it answers `{"pending": true, "url": …}`: RustGIS downloads the data off the
frame, saying so in the status bar, and adds the layer when it lands (its own undo step), as
**Home › Add › Add Data › From URL** does. On the desktop that goes for reading a GeoTIFF's,
FlatGeobuf's or GeoParquet's header too; in the web app a PMTiles archive, a cloud-optimised
GeoTIFF or a FlatGeobuf or GeoParquet whose header was fetched already is added at once. A window
of a cloud-optimised GeoTIFF (`"bbox"`) is read and added the same way. Up to 16
downloads wait at a time: a request past 16 fails, and if the command then fails too, none of its
downloads start. Run by
`rustgis-cli`, a script or a task, the command waits and answers what was added.

The command then runs again, as for a [fetch](#fetching-a-document): RustGIS undoes what the call
did to the project and, once every download it left has been added (or failed), runs it again with
the same parameters. In that run the same `layer.addUrl` call answers what adding the download
answered (`{"layer", …}`, or its error) and adds nothing, so the command goes on with the layer:
clips it, renames it or styles it. Everything the command did before the call runs again as well,
and only what it did to the project is undone: keep side effects outside the project (files
written, services called) after the call, or make them safe to repeat. The added layer stays its
own undo step, and what the command
does with it is another. So a command can be written as if `layer.addUrl` waited:

```rust
let added = host::call("layer.addUrl", json!({"url": url, "name": "Rivers"}))?;
if added.get("pending").is_some() {
    return Ok(json!({}));           // runs again once the layer is in
}
host::call("gp.run", json!({"tool": "clip", "params": {"input": "Rivers", "clip": "Area"}}))?;
```

A call asked again while its download is under way (the button clicked twice) waits for that
download, not another. A command runs again at most 64 times, and a download not added within 10
minutes runs it again with an error.

`service.add` does the same on the desktop: it reads the service's documents off the frame,
answering `{"pending": true, "url": …}`, and leaves a feature layer or a coverage to download as
`layer.addUrl` does, so the same call answers what adding it answered once the command runs again
(a feature layer's with `"area"`, when asked for over one). The command may run several times on
the way, once for each document at most, and a map layer is added by the run that has them. Up to
16 documents are read at a time, and asking for more fails. In the web app
`service.add` still refuses to download.

`overture.add` does the same on the desktop when it adds an area's files: each GeoParquet file is
left to download as `layer.addUrl` does, and while any is under way it answers `{"pending": true,
"files": n, "layers": [...]}` (the layers already in; none on the first run), so the command can
return and runs again once they are added, when `overture.add` answers the ids of the layers it
added. Where it adds the files in the same run (the command line, the assistant) it adds all of an
area's files or none. When they are left to download, a file that fails stops the command with an
error that says how many landed before it. Those stay, each its own undo step.
It also fetches the catalog on each run, which waits with the window held.

`cube.reduce` and `cube.trend` over a STAC collection (`"collection"`, or a catalogue's `"cube"`
entry of one) do the same. On the desktop the call checks its parameters and searches the
collection, with the window held as before, then answers `{"pending": true}` and leaves the slices
to read on a thread of their own. In the web app, which has no thread to wait on, the call checks
its parameters and answers `{"pending": true}` at once: the collection's search and its slices are
read once the call is kept, each as its request answers, so the page keeps working meanwhile. The
status bar names the command, with the read's progress and a Cancel; in the web app the progress
starts once the search has found the cube's files. Once the read has landed the command runs again, and the same call, with the same
parameters, adds the layers at once and answers them as it would have (`{"layers", "dates"}`):
they are part of the command's own undo step. Cancelled, or failed, the read is that call's error.
Several in one call are read one after another (in the web app too), and the command runs again once all have landed;
up to 4 wait at a time, read or landed, and asking for more fails. Their layers are made as the
read ends and held in memory until the command has run again, which adds those same layers. On
the desktop a read that would hold more than the memory there is room for is refused, saying to
take a smaller area or a coarser cell size. The web app can't tell how much memory there is. There
each read is held to its command's own limits: a summary's outputs to 8 million values and a
trend's pairs of dates to 50 million, refused once its cube is found, before its slices are read;
and a categorical summary's classes, met as each slice is placed, to 8 million cells × classes for
frequency and 16 million for the others. Past one, the read fails, saying to take a smaller area,
a coarser cell size or fewer dates. In the web app each of the read's requests (a search page, a
file's header or window) is also given up when nothing comes in for 30 seconds (for the answer of
NASA's Harmony, which makes its file first, 3 minutes), and held to 5 minutes in all from when it is sent, however steadily its answer comes in: the reads take one turn
there, and a server that answers slowly would otherwise hold every other summary back. Past
either, the read fails, naming the file and the limit, keeps nothing of what came in, and the next
summary starts. The summaries read or landed are also held together to 512 MB,
each counted at the most its command can make (a trend's four outputs at its cap count for about
254 MB, a summary's for 61 MB): a call that would take them past it is refused, saying to run the
plugin commands waiting for their summaries first, which adds their layers and lets them go. A project opened meanwhile stops the reads of the one before. A cube of layers, bands or a Zarr store is read in the call, as before, and
`rustgis-cli`, a script or a task waits for the read. In the web app a call made directly (Command
Search, a script, the assistant) answers `{"pending": true, "summary": n}` instead and its layers
are added once read ([In the web app](user-guide/analysis.md#trend-analysis)); those reads take
their turns with the plugins' and count toward the same limits of 4 and 512 MB.

`gp.run` of a GeoLibre tool is left to the app the same way in the web app, including its phone
layout, where the tools run in the page and answer on a later turn (#3890). The call checks the
tool's parameters and stages its inputs as the Tools pane does, then answers `{"pending": true}`
(and the command's answer names the tool in `"running"`). Once the call is kept the tool runs, the
status bar naming it and the command, with a Cancel, and its result is added when it ends, with its
own undo step and history entry, as a Tools pane run's is. The command then runs again, and the
same call, with the same parameters, answers what that run answered (`{"layers"}`), or its error.
A cancelled run is that call's error; a run the page has already started still finishes, its
result isn't added, and the next run starts after it. Several in one call run one after another:
the first is started, and a later one answers `{"pending": true}` and starts when the command runs
again. Until the user has loaded the GeoLibre tools in the Tools pane (the web app loads them again
on later visits once they have), no GeoLibre tool is listed and a call naming one by its `geolibre:`
id fails at once, saying to load them first (display names can only be resolved once the tool list
is loaded): the call never loads the tool list itself. Once the list is loaded, the runner's
code is fetched on the first run, which may be the plugin's. Inputs created earlier in the same
plugin command are refused before staging because suspending the command rolls them back; add
them in a separate command first. Up to 8 GeoLibre runs wait at a time, the Tools pane's included:
past that a plugin's call fails, while a Tools pane run drops the oldest waiting run, whose command
then fails saying so. A run whose copied inputs would go past 512 MB together with the copied inputs
that count toward the limit is refused. A replaced queued run's copied inputs do not count, and when
no other run's copied inputs count, the new run starts at any size: a smaller input may fit, and when
counted inputs already hold 512 MB or more only their end helps. On the desktop the call runs the tool
while it waits, as before.

While a command waits the window answers, so the user can work and the project can change. The
status bar says the command is running, and asking for it again with the same parameters does
nothing. A run again sees the view the command first ran with, and the window's size then, unless
it moves the view itself; the layers, the selection and the rest are as they are by then. With
another map shown by then, or another project open, it isn't run again: it stops with an error. A failed answer is given once a run, in
the order it came, so a call made again after it is a new try. Because everything before the call
runs again, a command replacing a layer removes the old one after the call: removed before it, the
run again finds its new layer gone, and says so. With the old name still in use the new layer came
in as `Name (2)`, so rename it once the old one is gone.

Other commands that wait for a server (`service.layers`, say) still wait with the window held;
a plugin's `host.fetch` in a command the desktop app runs doesn't when it asks not to (below). A command the user starts from the ribbon, command search or a panel first shows
"Running …" in the status bar with a busy cursor, and clicks made during a long run are dropped,
so they don't run it again.

`rustgis-cli commands` lists every command id and its parameters.

#### Fetching a document

`host.fetch {"url": "https://…"}` reads a small text document, such as a web API's JSON
answer, with a GET request (or part of a file, or its octets: see
[below](#a-larger-answer-a-byte-range-binary-octets); or with a POST: see
[Sending a request body](#sending-a-request-body-post)). It needs the `network` permission. The answer is
`{"url", "text", "json"?}`: `url` is the address fetched, `text` the document, and `json` the
document parsed when it is a JSON object or array.

`"json": false` leaves `json` out of the answer: `{"url", "text"}`. A plugin that only passes
`text` on, to `service.layers` or `catalog.search` say, or parses it in its own way, then
doesn't spend its fuel reading a parsed copy of a large document it never uses. Without
`json`, or with `"json": true`, the answer is as above. Any
other value is an error. Each address is kept once for both: a call with `"json": false` and
one without answer from the same kept document. `json` is new in RustGIS 0.7.0: earlier
versions ignore it and answer `json` anyway, so set `minRustgisVersion` to `0.7.0` for a plugin
that needs it left out.

- Only `http://` and `https://` addresses on the internet: not this computer, the local network
  or cloud metadata addresses, and no redirect may lead there or from `https` to `http`. Names
  are checked as written and again where they resolve, on every redirect too, so a name that
  resolves to this computer or the local network is refused on the desktop and the command line
  (in the web app, the browser decides what it may reach). Requests carry no credentials, on
  every redirect too: no S3 connection's signature, no service login, and no Earthdata, Copernicus
  Data Space or ArcGIS sign-in's token. In the web app they send no cookies. They carry no headers
  of the plugin's. On the desktop and the command line they never go through a proxy
  (`HTTPS_PROXY` and the like are ignored), since a proxy would reach addresses RustGIS can't
  check.
- At most 2 MiB (2,097,152 bytes) unless the call asks for more (see below), in UTF-8 (a byte-order
  mark is dropped). An answer that isn't a success (404,
  500…) is an error that names the address (its keys and query left out) and then says
  `http status: <status>` on the desktop and the command line, with `: ` and the start of the server's
  answer when it said something (at most 200 characters of plain text; an HTML page gives its title;
  braces, brackets, angle brackets and parentheses are left out), then the wait it asked for, if any
  (`(retry after 30 s)`). The answer is left out when it repeats an address's user, password or secret
  query value. In the web app the browser hides the answer: the error ends in `HTTP <status>` only.
- Answers are kept for 10 minutes (up to 256 documents and 16 MiB in all, besides those fetched
  with more than 2 MiB, below) while RustGIS runs,
  so asking for the same address again costs nothing (a POST's are not: see
  [below](#sending-a-request-body-post)). Each plugin has answers of its own: one
  never reads what another fetched. Errors are kept for 30 seconds,
  so every command waiting for an address sees its error; after that it is fetched again (a POST's
  error is kept longer, for its own command: see below).
- On the desktop and the command line the request waits for the answer: at most 20 seconds for
  one, and 60 seconds for all the fetches of one plugin call. A call makes at most 64 fetches. In
  a command the desktop app runs (from its button or menu), one that asks for more than 2 MiB
  (`maxBytes`, below) answers as in the web app, next, instead (still within 20 seconds). So does
  a smaller one given `"wait": false`, while what the call leaves pending fits what is kept for
  its next run (8 fetches, and about 4 at the default 2 MiB limit); past that it waits, as
  without it. A plugin that handles `pending` (as it must for the web app) can pass it so its
  fetches don't hold the window. `wait` changes nothing in the web app, where nothing waits, nor
  on the command line. A panel's state command still waits.
- In the web app nothing may wait. A fetch that isn't kept yet answers
  `{"pending": true, "url"}` and starts in the background. The command should then return
  straight away, before doing anything outside the project (writing a file): RustGIS undoes
  what the call did to the project (its error notices stay, and the next run doesn't repeat them;
  anything done outside the project stays too), and runs the command
  again with the same parameters once every pending answer has landed (up to 8 per call), when
  `host.fetch` answers from what was kept. A command that walks a chain of documents, each
  address taken from the one before, runs once per step, up to 64 times. The browser follows
  redirects itself, and the server must allow requests from web pages (CORS).

The commands a plugin runs follow the same rule. A web address it gives one as a parameter that
connects (the `url` of `stac.search`, `portal.add`, `layer.addUrl`, `map.addTiles` or
`osm.download`, a portal's address, a service or catalogue to discover) must be on the internet,
or the command is refused before anything is read; an address inside another parameter is refused
when it is read, naming it, as every request such a command makes connects only to the internet,
wherever its name resolves: the address itself, the requests made from it (a listing, a search,
the next page), those a saved connection sends, and the documents read from it, any `text` the
plugin supplies and everything they name. A catalogue's answer is the exception to naming: its
links to this computer or the local network (in a document read from the internet, or `text` the
plugin supplies) are left out of the records and counted in the answer's `notes`, not named.

Use `host::call("host.fetch", json!({"url": url}))` in the Rust SDK, or
`host::call("host.fetch", json!({"url": url, "json": false}))` for the text only.

##### A larger answer, a byte range, binary octets

Three more keys change what one fetch reads. Each is checked before anything is fetched: a value
out of bounds or of the wrong type (`null` too) is an error, never clamped. They are new in RustGIS
0.11.0: earlier versions ignore them and read the whole document as text, within 2 MiB, so set
`minRustgisVersion` to `0.11.0` for a plugin that uses them.

- `"maxBytes": n` sets this fetch's limit, from 1 byte to 16 MiB (16,777,216 bytes); without it the
  limit is 2 MiB. An answer over the limit is an error that says the limit and that `maxBytes`
  raises it. The fetches of one plugin call that ask for more than 2 MiB may ask for 16 MiB in
  all: past that the fetch is an error. Answers fetched with more than 2 MiB are kept apart from the
  rest (about 32 MiB of them), so they don't push the small ones out, and only where the
  command's next run reads them: on the command line each such fetch is made again. In a command the
  desktop app runs (from its button, panel or menu) such a fetch doesn't hold the window: it answers
  `{"pending": true, "url"}` and runs off the frame, and the command runs again with it, as in the
  web app (see above). Run by the Assistant or a script, it waits. They are kept without `json`, which is made again for each call that wants it.
  Several commands waiting at once share that room, so one may have to fetch its answer again.
- `"range": [first, last]` asks for the octets `first` to `last` of the file, counted from 0
  (`Range: bytes=first-last`), and `"tail": n` for its last `n` octets (`Range: bytes=-n`), when
  its length isn't known: a zip's central directory is at its end. Give one or the other. The range
  counts against the limit: a longer one is an error. A range that runs past the file's end answers
  the octets up to it (one that starts past it is the server's error, usually 416). A server that answers the whole file instead is refused ("the server doesn't answer
  byte-range requests"), unless the whole file fits a range from the start or the tail asked for.
  For a longer file's tail, the desktop app first asks again for the same octets by their place, which
  some servers answer (Azure Blob storage); the web app doesn't.
  A partial answer (206) that holds more octets than were asked for is refused too, and so is one whose
  `Content-Range` names other octets, or more than it holds (on the desktop, and in the web app where the
  server's CORS rules expose that header). One that is the whole file isn't held to what it decodes
  to: stored gzipped, that is another length, so it can answer more octets than were asked for.
  Each range is kept on its own. In the web app the server must allow the `Range` header (CORS).
- `"encoding": "base64"` answers `{"url", "bytes"}`: the octets in standard padded base64,
  instead of `text`. Use it for a binary file, or for a range that may cut a UTF-8 character in
  two (as text that is an error). `"encoding": "text"` is the default; `json` goes only with text.

An answer of `n` bytes crosses into the module as text, about `2n` with `json` and `n` without
(and `4n/3` in base64), and parsing it costs the plugin's fuel: a command that parses a 16 MB JSON
document whole may run out of fuel before it runs out of memory. Use `"json": false` and read
only what you need (see [Heavy work](#heavy-work)). Files larger than that belong in
`layer.addUrl`, which reads them outside the plugin.

```rust
// The last 64 KiB of a zip: its central directory.
let end = host::call("host.fetch", json!({"url": url, "tail": 65536, "encoding": "base64"}))?;
```

##### Sending a request body (POST)

`"method": "POST"` with `"body"` sends the body to the address and answers as a GET does
(`{"url", "text", "json"?}`, or `{"url", "bytes"}` with `encoding: "base64"`), for a service that
takes its request as a body: a WPS `Execute` document, a search as JSON, a form. They are new in
RustGIS 0.11.0, as the keys above: earlier versions ignore them and send a GET.

- `"method"` is `"GET"` (the default) or `"POST"`, in capitals. `"body"` is a string of at most
  1 MiB (1,048,576 bytes) and `"contentType"` one of `application/json` (the default),
  `application/xml`, `text/xml` and `application/x-www-form-urlencoded`, written as here. The
  request asks for JSON back (`Accept: application/json`) with a JSON body, and for anything
  (`*/*`) with the others. Anything else is an error, before anything is sent; so are `body` or
  `contentType` without `"method": "POST"`, `range` or `tail` with it (a POST's answer is
  read whole), and any key a POST doesn't take (`content_type`, `headers`): it sends what it was
  given or nothing.
- The same rules as a GET hold: the `network` permission, internet addresses only, no credentials,
  no headers of the plugin's, the answer's limit (`maxBytes`) and its encoding. On the desktop and
  the command line one waited for takes at most 20 seconds, as a GET; one over 2 MiB made off the
  frame in the desktop app, a minute. In the web app the browser sets no time limit. No redirect
  is followed: one is an error (`http status: 302` on the desktop and the command line), so the
  body never reaches another address. In the web app the server must allow the request from web pages (CORS): the browser
  asks it first for the types other than a form's.
- A new command run's POST is never answered from what was kept, nor is its error: each one is sent, two alike in
  one call too, since it may change something on the server. In the web app (and in a command
  the desktop app runs, when it is left off the frame as a GET would be: over 2 MiB, or given
  `"wait": false`) it answers `{"pending": true, "url"}` as a GET does,
  and the command's next runs get its answer without sending it again; the same command run again
  afresh sends it again. A command the desktop app runs, whose next runs wait for what it left to
  the app (`layer.addUrl`, say), reads its POSTs' answers the same way. The next runs must send the same
  POSTs, in the same order, with the same bodies (no time or random number in them): one that
  differs is sent too, and the command runs again for it. If a POST's answer hasn't come in
  2 minutes, or was dropped before the command ran again, the next run gets an error saying so
  instead of sending it again, however long it waited (RustGIS remembers the last 65,536 POSTs
  sent while it runs); asked for again in that run, it is refused again, and so are the same
  POSTs after it in that run. A POST's error is kept
  for those next runs as long as an answer is, so a command that tried it again after the error
  reads both again while that error is kept; once it is dropped, the retry is refused too.

```rust
let answer = host::call("host.fetch", json!({
    "url": "https://example.org/wps", "method": "POST",
    "body": execute_xml, "contentType": "application/xml", "json": false,
}))?;
```

#### Remembering settings

`host.settings` and `host.setSettings` let a plugin keep its choices (a unit, favourites, the layer
it used last) between calls and between runs of RustGIS. They need no permission, and a plugin
sees only its own settings: they are kept under its `id`, and no request can name another plugin's.
A plugin's commands have them: a WebAssembly module's, a process plugin's, and a session plugin's
program, also between its commands. Tools don't: they run off the UI thread, in models and on a
copy of the project, so a tool's output must not depend on what was saved.

- `host.settings` answers the saved object, `{}` when nothing was saved.
- `host.setSettings {"values": {…}}` merges `values` into it at the top level and answers the whole
  object. A value that isn't `null` replaces the whole value saved under its key (objects inside it
  aren't merged); `null` removes the key; keys it doesn't name stay. `values` must be an object
  (an empty one is fine). A `null` inside an array or an object is data.
- A plugin's settings take at most 64 KiB (65,536 bytes) as compact JSON, keys included. A change
  that would pass that is an error, and nothing changes.
- A change holds as soon as the request succeeds. It is not part of the project: Undo doesn't
  revert a saved setting, and it stays if the command fails later. A command of a plugin with
  `edit` is still one undo step, as ever, whatever it asks for.
- They survive restarts, a new version of the plugin and turning it off and on. They are erased
  only when the user uninstalls the plugin (in the web app, also by **Remove** on one that
  couldn't be loaded): one installed again starts with none. Removing a development folder that
  shadows an installed copy leaves the copy's settings.
- The desktop app, the command line and Python keep them in `settings/<id>.json` in the plugins
  folder (`RUSTGIS_PLUGINS_DIR`, or `plugins` in the data folder; see
  [Installation](installation.md)), so they move with it: a plugins folder that several users
  share shares the settings too, and a read-only one makes `host.setSettings` fail (reading still
  works). Within one RustGIS process, each change is read, merged and written under one lock.
  RustGIS processes running at once (the desktop app and the command line) share the files: the
  last write wins.
- The web app keeps them in the browser's localStorage (`rustgis.plugin-settings.<id>`); embedded
  in another page, in memory for the visit. Tabs of the same site share it: the last write wins.
- Each is saved as `{"version": 1, "values": {...}}`. A RustGIS refuses settings saved by a newer
  one that it can't read (the request is an error) and never writes over them.
- Settings are stored unencrypted, readable by anyone who can open the plugins folder or the
  browser profile: keep choices in them, never passwords or tokens. Secrets belong in the
  system's keychain.
- Settings that can't be read or saved (a damaged file, a full or blocked browser storage) make
  the request an error that names the plugin, never an empty answer, and a failed change leaves
  what was saved as it was.
- A panel's widgets aren't saved for the plugin: save the values worth keeping.
- A RustGIS without these requests answers `unknown request 'host.settings'`, which a plugin can
  use to tell.

Use `host::call("host.setSettings", json!({"values": {"unit": "m"}}))` in the Rust SDK.

Tools work differently. A tool receives its layer parameters' features as GeoJSON (only the
selected features when a layer has a selection), and its `file` parameters' files. It returns
new layers and standalone tables, or a selection, plus messages for the Geoprocessing history.
RustGIS adds the results as it does for built-in tools, with undo; returning these results
does not require `edit`. Tools can log, but they make no host requests.

### Tool inputs in a coordinate system

A tool's layer parameter gives its features in longitude/latitude unless its `crs` asks for
another system. Each layer parameter takes its own:

```json
{"name": "wells", "label": "Wells", "kind": "pointLayer", "required": true, "crs": "layer"}
```

- `"layer"`: the layer's own system, as `host.layers` names it (metres for a UTM layer), given
  as the layer holds them, with no conversion there and back.
- `"map"`: the map's system (Web Mercator for the globe and Web Mercator; the projection's EPSG
  system for a chosen one).
- An EPSG code: `"EPSG:32637"` or `"32637"`.

These are the same rules as `host.features`: WKT and PROJ text are refused, and so is an unknown
code, a `crs` on a parameter that isn't a tool's layer parameter (a command's dialog field
included) or one that isn't text, when the plugin is read. No `crs`, an empty one or WGS 84
(`"EPSG:4326"`) gives the tool exactly what it was given before, with no `crs` member. Any other
gives each FeatureCollection a GeoJSON `crs` member naming it
(`{"type": "name", "properties": {"name": "EPSG:32637"}}`), which a tool can hand back in its
result so RustGIS reads it in that system. Two cases follow from that: a `crs` that resolves to
WGS 84 (`"map"` on a map in WGS 84, `"layer"` for a layer in longitude/latitude) gives the default
answer, with no member; and a local engineering drawing given with no `crs` or with WGS 84 comes in
its own metres with the member `{"type": "name", "properties": {"name": "ENGINEERING"}}`, as it
always has. A run that can't give the features as asked is refused,
with an error that names the parameter and starts with `crs:` after it (`wells: crs: ...`): a map
of another body or in a system with no EPSG code for `"map"`, a geocentric system, features that
can't be placed in it (outside its area, or beyond Web Mercator's latitude of 85.05°), or a local
engineering drawing asked for in a georeferenced system. Nothing is dropped or moved silently.

`layers` holds a collection for each name the parameters give, spelt as given: two parameters
given the same layer in different systems would need two collections for it, so such a run is
refused with an error naming both parameters, whatever case each spells the name in. Given in the
same system (`"layer"` and its own EPSG code, say) under the same name, it is sent once; under names
that differ only in case (`"Wells"` and `"wells"`), it is sent under each, so a tool that goes
through every entry of `layers` sees its features twice.

The system is part of the tool's schema: the parameter's help, as the Tools pane, the Assistant
and MCP show it, starts with it (`The tool is given its features in EPSG:32637.`), and a plugin
whose `crs` changes is a new schema, so a run approved for the old one is refused. RustGIS
versions before `crs` ignore it and give longitude/latitude, so set `minRustgisVersion` to the
first version with it.

### Measures and vertical systems

GeoJSON has a place for a vertex's height, the third number of its position, but not for its
measure (M) or for the vertical system the heights are in. A plugin that asks gets both beside the
GeoJSON: `host.features` with `"measures": true` and `"verticalCrs": true`, or a tool's layer
parameter with the same two members in `plugin.json`:

```json
{"name": "route", "label": "Route", "kind": "lineLayer", "required": true,
 "crs": "layer", "measures": true, "verticalCrs": true}
```

```json
{
  "type": "FeatureCollection",
  "crs": {"type": "name", "properties": {"name": "EPSG:32637"}},
  "verticalCrs": {"code": "EPSG:5773", "name": "EGM96 height", "unitToMetre": 1.0, "direction": "up"},
  "features": [{
    "type": "Feature", "properties": {},
    "geometry": {"type": "LineString", "coordinates": [[500000, 6200000, 0], [500010, 6200000, 105]]},
    "measures": [1200, 1215]
  }]
}
```

- `measures` is one flat list for the feature, with a number for each vertex in the order of its
  positions, whatever the geometry's kind, and `null` for a vertex without one. A feature without
  measures has no list. A third number in a position is always a height, so a line with measures
  and no heights has positions of two numbers.
- `verticalCrs` is there when a feature given has a height. It is an object with the vertical
  system's `code`, `name`, `unitToMetre` (metres per unit) and `direction` (`"up"`, or `"down"` for
  depths), with its `projjson` instead of a `code` when it has none; `"ellipsoidal"`; or
  `"unknown"`. Heights in a vertical system are the same whatever `crs` you ask for.
- `"ellipsoidal"` heights are above the ellipsoid of the datum the coordinates are in: that of the
  collection's `crs`, or WGS 84 without one. Asking for another `crs` can change them by tens of
  metres, as it does the coordinates.
- Without asking, you are given `verticalCrs` only when the collection's `crs` says something else
  than what its heights are in, as `EPSG:7415` does of heights that aren't in NAP. Keep it when you
  return the heights as they were.

`host.addLayer` and the layers a tool returns take the same two members:

- `measures` is refused when it isn't one number or `null` for each vertex, naming the feature.
- `verticalCrs` can also be a code alone (`"EPSG:5773"`). A `unitToMetre` or `direction` that isn't
  the system's own is refused, as is a code that isn't a vertical system's.
- **Heights returned without a `verticalCrs` are in an unknown vertical system.** It is never taken
  from the input layer, as a tool may have read its heights from another surface. Give back the
  member you were given only when your heights are still in that system.
  One exception: when the collection's `crs` says what its heights are in, that counts. A system
  that includes a vertical one does, such as `EPSG:7415`, and so does a geographic 3D one, such as
  `EPSG:4979`, whose heights are above the ellipsoid. If yours are in another, say so in
  `verticalCrs`, or give `"unknown"`.
- `"ellipsoidal"` says the heights are above the ellipsoid of the datum of the `crs` you return.
  In a datum that RustGIS can't convert to WGS 84, such as CGCS2000's `EPSG:4490`, they are recorded
  as in an unknown system, with a notice. In a 3D system on such a datum, such as `EPSG:4480`, there is
  no notice: nothing is recorded, as the `crs` itself says that they are above its ellipsoid.

Without these requests a layer's measures are left out of what a plugin is given. RustGIS versions
before them ignore all four, so set `minRustgisVersion` to the first version with them.

In the desktop app a plugin tool runs in the background, so the map and the rest of the window
stay usable: the Tools pane shows the line the tool last logged, or a process plugin's last
`progress` message, and a **Cancel** button. Cancel stops a process plugin's program; a WebAssembly tool runs on to its
end and its result is dropped. One plugin tool runs at a time. `gp.run`, scripts and
`rustgis-cli` still wait for the result.

### Heavy work

A WebAssembly command has 500 million instructions, roughly half a second of work, and a tool
30 billion. A command's `timeout` raises the clock limit only, not its instructions: a command
runs on the thread that runs commands (the window's, in the desktop app), and a larger budget
would hold the window. Parsing a few MB of JSON in the module can use all of it. A command stopped for it
fails with `it used its 500 million instructions and was stopped`, and one past its `timeout`
with `it ran for its {n} s and was stopped`; both go on to say where the work belongs.

Let RustGIS do the heavy part, outside the module:

- `layer.addUrl` reads a file from a web address in RustGIS itself (see
  [Data formats](user-guide/data-formats.md) for what it reads).
- `layer.addDataText` `{fileName: "x.csv", text, x, y}` reads text the plugin already has.
- `host.addLayer` adds a GeoJSON layer.
- The analysis commands do clips and computed fields.
- `"json": false` on `host.fetch` leaves out the parsed copy of a document the plugin only passes on
  (see [Fetching a document](#fetching-a-document)).

Work that is heavy in itself belongs in a plugin tool, which has the larger budget and, in the
desktop app, runs in the background with progress and Cancel.

### The ABI (version 1)

The SDK implements this; it is described here for other languages.

The module is `wasm32` with no imports except these three, in module `rustgis`:

- `call(ptr: i32, len: i32) -> i32` runs the host request at `ptr`
  (`{"op": "...", "params": {...}}`). It returns the length of the reply, which is
  `{"ok": value}` or `{"error": "text"}`, or `-1` when there is none. A new call replaces any
  reply not yet copied.
- `result(ptr: i32)` copies that reply to `ptr` and consumes it. Allocate the length `call`
  returned first.
- `log(ptr: i32, len: i32)` logs a UTF-8 line.

The module exports:

- `memory`.
- `rustgis_alloc(len: i32) -> i32`, which returns room for `len` bytes. RustGIS writes the
  request there.
- `rustgis_call(ptr: i32, len: i32) -> i64`, which handles the request and returns
  `reply_ptr << 32 | reply_len`. The reply is `{"ok": value}` or `{"error": "text"}`.

Command requests are `{"abi": 1, "kind": "command", "id": "...", "params": {...}, "lang": "de"}`.
`id` is the local command id from the manifest, not its `plugin:…/…` id. `lang` is the interface
language's code (`en` for English). Commands of a plugin with a [panel](#a-panel) also get
`panel`, and may answer `panel` beside the rest of their `ok` value.

Tools get `"kind": "tool"` and their local tool id, plus `layers`, which maps layer names
(not parameter names) to FeatureCollections. A feature's `properties` come sorted by name, so
each collection also has `fields`, `[{"name", "type"}]` in the layer's own order, under the names
the `properties` have. RustGIS versions before `fields` don't send it: a tool that needs the
order sets `minRustgisVersion` to the first version with it and also checks for `fields` at run
time, reporting a clear error when it is missing (builds without `fields` can already report that
version, and the comparison ignores suffixes). A tool that accepts alphabetical order falls back to
the sorted `properties` instead. When they have file inputs, `files` maps each
parameter name to `{"name": "...", "data": "..."}`, with the contents in standard padded base64.
A tool's `ok` value can contain:

- `layers`: `[{"name": "...", "geojson": {...}}]`.
- `tables`: the same shape, using FeatureCollections whose features have no geometry.
- `selection`: `{"layer": "<layer name>", "rows": [0, 2, ...]}`. If present, it takes precedence
  over `layers` and `tables`.
- `messages`: an array of strings.

RustGIS takes at most 64 layers, 64 tables and 200 messages, with at most 5,000,000 features
in each output dataset.

Each call gets a fresh instance, so a module keeps no state between calls and need not free
memory. Host requests and module replies are limited to 128 MiB.

## Process plugins

A process plugin is a program on your computer instead of a WebAssembly module: a Python script,
or an executable in any language. It can use the file system, threads and any library, which
lets existing analysis code (numpy, xarray, GDAL…) become a plugin without a rewrite. It is **not
sandboxed**: it can do anything you can. The install prompt says so, and the Plugin Manager
marks it *Not sandboxed*, in **Browse** too, before it is installed (with the Python version
its environment downloads, if it has one). Process plugins run on the desktop and the command
line, not in the web app: its **Browse** list shows them as *Desktop and command line only*,
with no **Install** button.

```json
{
  "id": "hello-python",
  "name": "Hello Python",
  "version": "0.1.0",
  "runtime": "process",
  "run": { "windows": ["python", "main.py"], "default": ["python3", "main.py"] },
  "permissions": [],
  "commands": [{ "id": "layer-count", "label": "Count\nLayers" }],
  "tools": [{
    "id": "feature-count", "name": "Count Features", "summary": "Counts a layer's features.",
    "params": [{ "name": "input", "label": "Input layer", "kind": "vectorLayer", "required": true }]
  }]
}
```

- `"runtime": "process"` and `run`: the program and its arguments, started in the plugin's
  folder. A bare name (`python3`) is looked up on `PATH`; a relative path (`bin/tool`) is in the
  plugin's folder. `run` can name a program per platform (`windows`, `macos`, `linux`, and
  `default` when the platform has no entry). Omit `entry`; process plugins use `run` instead.
  Each argument list contains the program and at most 63 arguments.
- Commands, tools, tabs, translations and permissions work as for WebAssembly plugins.
  Permissions still decide which host requests RustGIS answers, but they don't limit what the
  program itself can do.
- A `.rgplugin` holds the plugin's files (the manifest, scripts, executables). Installing it
  unpacks them to `unpacked/<id>/` in the plugins folder, keeping Unix execute bits and
  rejecting unsafe paths or more than 1 GiB of unpacked files. A plugin folder installed for
  development (Plugin Manager › Settings, or `rustgis-cli plugins install ./folder`) runs where
  it is.

### The protocol

The [Rust process template](https://github.com/opengeos/rustgis-rust-process-plugin-template)
provides a command, a tool and a reusable JSON-line transport module, with packaging and release
builds for Linux, Windows and universal macOS. Users run the packaged executable without Rust or
Python installed. Native plugins are not sandboxed and do not run in the web app.

Each command or tool call starts the program once. It speaks the [ABI](#the-abi-version-1)'s
requests and replies over its standard input and output, one JSON object per line:

1. RustGIS writes the [request](#the-abi-version-1) as one JSON line, including `panel` for a
   command of a plugin with a panel, and `layers` and optional `files` for a tool.
2. The program writes lines:
    - `{"call": {"op": "...", "params": {...}}}`: a [host request](#what-a-plugin-can-ask-for).
      RustGIS answers with one line, `{"ok": value}` or `{"error": "text"}`.
    - `{"log": "text"}`: a line for the log (and a tool's run messages).
    - `{"progress": "text"}`: what a tool is doing now, shown while it runs and not kept in its
      messages: a line per step of a long run, say.
    - Last, `{"ok": value}` or `{"error": "text"}`: the result.
3. RustGIS then closes the program's input; a program still running a few seconds later is
   stopped.

Output lines that aren't protocol messages are logged and skipped, since libraries print (even
JSON), and so is the program's error output. A command is stopped after 2 minutes unless its
`timeout` says otherwise (in the desktop app, 2 minutes at most); a tool runs until it finishes or is cancelled (the desktop app runs
it in the background: see [What a plugin can ask for](#what-a-plugin-can-ask-for)).

The plugin above, in Python with no SDK:

```python
import json
import sys


def call(op, params):
    """Sends a request to RustGIS and returns its answer."""
    print(json.dumps({"call": {"op": op, "params": params}}), flush=True)
    reply = json.loads(sys.stdin.readline())
    if "error" in reply:
        raise RuntimeError(reply["error"])
    return reply["ok"]


req = json.loads(sys.stdin.readline())
try:
    if req["id"] == "layer-count":
        n = len(call("host.layers", {}))
        call("host.notify", {"text": f"The map has {n} layers."})
        result = {"ok": {"layers": n}}
    elif req["id"] == "feature-count":
        layer = req["params"]["input"]
        n = len(req["layers"][layer]["features"])
        result = {"ok": {"layers": [], "messages": [f"{layer} has {n} features."]}}
    else:
        result = {"error": f"unknown command '{req['id']}'"}
except Exception as e:
    result = {"error": str(e)}
print(json.dumps(result), flush=True)
```

### Session plugins

A process plugin with `"session": true` keeps one program running between its commands, so it
can ask RustGIS for things whenever it likes and hear when the map changes: a view of the map in
a window of its own (a 3D globe linked with it) is one. The program talks to RustGIS only over
its standard input and output: no port, no token, nothing another program can join.

```json
"runtime": "process",
"session": true,
"run": ["bin/globe"]
```

- RustGIS starts the program the first time one of the plugin's commands runs and writes a first
  line `{"session": {"abi": 1, "plugin": "<id>", "rustgis": "<version>", "lang": "<code>"}}`.
- Each command comes as `{"command": request, "id": n}`, where `request` is what a per-call
  program gets. The program answers `{"ok": value, "id": n}` or `{"error": "text", "id": n}`,
  within 2 minutes, or the command's `timeout`.
- At any time, during a command or between commands, the program can send a host request
  `{"call": {"op": "...", "params": {...}}, "id": "any"}`. RustGIS answers
  `{"ok": value, "id": "any"}` or `{"error": "text", "id": "any"}`; the `id` is optional and comes
  back as given. Requests go through the same checks as a command's, within the plugin's
  permissions. Between commands, each request that can change the project is an undo step of its
  own, named after the plugin, and an entry in the session log; `host.fetch` is refused: it would make the app wait, and the
  program can fetch for itself. Whether a request is part of a command depends on when RustGIS handles
  it, not when the program sent it: one handled before the command starts (by a poll, or as the
  command is about to run) is answered as between commands; one handled while the command runs,
  until the program answers, is part of that command (its undo step), even if it was sent just
  before. Sending a request meant to stand alone after answering the command, and
  waiting for its reply, makes that likely but not certain: if another of its commands starts
  before RustGIS handles the request, the request is part of that command. The desktop app answers requests as they come; `rustgis-cli` and
  the Python package only while one of the plugin's commands runs (or as the next one starts);
  `rustgis-cli` ends the program after its last command, and what it asks after that isn't
  answered.
- When the map changes, the desktop app sends `{"event": "view", "view": {center, scale,
  projection, bearing, pitch}}` (the view, as `host.view` answers it), `{"event": "layers"}` (layers added,
  removed, reordered, made active, renamed, shown or hidden, restyled, made more or less transparent, their
  fields or features changed, the source count of a layer read in place changed, and web tile layers changed), `{"event": "selection"}` or `{"event": "project"}` (another project
  opened). Ask for what changed with host requests. Changes the program made itself are told too: a view it set comes back as
  a `view` event, so compare before following it. An event can arrive while the program waits
  for an answer: match answers by their `id`. While the program is behind in reading its input,
  events wait, and only the latest of each kind is sent.
- `log` and `progress` lines work as for a per-call program.
- The program RustGIS started is the session: keep it running, rather than starting another
  program and exiting. RustGIS stops it, with what it started, when the plugin is turned off,
  removed or updated and when the desktop app closes. Its input closing means it is being
  stopped (RustGIS closing or gone, however it ended; the plugin turned off, removed or updated;
  the program failed or stopped answering): the program should then exit, and stop what it
  started. A program may also
  exit by itself (its window closed); the plugin's next command starts it again. One that fails
  or stops answering a command is stopped, and the error says so.
- On Linux and macOS, while RustGIS runs, what a program left running when it exited is stopped
  with it. Windows can't find what an exited program started, so there the program must stop it
  itself, as every program must once RustGIS has gone.
- The plugin's tools still start the program once per run, with the request as its first line.
- RustGIS versions before sessions run the program once per command instead, so set
  `minRustgisVersion` to the first version with them.

### Python environments

A Python plugin can have RustGIS make its environment, so its users don't install Python or
any package themselves:

```json
"runtime": "process",
"python": { "version": "3.12", "requirements": "requirements.txt" },
"run": ["python", "main.py"]
```

- `python`, `python3` or `python.exe` as the program in `run` becomes that environment's
  interpreter, on every platform. The Python version defaults to `3.12`; omit `requirements`
  for an environment with no extra packages.
- RustGIS prepares the environment when the plugin is installed: in the background in the desktop
  app (the Plugin Manager shows how it's going, with a **Prepare** button if it is not ready), and
  before the command returns in `rustgis-cli plugins install` and `get`.
  `rustgis-cli plugins prepare <id>` and the `plugin.prepare` command make it on demand.
- It uses [uv](https://github.com/astral-sh/uv), which RustGIS downloads once (a pinned version,
  checked against its pinned SHA-256; `RUSTGIS_UV` names one to use instead, which is then
  trusted as it is, unchecked). uv installs a standalone Python of the version asked for and
  the packages in the requirements file, from PyPI. Pythons and uv's cache are shared in
  `tools/` in the plugins folder; each plugin's environment is in `envs/<id>/`. One
  environment is made at a time per plugin, even across the app and `rustgis-cli`.
- The environment is made again when the Python version or the requirements change (a plugin
  update), and removed with the plugin. Until it's ready, the plugin's calls fail with a
  message saying how to prepare it.
- The first install downloads Python and the packages: tens to hundreds of MB, depending on
  them. The install prompt says so.

## Skills

A plugin can carry [skills](user-guide/assistant.md#skills) for the AI Assistant: instructions
for a kind of task, which the assistant reads when a request needs them. Put each in
`skills/<name>/SKILL.md` in the package and list the names in `plugin.json`:

```json
"skills": ["flood-map"]
```

A `SKILL.md` starts with front matter giving the same `name` and a `description` that says when
to use it, then the instructions in Markdown (the
[Agent Skills](https://agentskills.io) format). The assistant knows it as `<plugin id>:<name>`
(`hello-rustgis:flood-map`) while the plugin is enabled. A `SKILL.md` is at most 64 KB, and a
plugin has at most 32 skills.

A package of skills alone, with no code, says `"runtime": "skills"`. It has no module, commands,
tools, tab, panel or permissions, and must list at least one skill. Nothing in it runs, and it
installs from a file in the desktop app, on the command line and in the web app:

```json
{
  "id": "flood-skills",
  "name": "Flood mapping skills",
  "version": "1.0.0",
  "runtime": "skills",
  "skills": ["flood-map", "gauge-report"]
}
```

## Publishing a plugin

1. Write the plugin in your own repository, starting from the
   [Rust WebAssembly](https://github.com/opengeos/rustgis-plugin-template),
   [Rust process](https://github.com/opengeos/rustgis-rust-process-plugin-template) or
   [Python process](https://github.com/opengeos/rustgis-python-plugin-template) template. See
   [Write a plugin](https://plugins.rustgis.app/develop/).
2. Release it: the templates' **Release** workflow attaches the `.rgplugin` and its registry
   entry to a GitHub release.
3. Open a pull request on
   [opengeos/rustgis-plugins](https://github.com/opengeos/rustgis-plugins) adding that entry as
   `registry/<id>.json`:

   ```json
   {"id": "...", "source": {"url": "https://…/<id>-<version>.rgplugin", "sha256": "…"}, "categories": ["Analysis"]}
   ```

   Every plugin is listed by `source`; the registry build refuses `path` entries.
4. CI downloads the package, checks its hash, validates its manifest and module (or a process
   plugin's files), and runs it in RustGIS. A maintainer reviews it before merging.
5. Once merged, the registry lists the plugin and serves its package at
   `https://packages.rustgis.app/<id>/<id>-<version>.rgplugin`. Published packages never change,
   and every version stays available. To update, release a new version and submit a pull
   request updating the entry's `source.url` and `source.sha256`.

Pull requests get a preview with an **Open in RustGIS** link; process plugins must be tried
in the desktop app instead. The nightly workflow runs every published plugin in the latest
RustGIS. See the registry's [publishing instructions](https://plugins.rustgis.app/registry/)
for details.

The file you submit is only a pointer to the release. The registry build turns it into the
published `registry.json` that RustGIS reads, whose entries carry `package` (the package's address) and
`sha256` in place of `source`. A registry entry contains `id`, `name`, `version`, `description`, `author`, `homepage`,
`license`, `permissions`, `minRustgisVersion`, `i18n` (the name and description translated),
`categories`, `package`, lower-case hexadecimal `sha256`, and `size` in bytes.
`package` is an HTTPS address or a path relative to `registry.json`;
plain `http://localhost` and `http://127.0.0.1` addresses are accepted for local test
registries. Entries without a valid id, name, version or SHA-256 are skipped. A process
plugin's entry also has `"runtime": "process"` and, when it has a managed Python environment,
`"python": "3.12"` (the version); a WebAssembly plugin can omit both. Registries can list
skills packages with `"runtime": "skills"`. The Plugin Manager checks the package's hash
and id before installing; `rustgis-cli plugins get` also checks its runtime.
`rustgis-cli plugins browse` prints `runtime` for every entry (`wasm` when the registry leaves
it out).

A plugin that ships a program for each platform can be published as one package per platform,
so that nobody downloads the other platforms' programs. Its registry entry then has `packages`:

```json
"packages": {
  "windows": {"package": "…/globe-1.0.0-windows.rgplugin", "sha256": "…", "size": 16000000},
  "macos":   {"package": "…/globe-1.0.0-macos.rgplugin",   "sha256": "…", "size": 30000000},
  "linux":   {"package": "…/globe-1.0.0-linux.rgplugin",   "sha256": "…", "size": 17000000}
}
```

The keys are those of a manifest's `run` (`windows`, `macos`, `linux`); other keys are ignored.
Each package holds the same `plugin.json` (id, version, permissions) with the `run` of its
platform, and is checked like any other: its hash, its id and its runtime. RustGIS downloads the
one for the platform it runs on. The entry's own `package` and `sha256` are then optional: when
given, they are the package for the platforms `packages` doesn't name (and the only one the web
app installs). A plugin with no package for your platform stays in the list, marked
*Not available for* your platform with the platforms it has; `rustgis-cli plugins browse` prints
`"available": false` for it, as for a release that needs a newer RustGIS, with the reason in
`unavailable`, and `rustgis-cli plugins get` refuses it with the same reason. A
RustGIS older than this feature skips an entry that has `packages` only.
