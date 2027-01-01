# Workspace

Tools for working across maps and views, and for setting up the app the way you like it.

## Projects

**Project › New**, **Open**, **Save** and **Save As** manage `.rgis` project files; older
`.rgisx` projects still open. A project keeps its maps, layers, styles, layouts, tables, tasks,
models and other project items together. In-memory feature data is saved in the project;
streamed layers reopen their sources, and file-backed rasters reopen their files. Keep those
sources accessible when moving a project. See [Project items](data.md#project-items) for
templates, packages and files for individual items.

A project saved while a layout is open opens on that layout, also from a package, from a
recovery copy and in the web app; saved on a map, it opens on the map view. Opening another
layout isn't an unsaved change: save the project to keep which one is open. An older RustGIS
refuses a project saved with a layout open; save it on the map view for it to open there.

A project file holds the features of every layer loaded whole (GeoJSON, KML/KMZ, GPX, and
Shapefiles of up to 100,000 features), so a project of many such layers grows large. How large a
project can be saved and opened follows the computer's memory: on the desktop, as much as a
quarter of it holds open (about 1.3 GiB of project for every 16 GB), from 512 MiB up to 4 GiB; in
the web app and a 32-bit build, 512 MiB. Save refuses a project past it, rather than writing one that can't be opened
again, and Open refuses a larger file, saying its size, the limit, and how much memory a computer
needs to open it. Save and Open also refuse a project whose shapes take over four times
that limit in memory, as a file with millions of empty or one-point parts does (Open applies the same
limit to map and layer files). A project saved on a
computer with more memory may need one like it to open. A project package (`.rgispkg`) holds
at most 1 GiB once unzipped (256 MiB in the web app), its project and its files together, as zip
archives do here; the package file itself is smaller. `gp.env` reports the limit as
`projectBytes`. A GeoPackage, FlatGeobuf, GeoParquet or Shapefile of more than 100,000 features
(or any, added with `"stream": true`) is read in place and stays out of the project file; a
smaller one is loaded whole.

A layer kept in the project is saved in the coordinate system it is held in: a layer read from a
file in its own system (a UTM Shapefile, say) keeps that system and its coordinates to the last
digit, and opens again held as it was, drawn, edited and exported as before. Layer files, map
files, project and map packages, autosave and recovery keep them too; a mobile map package that
simplifies its layers does so in longitude/latitude and saves them there. Such a project, map or layer
file needs this version or a later one: an older release refuses it, naming
`native-coordinates`, rather than read its coordinates as longitude/latitude. Layers in
longitude/latitude are saved as before and don't need it.

**Open** also accepts a project package (`.rgispkg`), as do drag-and-drop and the desktop
command line. A package opens as a new, unsaved project; Save writes a plain `.rgis` file.
Opening or creating a project clears undo history; saving does not.

A project, package, template, map, layer or style file, or a field package brought back, received
from the internet reaches only the internet: one opened by its web address (`?project=`), or given
as text by the AI Assistant, MCP or a plugin. An address it names on this computer or the local network isn't read. A file you
open from your own disk reaches your own servers as before. Either way, opening a file that names
such addresses says how many, and names the first three. One that something received from the
internet named earlier in the session stays held, and the notice says so.

This version already reads format 2, a newer `.rgis` format
([#1853](https://github.com/opengeos/RustGIS/issues/1853)), when the file needs nothing this
version lacks, and saves it in the format it writes today. A project, package, template, map,
layer or layout file that needs something this version can't read (what it lists under `requires`) is
refused, naming what it needs, rather than opened without it; one of a newer format still asks
you to update RustGIS.

A `•` after the project's name in the title bar means it has unsaved changes. Undoing or redoing
back to the state you last saved clears it. Before the desktop app discards unsaved changes, it
asks **Save changes to…?** That happens when you quit or close the window, and when New, Open, the
World Atlas sample, a template or a project dropped on the window would replace the project:

- **Save** saves first and then goes on. A project that was never saved asks where to write it.
  If you cancel that, or the save fails, nothing is discarded.
- **Don't Save** goes on without saving.
- **Cancel** (or Escape) goes back to the project.

Commands don't ask: `project.new`, `project.open` and the rest replace the project as they always
have when a script, a task, the AI Assistant, the command line or an attached agent runs them.
The browser app doesn't ask yet; it warns before you leave a page with unsaved changes. On macOS,
**Quit RustGIS** (⌘Q) and the Dock's **Quit** don't ask yet either. With autosave on (the
default), RustGIS keeps your changes as a [recovery copy](#autosave-and-recovery) and offers them
back the next time it starts; with autosave off, they are lost, so save before you quit.

Saving removes recognized credentials from supported layer and video addresses and from
recognized task, model, notebook and history parameters. Notices count detected removals and
content that could not be checked. Unrecognized credentials can remain in addresses without a
notice. Diagnostic logging uses a broader sensitive-name list: a parameter named `auth` or
`jwt` may be hidden in a diagnostic message while remaining in a saved address. Inspect
shared addresses when a service uses names outside the recognized saved-credential rules.
The open session keeps its credentials, but a saved workflow or protected source may
need them again when reopened. User notes, feature data and opaque content are preserved.
Review addresses and preserved content before sharing a file; see
[Sharing projects and generated items](https://github.com/opengeos/RustGIS/blob/main/SECURITY.md#sharing-projects-and-generated-items)
for the supported scope.
A cloud-optimised GeoTIFF's look in its address (`#bands=…`, `#range=…`, `#dequantize=aef`,
`#scaled=1`, a data cube's fixed range too) is saved; any other `#` part isn't.

### Autosave and recovery

Desktop autosave keeps unsaved work. When it needs a full recovery copy, it writes one in the
background and updates it every few minutes while edits continue (5 by default). Choose how
often, or turn it off, in **Settings › Autosave**
(`ui.autosave={"minutes": 10}`; `0` is off). The copy is written in the background, so a large
project doesn't hold up the app. It removes recognized layer credentials, as a saved project
does. It is kept in the `recovery` folder of the app's
[data folder](../installation.md#settings-data-and-cache-folders), not beside your project.
Saving, opening or starting another project, and choosing **Don't Save** when you quit remove it.

The first edit after opening or saving a project starts recovery right away. For a saved
desktop project, RustGIS can use the project file itself and keep just the changes. This lets
it restore edits even when it cannot make a full recovery copy. If the file has changed or
can't be opened, **Restore** uses the last autosave if one is available. Changes made after
that autosave are missing, and RustGIS says so. The project opens with **(recovered)** in its
name. **Save** asks where to write it. If no autosave is available,
the dialog offers **Discard** and **Later**. While you're still editing, RustGIS can switch
to a full recovery copy if it sees that the original file is no longer available.

When RustGIS needs a recovery copy, it keeps a record of the changes since that copy. After a
crash it can restore changes up to the last one written to disk. The record holds no passwords.
Saving clears it.

If RustGIS crashes, is closed by the system or loses power, the next launch asks **Restore unsaved
changes?**

- **Restore** opens the work unsaved. **Save** writes it back to its project file when Restore
  keeps that file. A separate recovered copy or a project that was never saved has no file,
  so **Save** asks where to write it. **Cancel** while it restores keeps what is back so far,
  and **Undo** steps back through the restored changes. If some changes can't be restored,
  do the step RustGIS names, and any after it, again. If it names no step, do your last
  changes again. **Messages** says why, such as a step that used a password or other private
  detail, or read or wrote outside the project.
  Copies skipped because they are damaged or need a newer version stay on disk.
- **Discard** deletes the copy.
- **Later** keeps the copy for the next launch.

If RustGIS crashes again before you decide, neither copy replaces the other. Up to five are kept
and offered newest first, one per launch once you recover one. Recovering never replaces a project
that has unsaved changes of its own: save it first.

The same choices are commands: `ui.recover` opens the copy, and `ui.recover={"discard": true}`
deletes it. `ui.autosave` reports the interval and any copy waiting.

Quitting asks about unsaved changes first (see [Projects](#projects)). If RustGIS is quit without
that answer (on macOS, **Quit** doesn't ask yet), it keeps a last copy of the work instead, and
the next launch offers it back, saying RustGIS was quit without saving. With autosave off, nothing
is kept. A second copy of RustGIS running alongside the first doesn't autosave, so it can't
replace the first one's copy; it says so as it starts. Nor does RustGIS autosave when its settings
folder can't lock files (some network or synced folders), where it can't tell a second copy apart.
The browser app doesn't autosave yet; it warns before you leave a page with unsaved changes.

### Session log

RustGIS keeps a **log** of the commands run in the session: what was done, when, with what, and
whether it worked. It is an audit trail of the session, for reviewing work or recalling what was
run; it runs nothing again by itself, but an entry can be copied back as a Script pane line. Every
front end goes into it alike: the app, scripts, the AI Assistant, the command line, Python and MCP.

In the app, the **History** pane has three tabs: **Tool runs**, the tools run on the project (saved
with it, and each can run again); **This project**, the session log's entries for the project open
now (two projects of the same name are told apart); and **Session log**, which shows the whole
session's log newest first: each command with whether it worked, when it started (UTC) and in which
project, how long it took, its error and its parameters (on one line; all of them on hover). It
lists the newest 200 that match and says how many there are; type part of a command's id (`layer.`,
`export`) to filter, or tick **Failed only**.

A right-click on an entry offers **Copy Parameters** and **Copy Command**, the entry as a line for
the Script pane (`gp.run {"tool":"buffer","params":{"input":"Cities","distance":10}}`; undo and redo as themselves). A script run offers
**Copy Script** and **Open in Script Pane** instead, which puts the script in the Script pane in
place of its own (Ctrl+Z, ⌘+Z on a Mac, brings that back; not while the pane runs one). Where the
log cut an entry's parameters short or took secrets out of them, copying its command or its
parameters says so, as it may not run as it ran, and its script can be neither copied nor opened:
it would run only in part. **Save Log As…** writes the whole log as CSV or JSON Lines, as the
name's extension says (CSV without one; in the browser it is downloaded as CSV, and the download
isn't itself an entry in the log, as a saved file is). **Clear Log** empties it and
**Log Commands** turns it off or on.

- **What goes in:** each command that changes the project, and each that names a file, folder,
  address or connection, reads included (an export, a download, a save, opening a file), plus
  undo and redo, with the step they took back or brought back. Reading and looking around within
  the project (listing layers, describing a tool, reading features, moving the view) is left
  out. A command run by another (a script's lines, a model's steps) is inside its parent's
  entry. A plugin can't empty the log or turn it off, and reading it (`project.log`) takes the
  file permission, since it names the files and addresses the user's commands used.
- **Each entry:** `at` (when it started, in milliseconds since 1970, UTC; for a plugin's command
  that waited for its downloads, when its last run started), `command`, `params`, `ok`, `error`
  when it failed, `millis`, how long it took, `project`, the name of the project open when it ran
  (the one it opened, for a command that opens one), and `partial`, true when its parameters were
  cut short or had secrets taken out, and, for what a session plugin's program asked
  for between the plugin's commands, `plugin`, that plugin's id (left out of `project.log` and
  JSON Lines for other entries; an empty cell in CSV). Such a request's inputs belong to its own
  entry, even when the next command answers it. New entries also carry
  `rustgis_version`, the version that executed the command, and `inputs`, the local files actually
  opened by its readers (including sidecars and a script's child commands). SQLite journal/WAL
  companions and a DuckDB database's `.wal` present at read time are included too. Each fingerprint has
  an absolute `path`, `size` in bytes, `modified_ns` (nanoseconds since 1970 UTC, as text), and
  `sha256` when cheaply available. RustGIS reuses existing digests or hashes buffers already in
  memory up to 8 MiB; it never rereads a large input just for the log. Streamed, random-access
  and larger inputs have `sha256: null` and a `hash_unavailable` reason: compare their size and
  modified time instead, which cannot prove identical content. Unavailable size or modified time
  is `null`. Repeated identical observations are combined; different observations of one path
  can appear separately. Each entry keeps at most 100 fingerprints; `inputs_omitted` counts
  those left out (absent or zero when none), and a notice reports the omission. Joined steps
  share this limit and update one omission notice with the cumulative count. Turning logging off
  also stops fingerprint collection on background jobs started while it is off. The log captures local reads RustGIS makes; it cannot enumerate files
  opened internally by another program or include metadata the browser's upload did not supply.
  GDAL conversions name the original local file, including cache hits; DuckDB conversions name
  the explicitly supplied local database, when there is one. A later read of a conversion names
  the original as it was when the conversion was opened, not as it is by then. Conversion caches
  and temporary GeoPackage copies and reloads of files just exported are excluded. ER Mapper
  headers include their `DataFile` beside the header, or, when they name none, GDAL's default
  (the header's name without `.ers`) when it is there; observing them never adds a validation
  requirement to conversion. A folder another program opens (a File Geodatabase read through GDAL)
  lists the files inside it, up to 1,000 files 8 folders deep and 10,000 files and folders looked at. Where a list can't be complete (a
  larger folder, a header that couldn't be read, a data file elsewhere or missing, a linked ER Mapper
  dataset), a fingerprint of that path carries `incomplete`, saying why, and has no size, time or
  digest; these marks are kept when an entry's list is cut to 100.
  The desktop and the phone show a project before its local raster files are read, so
  its `project.open` entry (and that of `project.openText` or a project made from a template)
  names each such file with `incomplete` set to `read after the project showed: not listed`
  until the read lands; the entry then lists the file as any input. A large tiled GeoTIFF read in
  place, waited for or not, is listed by its size and time, with its `.aux.xml` sidecar if it has
  one. A read that fails, is cancelled, is reloaded first or is stopped by another project opening
  keeps the mark and gives why in parentheses. A file that two layers read keeps its mark until both reads have landed, and
  for good, with why, if either failed; what each read saw is listed. A layer removed while its file
  is read never lands, so its file's mark stays. An entry cleared from the log before the read lands
  is not brought back, and one left with logging turned off keeps its mark as it was. Files
  landing past the 100-fingerprint limit are counted in `inputs_omitted` and in the entry's one
  omission notice, which is updated as more land.
  Older exported entries lack these optional fields, so their version and inputs are unknown.
- **For the session only:** the log is kept in memory, across the projects opened or made in the
  session, until RustGIS closes or the log is cleared. A saved project, its recovery copy, a
  package or a template carries none of it, so sharing a project shares no log. Reading, writing
  out, clearing or switching the log doesn't change the project and is no undo step; undoing a
  command doesn't take its entry back. Steps that undo takes back as one (a held arrow key
  nudging an element) are one entry, with the last one's parameters. Each copy of RustGIS (the
  desktop app, a browser tab, a Python program) keeps its own.
- **No secrets:** the parameters lose passwords, keys and tokens as History's Copy as code does, and
  so does an error's text; a document given as text (a map, a project) or a file's contents in
  base64 (any text made only of base64's characters, so a long path with no dot too), past 200
  characters, is kept as its size only (a shorter one is kept, its secrets taken
  out as any other text's), and an SQL `CREATE SECRET`'s options as `(…)`. A secret written
  as plain words, with no name or address form (a password typed into a note), isn't recognised:
  look at an exported log before sharing it. Each entry's parameters are clipped to about 4 KB of
  JSON (a long text is cut, a list keeps its first 100 items), its error to 500 characters and a
  `…`, and the log keeps its last 10,000 entries, the oldest dropped first (the pane and an
  export say how many were dropped, and which: the oldest, or older plugin entries). Plugins' commands take
  at most 1,000 of those places: past that, a plugin's new entry pushes out an older plugin entry,
  not one of the user's.

From scripts: `project.log {"since"?, "until"?, "command"?, "failed"?, "limit"?}` lists entries,
newest last (`command` is an id, or the start of one ending in a dot, `layer.`; `limit` is a whole
number, 100 by default and at most 1,000, with `count` saying how many match), and
`project.exportLog {"path": "log.csv"}` writes it out as CSV (one row an entry, the parameters as a
JSON column, followed by plugin, project, RustGIS version, inputs as JSON and the count of inputs left out) or JSON Lines (`.jsonl` or `.ndjson`), as the path's extension says;
any other extension (a `.json`, a project) is refused, whatever `format` is given.
`project.clearLog` empties it (leaving its own entry) and `project.logCommands {"on": false}` stops
it (what is there stays).

`project.sessionScript {"format"?, "path"?}` writes the log as a script that does the session's
work again in a new session: Python for the [`rustgis` package](../python.md) (`"format":
"python"`, the default), or one `command-id {json}` line each (`"format": "command"`), which the
Script pane, `script.run` and the MCP `run` tool take. Each entry is a numbered comment with its
time, then its command. An entry the script can't run as it ran is a comment saying why: one that
failed, one whose parameters were cut or had a secret taken out, one a plugin asked for while it
ran, one that read a file that is no longer there, an undo or redo after a step the script
doesn't make as it was made (it would take back another), any undo or redo in the command format
(a script is one undo step), and the commands that read or write
the log and the history's code. The log doesn't keep the view or which map and layer were active:
a map export notes that it drew the view of the time, and a command that leaves out its layer acts
on the one active when the script runs. In the command format, a script the session ran
(`script.run`, the `run` tool) is written as its own lines, since a script can't run a script, and
a script past 10,000 lines says to run it in parts. A log that starts in a project already open
starts the script by opening its file, when that is known (not saved elsewhere since). What the
log no longer holds, cleared or turned off, is said at the top, and with a
[`dropped.session-commands`](loss-codes.md#dropped.session-commands) notice. With a `path` (a
`.py`, `.sh` or `.txt` file) it is written there too. Without a path the answer has
`{fileName, text, commands, comments}`; with one it has `{fileName, commands, comments, path}` and
the file, not the answer, holds the script text (in the browser nothing is
written at `path`: the command answers with a pending download, and the answer once it is delivered
keeps `text`). History's **Save as Python Script…**
covers geoprocessing runs only; a [notebook](layouts.md#presentations-and-notebooks) (`notebook.save`) holds code you write
yourself.

### GeoLibre projects

**Open** on desktop or **Project › New › GeoLibre Project…** opens a `.geolibre` or legacy
`.geolibre.json` file as a new map in the current project. Existing maps stay in place.
The same import is available to scripts:

```text
project.importGeolibre={"path":"watershed.geolibre"}
project.importGeolibre={"url":"https://example.org/watershed.geolibre"}
```

The command also accepts JSON `text`, base64 `data`, and `dir` for moved local data files.
An absolute data path is tried first, then its filename under `dir` (the project's folder by
default). A desktop project may reference files outside that folder; import projects you trust
to select those files. Browser imports can use inline GeoJSON and web addresses; local paths need desktop.
A web app link such as `?project=https://example.org/watershed.geolibre` imports the same map.
A GeoLibre project read from the internet (by `url`, a link, or JSON the AI Assistant, MCP or a
plugin gives) reaches only the internet, as other [received projects](#projects) do.
This startup link takes precedence over other data/style links so download timing cannot change
which map receives them.

The map keeps its view, bookmarks, background, layer visibility and opacity, and supported vector
styles and field labels. The result includes `map`, `layers` and per-layer `notes`, distinguishing
approximated presentation from skipped sources. Newer format versions are read as far as possible
with a note. Unsupported layer kinds and project sections are reported rather than silently lost.

Colour classes, proportional sizes and the two combined are supported. A combined
colour-and-size style keeps its classes' colours and sizes each point by its field, by radius as
GeoLibre does (**Size by** in the Symbology pane); graduated colour class boundaries are
retained; a proportional size alone uses RustGIS's area scaling. Label halos use RustGIS defaults. Tile overlays draw above feature
layers, and nested groups become flat folders with inherited visibility and opacity retained.
Local data paths require a locally opened project or an explicit `dir`; URL and pasted-text imports cannot read local files without that folder.
URL data downloaded in the browser fills its reserved layer position when it arrives; wait for
those downloads before saving. Saving is refused while imported layers are still downloading. Recovery copies retain completed work and omit unfinished layers. A browser import can queue at most 16 whole-file downloads
(fewer if other downloads are queued, active, or awaiting completion); a larger batch is refused before creating its map.
Split that project into smaller imports or use the desktop app. Streaming tiles and COGs do
not consume those download slots. Desktop GeoLibre URL imports wait for each download on the calling thread, which can pause the interface.
Each request, including a remote MBTiles archive, has a 60-second timeout; download larger archives locally before importing. Zarr sources use their saved variable and dimension indices,
or the first supported variable when those choices are absent. Imported Zarr stores are read
one at a time with a 128 MiB download-buffer limit; larger slices must be reduced or opened
through the desktop data workflow.

### ArcGIS Pro layers and maps

On the **Project › Start** page, choose **ArcGIS Pro Layers…** under **New Project**, or drop
a `.lyrx` or `.mapx` file to make a new map. Undo removes the map. The command line, Python
and scripts can run
`project.importArcgisPro={"path":"places.mapx"}`. With inline JSON or XML (`text`) or
base64 (`data`), pass `dir` for the folder that holds the data.

The desktop reads local feature data referenced by the document, including shapefiles,
GeoJSON and named layers in GeoPackages and file geodatabases. Feature classes in a
feature dataset are opened by their name in the geodatabase. Only open documents
you trust. The Assistant and MCP cannot approve hidden file reads.
The browser receives the document through the file picker. It cannot read neighbouring
files. Unavailable data leaves an empty layer and a notice. On desktop a missing
file geodatabase is identified by `error.file-not-found` in that layer’s note.

The importer reads feature layers, groups, visibility, transparency, simple symbols,
unique values and manual breaks. It uses solid fills and strokes and round point markers. RGB, HSV, grey and
unprofiled CMYK colours retain their opacity. CMYK uses the standard unprofiled
fallback formula, so printed colours can differ. A layer with no renderer takes the default symbol. Hidden classes and
the hidden default category use transparent symbols. A notice counts
each symbol whose original opacity is lost. A class break with an omitted upper bound ends at zero.
An explicit invalid bound drops that class with a notice. A unique value can come
from a field or a simple concatenation such as `$feature.city + ", " + $feature.state`.
A sum of two fields is reported as an unsupported expression.
A single group's heading is kept over the classes; the headings of several groups are counted.
Other expressions, marker artwork, labels, pop-ups, tables and raster layers are among
the details reported in Messages. The returned `notes` give the layer, loss code and count.
Editor and cache settings and inactive display filters do not generate warnings.
Column aliases are applied when the field exists. Messages count hidden fields that
become visible and custom number formats. Lab colours use the ICC D50 white point and colours outside
sRGB are clipped with a notice. Check the result before saving. The original
document is never changed.

The reader accepts CIM 2 and 3 documents up to 8 MiB, less when memory is tight.
It limits nesting to 48 levels, groups to eight levels, layer definitions to 512 and
structural tokens to 200,000. Split a larger map into layer files. Project archives,
layouts, style libraries and web maps are outside this command.

### QGIS projects and styles

A QGIS project (`.qgs`, or a `.qgz` archive) opens as a new map of the current project: **Open**
on the desktop, or **Project › New › QGIS Project…** (`project.importQgis={"path": "…/towns.qgs"}`).
The QGIS Project picker filters for `.qgs` and `.qgz` files on both desktop and web.
Its layers come in the layer tree's order, each from its file (GeoPackage, Shapefile, GeoJSON,
GeoTIFF and the other formats RustGIS reads, a GPX file's waypoints, routes
or tracks), a CSV of points or WKT geometry, XYZ tiles (raster or vector, from their address),
an MBTiles file on this computer (raster or vector), a PMTiles archive (raster or vector, a file
or a web address) or a web service, unchecked layers and groups hidden. A web service's layer
comes in as **Add Web Data** adds it, from the service: a WMS or WMTS layer; a WFS feature type or
an OGC API collection, as features in the QGIS layer's style (a filter of the form `SELECT * FROM t
WHERE …` becomes its definition query; another query is noted); an ArcGIS feature layer (of a
feature or map service) as features, a map service's map or one of its layers drawn alone (the whole
map, noted, when the service doesn't list that layer), an image service's image, or a vector tile
service's tiles in the service's own style; a WCS coverage, read once over the view the project was
saved with (all the way round a pole it holds), or whole when the project has no saved view RustGIS
can use (or no coordinate system its view could be read in), noted either way (QGIS asks for each
view). A WMTS layer is drawn from the service's Web Mercator tile matrix set where it has one, else
from one in its own system, noted, as QGIS's choice of set isn't read. An OGC API collection its
service answers with tiles comes in as tiles, its filter and style noted; one that offers only
tiles, which a QGIS OGC API Features layer can't name, is left out, noted. Two layers on the same tiles (two map service layers drawn
as its whole map, say) come in once, noted. A login the layer used (a user name and password, a
token or key, or QGIS's saved authentication) isn't carried over and is noted: the service is asked
with the login saved in RustGIS for it, if there is one. Other source settings RustGIS doesn't read
(a WMS layer's own style, say) are noted by name (the first 32, the rest counted); one with no
value, which may be a key written on its own, is taken as a login, never named. A service that
doesn't answer, or doesn't list the layer, leaves that layer out, noted. In the web app, a web
service's layer is left out, noted: add it with **Home › Add › Add Data › From Service**. On the
desktop, the import runs in the background, with its progress (layers done of the project's) and
Cancel: the map comes in once every layer has been read and every service has answered, and a
cancelled import adds nothing. A service whose login RustGIS keeps is asked with that login, which
is opened first if it isn't yet (a saved login read, or a choice of connection asked for); one that
can't be opened leaves the layer out, noted. A memory
layer comes in empty with its fields, as QGIS opens it (QGIS doesn't save its features). A
virtual layer that selects every column of one file's layer (`SELECT * FROM t`, with or without
a `WHERE` clause, its fields named with or without the table, or no query) comes in as that
layer, the clause its filter; another query, or one on a layer that isn't a file's (a memory,
CSV, database or web layer), is noted. A file or CSV layer without geometry (such as a GeoPackage attribute table or a
CSV without coordinates) comes in as a standalone table, noted; its filter and other layer
settings aren't applied. Vector tiles are drawn in RustGIS's colours, noted: QGIS's own vector tile style (and a
MapLibre style it was made from) isn't read. A PostGIS or SQL Server table isn't connected to on
import. On the desktop, the notes name a saved connection to its database to log in to and add
the table from: one already saved, else one made from the project's (without its password, at
most 16 an import). Undo leaves it saved. A connection by service name, or with values an
address would have to escape, is noted without one. The layer tree's groups come in
as [layer groups](index.md), nested as in QGIS (to eight levels and 2,000 groups; the layers of
groups past that go in the group holding them), open or closed, each layer in its group with its
own box; a group drawn as one (a QGIS group layer) takes its visibility range and its
opacity, the opacity applied to each of its layers. Web tile layers (XYZ, and WMS layers drawn as tiles) can't be in a group and come in
outside it. The layers draw in the layer tree's order, also when the project sets an order of
its own (noted). The map takes the project's
coordinate system and its saved view (or its layers' extent, when that view shows none of them),
with no basemap and no graticule, as QGIS draws it. When the project's or a layer's authority
code is QGIS-local (`USER:…`), blank, or unknown, RustGIS builds the coordinate system from its
embedded WKT (preferred) or PROJ definition, keeping its datum transformation (`TOWGS84` /
`+towgs84`) when present and noting any datum approximation or unusable definition. The map takes
such a system as its projection only when an EPSG or ESRI code names it; a custom one leaves the
map in Web Mercator, with an
[`approximated.map-projection`](loss-codes.md#approximated.map-projection) notice. For sources
without a coordinate system of their own (such as an ASCII grid or Shapefile without a `.prj`
file, or a DXF), the layer's embedded definition supplies the source coordinate system without
overriding a standalone `.prj` on an ASCII grid or Shapefile (the DXF reader never reads a `.prj`
sidecar, so DXF always takes the layer's definition). A project in degrees (EPSG:4326 and other supported
longitude/latitude systems) opens in the Equirectangular projection, the plate carrée QGIS draws
it in; a map QGIS turned keeps its rotation. The project's bookmarks come in at their places (from
the coordinate system each was saved in), turned as QGIS turns them; their groups are noted. Its
relations come in as [relationships](editing.md#data-design) between the layers that came in; one
on several pairs of fields relates by the first, noted. A relation to a layer that came in as
several tables relates to the one table with its field, noted as a guess. It isn't made, and is
noted, when several of those tables have the field, or when a layer related to itself has its
two fields in two different tables.
A layer whose time QGIS reads from a date field (or starts at one) is bound to the
[time slider](#views-and-tools) on that field, the slider left off, as QGIS opens a project with
its time navigation off: every feature draws until it is turned on; the
project's own span and steps, when it sets one, are noted. The import is one undo step.
Relative layer paths resolve from the project's folder on desktop. In the browser, relative
file sources cannot be resolved and are listed in the import notes.

Each layer keeps its look:

- **Renderers**: single symbol, categorized (as Unique Values, a category's merged values each a
  class, its "all other values" category the rest; by a field, or by an expression as Unique
  Values by that [expression](cartography.md), its boolean categories matching true and false;
  one that can't be read on the layer draws every feature with the first category's symbol
  that's switched on, or nothing when no category is, noted),
  graduated (as Graduated Colors, by a field: ranges by an expression are noted and drawn with
  the first range's symbol), and
  rule-based: as Unique Values on a field where every rule picks values of that field at every
  scale (an else rule the rest), else as Unique Values by an
  [expression](cartography.md) that gives each feature the first rule it meets, each rule a class
  named by its label. A rule's condition is its filter and its parents' (an else rule's: that
  none of its siblings draws the feature, at their scales), and its scale range, as `@map_scale`
  (a rule inside another within both ranges; a switched-off rule takes the rules under it). A
  top-level else rule draws the rest. QGIS draws a feature that several rules pick with each of
  their symbols, RustGIS with the first's: the notes say how many such features the layer has. A
  rule whose filter can't be read on the layer is left out, noted by its label; when none can be,
  or there are more than 200 rules, or they are too long for one expression, every feature is
  drawn with the first rule's symbol, noted; when no rule draws (each switched off, or none with
  a symbol), nothing is drawn, as with QGIS's null renderer (an extrusion the layer had is taken
  off). The inverted polygon renderer becomes
  [Fill outside](cartography.md#fill-outside) and the merged feature renderer
  [Merge features](cartography.md#merge-features), each drawn with the renderer inside it; the
  inverted polygon renderer's "Merge polygons before rendering", or a merged feature renderer
  around it, turns on both. As in QGIS, Fill outside goes only on a polygon layer and Merge
  features on a polygon or line layer (on another, the renderer inside draws it, noted), and an
  inverted polygon renderer around a merged feature renderer draws nothing, noted. Where the
  layer draws its features apart (styled feature by feature, extruded, or read in place from its
  file), the setting is kept and the notes say why. A style without either turns off the layer's
  own Merge features and Fill outside, as QGIS's renderer replaces the one it had, noted. The point cluster renderer becomes
  [clusters](cartography.md#layer-effects) on a point layer and the point displacement renderer
  [displacement](cartography.md#layer-effects), each drawing its points with the renderer inside
  it (around a renderer that draws nothing, nothing is grouped): its distance in millimetres, points, pixels or inches as points, held to 1 to 200 (one in
  map units or metres, which RustGIS can't group by, as QGIS's default 3 mm, noted); a cluster's
  symbol as the circle (its first simple marker's size, fill and outline colour; a fill set by
  `@cluster_color` alone, QGIS's points' colour, is read as the points' own colour, the first
  point's where they differ, noted for a layer with classes; a symbol faded keeps its opacity
  over a single symbol's colour and is noted over classes) and the number
  written on it (a font marker writing `@cluster_size`, in its colour, at four fifths of the
  circle as QGIS's default symbol does); a displacement's placement (ring, concentric rings or
  grid), its ring's colour (none where it is clear) and width, the room added to the ring, and its
  centre symbol's fill, outline and size, a circle (a clear one draws nothing and keeps its
  room, as in QGIS, and is none where it has no size and no outline; one with no simple marker is
  drawn empty, its room kept). Other symbol
  layers, settings set by expressions (drawn with their fixed values), shapes other than a
  circle and a displacement's labels beside each displaced point (the layer's own labels stay
  at each point's place) are noted. Points of
  a category or range switched off in QGIS, and the rest where no category or rule draws it, are
  left out of the clusters and the displacement, as QGIS groups only what it draws (a project
  keeping them requires `classes-switched-off`, which an older RustGIS refuses). A layer
  that isn't of points, or a raster, draws neither, noted, and either style takes the place of a
  layer's heat map, clusters or displacement of another kind, noted, as does one replacing a
  layer's own settings of its kind with different ones. Inside another of them, only the outer
  one is drawn, noted. The 2.5D renderer becomes an
  [extrusion](cartography.md#layer-effects): the roofs' colour as the fill, raised by its height
  (a number above 0, a field, or a field times a number above 0, in the layer's units and
  converted to metres; a field may give a height for rows it holds no number in, as
  `coalesce(to_real("floors"), 4)`; features whose field holds no number above 0 (or, with such
  a height, a number of 0 or less) lie flat, counted, or for a
  layer read in place said without a count; another expression, a layer in degrees or a missing
  field lies flat, and an extrusion the layer had is taken off), walls shaded when its wall
  shading is on and a cast shadow when its shadow is. The roofs rise straight up RustGIS's
  oblique view, not at QGIS's angle, and the walls take the roofs' colour shaded: both noted. The
  heat map renderer becomes a [heat map](cartography.md#layer-effects) on a point layer: its
  radius in millimetres, points, pixels or inches as points, in map units converted to metres by
  the QGIS project's coordinate system as QGIS draws it (a style imported on its own by the
  layer's, noted; a source not yet open taken as metres, a degree as 111,320 m and a Mercator's
  units (Web Mercator's or another's, its own unit and scale) as ground metres at the latitude of
  the middle of the layer's extent, one factor for every point, or by the system's metres per unit
  where the layer has no place to scale at, each noted) and held to the heat map's range (noted);
  its weight expression, each point counted as QGIS counts it (a field named on its own as it
  is, its empty values counting nothing and text that isn't a number 1; an expression, the field's name in quotes too, that gives no number counting 1; a weight that
  doesn't read on the layer, or measures geometry, is left out, each point counting 1, noted);
  its fixed maximum, or none for the densest place in the view; and its colour ramp, a gradient
  with its stops or a preset ramp's colours, each over an equal share of the densities as in
  QGIS. RustGIS fades the lowest fifth of the densities in from transparent, so the ramp's
  colours there are made as much more opaque, and a ramp that starts clear draws as in QGIS
  where it grows opaque no faster than that fade; where it does (or has too many stops for the
  positions this adds), RustGIS draws it fainter there, or otherwise between its own stops, noted. Where QGIS paints its ramp's
  first colour over the whole view, RustGIS still fades it. RustGIS
  picks its own render quality (noted where QGIS's isn't its default), draws no diagram over a
  heat map and
  draws its own colour bar in the legend, without QGIS's legend settings and labels: each noted. A
  negative weight
  adds nothing in RustGIS, where QGIS takes it off (noted for a heat map with a weight). A layer
  that isn't of points, or a raster, takes no heat map, noted, and a style with another renderer
  takes a heat map's place, noted, as does a heat map style replacing a layer's own heat map
  settings with different ones.
- **Symbols**: simple fills, lines and markers with their colours, widths in any unit, offsets,
  caps, joins, dashes and the symbol's opacity; a line's simple lines as stacked strokes, its
  rendering passes as their levels when the renderer draws in symbol levels; marker and hashed
  lines as strokes of markers or hash marks, at their places (intervals, vertices, the ends, the
  middle), turned with the line, their markers' offsets and angles kept; QGIS's line markers, on
  points and along lines, as hash marks; interpolated lines as strokes that
  [fade along the line](cartography.md#symbology) between the colours their ramp gives their two
  ends (a ramp with other colours between, or in steps, noted; one whose ends take their values from
  a field or an expression in the middle colour, and a width that changes along the line as the one
  halfway, noted too); arrow lines as strokes
  drawing an [arrow](cartography.md#symbology) of their widths, heads, half, curve and placement,
  filled in their fill symbol's colour and outlined in its outline's (a fill of a pattern or of
  several layers in its one colour, a hairline outline 1 point wide, noted with the loss codes
  [`approximated.arrow-line`](loss-codes.md#approximated.arrow-line) and
  [`dropped.arrow-line`](loss-codes.md#dropped.arrow-line)); font markers as
  characters of their font, on points and along lines; raster image and SVG markers as
  [image markers](cartography.md#symbology) of their PNG, JPEG or SVG (embedded in the file, or a
  file of their own, relative to the project's folder or, in a style, to the style's; an SVG in its
  layer's fill, outline and outline width where it takes them, as `param(fill)`), on points
  (anchored where QGIS anchors them) and along lines; a marker symbol of several layers, or one
  shifted, turned or anchored off its centre, as a point's marks (their rendering passes as their
  levels in symbol levels; a lone marker at a pass above 0 kept as a mark, so it keeps its
  level, unless an expression sets its colours and it turns as the layer's markers do: then it
  is the plain marker, at level 0, and the import says so); a marker angle taken from a
  field (`"field"` or `- "field"`) as the layer's rotation field; a fill symbol of several layers
  as stacked fills, its brush patterns (horizontal, vertical, diagonal, cross) and line pattern
  fills as hatch lines, point pattern fills as markers on their grid, gradient and shapeburst
  fills with their colours or colour ramp, and the fills not drawn yet (dense brushes, SVG, raster
  and random fills as a tint of their colour). In symbol levels, a fill symbol's layers keep their
  rendering passes as their fills' levels, and its outline's pass as the layer's outline level
  (classes whose outlines are at different passes all drawn at the highest, noted).
- **Draw effects**: a drop shadow and an outer glow become the layer's
  [drop shadow and glow](cartography.md#layer-effects): the shadow's offset distance and angle,
  the glow's spread, the blur, colour and opacity, sizes in any unit as points (a blur saved
  before blurs had a unit in pixels, converted as QGIS converts it). So that they draw as in QGIS
  4.4.0, the blur in RustGIS's settings is one and a half times QGIS's, and a glow's spread half
  of QGIS's (QGIS fades a glow out across its spread; RustGIS widens it whole, then blurs it).
  The renderer's effect (the whole layer's) is read as it is, an outer renderer's (a point
  cluster's) before the one inside it, whose shadow or glow is left out, noted, where the outer
  one has one of that kind. A symbol layer's shadow or glow, where the renderer has none of that
  kind, draws under the whole layer rather than under each feature in turn, noted; different ones
  in a layer's symbols take the first, and ones besides the renderer's are left out, each noted.
  A renderer drawn with its first class or rule's symbol (its ranges or rules by an expression
  RustGIS can't class by) takes only that symbol's. An annotation's or a layout item's shadow or
  glow is left out, noted, as are those of a pattern fill's lines and markers and of a point
  cluster's or displacement's own symbol (RustGIS draws the centre its own way). A glow coloured by
  a ramp takes its first colour, a shadow or glow over the symbols is drawn under them, one drawn
  without them (no Source effect with it) is drawn with them, and a blending mode other than
  normal (a shadow's default multiply too; RustGIS draws both beneath the layer, normally) is
  drawn as RustGIS blends, and a setting that doesn't read takes QGIS's default, each noted.
  Inner shadows and glows, blurs, colour effects, transforms, stacks inside a stack, shadows and glows that only change the next effect
  and effects of other kinds are left out, noted. These notes carry the loss codes
  [`dropped.style-effect`](loss-codes.md#dropped.style-effect) and
  [`approximated.style-effect`](loss-codes.md#approximated.style-effect).
- **Layer settings**: opacity, layer and feature blending, visibility range, filter (subset string), and the
  reference scale.
- **Diagrams**: pie charts as pie [diagrams](cartography.md#diagrams), their slices in QGIS's order and
  direction from its start angle, with the categories' colours, the background, outline,
  opacity and size (fixed, or between two values, which RustGIS takes as the sum of the
  categories, noted when QGIS sizes by something else). A pie QGIS lays counterclockwise lists
  its categories in reverse in RustGIS's legend, the order its slices run clockwise; the legend names
  each category by its field, and a label QGIS gives it otherwise is noted. Sizes and
  outlines past RustGIS's largest, and diagrams QGIS leaves out where they overlap, are noted.
  A category by an expression, or on a
  field the layer hasn't, is left out, noted. Histograms, stacked bars and text diagrams are
  left out (RustGIS's bar diagrams draw each category's share, QGIS's histograms its value), and
  scale ranges, distances from the feature and data-defined diagram settings noted.
- **Annotations**: each annotation layer, and the project's main one (on top, as "Annotations"),
  as a [graphics layer](cartography.md#graphics): markers, lines and polygons in their symbol's colours, sizes and widths;
  point text, rectangle text and text along a line as text graphics, with their font size,
  colour, weight, slant, letter spacing and alignment; pictures (PNG and JPEG) fitted in their box;
  a rectangle text's or picture's background and frame as a rectangle. They are taken from the
  layer's coordinate system to the map's and drawn in their z order. RustGIS centres a text
  graphic on its point, draws it level and with its own halo, and draws text along a line level
  at the line's middle, all noted. RustGIS draws a graphics layer's texts after all layers, so a
  text QGIS draws under a shape, or under a layer above, comes out over it (noted). A picture
  whose aspect is locked keeps it on the map, as QGIS does; an import keeps at most 64 MiB of
  pictures as stored (base64, about 48 MiB of PNG or JPEG files), and those past it are left out
  (noted). SVG pictures, callouts and annotations QGIS
  keeps switched off are left out, noted.
- **Rasters**: singleband grey as a stretch from black to white, singleband pseudocolour as a
  stretch along its colour map (interpolated), as Classify (discrete) or as Unique Values (exact),
  paletted as Unique Values, multiband colour as RGB and hillshade as Shaded Relief; with the
  contrast enhancement's bounds as the stretch (following the view when QGIS works them out from
  the canvas), brightness, contrast and gamma, bilinear resampling, and the values its
  transparency, clipping and no-data settings hide as the raster's mask. One of these numbers past
  what RustGIS takes is drawn as the nearest it does, noted with the loss code
  [`changed.repaired`](loss-codes.md#changed.repaired).
- **Labels**: simple and rule-based, each rule a label class whose SQL clause is its filter and
  its parents' (an else rule's: none of its siblings'), with the text's field, size, colour,
  bold, italic and letter spacing, its font family (drawn in it where it is installed, else in
  RustGIS's label font), its buffer as a halo of its colour, opacity and size, its background as
  a rectangle (filled and outlined as its fill symbol says, padded by its size, its corners
  rounded), its wrapping (its wrap character and length, and how its lines line up, "follow
  placement", QGIS's default, as the side the label sits on: centred over a point, so a value
  of several lines comes in centred as QGIS draws it), its placement (Parallel and Curved along lines,
  around and over points), its repeat distance along lines, its offset from a point (and on a
  point layer, its distance around the point, as an offset upwards) and its scale range.

Projects and styles from QGIS 1 and 2 read too: their legend gives the layers' order, and the
older names of the same settings are read.

A label's text that is an expression (not only a field) carries over as its class's text
expression, and its data-defined size (turned from the text's unit into points), colour and
rotation as its [expressions](cartography.md#labeling); QGIS 2's counterclockwise rotation is
turned clockwise. Other data-defined label settings are noted by name, and a colour expression
on see-through text is drawn opaque, noted.

A symbol's data-defined size, fill and outline colours, outline width and marker angle carry over
as the layer's [symbol expressions](cartography.md#symbols-by-expression), sizes turned from the
symbol's unit (millimetres, points, pixels, inches; map units at the reference scale) into points, where RustGIS's [expression language](expressions.md) reads them. A marker of several layers
scales them all with the size one of its layers takes, their offsets too (noted where QGIS leaves
an offset as it is); a marker drawn as marks (several layers,
or one shifted or turned) leaves its colours and outline widths by expression out, noted, and so
does a line of several strokes. They apply to every feature, so a layer whose classes set a
different one leaves that one out, and a layer with a class switched off leaves all of them out,
noted. One using a
function or variable it lacks, or a field the layer hasn't, is noted and left out.

A size (or a line's width) QGIS's size assistant scales from a field's range of values, straight or
by area, with features of no value at the symbol's own size, comes in as RustGIS's own: Proportional
Symbols for points of one symbol sized by area, else the layer's size by field (beside its classes,
or a line's width). Any other assistant of a size, a width or an angle (Flannery's or another
exponent, points of one symbol sized straight, another size for no value, an expression's values),
and of a label's size or angle, comes in as the expression that scales as it does; a curve drawn by
hand isn't followed (noted: its values scale without it), and a colour assistant isn't read, noted.

The project's print layouts come in as [layouts](layouts.md) of the project, each page a layout of
its own (a second page as `Plan (page 2)`), named as QGIS names them (numbered when the project has
a layout of that name). Their items are placed where QGIS draws them, from any of QGIS's units, in
QGIS's drawing order: map items as map frames showing the map the import makes, at the extent and
turn each shows; labels as text, with their font, size, colour, alignment, margins and turn, and
`[% … %]` expressions as the tokens that print the same (`@layout_page` as `{page}`, the layout's
name as written, the project's title as `{map}`, the map's name, or as written on a page without a
map), or in RustGIS's format, noted (`now()` as `{date} {time}`, `@map_scale` as `{scale}`,
`@project_crs` as `{crs}`, the map's coordinate system by its name, nothing on a page without a
map); braces in a label's own words become parentheses, noted, so they don't print as tokens; older
QGIS 3 labels keep their font and colour too; a page keeps its paper's colour; pictures from their
PNG or JPEG files, or kept in the project as written (a picture kept inside a `.qgz` isn't read,
noted: save it as a file beside the project and point the item at it); rectangles and ellipses with
their fill, outline and rounded corners; and lines and polygons as straight lines along their
edges, with arrowheads. Scale bars, north arrows and map overviews show the frame of the map item
they follow, on their page: a scale bar in RustGIS's nearest style (a single box, ticks or a
stepped line), with its label placement and, within what RustGIS takes, its units (metres,
kilometres, feet or miles; others RustGIS's choice, with its own abbreviation), divisions (several
before zero, which QGIS splits one division into, drawn each whole), text size and unit label, each
change noted; its fixed division length kept in a length unit RustGIS
reads (in metres where RustGIS chooses the units; a bar this makes longer than its box drawn past
its right edge, noted), and other division values (a bar QGIS fits to
its width, one in degrees, map units, inches or another unit RustGIS doesn't convert, or a length
missing, zero or out of range) chosen anew to fit its box, noted; a numeric scale bar as a text
printing `{scale}`, the scale of the layout's first map (noted when it follows another); a north
arrow (QGIS's is a picture) as RustGIS's arrow, noted; an overview as an
extent indicator in its outline's colour, its fill noted. A legend lists the project's layers with
every class, or, filtered by its map, what the map draws, or its own list of layers in its order
(the project's others left out) under its own names for them; it takes its rows' text size and
colour, its columns and its symbols' size, and shows `<all other values>` only where a layer has
that category or an ELSE rule. Its groups (listed flat), its classes' own labels and rows, hidden
layers it lists (unless filtered by its map), one of two layers of a name, a layer kept whole
across columns and text styles of its own are noted; one QGIS hasn't sized yet is given room for a
row a layer, and one of a map on another page shows its page's first map, noted. One on a page
without a map is left out, noted. A map item's first grid shown becomes its frame's grid: in
degrees a graticule, else a measured grid in its coordinate system, with its step, and its step across when
that differs (a step in millimetres or centimetres on the page as map units at the map's scale when the
grid is in its map's coordinate system, else RustGIS's own), lines, ticks inside the map and their
length, line colour and width, and its annotations' sides (following a map turned a quarter),
direction, format and size. A grid with no step in either direction, unless fitted to the page, draws
no lines in QGIS and isn't read (a zebra, line border or nautical frame it has, which QGIS still draws,
is noted): the next grid shown is taken instead. Further grids, zebra, line border and nautical frames,
crosses and markers (drawn as lines), ticks outside the map (drawn inside) and annotations outside it
on some edges only (all drawn inside), offsets, lines one way only (drawn at one step both ways), a
step on the page (drawn at round map coordinates and labelled with them), annotations' own fonts,
decimals and formats RustGIS writes otherwise, a side of latitudes or longitudes only on a map turned
other than a quarter or half turn or with grid lines running askew across it, steps finer than RustGIS
draws (or unchecked, when the map's extent doesn't convert to the grid's coordinate system), a step
fitted to the page and a coordinate system that
doesn't read are noted. An attribute table's first frame becomes a table of the layer it lists,
showing its page's first map: its columns of fields (an expression, or a field RustGIS doesn't read
as one such as a GeoPackage's fid, left out), its first sort column (by an expression, in the
layer's order), its most rows (1 to 500), its header and its cells' text size and colour. It is
widened to hold its columns as RustGIS draws them (QGIS fits a table's columns to their text),
within its page, noted. Headings of its own (headed by the fields' names), its frames past the
first, several sort columns, its filters (all the layer's features listed, as its definition query
keeps them), a text format that doesn't read (10 pt black), its grid lines
(drawn as banded rows), background, cell styles, column widths, alignment, wrapping and text styles
of its own are noted. One on a page without a map, of the atlas's feature or a relation's children,
of a layer that didn't come in, with no column of a field, or past the 100,000 columns an import's
tables keep is left out, noted. A layout's atlas becomes a [map series](layouts.md#map-series) on each page
with a map following it, stepping that page's first such map through the coverage layer as it
came in, a page a feature, at the atlas map's margin, its pages named by the field the page name
expression names (one by another expression, or a field the layer hasn't, named by their numbers);
`@atlas_pagename`, `@atlas_featurenumber` and `@atlas_totalfeatures` print its page there, and
`@layout_page` the layout's own page. Its filter and sort (a page for each feature, in the layer's
order), a hidden coverage layer (shown), a file name pattern or a PDF for each feature (one PDF
of all), a fixed or predefined scale or an atlas of points (zoomed to an area around each
feature), a margin a map series doesn't take, a first feature too small for a frame's largest scale
(shown at 2:1) or without geometry the map can place (the map at its extent in QGIS), an atlas over
several pages (a map series on each, stepping on its own), a map following it with its view turned
other than by quarter turns (each feature fitted by its box turned with the view, which may leave
more room round it than it needs), clipping to the feature, further maps
following it on a page (kept at their extent) and its page printed on a page without its map (kept
as written) are noted. One of a layer that isn't the project's or didn't come in as a feature layer,
that has no features or is read in place, or with no map following it, is left out, noted. Labels'
and pictures' backgrounds and frames, a map's frame, hidden items, locked ones and every turn but a
map's carry over. What a layout can't hold is noted: HTML and other items, SVG pictures, scale bars'
subdivisions and other styles, groups (their items kept on their own), turned maps (drawn upright),
a picture's image turned inside its box, stretched or clipped pictures, a polygon's fill, a map's
background colour, label styling RustGIS's text lacks (underlines, buffers, shadows), blending, and
settings set by expressions.

QGIS filter expressions (a layer's filter, label and renderer rules) carry over: those that are
SQL (fields compared with values, `LIKE`, `IN`, `IS NULL`, joined by `AND`, `OR` and `NOT`) as
before, the rest (functions, arithmetic, `CASE`, `@map_scale`) as they are, for the
[expression language](expressions.md), QGIS's map scale (`@map_scale`, `$scale`) read as RustGIS's
(see below), in filters and in data-defined symbol and label settings. One it can't read on the layer (a function or variable it
lacks, a field the layer hasn't) is noted and left out, as is one measuring with `$area`,
`$perimeter` or `$length`, which QGIS gives in the project's units. RustGIS matches text ignoring
letter case (`=`, `IN`, `LIKE`, `<`, `>`, `BETWEEN`), where QGIS's rules, and `=`, `IN`, `<`, `>` and
`BETWEEN` in a GeoPackage's or virtual layer's filter, tell case apart (GDAL's `LIKE` ignores case in
a GeoPackage's filter too, SQLite's in a virtual layer's ignores it for ASCII letters). A Shapefile's
filter, read by OGR SQL, ignores ASCII case in `=`, `IN`, `<`, `>` and `BETWEEN` too, and tells it
apart in `LIKE`. A layer whose filter or rules compare text that way is noted, as is a `NOT IN` list
holding `NULL`, which QGIS takes as unknown and RustGIS skips. What RustGIS doesn't draw as QGIS does is drawn as
near as it can, or left out, and said: the import's notes list, layer by layer, what was
approximated (vector tile styles, text matched ignoring letter case, a memory layer's fields of kinds RustGIS hasn't as text, gradient and shapeburst fills' offsets left out and colour ramps other than gradients drawn from their first colour to their last, SVG, raster and random fills and dense brushes as a tint of their colour,
raster image and SVG markers whose image RustGIS can't use as circles (one at a web address, which it
doesn't fetch, on a network share (`\\host\share`, `file://host/share`), a relative name with `://` in it, or kept inside a `.qgz`; one a field or an expression gives, which RustGIS doesn't evaluate; a file that doesn't open or isn't a PNG, JPEG or SVG; one past
2 MiB of base64, 2048 × 2048 pixels or as much to draw, an SVG with filters, text, images, animation or links to other files, the images it keeps or the pixels or memory of marker images it decodes
until it restarts; an SVG of QGIS's own library, which RustGIS doesn't bring),
custom parameters a style gives an SVG marker left unapplied, an SVG marker in its layer's colours
as a circle when a field or an expression sets its colours or outline width, image markers of a fixed aspect ratio in their image's own,
see-through ones opaque and those anchored off their centre along lines centred,
dashed polygon outlines solid, label halos with sharp corners drawn round and blended ones drawn
over the map, label backgrounds of other shapes drawn as rectangles, label distances from lines
and polygons, a distance around points moved straight up, labels wrapped at a shortest line
length or justified, values outside a graduated renderer's ranges in its first or last class, file options
such as `layerid` that RustGIS doesn't read, groups showing one layer at a time as ordinary groups,
a group layer's opacity applied to each of its layers and its blending mode drawn as Normal, a
relation on several pairs of fields related by the first, features shown over time from a start date
alone, events lasting a fixed time shown at their date, a layer accumulating its features over time, features at the very end of a time step) and what was skipped (group layers' draw effects, other data-defined
settings, draw effects other than drop shadows and outer glows, label callouts, contours and other raster
renderers RustGIS has no match for, PostGIS and SQL Server tables, WFS and other sources
RustGIS doesn't read, virtual layers with other queries, histogram, stacked bar and text diagrams, joins, virtual fields, a layer's other styles,
time from an expression, a fixed range or redrawn as the time changes, a raster's or a service's time, the print layout items above, QGIS 2's print composers, QGIS 3's older annotation balloons, map themes,
bookmark groups and bookmarks the map's projection doesn't reach, polymorphic relations and its time span and steps). A database
password in a project never reaches the notes.

A QGIS layer style (`.qml`) styles the selected layer the same way, a feature layer or a raster:
**Import QGIS Style…** in the Symbology pane (`style.importQgis={"layer": "Roads", "path":
"…/roads.qml"}`). A raster style that reads a band the raster hasn't is noted and leaves the
raster as it was. On a raster still loading (a remote file), the bands can't be checked yet: the
style is applied, noted as unchecked, and a band the file hasn't is drawn from its last band.
In the desktop app the style file and its raster image and SVG markers' files are read in the
background, with Cancel: the layer is styled once they are read, and a cancelled import leaves it as it was.
For a call by the Assistant, an MCP agent or a plugin, Import QGIS Style reads only marker
pictures embedded in the style; a picture named by file is drawn as a circle and noted as
`dropped.style-picture`, whatever approval the user gave. A QGIS project import from an attached
agent with an explicit full grant follows the same rule. The user's own imports read the pictures.
A picture that cannot be read for any caller is drawn as a circle and noted as
[`dropped.marker-picture`](loss-codes.md#dropped.marker-picture). This includes a missing or
unreadable file, an address RustGIS does not read, an image or import limit, and a relative name
when the import has no folder.

A file added with a QGIS style of its base name beside it (`landuse.qml` beside `landuse.tif`,
`roads.qml` beside `roads.shp`) takes that style, as QGIS applies it when it opens the file: Add
Data reads it as Import QGIS Style does, with the same notes, names each layer the file gave, and
says that the style was applied (or why it wasn't, leaving the layer as it was added). One Undo
removes the layer and its style. `"qgisStyle": false` in `layer.addData` leaves it unapplied.
For the Assistant, agents and plugins the style is one of the files Add Data lists before it
runs, and only the pictures embedded in it are read, whatever the call was allowed or approved:
those it names by file could be anywhere, and are noted as not read. A
ZIP or KMZ, a folder (a File Geodatabase) and the layers of a QGIS or GeoLibre project take no
style beside them: a project's layers keep the project's own style. Saved in a RustGIS project,
a layer keeps the style it has there when the project is opened again.

In the browser a picked file has no folder to look in, so pick or drop the `.qml` together with
the file (`roads.qml` with `roads.shp`, `roads.shx` and `roads.dbf`): it is applied to that file's
layers in the same way, a ZIP's included, and isn't opened as a file of its own. Only pictures
embedded in such a style are read; one it names by its file is noted. A file that opens a dialog
first (a DXF drawing, a text opened with Add Delimited Text) or doesn't open doesn't take it,
and that is said: once its layer is added, apply the style with Import QGIS Style. The same style can be given
to `layer.addDataBytes` and `layer.addDataText` as `"qgisStyleText"`. Such style text reads only
embedded pictures for every caller; a picture it names by file is reported as
[`dropped.marker-picture`](loss-codes.md#dropped.marker-picture).

RustGIS works out a map's scale with the OGC's 0.28 mm screen pixel, QGIS at 96 pixels to the
inch, so the same view is a larger scale in QGIS; scales from QGIS (reference scales, visibility
ranges) are multiplied by 0.945 on the way in, so a layer shows at the same zoom in both.

The other way, **Export QGIS Style…** in the Symbology pane (`style.exportQgis={"layer": "Roads",
"path": "…/roads.qml"}`) writes a feature layer's look as a QGIS layer style, which Import QGIS
Style (and QGIS) reads back: its Single Symbol, Unique Values or Graduated Colors renderer with each
class's symbol and label, a point layer's Proportional Symbols and the sizes (a line's widths) by a
field's range of values on a marker or a plain line (as QGIS's size assistant), its markers (shapes
and font characters) and points' stacked marks (hash marks as QGIS's line markers), its
lines' stacked strokes with their dashes, offsets, caps and joins, markers and hash marks along
them (as QGIS's marker and hashed lines), arrows (as its arrow lines) and gradients along them (as
its interpolated lines, which QGIS has since 3.20; on a dashed or offset stroke, the colour halfway,
noted), its polygons' fills
(colours, hatch lines, dots, and gradient and shapeburst fills with their colour stops) and outline,
sizes, colours and angles from fields or expressions (and a point's angle from a field) on a plain
marker, line or fill, on stacked marks their size, which scales them and their offsets together as
in QGIS, and a field's angle, its symbol levels, opacity, blending and visibility range, and its reference
scale. Around the renderer it writes the layer's drop shadow and outer glow as the
renderer's effects; Merge features and Fill outside polygons as QGIS's merged feature and inverted
polygon renderers (both: "Merge polygons before rendering"); point clusters and point displacement
as QGIS's renderers of them, with the cluster's circle and number, filled with the points' own
colour (`@cluster_color`) where it has no fill of its own, and the displacement's placement, ring
and centre symbol; a heat map as QGIS's heat map renderer, its ramp faded in over the lowest fifth
as RustGIS draws it (QGIS paints a ramp's first colour over the whole view), with the places it
turns (a custom ramp's own stops, the edges between a qualitative ramp's swatches), and its weight
counting nothing where it gives no number, as RustGIS counts it; and an extrusion as QGIS's 2.5D
renderer, its height in the layer's units (with its fixed height for rows whose field holds no
number, and for every row where the layer no longer has the field), the walls in the roof's colour,
lit where RustGIS lights them, with QGIS's shadow for a cast shadow, raised straight up the map. Its
labels are written as QGIS's: the Default class alone (on and with no clause) as simple labels, else
each class a rule of rule-based labels by its clause (a class switched off, switched off), with its
text (a field or an expression), font (QGIS's Sans Serif where it has none), size, colour, weight
and slant, letter spacing, halo as QGIS's buffer, background, wrapping and line alignment,
placement, offset, distance from its line, repeat and overrun along a line, weight as QGIS's label
priority, scale range, and size, colour and angle by expression; the layer's features are an
obstacle to labels only where RustGIS's are. Graduated Colors' first and last classes are written
open, as RustGIS draws a value below the first bound or above the last in those classes. Symbol
sizes are written in millimetres, which QGIS takes at 96 pixels to the inch as RustGIS's points are,
label sizes in points, and scales divided by 0.945. What the style can't hold yet (label callouts,
other places tried round a point, every label drawn where they crowd, diagrams, colours,
widths and angles by expression on stacked symbols, lines' widths by a field's range of values on
stacked strokes, masks), isn't in a
style at all (definition queries, which QGIS keeps on the layer as its filter, and time windows),
QGIS has no setting for (bins, display filters, draw priority, an extrusion's base and walls facing
away, and labels' viewing distances, stacking, smaller sizes, order by expression, room round them,
duplicates left out, repel, guides, names fitted to their lines and other places tried along a line
or inside a polygon), a style can't keep undrawn (Merge features or Fill outside kept but not drawn,
clusters or
displacement kept under a heat map) or a 2.5D renderer can't draw (an extrusion of a layer with
classes, or of a layer in degrees, written flat) is said with
[`dropped.qgis-export`](loss-codes.md#dropped.qgis-export), as are the point symbols kept under a
heat map; sizes by a field's range under an expression's, left out, classes, label classes, label text, sizes,
colours and angles by an expression, written as RustGIS has it, labels beside a line's middle,
written centred on it, image markers, written as circles, gradient and shapeburst fills, written as
their first colour, and an extrusion, raised by QGIS on the map rather than in RustGIS's oblique
view, with [`approximated.qgis-export`](loss-codes.md#approximated.qgis-export). A heat map's weight
gets a plain notice: a weight below 0, if there is one, takes heat off in QGIS (RustGIS adds
nothing), and a field of text's values that aren't numbers count 1 there. A raster's or a graphics
layer's style isn't written.

## Layers pane terminology

- **Active layer**: the one layer that commands needing a layer act on, including the
  Style and Data tabs, attribute table and Zoom To Layer. It is always part of the layer
  selection. Use "active layer" rather than "current layer" or "selected layer" for this role.
- **Layer selection**: the layers picked together in the Layers pane for an action on all
  of them, such as removing, showing or hiding, moving or grouping. It is kept with the open
  project's state and is not saved in the project file. Use "layer selection" rather than
  "multi-select" or "layer set".
- **Feature selection**: the features picked in a layer, shown by its count badge and the
  Selection view. A bare "selection" always means feature selection. Layer selection picks
  layers, so it is a separate concept.

## Panes and command search

The left pane has tabs for **Layers**, **Browser** and **Data Sources**. Right-hand panes
such as **Tools**, **Symbology**, **Labeling**, **Format** and **AI Assistant** remain open as
tabs: select a tab to bring it forward, or its × to close it. Right-click a tab to close it,
the other panes or all panes; an overflow menu lists tabs that do not fit.

### A pane in a window of its own

**Detach**, in a tab's right-click menu, moves that pane to a window of its own, for a second
monitor: a system window on the desktop, a window inside the app in the browser. Its tab closes in
the right pane, and with no other tab open the map takes the room. Several panes can be out at
once, each in its own window. It is the same pane, not a copy: a symbology change made in its
window shows on the map at once. **Attach**, at the top of the window, or closing the window, puts
the pane back as a tab, at the place its tab had when it left (last, after a restart). With
several panes out, the place is counted among the tabs open when each left, so panes put back
one by one can come back in another order. Closing the pane (its command, or `ui.pane.window`,
with `{"close": true}`) closes its window, with no tab. The tab strip's **Close**, **Close
Others**, **Close All** and the × at its end close tabs: a pane in its window stays out, and
closes with its window. `ui.pane.window` does either:
`{"pane": "Symbology", "detached": true}` or `false`, and without `"detached"` the other of the
two. The panes that go to a window are **AI Assistant** (`Assistant`), **Symbology**,
**Labeling**, **Tools** (`Geoprocessing`), **Layer Properties** (`LayerProperties`),
**History**, **Bookmarks**, **SQL** (`Sql`), **Notebook**, **Report**, **Presentation**,
**Infographics**, **Shared Items** (`Shares`), **Tasks**, **Workflow Manager** (`Jobs`),
**Profile**, **Diagnostic Monitor** (`Diagnostics`), **Messages** (`DiagnosticLog`) and a
plugin's panel (`Plugin`). The ones that follow the map's tools or a choice made in the main
window (Annotate, Editing, Data Design, Directions, Workflows, Web Data, Format, Time Series and
Script, which has its own window) stay in the right pane.

A plugin panel's window has the panel's title and holds one panel: opening another plugin's panel
replaces it, and disabling or removing the plugin closes it. A pick made from it brings the main
window forward, where the map is, and Esc in either window ends it. Which panel was open is not
kept when RustGIS closes: after a restart the window opens when you next open a plugin's panel.

Opening a pane that is in its window, from the ribbon or Command Search, brings its window forward
instead of opening a tab, even with no layer selected for Symbology, Labeling or Layer Properties.
A saved pane set gives no tab to a pane that is in its window. Turning the AI Assistant extension
off closes its window. While the File menu is open, the pane windows are hidden, as the right
pane is. In the desktop window the shortcuts with Ctrl (⌘) work as in the app and
other keys stay in the window. A modal dialog, a question or the command search comes up in the
main window, which comes forward; the pane's window waits, greyed, and says why. Which panes are
out, and where each desktop window was and how large, are kept in your settings, not in the
project, and come back the next time RustGIS starts; a window whose place is off every monitor
opens over the main window. The touch interface has no pane windows.

Right-click a map or layout tab (or its entry in Browser) to **Rename**, **Duplicate**,
**Move Up**, **Move Down** or **Delete** it. The map's entry at the top of the Layers pane has
the same menu. A map's menu also pastes copied layers onto it and, for the map in view, has
**Coordinate System…** (see [Projections](maps.md#projections)). Deletion asks for
confirmation; a project must keep at least one map. Drag a map or layout tab to another place to
change the order of the maps or the layouts (maps stay before layouts); near the ends of a strip
whose tabs don't all fit, the tabs scroll. In Browser, drag a map or layout up or down its list
the same way; near the Browser's top or bottom, the list scrolls, the row you drag is filled, and
a line across the list shows where it will land. On a touch screen a swipe scrolls the tab
strips and the Browser's lists; to drag a tab, a row or a layer, hold it until its menu opens,
then move your finger (the menu closes and the item follows). The map or layout in view stays
in view, each move is one undo step, and the order is saved with the project. From scripts: `map.move` and
`layout.move`, with the name and the new place (`"to"`: 0 for the first).

Click **Command Search** at the right of the title bar or on the Help tab, or press ++ctrl+k++
(++cmd+k++ on macOS). Search by command name, ID or ribbon location; analysis tools, workflow
names, plugin commands and plugin panels are searchable too. Click a result, or press Enter to
run the highlighted one: the first available result, until ++up++ and ++down++ move the highlight.
The first ten available results show a number: ++ctrl+1++ to ++ctrl+9++ and ++ctrl+0++ (++cmd+1++ …
++cmd+0++ on macOS) run them directly. Commands that need inputs open their dialog, pane or workflow when one
is available; unavailable commands stay visible but disabled, with the reason on hover.
Use scripts or the assistant for parameterized commands without an interactive entry point.

## Keyboard shortcuts

**Settings › Customize › Keyboard Shortcuts** assigns multiple keys to commands and map tools.
Click **Add…** and press the desired key combination. Escape cancels; **Assign Escape** binds Escape.
If the combination is already in use, choose **Replace** or **Cancel**.
Tab, Enter, Space and arrow key bindings can override their usual keyboard navigation actions.
Click a displayed key to remove it, **Reset {key}** (for example, **Reset Ctrl+T**) to restore a default key, or **Reset All** to restore
all defaults. These changes are saved as a user preference on this device. Copy, Cut and Paste stay
fixed. While typing, shortcuts without Ctrl/⌘ are paused, including Shift and Alt combinations. During
first-person navigation, unmodified shortcuts are paused, except Escape, Home and Delete, while the
map has the keys, and W A S D Q E walk the map only then; in a layout, the attribute table and the
Layers pane they work as usual. Browsers may
reserve some shortcuts. In Command Search, right-click a command and choose **Keyboard Shortcuts**
to open it in the editor. If saved preferences are unreadable or exceed the supported limits, the
original value is preserved and edits apply only to the current session. **Reset All** explicitly
replaces the saved shortcuts with the defaults.

The macOS native menu keeps some keys, such as ⌘Q. Its forwarded ⌘A remains available for
Select All, but cannot be assigned to another command.

Use **Import…** and **Export…** in the editor to back up shortcuts or share them between desktop,
macOS and browser sessions. Export writes `rustgis-shortcuts.json`, containing only differences from
the current defaults. `Mod` means Ctrl, or ⌘ on macOS, so the same file works across platforms.
Import merges with your current shortcuts: review the counts of bindings, conflicts and unknown
commands, plus any skipped native menu bindings and their keys, then choose **Import** or
**Cancel**. Bindings that conflict with native menu keys are left out, preserving current bindings
on those keys; the preview and confirmation report their count and keys. The file wins on other
conflicting keys; unrelated bindings stay unchanged. Unknown command ids are retained and become
usable when their plugin is installed. Import only files you trust: pressing an imported key runs
its command with the supplied parameters, which can include file writes or preference changes.
Inspect shared JSON before importing. Invalid files are rejected without changing shortcuts. Files
are limited to 100,100 bytes (including version metadata) and 1,000 records. Merged preference data
must fit 100,000 bytes. If saved preferences are unreadable, use **Reset All** before importing so
they are not silently overwritten.

The version 1 file format is:

```json
{
  "rustgis_shortcuts": 1,
  "bindings": [
    { "keys": "D", "command": "tool.set", "params": { "tool": "select" } },
    { "keys": "T", "command": "select.zoomTo" },
    { "keys": "Mod+T", "command": "table.open", "remove": true }
  ]
}
```

Conflicts count distinct keys whose final imported assignment replaces a different current binding.
Unknown-command counts cover distinct unknown command IDs among retained imported assignments, excluding
removals and overwritten records.
Records apply in file order; the last assignment to a key wins. A removal removes only the named
command and parameters at that key, so a different user binding is preserved.

Scripts and UI automation can use these UI-layer commands (the AI Assistant still refuses `ui.*`):

| Command | Parameters and result |
| --- | --- |
| `ui.shortcuts.set` | `keys`, `command`, optional `params`; replaces the key's binding. With `remove: true`, removes only that command and parameters at the key. |
| `ui.shortcuts.reset` | `keys` restores that key's default; no parameters resets all shortcuts. |
| `ui.shortcuts.export` | No parameters opens Save/download; `path` writes a desktop file; `text: true` returns the document as `text` without a file dialog. |
| `ui.shortcuts.import` | No parameters opens a file picker. `text`, base64 `data`, or desktop `path` validates and opens the preview, returning `bindings`, `conflicts`, `unknown_commands`. Pass the same document with `confirm: true` to merge and save it. |

See the [keyboard shortcut reference](index.md#keyboard-shortcuts) for project, map and editing
shortcuts, macOS bindings and text-field undo behavior. **Help › Shortcuts** lists the active
bindings in the app. Feature editing is described in [Editing](editing.md); layout deletion,
duplication and nudging have their own [layout shortcuts](layouts.md#layouts).

## Views and tools

- **Side by Side** shows a second project map beside the active one (add another map first), or
  in its window if you left it there (see **Detach** below);
  **Link Views** keeps maps at the same place and scale, and **Link Cursors** marks the
  pointer's place on the other map.
- **Detach**, at the top right of the second map, moves it to a window of its own, for a second
  monitor: a system window on the desktop, a window inside the app in the browser. The active map
  then has the whole view. It is the same second map, drawn as beside the active one: read-only,
  following **Link Views**, with the **Link Cursors** mark. You can't pan, zoom or turn it in its
  window; a 3D view is not offered there. **Attach**, at the top right of the window, or closing
  the window, puts it back beside the active one. `ui.splitView {"window": true}` (with `"map"`
  to pick the map) shows the second map in its window, and `{"window": false}` beside the active
  one. With neither `"window"` nor `"map"`, `ui.splitView` turns the side-by-side view on or off;
  `{"map": …}` alone shows that map and leaves the view on. Neither moves the second map: it stays
  beside the active one or in its window, as it was. That place is kept, but not which map: turned
  on again with neither, the view shows the first map in the project's list other than the active
  one, not necessarily the one shown before.
  With `"window"`, the active map is refused as the second one. Turned off while in its window,
  the second map goes back to its window the next time it is shown, also after a restart.
  While the File menu is open, the window is hidden. Whether the second map is in its window, and
  where that desktop window was and how large, are kept in your settings, not in the project; a
  window whose place is off every monitor opens over the main window. Showing the second map again,
  or another one, while it is in its window brings the window forward. The touch interface has no
  such window, nor its Detach.
- **Browser View** shows the project's maps, layouts, tables, styles, tasks, models, folders and
  offline areas as cards (double-click to open); **Item Pop-ups** add hover details.
- **Pane Sets** (View › Workspace) save the left pane, open right-hand pane tabs, active pane
  and ribbon tab and bring them back. The **Workflow Manager** tracks jobs (new, in progress,
  on hold, done) with the area each covers.
- **Data Sources** (Home › Add › **Data Sources**) opens the Data Sources pane; **View › Windows ›
  Data Sources** still shows or hides it. **Home › Add › Add Data › New Connection** lists each
  kind of connection (PostgreSQL/PostGIS, MySQL/MariaDB and SQL Server are left out in the web
  app) and opens its form. Saved connections are listed in the pane, not in the Add Data menu.
  Command Search finds the pane as **Data Sources**.
- **Tasks** (Analyze › Tasks, or View › Tasks) steps through a task's instructions: read the current step and do it
  yourself, with **Show Me** to find where, or click **Run** to have it done.
    - **Show Me** points at the step's command:
        - a ribbon button gets its tab opened and is outlined for a few seconds;
        - a tool is outlined in the Analyze gallery, or opened, empty, in the Tools pane;
        - a symbology step opens the Symbology pane on its layer;
        - a command no button runs opens Command Search on its name.
    - **Record Task** (in the pane, or Analyze › Task) turns an exercise into a task: do it once, and
      each command that changes the project becomes a step. Panes, dialogs and moving the view
      aren't recorded, and a colour adjusted several times stays one step. **Stop Recording** makes
      the task, named as typed beside it, and opens it for editing. Opening or creating another
      project ends a recording without making a task.
        - Undo doesn't remove a recorded step; delete it with Edit Steps.
        - A task holds at most 200 steps, and a step's parameters at most 4 MB: add large data to
          the project before recording.
        - Steps keep their parameters as they ran, file paths included (a file you added, say), so
          check them before sharing a task. A command run on the selected layer names it, so the
          step replays on that layer whichever is selected then; where two layers share a name it
          replays on the first, so rename one first (the recording says so). A command holding a password, key or token (a database
          connection, a signed address) isn't recorded, nor is data added from a download, which is
          kept for the session only, nor are Paste Symbology, Paste Layers, and Paste or Paste
          Special from the menu, which use what was copied in the session (a paste with the
          keyboard is recorded with the text it pasted). A plain `key` parameter that doesn't read as an access key (a
          field or a lookup key, say) is recorded, and the recording warns that it might be one:
          delete that step before sharing the task if it is.
    - **Edit Steps** gives each step ▲ ▼ to reorder it, **Edit** for its title and instructions, and
      **Delete**. A recorded tool's step is named after the tool.
    - In the Browser pane, a click on a task opens its steps; **Run All Steps** is in its context
      menu.
    - On the desktop, a run's tools, routes, simulations and queries are worked out in the
      background first, as a script's are: the status bar shows **Run Task** and **Cancel**, and a
      cancelled run adds nothing. From the first step of any other kind, the rest holds the window
      until it finishes, except the task's SQL query steps before any step that reaches outside the
      project, which still run in the background.
    - A task from a file (`.rgistask`, or inside a project or a package) can't read or write files,
      use the network, run other software or perform actions reserved to the user. Its built-in analysis tools may still name their output layers with a plain
      name: one with `/`, `\`, `.` or `:` (a folder, an extension or a drive) makes the task count
      as writing files, so write `Buffer 1500 m` rather than `Buffer 1.5 km`. GeoLibre and plugin
      tools' outputs are refused.
- **Thumbnails** for the project and for each map, from the view or an image.
- **Animation**: add keyframes (views), play them, and export the moves as a zip of PNG frames
  on desktop (the path must end in `.zip`). Each frame is 640 × 400 pixels; `animation.export`'s `width` (64 to 1920) and
  `height` (64 to 1080) each change one side, the other keeping its default, and `fps` (1 to 30, 10 by default) sets the frames a second. A value outside its range, or one that isn't a number, is refused, naming the range. A frame shows the map
  view at its current size, at each keyframe's centre, scale, bearing and pitch, fitted into the frame as an
  exported map is: a frame of another shape shows more ground on both sides of one axis, and a
  frame smaller than the view is drawn at a smaller scale, which layer and label scale ranges
  follow. That scale stops at the map's farthest and closest zooms: a frame far smaller than a
  view already zoomed out near the farthest shows only the middle of the view, cut on one side
  or both, which the export says (`dropped.view-extent`), as Export Map, Export Orbit and the time animation do for theirs, and a frame larger than a view at the closest zoom shows more ground round it. A frame whose centre the map's projection can't place, such as one on the way to a keyframe outside a UTM zone, ends the export with an error naming the keyframes it falls between; nothing is written.
  The frames are drawn from a copy of the map made as the export starts. In the desktop app **Export** draws them
  in the background, so the window stays free: the status bar shows the export, how far it has come
  and **Cancel**, which stops it between frames and writes nothing, so a file already at that path
  stays as it was. From a script or the command line the command runs to its end before it answers.
  Between two keyframes the view turns the short way round (from 350° to 10° it turns 20°
  through north) and tilts as smoothly as it moves. A keyframe added before RustGIS kept bearing
  and pitch follows the view's own as it is when the animation plays or is exported. A project
  with a keyframe that keeps a bearing or pitch (any added since) requires the `keyframe-turn`
  capability: an older RustGIS refuses to open it rather than export it unturned.
- **Time Slider** (View › Time) shows data through time, in a timeline docked under the map.

    <figure markdown="span">
      ![The Time Slider under the map at 2018, showing a layer of dated events cumulatively, with a bar for each year](https://assets.rustgis.app/images/time-slider.webp)
      <figcaption>The Time Slider in cumulative mode: every event up to 2018 is drawn.</figcaption>
    </figure>

    - **Bound to the time slider** (the Time tab of a layer's [Layer Properties](cartography.md#layer-properties),
      or the bar's **Layers** menu) picks the layer's date field: the one it is bound to already (by
      a QGIS project's import, say), else the one most of whose values read as dates, or the one
      chosen in its list. Text dates (`2015-03-01`,
      `2015-03-01T12:00:00Z`, `2015/3/1`), epoch milliseconds or seconds, and years (`1958`) all
      read; times are UTC. Only the features whose date falls in the slider's window draw (and
      show in the legend). The bar's bars count each step's features.
    - **Step** is an hour, a day, a month or a year, times a number; the slider starts in steps
      that suit the data's span. **Show** sets the window: **This step**, **Wide** (a step either
      side), **Wider** (three either side), or **Cumulative** (everything up to the step).
    - Play, pause, step, or click and drag the timeline; **Loop** starts over at the end, and the
      speed runs from 0.5× to 4× (0.8 s a step at 1×).
    - Imagery by date: a tile address with date placeholders (`{date:YYYY-MM-DD}`, `{YYYY}`,
      `{MM}`, `{DD}`, `{YYYYMMDD}`) follows the slider. Add it with `map.addTiles`, or a
      cloud-optimised GeoTIFF a file per date with `layer.addUrl`, giving its `start` and `end`.
      For example NASA GIBS daily MODIS imagery:
      `https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/MODIS_Terra_CorrectedReflectance_TrueColor/default/{date:YYYY-MM-DD}/GoogleMapsCompatible_Level9/{z}/{y}/{x}.jpg`.
    - A Zarr variable added with **Follow the time slider** (Home › Add › Add Data › Zarr…) shows
      the step the slider is at; see [Zarr stores](data.md#zarr-stores).
    - So does a WMS or WMTS layer with a time dimension, as it is added by default (**Follow the
      time slider** in Web Data's dialogs; `service.add` without a `"time"`): its requests take
      the step's time, and a slider that is off starts with the layer's times; see
      [Layers that change with time](web-data.md#layers-that-change-with-time).
    - From scripts: `time.bind` (`"layer"`, `"field"`, `"start"`, `"end"`, `"unit"`, `"interval"`, `"show"`), `time.set` (the
      window: `"start"`, `"end"`, `"unit"`, `"interval"`, `"show"`, `"speed"`, `"loop"`,
      `"format"`…), `time.goTo` (`"date"`, or `"step"` from 0), `time.step` (`"by"`, negative goes
      back), `time.fields` (a layer's date fields) and `time.unbind`:
      `rustgis-cli run --cmd 'layer.addData={"path":"quakes.csv"}' --cmd 'time.bind={"layer":"quakes","unit":"year","show":"cumulative"}' --cmd 'time.goTo={"date":"2018"}'`.
    - **Export** on desktop writes the steps as an animated GIF (`time.export` also writes a zip of PNG
      frames). Its `width` (64 to 1920, 640 by default), `height` (64 to 1080, 400 by default) and
      `speed` (16 to 60000 milliseconds a frame, the slider's by default) are refused outside their
      ranges, or when they aren't numbers. The slider, its window and the bindings are saved with
      the project; the off button turns it off and every feature shows again.
- **Time Series**: a Zarr variable's values through time at points clicked on the map, as lines on
  one chart; see [Zarr stores](data.md#zarr-stores).
- **Profile**: elevation profiles along clicked points or selected lines, auto-completed to the
  raster's edge, or across a line (a cross section), with gain, loss and a chart. Move the pointer
  along the chart to read the distance and elevation there and see that place marked on the map; a
  place with no elevation, off the raster or on no-data, reads *no data*, and a notice
  ([`dropped.calculation-result`](loss-codes.md#dropped.calculation-result)) counts the points
  without one. On a raster read in place from a file, the pane's profiles
  read the overview the layer holds, and a notice
  ([`approximated.overview`](loss-codes.md#approximated.overview)) says so; run through
  `rustgis-cli mcp` (not attached to the app) or a script outside the app, `profile.*` reads the part of the file under the line.
- **Infographics** (Home tab) summarise what's in view: counts, totals and top categories.
  **Chart this layer…** on a layer's card offers **Bar** and **Scatter**. For a scatter plot,
  choose numeric X and Y fields. Each feature with two finite values adds one point, including
  zeros. The chart reports how many features it skipped. Above 4,096 points, filter the layer
  or choose **In view** and zoom in. Both charts respect the layer's definition query.
  The default bar chart shows one bar per group. Each bar counts features or shows
  the sum, mean, minimum or maximum of a numeric field,
  over the **Whole layer** or only the features **In view**. A chart shows up to ten bars, the
  largest first; with more values than that, the tenth is one **Other** bar for the rest. A field
  with more distinct values than this computer can tally is refused: group by a field with fewer
  values, or filter first. A chart belongs to its map: it stays in the pane's Charts section while
  that map moves, hides while another map is shown, and goes when its own close button removes it
  or another project opens; **Edit chart** changes one. They aren't saved with the project
  (`info.chart` reads bars by default or points with `{"form":"scatter","x":"PM2.5","y":"AQI"}`).
- **Offline**: Download Map takes the data in view into an offline area; open it to edit, then
  Sync sends changed, new and deleted features back and refreshes it. A feature changed in the
  map since the last sync and also edited or deleted offline takes the offline version, with a
  warning naming it (Undo reverts the whole sync, restoring the map's version); an offline edit
  to a feature since deleted from the map is dropped, with a warning too. **Conflicts** keeps the
  version that lost each time, by area, until it is dismissed. A warning also names a feature Sync
  deletes whose row in a [GeoPackage table](data.md#editing-geopackage-tables) holds curves, or parts
  that weren't loaded: saving the table then deletes the only copy of them. **Package for the Field**
  and **Bring Back** carry an area to a phone and its edits back (see [Field Work](field-work.md)).
  **Feature Cache** prepares
  every layer's geometry for the current projection (Fill, Empty, Cancel, Auto Cache). On the
  desktop, Fill and turning Auto Cache on run in the background: Cancel stops the fill after the
  layer it is on, and turns Auto Cache off. In the browser, and after a change of projection with
  Auto Cache on, the fill runs at once and can't be cancelled.
- **Settings › Customize** chooses the ribbon's tabs and groups and the Quick Access Toolbar's
  extra buttons. Settings and Help always remain visible. **Help** opens the user guide and the
  **Diagnostic Monitor** (frame rate, draw time, data size).
- **Setup**: a setup file (`.rgissetup`) holds how RustGIS looks and starts, so that a class or an
  office can start alike. **Settings › Setup › Save Setup…** lists what it can hold, a checkbox for
  each part: the ribbon's tabs and groups, the Quick Access buttons, the open panes and the tab in
  front; the basemap, projection and extent of new maps, and whether RustGIS starts with the sample
  or a blank map; the theme, interface scale, language, worldview, measurement units and
  [extensions](index.md#extensions). **Choose the tabs and groups** there picks the setup's ribbon
  in a tree, a layer's vector and raster groups alike, without changing yours. It never holds
  passwords, connections, plugins, recent files or paths. **Open Setup…**, or dropping the file on
  the window, uses it until RustGIS closes; a double-click on the file, `rustgis lesson1.rgissetup`,
  or the web app's [`?setup=<address>`](../installation.md) starts RustGIS with it, on the map it
  asks for (on macOS, a double-click opens it once RustGIS has started, so the map already there
  stays). Your own settings aren't changed either way, and the open project is left as it is, but
  for the sample not yet edited, whose borders follow the worldview. New Map and New Project take
  the setup's projection and extent too, and a project's own coordinate system comes before them.
  While it is in use, a setting it names that you change is changed in the setup only; any other is
  saved as yours. Its name at the end of the tab row opens a menu, which is also **Settings › Setup
  › Setup in Use**: **Keep as My Default** makes its settings your own (the panes and the tab in
  front last until RustGIS closes, and the projection and extent are then those of Start-up, used as
  RustGIS starts), **Show Everything** shows every tab and group until you clear it, which brings
  back the setup's own choice, without what you hid meanwhile, and **Leave This Setup** goes back to
  your own settings and panes. Opening another setup leaves the one in use first. **Built-in
  Setups** has two to start with: **Explore a Map** (Home and View) and **Make a Map** (Home, Style,
  Labeling and Publish). **Always Mine** lists what no setup changes once you tick it, such as
  larger text or your language: the theme, interface scale, language, worldview and units. It counts
  from the next setup you open. What a setup names that this version doesn't have, such as a theme
  file, is skipped with a notice; a setup made by a newer RustGIS isn't opened, and saving never
  writes over a file with something this version can't use. Hiding is for clarity, not security:
  every command still runs, and Command Search finds it, saying when the setup hides its button. The
  command is `ui.setup={"open": "lesson1.rgissetup"}`, `{"save": "lesson1.rgissetup", "name":
  "Lesson 1", "parts": ["ribbon", "basemap"]}`, `{"everything": true}`, `{"keep": true}`, `{"leave":
  true}`, `{"builtIn": "explore"}` (or `"make"`) or `{"mine": ["scale", "language"]}`. Beside
  `"save"`, `"tabs": ["Home", "Style"]` and `"groups": {"Style": ["Drawing"]}` name what the saved
  ribbon shows, instead of what yours does, and with only one of them nothing of the other kind is
  hidden; `ui.setup.open`, `ui.setup.save` and `ui.setup.leave` do one of them each. The parts are
  `ribbon`, `quickAccess`, `panes`, `basemap`, `projection`, `extent`, `start`, `theme`, `scale`,
  `language`, `worldview`, `units` and `extensions`; without `parts`, all but `scale` (and `start`,
  while RustGIS starts with a project file).
- **Plugins**: **Plugins › Plugin Manager** installs, updates and removes [plugins](../plugins.md)
  from the registry at [plugins.rustgis.app](https://plugins.rustgis.app) or from a file.
- **Language**: **Settings › Language** switches the interface among
  [22 languages](../i18n.md) and chooses the [worldview](maps.md#worldview) of the built-in
  borders.
- **Theme**: **Settings › Theme** picks the interface colours, spacing and text sizes, from the
  built-in Light and Dark themes, a theme [file](../themes.md) in the desktop app’s themes folder, or
  **Follow the System** where the platform reports its own theme. **Interface Scale** beside it
  sets the whole interface from 80% to 200%.
- **Autosave**: **Settings › Autosave** sets how often the desktop app keeps a
  [recovery copy](#autosave-and-recovery) of unsaved work, or turns it off.
- **Performance**: **Settings › Performance › Threads** sets the most threads one piece of work
  uses in the desktop app: a tool, a raster read, the drawing of a map's tiles. **Automatic** is
  the computer's cores, up to 16; fewer keep cores free for other work, and on a computer with
  more cores a higher setting lets the work use them. It is remembered for the next start and
  isn't saved with a project (`ui.threads={"threads": 8}`, `null` for Automatic; the same as
  [`gp.threads`](analysis.md#analysis-workflows)). The web app runs on one thread.
  **Whole-Read Memory** beside it sets the memory cap for a streamed feature layer
  [read whole a chunk at a time](data.md#large-files), on desktop and in the web app. A layer
  read whole in one piece isn't covered by it. It is remembered for the next start
  (`ui.readBudget={"mib": 1024}`, `null` for Automatic; the same as
  [`gp.readBudget`](data.md#large-files), which isn't remembered).
- **Zoom**: **Settings › Zoom › Point Scale** sets the scale the map takes when it goes to one
  point: a search result (a feature that is one point, a layer of one point, or a typed
  coordinate), **Zoom To Selection** and **Zoom To Layer** on a single point (also the attribute
  table's row **Zoom To**), **Zoom To** in a feature's pop-up, and a place with no extent from a
  place or address search. **Automatic** shows the point's neighbourhood. Choose 1:500 to 1:10,000
  or type a scale (`ui.pointScale={"scale": 1000}`, `null` for Automatic). It is remembered for the
  next start and isn't saved with a project. **Full Extent**, the framing of a layer just added or
  opened, **By Coordinates** (which keeps the current scale unless you give one) and a globe keep
  their own views.
  **Settings › Zoom › Scale List** sets the scales the status bar's scale drop-down (**▾** beside
  the scale) offers, such as 1:500, 1:1,000 and 1:2,500 for detailed work: type one scale a line
  (1:1,000, 1000 or 1k), up to 40 of them, and click **Apply**; **Use Default** brings back the
  default list (1:5,000 to 1:100,000,000). The list is sorted and a repeated scale is left out
  (`ui.scaleList={"scales": [500, 1000, 2500]}`, `null` for the default list). It is remembered for
  the next start and isn't saved with a project.
- **Start-up**: **Settings › Start-up** sets what RustGIS opens with: **Start With** the World Atlas
  sample or a blank map, or, in the desktop app, **Last Project** (the `.rgis` project last opened
  or saved) or **Choose Project…** (one you pick once), the **Projection** the map opens in (a
  preset or a supported projected EPSG or ESRI code, such as `3010` or `ESRI:102033`, found by
  name or code as in [Finding a coordinate system](maps.md#finding-a-coordinate-system)), and the
  **Extent** it opens on (the full extent, or **Use Current View** to keep the view you are looking
  at), and the **Basemap** (**Follow Theme**, or one of the built-in basemaps; **Blank** also takes a
  **Paper color**, the map's background). The basemap is also that of every new map and project
  (`ui.startup={"basemap": "blank", "color": "#F4EFE6"}`, or `{"basemap": "theme"}` to follow the
  theme). A project opened at start keeps its own projection, view and basemap; these settings
  apply to the sample and a blank map. If the project no longer opens (moved or deleted), RustGIS starts with the sample
  and says why. After a crash it starts with the sample too, in case the project is what crashed, and offers
  back the [recovery copy](#autosave-and-recovery) autosave kept of unsaved work, if any;
  starting `rustgis --sample` also skips the start-up project. The choices are remembered on this
  computer, or in this browser for the web app. **Start With** supplies the default for the next
  launch. A launch option such as `?blank` can override it.
  In an embedded web view, **This Session Only** sets the basemap of new maps during that visit.
  The host controls which project opens.
  Opening files from the command line starts a blank map.
  The Project › Start page's **Recent Projects** list (the desktop app, [see Projects](index.md#projects)) is
  kept the same way and doesn't change what RustGIS opens with.
