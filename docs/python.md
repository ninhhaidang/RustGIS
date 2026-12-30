# Python

[![PyPI](https://img.shields.io/pypi/v/rustgis.svg)](https://pypi.org/project/rustgis/)
[![Open in Colab](https://colab.research.google.com/assets/colab-badge.svg)](https://colab.research.google.com/github/opengeos/RustGIS/blob/main/apps/rustgis-python/examples/getting-started.ipynb)

The `rustgis` package runs the RustGIS engine inside Python, headless. It opens data and
projects, runs engine commands and geoprocessing tools, styles layers, renders maps and saves
projects that the desktop app opens as they are. There is no app to install and no server to run:
the engine is a native module for Python 3.12 and later. Release wheels cover Windows x64 and
arm64, macOS Intel and Apple Silicon, and Linux x64 and arm64 (glibc 2.28 or later). The
`geopandas` extra doesn't install on Windows arm64 yet, because `pyogrio`, which geopandas needs,
has no wheel for it.

```sh
pip install rustgis               # pip install "rustgis[geopandas]" for GeoDataFrames
```

A [getting-started notebook](https://github.com/opengeos/RustGIS/blob/main/apps/rustgis-python/examples/getting-started.ipynb) walks
through what follows; [open it in Colab](https://colab.research.google.com/github/opengeos/RustGIS/blob/main/apps/rustgis-python/examples/getting-started.ipynb) to try it without installing anything.

## A first session

```python
import rustgis

s = rustgis.Session(sample=True)                    # the World Atlas sample
s.layer_names()                                     # ['Cities', 'Rivers', 'Lakes', 'Disputed areas', 'Countries']
buffers = s.run_tool("buffer", input=s["Cities"], distance=100)
s["Countries"].style("graduated", field="pop_est")
s.zoom_to(buffers)
s.to_png("map.png", width=1600, height=900)
s.save("atlas.rgis")
```

In Jupyter, a session on the last line of a cell shows its map as a picture. For the app itself,
use a `Map`.

## Layers

`s["Cities"]` (or `s.layer("Cities")`) is a `Layer`: one layer of the active map. It is kept by
its id, so it is still the same layer after a rename, and its properties read the session each
time.

```python
cities = s["Cities"]                                # by name (any case) or id
cities.count, cities.type, cities.fields, cities.bounds
"Cities" in s                                       # True
[layer.name for layer in s]                         # every layer, top first

cities.style("proportional", field="pop_max")       # layer.symbology; returns the layer
cities.visible = False
cities.set_transparency(30)
cities.filter("pop_max > 1000000")                  # a definition query; None clears it
cities.rename("Towns")
s.undo()                                            # restore the name "Cities"
cities.zoom_to()
cities.remove()
s.undo()                                            # restore the removed layer
```

Selections work by SQL where clause:

```python
n = cities.select("pop_max > 10000000")            # mode="add", "remove" or "subset"
cities.to_geojson(selected=True)                    # only the selected features
cities.clear_selection()                            # clears selections in every layer
```

## PMTiles archives

`Session.add_pmtiles` and `Map.add_pmtiles` add a raster or vector PMTiles archive by web
address or local file path. `source_layers` chooses the vector source layers; `style` is an
array of MapLibre style layers (or its JSON text), using the same
[supported style properties](user-guide/maps.md#basemaps) as other vector tile layers. A custom
style chooses what it draws through its own `source-layer` properties, overriding `source_layers`.
Omit both for the archive's default look. Other `map.addTiles` parameters, such as `opacity`,
can be passed as keyword arguments.

```python
s.add_pmtiles("https://example.org/atlas.pmtiles", name="Atlas")
s.add_pmtiles(
    "atlas.pmtiles", name="Water", source_layers=["water"],
    style=[{
        "id": "water", "type": "fill", "source-layer": "water",
        "paint": {"fill-color": "#336699"},
    }],
)
```

The result gives the tile layer's name, kind and position; it is not a feature `Layer`.
Web archives need a server supporting byte-range requests (and CORS for the notebook app).
Local archives can be read by Python, but are not embedded in the notebook app: use a web
address accessible to the browser to show one there.

## The app in a notebook

`rustgis.Map` shows the RustGIS app (ribbon, panes, map) in the cell, kept in step with its
session: what Python adds or styles appears in the app, and what you do in the app (an edit, a new
layer, a pan) is back in the session for Python to read. It needs
[anywidget](https://anywidget.dev), and works in JupyterLab, Notebook, VS Code and Colab.

```sh
pip install "rustgis[jupyter]"
```

```python
m = rustgis.Map(sample=True)                         # height="800px"; lang="de" sets the language
m                                                   # the app, in the cell

m.add_geojson("sites.geojson", name="Sites")        # appears in the app
m["Sites"].style("unique", field="name")
m.set_center(10, 50, scale=5_000_000)
m.add_tiles("https://tile.openstreetmap.org/{z}/{x}/{y}.png", name="OpenStreetMap")

m.info()["center"]                                  # where the app's map is now
m.save("sites.rgis")                                # with what was done in the app
m.run_in_app("ui.language", code="de")              # a command only the app has
```

`Map` shares the command, data and view methods of `Session` (`run`, `run_tool`, `add_data`,
`m["Sites"]`, `to_png`, ...); its layers' changes also appear in the app. `m.session` is the
underlying session; `Map(session=s)` displays an existing one. Make changes through `m`, rather
than directly through `m.session`, to send them to the app.

Supported files up to 2 MiB added through `Map` travel with the project. Larger files and formats
that cannot be embedded are read from a path only Python can see: they draw in `to_png` but not
in the app. Use a zip for a Shapefile. The whole project goes across after each change, so
simultaneous changes do not merge: the later one wins. A change made in the app replaces Python's
project, so `m.undo()` undoes only what Python did since.

The app is the [web app](installation.md), loaded from https://web.rustgis.app, so the
notebook needs to be online. `Map(url=...)` or the `RUSTGIS_WEB_URL` environment variable points
it at another copy (a self-hosted one, such as one built with the
[Dockerfile](installation.md#self-host-the-web-app-with-docker), or `trunk serve` in
`apps/rustgis-web`). Settings you change in the widget last until the cell is run again: an
embedded app keeps nothing in the browser.

The project, with the data that travels with it, goes to that app through the browser
(`postMessage`); nothing goes to a server. The app runs in your browser, so with the default
address your data stays on your machine. Point `url=` only at a copy of the app you trust.

The widget receives public addresses and cleaned executable parameters. Recognized credentials
in supported fields are removed, so protected layers can remain empty there; a warning counts
affected layer addresses. User data, foreign notebook source and opaque parameters are kept
unchanged and may contain credentials: review them before sharing the project with a widget.
When the widget sends a project back, Python can retain credentials only for
unchanged, uniquely matched sources from its last exchange that still match its current project.
Changing or replacing a source can require signing in again in Python. Exchange notices are
available through `m.notices()` on the `Map` or `MapWidget`.

## The open desktop app

`rustgis.connect()` works on the project you have open in the RustGIS desktop app, from any Python
on the same computer: a notebook in JupyterLab or VS Code, a script, a prompt. The map changes as
you call it.

```python
app = rustgis.connect()

app.layer_names()
app["Cities"].style("graduated", field="pop_max")
buffers = app.run_tool("buffer", input=app["Cities"], distance=100)
app.zoom_to(buffers)
app                                                 # the map as it is now, in a notebook
```

First let it in: in RustGIS, open **Analyze › AI Assistant**, choose **Connect my agent** and click
**Let your Agents Control RustGIS** (RustGIS remembers it). The connection uses the app's [MCP server](mcp.md#mcp-over-http), so it follows
the same **Connected agent access**: at Ask or Project folder, a call that reads or writes other
files, uses the internet or replaces the project waits for your approval in RustGIS, for up to 15
minutes. No separate setup is needed: the address and token come from the app's own port and token
file, or from the `RUSTGIS_MCP_URL` and `RUSTGIS_MCP_TOKEN` environment variables. Only this
computer's own addresses are taken.

### Open in JupyterLab

**Analyze › Notebook › Open in JupyterLab** does all of that for you (desktop only). It starts
JupyterLab on this computer, tells its notebooks how to reach RustGIS, and opens *Welcome to
RustGIS*, a notebook that draws on your map through `rustgis.connect()`, in your browser.

- It runs the `jupyter-lab` on your PATH, or the one the `RUSTGIS_JUPYTER` environment variable
  names. Install the package beside it, or bring it up to date:
  `pip install -U "rustgis[jupyter,geopandas]"`. An app started from the Dock or the Start menu may
  not have your shell's PATH.
- Without one, it downloads uv, Python, JupyterLab and the `rustgis` package into RustGIS's own
  folder the first time (about 1 GB on disk). A `RUSTGIS_UV` you set is used instead of its uv.
- Notebooks are in `Documents/RustGIS/Notebooks`. The starter notebook is written there once; your
  changes to it are kept.
- While it runs, programs that have this app's token can control RustGIS, as with **Let your Agents
  Control RustGIS** and under the same access level. When it stops, that goes back to what it was;
  what RustGIS remembers for next time doesn't change.
- JupyterLab listens on 127.0.0.1 only and needs a token made for the run, whatever your own Jupyter
  settings say. The browser opens it through a page that is there while it runs: in your temporary
  folder, or on Linux in `Documents/RustGIS`, where only you can read it. Clicking again opens
  another browser tab on it. **JupyterLab** in the status bar stops it, and so does closing RustGIS:
  save your notebooks first. If RustGIS is killed or crashes, JupyterLab may go on running: end
  `jupyter-lab` yourself. On Windows, what JupyterLab started may also go on running if JupyterLab
  ends by itself.

### What it can do

It has the methods of `Session`, with these differences:

- `app.undo()` takes back only what was done through a connection, and `ui.*` commands are refused.
- `project_json()` isn't there: `app.save("copy.rgis")` writes the project to a file.
- Relative paths given to its methods are Python's, and `app.run(...)` sends paths as they are.
- `to_geojson` and `to_geopandas` go through a temporary file the app writes, as `to_png` does past
  2048 pixels a side or at another `dpi`: at Ask or Project folder, that asks. They give the
  features the layer's definition query shows, and can't give only the selected ones.
- A call sends at most 16 MB: write larger data to a file and add the file. A result of more than 64
  MB is refused after the command has run, with an error that says so.
- `connect(timeout=300)` gives the app longer for a slow command: 60 seconds to start it and as long
  again to finish it when left out, 600 at most. A command still running then goes on in the app.

`rustgis.NotConnectedError` says when the app isn't open, doesn't let agents in, or is too old. A
command's failure is a `RustGISError`, and what it lost a `DataLossWarning`, as in a `Session`.

## The app in a Qt application

`rustgis.qt.MapWidget` is the same app in a Qt widget, for a desktop tool or a script that opens a
window: it shows the web app in Qt WebEngine and keeps it in step with its session, as `Map` does
in a notebook. It needs PySide6 (or PyQt6 with PyQt6-WebEngine).

```sh
pip install "rustgis[qt]"
```

```python
from rustgis.qt import MapWidget                     # import it before the QApplication
from PySide6.QtWidgets import QApplication

app = QApplication([])
w = MapWidget(sample=True)                           # lang="de", url=... as for Map
w["Countries"].style("graduated", field="pop_est")   # appears in the app
w.show()                                             # or add it to a layout
app.exec()

w.info()["center"]                                   # where the app's map was left
```

`MapWidget` has the methods of `Map` (`run`, `run_in_app`, `add_data`, `w["Sites"]`, `to_png`,
`notices`, ...) and is a `QWidget`, so it goes in a layout or a dock like any other; `w.view` is
the `QWebEngineView` the app runs in. Call its methods from the Qt main thread. What the
[notebook section](#the-app-in-a-notebook) says about files, merging and the app's address holds
here too.

In a conda environment that also has conda's own Qt, PySide6 from pip may find conda's Qt plugins
instead of its own and fail to start ("Could not find the Qt platform plugin"). Use a separate
environment for it, or point `QT_PLUGIN_PATH` at the `Qt/plugins` folder of the PySide6 package
(and `QTWEBENGINEPROCESS_PATH` at its `Qt/libexec/QtWebEngineProcess`).

## Commands

Engine actions are commands with an id and JSON parameters: the same ids the ribbon, the
[command line](cli.md) and the [AI Assistant](user-guide/assistant.md) use.
`Session.run(id, ...)` runs them, with parameters as keyword arguments, a positional dict, or
both (keyword arguments win). It returns the decoded command result and raises
`rustgis.RustGISError` when the command fails. The exception has three attributes, each `None` when
not known: `code` (an [error code](user-guide/error-codes.md)), `subject`
(`{"kind": "layer", "id": 3}`, the one layer of the active map the call names) and `outcome`,
`"unchanged"` when the project is as it was and the command reaches nothing else, or
`"projectUnchanged"` when the project is as it was but a file, service or setting the command
reaches may not be. UI-only commands (`ui.*`) need
`Map.run_in_app`, as in the notebook example above.

A command runs to its end before `run` returns, but not holding Python's interpreter lock (the
GIL): other Python threads keep running while it works, as do renders, layer reads and the
keychain reads of `use_saved_secrets`. Native RustGIS calls, including calls on different
sessions, take turns because connection activations are shared by the process. Waiting for
another native call also releases the GIL; unrelated Python threads remain free to run.
Ctrl+C (`KeyboardInterrupt`) is raised only once the command has ended. So a trend over a data
cube (`cube.trend`) keeps the Script pane's bounds here (2 billion pairs compared, a STAC search
of 2,000 items); run a larger one, such as a trend over a state, with `rustgis-cli run` (see
[the command line](cli.md)).

```python
s.commands()                                        # every command, with its parameters
s.tools()                                           # the geoprocessing tools
s.describe("layer.symbology")                       # one command's (or tool's) parameters
s.run("labels.field", layer="Cities", field="name")
s.run("map.goToXY", {"lon": 114.1, "lat": 22.4, "scale": 2_000_000})
s.notices()                                         # drains (text, is_error) pairs since last call
s.undo()
s.redo()
```

A command's `path` of `~`, `~/…` (or `~\…` on Windows) is in your home folder; `~x.png` and
`~user/file` are used as given. A relative one is read from the saved project's folder, or, before
the project is saved, from Python's working folder. On Windows, `C:out.png` stays relative to drive
C's working folder: give a full path. Not paths to resolve, and used as given: `sourcecoop.list`'s
`path` (a prefix in the bucket), `gp.setGeolibre`'s `path` (a program) and a plugin command's
parameters.

A notice that says a command lost data, and has a [loss code](user-guide/loss-codes.md), is also raised
as a Python warning: `rustgis.DroppedWarning`, `ChangedWarning`, `ApproximatedWarning` or
`AssumedWarning`, all subclasses of `rustgis.DataLossWarning`. The warning's `code` (such as
`"dropped.ring"`) and `kind` say which, `url` is the code's entry in the guide, and its message is the notice's text with the code. The
notice stays in `s.notices()`. Python's warning filters decide what happens, so a script can turn
losses into errors and allow the ones it expects:

```python
import warnings

warnings.filterwarnings("error", category=rustgis.DataLossWarning)
warnings.filterwarnings("ignore", category=rustgis.DroppedWarning, message=r"(?s).*\[dropped\.ring\]")
s.add_data("storms.rss")                            # raises on any other loss
```

A warning turned into an error is raised after the command has run, so what it changed is kept.
Losses that don't have a code yet are only in `s.notices()`.

`run_tool` runs a geoprocessing tool and returns the layer it made (a list when it made several),
or the tool's own result for one that selects or makes a table. Layers can be given as `Layer`
objects or by name; tools take layers by name, so of two layers with the same name the upper one
is used:

```python
s.describe("buffer")["params"]                      # input, distance, units, dissolve, output
rings = s.run_tool("buffer", input=s["Cities"], distance=50, units="Kilometers")
rings.style("single").set_transparency(50)
```

The common view commands have shortcuts too:

```python
s.set_center(114.1, 22.4, scale=2_000_000)          # bearing= and pitch= tilt and turn it
s.zoom_to(s["Cities"])                              # or a box: (west, south, east, north)
s.bounds                                            # what the map shows now
s.set_basemap("paper")                              # paper, midnight, ocean, atlas, blank
s.set_basemap("blank", color="#F1EADF")             # blank on a coloured page
s.add_tiles("https://tile.openstreetmap.org/{z}/{x}/{y}.png", name="OpenStreetMap")
```

The GeoLibre and Whitebox tools run as they do in the app, through the `geolibre` program
(see [Analysis](user-guide/analysis.md)). `rustgis.load_plugins()`, or
`Session(plugins=True)`, loads the [plugins](plugins.md) installed for the desktop app.

`Session(threads=4)` sets the most threads one piece of work uses (1 to 1024, never more than the
cores), for the whole process, every session in it included; `s.run("gp.threads", threads=None)`
goes back to the default, the cores up to 16 (see [Environments](user-guide/analysis.md#analysis-workflows)).

`Session(read_budget_mib=512)` caps the memory for complete chunked feature reads across all
sessions in the process. The cap is given up to three-quarters of the computer's memory less
what RustGIS holds, and no more than is free; a larger cap is lowered to that, and `s.notices()`
says so. Omitting the argument leaves the current setting in place. Use
`s.run("gp.readBudget", mib=None)` to return to Automatic.
See [Large files](user-guide/data.md#large-files).

### Saved connections and secrets

`rustgis.Session(use_saved_secrets=True)` loads the desktop app's saved connection definitions
and lets `connection.login` and project sources use their remembered database passwords, S3
keys and web-service logins (Basic authentication or an API key in a header or query parameter),
and files on NASA's Earthdata data servers the remembered Earthdata Login token (which,
like a token given with `earthdata.login`, then serves every session of the process).
Secrets are read lazily from the system keychain, only when a command needs one, under
the desktop's rules: the same connection ID, kind and address or S3 endpoint; web-service logins
require the same connection ID, exact origin and login definition. Parameters given to a command,
and environment credentials selected by a connection, take precedence over saved secrets.
Changes to the connection definitions aren't saved back to the desktop preferences.

The default is `False`: nothing reads the keychain or desktop preferences, so scripts and CI
remain opt-in. If the keychain is unavailable, locked or refuses access, the session emits one
`WARNING` record through `logging.getLogger("rustgis")` on its first failed access. With no
logging configured, Python prints it to stderr. Unreadable or malformed desktop preferences
produce a separate diagnostic during session construction; a missing preferences file is normal.

These are log records, not Python warnings: warning filters cannot replace a successful result
or hide the original `RustGISError`. Each session reports its own failure. A logging handler or
filter that raises cannot change the operation's result; the diagnostic falls back to stderr.
A command that doesn't need a secret neither touches the keychain nor emits a keychain
diagnostic. On macOS, Keychain may ask once per item whether the Python executable may read it;
**Always Allow** stops that question for that executable and item. Until such a question is
answered (or a locked Secret Service on Linux responds), the command that asked waits, and so do
other RustGIS calls in the process, even on other sessions; other Python threads keep running.

For web-service connections, `s.run("connection.login", id="c1", apiKey="…")` keeps the key
only for the session; `remember=True` opts a Basic password, header key or query key into the
OS store. If saving fails, the session login still works and a warning says it was not remembered.
`s.run("connection.forgetLogin", id="c1")` deletes only the saved login, leaving the session's
login usable. `connection.logout` retains the saved login but blocks automatic reuse for the
rest of the session until an explicit `connection.login`. See
[Web-service logins](user-guide/data.md#web-service-logins) for matching and HTTP confirmation.

An ArcGIS-token connection (`auth="arcgis"`) takes `s.run("connection.login", id="c1", token="…")`, or
`s.run("connection.generateToken", id="c1", tokenEndpoint="https://host/arcgis/tokens/generateToken", password="…")`
and then `s.run("connection.tokenStatus", id="c1")` until its `pending` is false (`connection.cancelToken`
stops it); the password is sent in that one request and kept nowhere.

## Data in and out

```python
s = rustgis.Session(sample=True, data=["parcels.gpkg"])
roads = s.add_data("roads.fgb", name="Roads")
sites = s.add_geojson({
    "type": "FeatureCollection",
    "features": [{"type": "Feature", "geometry": {"type": "Point", "coordinates": [10, 50]},
                  "properties": {"name": "Site A"}}],
}, name="Sites")

gdf = s["Cities"].to_geopandas()                    # a GeoDataFrame in EPSG:4326
big = s.add_geopandas(gdf[gdf.pop_max > 5_000_000], name="Big cities")
s["Cities"].to_geojson()                            # a FeatureCollection dict
big.to_file("big-cities.gpkg", crs="EPSG:3857")     # GeoJSON, CSV, FlatGeobuf, GeoParquet, …
```

A GeoPackage export through `Layer.to_file` or `share.exportLayer` writes a new file and refuses
an existing `.gpkg`, unless told to add a table to it or replace one of its tables; its other
tables are kept:

```python
roads.to_file("big-cities.gpkg", mode="addTable", table_name="roads_2026")
big.to_file("big-cities.gpkg", mode="replaceTable")   # its table named for the layer, "Big cities"
```

`add_geojson` also takes any object with `__geo_interface__` (a Shapely geometry, a GeoSeries).
`add_data`, `add_geojson` and `add_geopandas` return a `Layer` for a single layer, a list for
multiple layers (every feature table of a GeoPackage, or the layers GDAL reads from one file,
such as points and lines split into a layer each), or the command result when the file adds
only standalone tables. For example, a CSV without geometry is a table. Standalone tables added
together with layers, a GeoPackage's attribute tables among them, are listed in
`s.info()["tables"]`. A GeoPackage of more than 32 tables adds the first 32, its feature tables
first (a notice says so); add the others by name with `layer=`. Extra `add_data` keyword
arguments go to `layer.addData`, such as `layer=` to choose a GeoPackage table, or `x=` and `y=`
to choose coordinate columns.

Every format the app reads works here: GeoJSON, CSV, Shapefile, GeoPackage, GeoParquet,
FlatGeobuf, KML/KMZ, GPX, GeoTIFF and the rest of [Supported Data
Formats](user-guide/data-formats.md). A layer read in place (a large file, a database table)
keeps only the features of the last view in memory (`Layer.count` is its source's total when the source says it,
the planner's estimate for a large PostGIS table, and otherwise the number
loaded now, which may be only part of the layer; for a feature layer `s.layers()` gives `features`,
the source's total or `None`, and `loaded`, what is in memory; a raster's entry has neither); `to_geojson` and `to_geopandas` read all of
its features from the source each time they're called (unless asked for the selected features
only), as Load All Features does, and rows that can't be read are left out and said in
`s.notices()`. A feature's `properties` in `to_geojson` come sorted by name; `layer.fields` has the
layer's order. `to_file` can be cheaper for a large layer: to GeoJSON, CSV,
FlatGeobuf, GeoPackage or GeoParquet it writes a chunk at a time where the source allows;
otherwise it reads the layer whole too.

Open an existing project with `Session(project="atlas.rgis")` or `s.open("atlas.rgis")`.
`s.project_json()` returns JSON with the same credential removal as Save, with notices available
through `s.notices()`. Like Save, this explicit serialization retains a bounded, process-local
credential-restoration snapshot for reopening its exact text; repeated identical text replaces
the same snapshot. It refuses unfinished imports instead of writing runtime reservations.
The widget's private peer exchange uses a separate path that never fills this save cache.
`s.run("project.openText", text=...)` opens project JSON without an intermediate file. `to_png()`
returns PNG bytes even when it also writes a file; omit the path to keep the image in memory.

## From source

The package lives in `apps/rustgis-python`, built with [maturin](https://www.maturin.rs).
Install the [source-build prerequisites](installation.md#from-source) and use a Python 3.12+
virtual environment. From the repository root:

```sh
python -m pip install "./apps/rustgis-python[test]"
python -m pytest apps/rustgis-python/tests
```

For an editable development install, activate the virtual environment, then:

```sh
python -m pip install "maturin>=1.9.3,<2"
cd apps/rustgis-python
maturin develop --release
```

Saved-credential regression tests use an injected store, so they never access your keychain:

```sh
maturin develop --release --features test-stores
python -m pytest tests/test_saved_secrets.py
```

Rebuild without `--features test-stores` afterward to restore the OS backend. CI builds one test
wheel with the injected store and runs the suite once; distributed wheels keep default features.

To require the Qt tests, install the `qt` extra too and set `RUSTGIS_TEST_QT=1`. They run
offscreen with one `QApplication` kept alive for the test session, and with WebEngine's GPU
turned off (`--webEngineArgs --disable-gpu`): otherwise WebEngine sets up EGL on a thread of
its own, where Mesa reads the environment, and a test or library adding an environment variable
at that moment can crash the process (glibc's `setenv` may free the environment array that
`getenv` is reading). Qt tests create widgets with the `make_widget` fixture, which destroys
each widget and its message bridge at test teardown.

Its version is the RustGIS version, and each release publishes wheels to PyPI.
