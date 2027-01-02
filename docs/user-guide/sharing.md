# Sharing

## Exporting

**Publish › Output › Export Map** writes the map view as a PNG with labels, the scale bar and
the map's credits, or as a GeoTIFF or a PDF. Its menu has the **Resolution** (96, 150, 192 or 300
dpi, 192 at first), the **Size** and the format. **Current view** gives an image that depends on how
large the map is on the screen; **Custom** takes a width and a height in pixels, up to 8192 a side
(8000 at 96 dpi). The whole view is fitted in that size, so an image of another shape shows more
ground on one axis; where the map can't zoom out that far, the image shows less than the view and the
export says so. A GeoTIFF of a turned map holds the box around the view, so its size differs from the
one typed. A map that takes more memory to draw than there is is refused before it is drawn: in the
browser a GeoTIFF past about 4096 pixels a side, on the desktop only when memory is short.

`share.exportMap` accepts `width` and `height`
in points, with the whole view fitted in them, and a `dpi` value (96 by default). A point is a
pixel at 96 DPI, so `"width": 400` at 192 DPI is an image 800 pixels wide.

Export Map to a `.tif` path writes the view as a GeoTIFF instead: an RGB image placed on the
ground in the map's projection, so another GIS opens it where it belongs. It holds the layers,
tile and WMS layers included, and the labels, but not the scale bar or the credits. The credits go
into the file's Copyright tag, which holds plain ASCII: `©` and `®` are written as `(c)` and `(R)`,
other characters as `?` and control characters as spaces, and the export says which. Its answer
gives them in full as `copyright`. `"cog": true` writes a
cloud-optimised GeoTIFF. A turned map is drawn north up over the box around the view (and says
so). A tilted map, the globe and a map of another body are refused: export a PNG of those. One
side holds at most 8192 pixels, so a large `width` or `height` needs a lower `dpi`; this holds for a
PNG too, which is refused past it rather than cut off. With `"fit": true` an export too large for
its `dpi` is drawn at the most that fits, and says so; the ribbon exports that way.
`dpi` runs from 48 to 600 and a side from 16 points; a value outside is drawn at the limit, and
said. An export holds
at most 8000 points a side, PNG or GeoTIFF: with no `width` or `height`, a larger view is cut to
its middle; a `width` or `height` past 8000 is drawn at 8000, holding less ground than asked (the whole
view still fits). Either way the
export says so.

Export Map to a `.pdf` path writes the view as one PDF page of the view's size, as **Print Map**
prints it: the layers and labels as vectors, each a layer of the PDF, with rasters and tiles at the
`dpi`. A map with too much in it to keep as vectors is drawn as one picture, and the export says so.
A view too large for its `dpi` is always drawn at the most that fits, as with `"fit": true`, and the
export says so.

Every export (a PNG, a GeoTIFF, a map PDF or a layout) warns about a layer it couldn't draw in full,
such as a raster tile layer whose server has none of the tiles in view. Vector tiles don't say yet
that their server has none. A plain raster layer backed by a `raster-dem` source says how many of
its tiles had no data (a server's "not found" is no data, not a loss) and how many couldn't be read
([`dropped.raster-tiles`](loss-codes.md#dropped.raster-tiles)). A hillshade or color-relief layer
says how many of its elevation tiles in view had no data, often over the sea, and are drawn flat (a
server's "not found" is no data, not a loss), and how many couldn't be read
([`dropped.relief-tiles`](loss-codes.md#dropped.relief-tiles)); 3D terrain says how many elevation
tiles it couldn't read and had no coarser tile for (ground with no known height is drawn at 0 m; a
lake with a level keeps it). A PNG, a GeoTIFF, and a map PDF too large to be kept as vectors aren't
written at all with a raster read in place that couldn't be drawn in full.

In a GeoTIFF, tiles still on their way when the export stops waiting and streamed layers still
reading the view leave gaps that would pass for data too, so its export warns about them. A projection
whose parameters GeoTIFF's keys can't hold (Mollweide, for example) is refused too:
switch the map to an EPSG projection first.

**Export Raster** writes a tile layer alone too: right-click a WMS, WMTS or XYZ layer (or a
raster tile archive) in the Layers pane and choose **Export Raster…**, or pick it and use
**Data › Export Raster**. Its own tiles over the view, at the zoom of the view's scale, are put together
as an RGBA GeoTIFF in Web Mercator (EPSG:3857): a pixel of the file for a pixel of a tile, not
resampled, with the layer's transparency and its credits in the Copyright tag. In a script,
`share.exportRaster` takes `"tiles"` (the tile layer's name, or its index in the Layers pane, 0
at the top), `"bbox"` (`[west, south, east, north]` in degrees, the view's by default), `"zoom"`
(the tiles' zoom, 0 to 30) and `"cog"`. A zoom past the service's deepest enlarges its tiles, and
says so. An export fetches at most 1024 tiles and holds at most 8192 pixels a side: past either it
is refused, naming a zoom that fits, as many tile services' terms forbid bulk downloads
(OpenStreetMap's tile usage policy, for one). Tiles that haven't come after a wait (up to a minute for
each block of up to 2048 pixels), or can't be fetched or drawn (a server's "no tile here"
included), leave gaps, and the export warns with how many; so does a box where it drew nothing.
The layer's opacity is a display setting and isn't applied: the file keeps the tiles' own alpha. Vector tiles, and styles that draw them or draw tiles from more
than one source, are refused: Export Map to a `.tif` writes what they draw. A style drawing only
one source's raster tiles is written as those tiles. The web app exports the view with Export Map instead.

**Print Map** opens a PDF of the map view, kept as
vectors as a layout's PDF is (see Layouts), in the system viewer on desktop; **Capture To
Clipboard** copies a map image. **Export To 3D** writes a layer as a Wavefront OBJ or binary STL model
with polygons extruded by a field (`share.export3d` writes STL when `path` ends in `.stl`). STL
holds closed solids only: lines and zero-height features are left out, zero-area triangles are
skipped, and a cap that can't be triangulated is fanned over its outer ring, filling any holes; a cap that
the triangulator can only finish as a fan (a hole touching the outer ring along an edge, for
example) is fanned over what is left of it. Either fan may spill outside the polygon; the notices
say how many. OBJ
uses metres east, up and south of the layer's south-west corner (Y up). STL uses metres east and
north of the model's own south-west corner, which includes the cubes drawn for points and so can
lie past the layer's, and up from the features' base (Z up, as slicers expect; a negative height
goes below 0). Neither has a CRS; STL stores them as unitless 32-bit floats, so set the unit
(metres) when you import it.

**Data › Export** (or `share.exportLayer`, **Export Features**) writes a layer to GeoJSON, CSV,
GeoPackage, GeoParquet, Shapefile (including a zip), FlatGeobuf, KML, KMZ, GPX or Excel (`.xlsx`;
see
[Writing](data-formats.md#writing)). GeoPackage, Shapefile and FlatGeobuf use the layer's source
coordinate system by default, and the project's (see
[the project's coordinate system](maps.md#the-projects-coordinate-system)) for a layer with none of
its own, which the export says (GeoParquet too); the `crs` parameter chooses another. Export Features writes the
features the layer's definition query keeps and reports how many it leaves out. For a streamed
layer, it applies the query to the whole source, including features outside the current view.
**Selected Features Only** in the dialog (`"selectedOnly": true`) writes only the selected features
that the query keeps. It is off by default, and an export that leaves a selection unused says so.
With nothing selected, or when the query hides every selected feature, it writes no file and says why.
The **Export Features** tool in the Tools pane copies the selected features of a layer that has a
selection unless its own **Selected Features Only** is turned off.
A feature with a place that can't be given in the system written (one far past where the
layer's own system reaches, exported in WGS 84) is written without its geometry, and the export
says how many; a format that holds only features with geometry leaves it out. Copy, Data
Interop, the shared web map, web layer, geodata service and locator, 3D files and the mobile
map package do the same. The web app downloads every format except GeoPackage. **Data › Export** also writes
rasters to GeoTIFF, and **Data Interop** converts layers to KML, GPX or CSV with WKT. Layouts, reports and
presentations export from their own tabs and panes (see [Layouts and Reports](layouts.md)).

To export a standalone table, such as a Summary Statistics result, right-click it in the Layers pane and
choose **Export Table…**, or run **Export Table** from Command Search and pick the table. The dialog offers
the formats above that can hold it: for a table without geometry, CSV, GeoJSON, GeoPackage and GeoParquet
(no GeoPackage in the web app, which downloads the file). Scripts and the command line use
`share.exportTable`, which applies the table's definition query and reports how many rows it leaves out.

The browser can't write to a folder, so in the web app a command given a `path` (from the Script
pane, the Assistant or a plugin) downloads the file under the name the path ends in, once the
commands finish:

- exports: `share.exportLayer`, `share.exportTable`, `share.exportMap`, `share.exportRaster` (a
  raster layer), `share.export3d`, `layout.export`, `report.export`, `presentation.export`,
  `data.convert`, `model.export`, `project.exportLog`, `imagery.mesh` and
  `imagery.hostedImagery`;
- saves and packages: `project.save`, `project.saveAs`, `project.saveTemplate`,
  `project.newTemplate`, `project.package`, `map.save`, `map.package`, `layer.save`,
  `style.save`, `ramp.save`, `task.save`, `bookmark.save`, `layout.save`, `report.save`,
  `report.saveTemplate`, `presentation.save`, `notebook.save`, `gp.package` and `dl.package`;
- shares: `share.webMap` and the other **Share As** commands.

A folder in the path isn't used, and a `.shp` path downloads a `.zip` of the Shapefile's files; a
notice says each. What a command says of its file, losses included, is said once the download is
taken. At most 8 files, 256 MiB in all, can wait to be downloaded (a geoprocessing tool's file
output waits the same way), and those of a script that then fails, or of a project replaced before
they are offered, are dropped with a notice. A tool output dropped this way leaves its run out of
the geoprocessing history. A command is refused once its file passes what is left of the 256 MiB,
as it is made where the format allows, and for a zipped format (a package, a zipped Shapefile, a
KMZ) counting its files before they are zipped: choose fewer features or layers, a smaller size or
fewer pages, or use the desktop app. The web app's buttons that save, share and export hold
what they download to the same 256 MiB, except Export Model, the session log, the history script and
keyboard shortcuts.

`share.exportLayer`, `data.convert`, `share.webMap`, `share.webLayer`, `share.geodataService`
and `share.webScene` read a layer read in place whole for such a download, up to 256 MiB of
features (a share's layers together); past that, select the features you need and make a layer
from them with **Make Layer From Selected Features**, or use the desktop app. They don't read a
layer added by its web address this way: download the file and add it, or use the desktop app.

A downloaded file can't be written again, so:

- `project.save` and `project.saveAs` don't mark the project saved, as the browser doesn't say
  whether it saved the file; `project.saveAs` names the project after the file once the download
  is taken, and a project it renames is unsaved.
- A download isn't listed under **Jobs**, and the **Manage** commands that update a shared file
  (`share.saveWebMap`, `share.replaceWebLayer`, `share.saveWebScene`,
  `share.saveWebLinkChart`) are refused: share it again instead. A share needs a `path`, as there
  are no data stores (`share.dataStore`) or uploads (`share.upload`).
- `raster.project`, `raster.rasterize`, `raster.mosaic` and `raster.georeference` refuse a
  `path`, which the new layer would read: leave it out, then export the layer.

GeoPackage, a tile layer as a raster, an orbit, a block, animations, the time
slider's steps, `layout.publication`'s `coverage` image and publishing to a source need the
desktop app; for a field package, use **Package for the Field** on the ribbon.

To export the largest rows of a Summary Statistics result, give `share.exportTable` an optional
`sort` list and `limit`. Each sort key names a stored field; `descending` defaults to `false`.
Keys are applied in list order. Numbers sort numerically, text sorts case-sensitively, and nulls
stay last in either direction. Nonfinite numbers (NaN and infinity) sort with nulls.
Rows equal on every key keep their input order. The limit keeps
the first N rows **after** sorting (`0` writes an empty table); a limit without a sort keeps the
first N rows in input order. The limit selects rows before writing; formats that reorder rows,
such as FlatGeobuf with its spatial index, can change their order in the file. An unknown field
or invalid option is refused before writing.
The command says how many rows the requested limit leaves out. Neither the project table nor
its attribute-table view is changed. On the desktop, the export runs in the background with
progress and **Cancel**. Without these options, all rows are exported in their stored order.
Projects containing saved tasks or command notebook cells using these options require the
`table-export-order` capability, so older readers refuse them instead of exporting different rows.

```json
{"table": "crashes_Statistics", "path": "top10.csv",
 "sort": [{"field": "COUNT_crashes", "descending": true}], "limit": 10}
```

On the desktop, Export Features, Export Table, Export Raster, Export Map and Export Layout write
their file in the background, so the map and the rest of the window stay in use. While one runs, the status bar
shows its name, a progress bar (Export Raster's untiled GeoTIFF, Export Map and a one-page layout
show none) and **Cancel**; when it ends its messages appear as before. One export runs at a time.
Export Map and Export Layout draw the map and layout as they were when the export started, so
moving the map or editing the layout meanwhile doesn't change the file. A cancelled export writes
nothing, and a file it was to replace stays as it was. Scripts, models, the AI Assistant and the
command line still wait for the file. Printing a layout, and the exports of reports, presentations
and animations, still run before the window goes on. So does Export Map while a style added with
its own view is still loading: it waits for the map to move there, without progress or **Cancel**.

On the desktop, Export Features reads a linked layer in chunks when its source supports it.
This works for GeoJSON, CSV, FlatGeobuf, GeoPackage, GeoParquet, Shapefile (`.shp`), KML,
KMZ and GPX. Shapefile reads the source twice to size its dBase columns before writing.
KMZ stages its KML on disk, and GPX stages its tracks so waypoints appear first.
Zipped Shapefiles (`.zip`) and browser downloads are prepared in memory.

A GeoPackage export writes a new file by default, and refuses an existing `.gpkg` to protect its
tables, even if the save dialog offers to replace the file. To put the layer into an existing
GeoPackage instead, choose GeoPackage in **Export Features** (or **Export Table**), then under **Into** either
**A new table in a GeoPackage** or **A table replaced in a GeoPackage**, name the table, and
pick the file (on the desktop). The GeoPackage's other tables stay as they were: one table is
added, or one feature or attribute table of that name is replaced (a feature table with its
spatial index; an attribute table has none), in a single transaction, so a failed export changes
nothing. A name already used is refused when
adding (with no file there, adding makes a new GeoPackage). Replacing needs a feature or
attribute table of that name, so a misspelt name changes nothing; tiles, views and other tables
are never replaced, nor is a table in a related-tables relation. A replaced table's own indexes,
triggers, titles, descriptions, metadata links and extension records go with it, which the export counts
([`dropped.table-detail`](loss-codes.md#dropped.table-detail)), except the spatial index's triggers
and those that only keep a stored feature count; it also names any views or triggers
elsewhere that use the table. The GeoPackage's own triggers don't run while the export writes. A layer read in
place from the GeoPackage it is exported into is read whole first, rather than a chunk at a
time, as SQLite can't read and write one file in the same export. Writing into a GeoPackage, as an
export or as saving a table's edits, is refused while its `-journal` names a super-journal (the
journal of a transaction over several databases, which RustGIS never writes): SQLite would roll it
back, reading the file it names and possibly deleting it. If no program that writes several
databases at once left the journal there, move it away and write again; if one did, let that
program recover the GeoPackage first.
From the command line, `share.exportLayer` and `share.exportTable` take `"mode": "addTable"` or
`"replaceTable"` and an optional `"tableName"` (default: the layer's or table's name). The name is
written as a GeoPackage allows: control characters are removed, surrounding spaces trimmed, an
empty name becomes `layer`, and one starting with `gpkg_`, `sqlite_` or `rtree_` (reserved for the
GeoPackage's own tables) gets `layer_` in front. Adding and replacing look for that name, and the
command's result gives it as `table`:

```sh
rustgis-cli run --data permits.geojson \
  --cmd 'share.exportLayer={"layer":"permits","path":"county.gpkg","mode":"addTable"}'
```

To write a layer to a new table of a PostGIS database instead, pick **PostGIS** as the format in
**Export Features** on the desktop, or use `pg.exportLayer`: see
[Exporting a layer to a new PostGIS table](data.md#exporting-a-layer-to-a-new-postgis-table).

Packages and project item files are described under [Project items](data.md#project-items).

## Sharing as open formats

**Publish › Share As** writes open-format files to a chosen file on desktop, or downloads them
in the browser. The Share As commands accept a `path`. On the desktop, one run without a `path`
writes to the first **data store** (a folder added with **Add Data Store…** in the Shared Items
pane), or the one `store` names. The browser has no data stores: a Share As command needs a
`path` there and is refused without one.

- **Web Map** (`share.webMap`): an HTML page of visible layers (rasters as embedded images),
  pan and zoom (drag with the mouse or a finger; the wheel, two fingers or the **+** and **−**
  buttons zoom), a layer list, and a pop-up for the feature clicked or tapped. It uses a flat Mercator view, not the project's
  projection, and does not include the basemap's web tiles.
- **Web Layer** (`share.webLayer`): the selected layer as a static OGC API – Features collection,
  with its style and a viewer page, in a zip. **Geodata Service** (`share.geodataService`) writes
  the map's non-raster, non-graphics layers and the project's standalone tables as collections.
  These are files, not running services with query or editing endpoints.
- **Web Style** (`share.webStyle`): the selected layer's symbology as a MapLibre style (unique
  values and classes as expressions). Labels use only the Default label class, without its SQL
  clause; a hidden Default class exports no labels. The same limit applies to a Web Layer's style.
- **Locator** (`share.locator`): the selected layer's names as a `.rgisloc` place-search file;
  text fields are searched by default, or specify `fields`. `locator.find` searches it and can
  zoom to the best match with `"zoom": true`.
- **Web Tool** (`share.webTool`): the last model as a `.rgistool` file, which `model.import` adds
  to another project; `model` chooses a model by name.
- **Web Scene** (`share.webScene`): the visible vector layers as glTF, polygons extruded by their
  layer's extrusion setting, with a camera that looks at the map's centre from its bearing and pitch.
  Caps are fanned as in OBJ and STL: over the outer ring when the cap can't be triangulated
  (filling any holes), or over what is left of it when the triangulator can only finish it as a
  fan. Either fan may spill outside the polygon, and a notice says how many caps are fans. A
  feature with a coordinate too far from the map's centre for the scene's 32-bit positions is left
  out, and a notice says how many. The out-of-range count covers what the scene draws: rings with at least three
  vertices (besides the closing one) and line parts with at least two. A polygon whose outer ring
  is shorter is skipped and counted separately, as are holes with fewer than three vertices and
  line parts with a single vertex. A scene carries at most 200,000 visible features with geometry;
  a counted notice says when later features are left out by this limit. Filtered-out features
  don't count as omissions. An extrusion's base plus height stays within 1,000 km in the scene: a
  notice per layer says how many of its drawn features had their base or height held to that
  limit. An empty result is refused, with the reasons for its omissions.
- **Web Link Chart** (`share.linkChart`): the features joined by the map's relationships as a
  node-link HTML page; `relationship` limits it to one relationship.

**Publish › Share As › Jobs** (the Shared Items pane) lists desktop shares; **Save Web Map**,
**Replace Web Layer**, **Save Web Scene** and **Save Web Link Chart** update a share in place
(`share.saveWebMap`, `share.replaceWebLayer`, `share.saveWebScene`, `share.saveWebLinkChart`).
The `item` parameter chooses the share by ID or name; omitting it uses the latest of that kind.
**Upload File** (`share.upload`) copies a file into a data store; it does not upload to a remote server.

After opening a project, register its data stores again before writing to them, and use
**Share As** to choose each item's destination again before updating it. Saved share records do
not grant permission to overwrite their paths. Undo changes the project record, not files
already written.

## Publishing to GeoLens

**Publish › Share As › Web Layer › To GeoLens…** (the arrow beside **Web Layer**, whose button
still shares the layer as files) publishes a feature layer to a [GeoLens](https://getgeolens.com)
server (publish contract 2, GeoLens 1.36 or later) as a dataset, and publishes it again to the
same dataset after edits. It opens the **To GeoLens** pane, also in **View › Windows**. It runs in
the desktop app, the command line and Python; the browser can't write the file it uploads.

In the pane, choose the layer (the selected one to start with) and a saved GeoLens connection; none
is chosen for you. Only feature layers can be published this way, so rasters and tables aren't in
the list. When the connection has no API key, or GeoLens doesn't accept it, **Edit Connection…**
opens its settings: enter the key there and save. **Analyze** lists what would be published: the
features and how many the definition query leaves out, the query itself, the fields, the format, the
coordinate system, the size against the server's limit, and each loss or warning with its code and
what to do. **Save
Project** keeps the dataset's key; then **Publish**. When the server warns, the pane stops and
shows the first 20 warnings and how many more there are. **Accept and Publish** goes ahead despite
all of them, for that one publish only, and lists every code it accepts; the pane says when that
includes warnings it doesn't show. A publish can accept at most 64 different codes; with more, the
pane doesn't offer it. The next publish is checked again. When publishing finishes, use **Copy
Link** or **Open** to reach the dataset. Warnings from the server's import are listed there too;
**Messages** also keeps the server's address and each warning's internal name. New datasets are
private. Your organization's admins may still have access. Once the layer is published, **Publish
as New** records a new key for it, leaving that dataset as it is. After the layer is removed and
added again under the same name, or its map is deleted and a copy is left, the pane offers **Update
Existing Dataset**, which runs Analyze for the earlier dataset so the next Publish updates it. It
is offered only when one earlier item matches and no other layer could be the one published; after
the layer itself is renamed, name the item in the command, as below. When a project's GeoLens items
were published through a connection this computer doesn't have, the pane asks before its first
request to that server, once per opened project. The pane's progress and **Cancel** are those of
the export under way, also in the status bar; while the server imports the upload there is nothing
to count, so the pane names that step instead. What it shows stays while the pane is closed. The
sections below say what each step does, as commands.

**Description** and **Tags** are optional; separate tags with commas. GeoLens takes up to 5000
characters of description and 100 of each tag, and RustGIS sends at most 100 tags. Over a limit,
nothing is published until you shorten the text, and the pane says so under the field. When a field
is empty, RustGIS sends nothing for it and a republish keeps what the dataset already has. A typed
description goes with every publish while the project is open. When GeoLens applies the publish, it
replaces the dataset's, including one edited in GeoLens, with no warning. Tags are added to the
dataset's own, so remove one in GeoLens. RustGIS doesn't save this text in the project. A repeated
tag is sent once, and control characters are sent as spaces (line breaks in the description are
kept), without a notice. In a command, give them as `"description"` and `"tags"`; tags are
comma-separated text or a list, and a list entry that holds a comma is refused.

A field's alias goes with every publish as the field's title in GeoLens and replaces the title it has
there, including one edited in GeoLens, with no warning. A field without an alias keeps its title. An
alias removed in RustGIS therefore stays in GeoLens until you change it there. GeoLens takes 500
titles for a dataset, each up to 500 characters; Analyze and Publish say how many aliases are left
out or cut past that. They also say when a layer's name is cut to the length GeoLens takes, and for a
map the names of the map, its groups and its bookmarks.

It needs a saved OGC API connection to the server's `/api` address (`https://gis.example.org/api`),
its login an API key with the `publish` scope in the `X-Api-Key` header:

```json
{"kind":"ogcapi","name":"GeoLens","address":"https://gis.example.org/api","auth":"header","keyName":"X-Api-Key"}
```

1. **Analyze** (`share.analyzeGeoLens {"layer":"parcels","connection":"GeoLens"}`) reads the
   server's capabilities and exports the layer to a temporary FlatGeobuf (a GeoPackage when the
   server takes no FlatGeobuf) to say what would go: its features, those the definition query
   leaves out, its fields, the coordinate system and the file's size against the server's limit.
   Nothing of the layer is sent. It records the layer's shared item with a dataset key
   (`rustgis-` and a random UUID) that every later publish of the layer sends. A definition query
   that can't be read stops Analyze and Publish (`publish.query`), since every feature would go.
2. **Publish** (`share.publishGeoLens {"layer":"parcels","connection":"GeoLens"}`) needs the
   layer's item and its key in the saved project file, since the key is kept there: save it after
   Analyze, as a project closed without saving the key loses it, and the next publish would make a
   second dataset. Other changes not saved yet don't stop it. It exports and uploads the layer, sends the
   publish manifest for the server to check, then publishes it and follows the server's import. A
   new dataset is private. Publishing again updates it and keeps its sharing settings. The shared
   item keeps the dataset's id and page.

RustGIS sends a dataset status on every publish, including updates. It uses the last of the
server's statuses (such as `published`), or the first (`draft`) when the server asks for metadata
before publishing. Republishing can overwrite a status changed in GeoLens.

Any warning from the server's check stops the publish, with nothing published, and RustGIS says
each warning's code. RustGIS asks the server to cancel the upload; one the server doesn't cancel
stays until GeoLens removes it as unclaimed. Publish again with those codes accepted to go ahead:
`{"layer":"parcels","connection":"GeoLens","accept":["A053"]}`. A key that belongs to someone
else's dataset (`A050`) is refused: **Analyze** with `"asNew": true` records a new item with a new
key, and a publish naming that item (`"item"`) makes a new dataset. While the earlier item is
still in the project, every publish of the layer names the item. A layer last published from another project file
needs `"update": true` to update that dataset from this one. So does one whose dataset the server
already has though this project holds no record of sending it, as in a copy of the project saved
before the publish. A layer read from the same GeoLens
server is already there, so nothing is uploaded; when its address names the dataset, Analyze
links to it.

A shared item names its layer. When two layers in the project share a name (the same layer in two
maps, say), or two GeoLens items on the server share it (one may be a removed layer's, or one
published as new), which item is whose is unclear, so the commands ask for the item by its id
(`"item"`) instead of guessing. Publish the second layer as new to give it a dataset of its own,
then name its item each time. Analyze also records which layer the item is for (its map and the
layer's id there), so a different layer given the name of one renamed or removed since doesn't
publish to that layer's dataset unasked: the commands ask for Analyze with the item named, or for
Publish as new. When the map is renamed, its layers keep their items, unless another map has the
old name.

Renaming a layer doesn't rename its item, so the renamed layer's next Analyze would make a new
dataset. Analyze says so and lists the items whose layer name no layer has now; name the old item
(`"item"`) in Analyze once and it takes the layer's new name. Both commands refuse an item recorded
for another layer still in the project, also after that layer's map is renamed, or removed with a
copy of it kept. If another map then has a layer with the same name and layer id, as a copy does,
they can't tell which layer the item is for and refuse both: rename or remove the other layer, then
name the item in Analyze. If a layer was renamed, its map deleted with a copy left, and another
layer now has its old name, rename that one first too. Publish refuses an item that names another
layer, so moving an item to a layer is always that Analyze step.

A project keeps up to 1,000 shared items. When it is full, the oldest file share goes off the list
to make room (its file stays, and RustGIS says which went), but GeoLens items stay, also those
only analyzed, so a project of only GeoLens items refuses new shares. The Shared Items pane leaves
out the items not published yet; `share.jobs` lists every item with its id, and says
`"published": false` for those. `share.removeItem` (`{"item": 3}`) takes an item out of the
project's list, and Undo brings it back. It doesn't delete the dataset on the server. With no other
item for the layer on that server, the layer's next Analyze records a new item and key, and its
publish makes a new dataset; with another (one
published as new), publishes go to that item's dataset.

When the server's answer to the final request is lost, unreadable or contradictory, or the
connection is logged out before it comes, Publish says it is unconfirmed (`publish.unconfirmed`):
check GeoLens before trying again. The item then counts as sent from this project. Save the project
before copying it, so that the copy asks before updating that dataset. If the project was closed
before the answer came, its item doesn't record that. A connection added or changed, or another
project opened, while the server works doesn't turn a publish it accepted into a failure.

FlatGeobuf has no date type, so a date field arrives as a date and time at midnight UTC. Analyze
and Publish each name those fields in one notice
([`changed.date-type`](loss-codes.md#changed.date-type)), which doesn't stop the publish. With
`--strict`, run Analyze first: a [strict](../cli.md#strict-runs) Publish stops only after the
dataset is on the server. `--allow changed.date-type` accepts the change. When the server takes no
FlatGeobuf, RustGIS sends a GeoPackage, which keeps a date a date, and there is no notice.

Errors RustGIS finds itself carry a code of its own, such as `publish.scope` or `publish.size`;
codes such as `A053` come from GeoLens. A command that finds no API key for the connection, or whose
key GeoLens doesn't accept, starts its error with `(publish.login)`.

Cancel stops a publish before the server is told to publish it, and asks the server to cancel the
upload; pressed just as RustGIS sends the request to publish, it can come too late, and the publish
goes on. Once the server is told, Cancel stops following the import, which goes on on the server. Undo doesn't take back
a shared item that points to a dataset on a server. A project that lists GeoLens items requires
`shared-item-remote`, which an older RustGIS refuses rather than dropping the keys. The temporary
file is removed when the run ends, unless the app is killed first or the system refuses to remove
it.

### Publishing a whole map

With `"target": "webMap"` the same two commands publish a map: its feature and raster layers as
datasets, and a GeoLens map that shows them in the same order and groups with their styles,
labels, pop-ups, filters, visible scales, bookmarks and basemap. They run in the command line, in
Python and from the desktop app's Script pane; the **To GeoLens** pane publishes single layers.
The server must be GeoLens 1.36 or later.

1. **Analyze** (`share.analyzeGeoLens {"target":"webMap","connection":"GeoLens"}`, with `"map"`
   for a map other than the active one) reads the server's capabilities and sends nothing of the
   map. It lists every layer: whether it is uploaded, shown from the server's own dataset or left
   out, whether it is hidden on the map, its fields, its definition query, and whether its dataset
   is made or updated. It also lists the layers a republish takes off the map, and each thing
   GeoLens can't show the same way. It records the map's shared item, with the map's key and one
   key for each uploaded layer.
2. Save the project, which now holds those keys.
3. **Publish** (`share.publishGeoLens {"target":"webMap","connection":"GeoLens"}`) sends what
   Analyze listed. If a layer, a field or a definition query changed since, or a hidden layer was
   shown, it refuses (`publish.changed`) until Analyze has listed the map again. These don't need a
   new Analyze: styles, the layers' order, web tile layers, bookmarks, the view and basemap, the
   map's name, layer groups' names, edits to rows, and a layer's data moved to another place with
   the same file name and fields. The sharing and description are what Publish is given.

A layer that is hidden, or in a hidden group, is left out unless this map's publish has sent it
before; one published only on its own is left out too. Analyze lists the ones it leaves out. To publish one, name it:
`share.analyzeGeoLens {"target":"webMap","connection":"GeoLens","includeHidden":["Draft survey"]}`.
It goes to the GeoLens map as a hidden layer, and later publishes keep it without being told. Fields
hidden in the attribute table are uploaded: delete a field to keep it off the server. A definition
query leaves its rows out of the upload. A web tile layer that is switched off is left out, and
nothing about it is sent.

Rasters are uploaded as cloud-optimised GeoTIFFs of what the project holds: for a large file read in
place, that is an overview, which the publish says. A layer read from the same GeoLens server isn't
uploaded. The map shows the server's dataset as it is there, without edits made in RustGIS and
without the layer's definition query, which Analyze lists as a loss.

The project's tables have no geometry and aren't published: Analyze and Publish name them.

Scale limits go as web map zooms, which stand for those scales at the equator. At 60 degrees north or
south, a limit of 1:100,000 takes effect at 1:50,000.

A map or dataset deleted in GeoLens is made again by the next publish, at a new address, and Publish
says so.

`"description"` gives the GeoLens map a description. More than 2,000 characters is refused. Leave it
out and the map keeps the one it has there.

`"map"`, `"includeHidden"`, `"sharing"`, `"shareWithGroups"` and `"styling"` are for a map, and
`"layer"` and `"tags"` for a single layer. Each is refused with the other target.

New maps and datasets are private. `"sharing"` (`"private"`, `"internal"` for the organization, or
`"public"`) and `"shareWithGroups"` (names or ids of GeoLens groups) set who can see the map and the
datasets it uploads; `"shareWithGroups": []` shares them with no group. Leave either out and the
server keeps what each item has. When a publish would let more people see something, it stops with code `A057` until
`"accept"` lists that code. A layer added to a map that is already shared is private until a publish
names the sharing again, and the publish says so (`A056`). A key with only the `publish` scope can't
make anything public or widen who sees an item that is already there: use a key with full access, or
do that in GeoLens. GeoLens doesn't lower the sharing of a dataset while another map shared with
more people shows it. Some GeoLens versions also refuse to lower the sharing of a map and its
datasets in one publish (`A056`): lower the map's sharing in GeoLens first.

A new map gets a thumbnail: the map's own, or one drawn of its view. A republish sends a new one when
the map has its own or its layers changed, but a key with only the `publish` scope can't replace one.

A layer published on its own and in a map is one dataset on the server, unless one of them was
published with `"asNew": true`, which makes a dataset of its own. Each publish replaces its
dataset's rows, so the last one decides which rows it holds. When a layer has two items of its own on the
server, Analyze of the map names both and stops: take the one the map isn't to use off the list with
`share.removeItem`.

A layer can't take the dataset that a published map shows another layer from, even with that dataset's
`"item"`. This also applies when Undo brings back a map whose copy took over its item or a layer's: the
message names the map that shows the dataset. Analyze and publish that map again to give its layer a
dataset of its own, or publish this layer as new. That map's publish stops at `A059`, as its earlier
layer leaves the GeoLens map for the new one.

Publishing again updates the same map and datasets, found by their keys, so a map renamed in RustGIS
keeps its GeoLens map, which takes the new name. A copy of the map publishes as a map of its own. The
item of a deleted map belongs to no map until Undo brings the map back, or until Analyze names it for
another map with `"item"`. A map that one step (a task or a script) first analyzed and then removed
comes back with Undo, but its item doesn't belong to it: name the item in Analyze before you publish
the map again.

A republish stops, with nothing published, at:

- a layer that is no longer on the map (`A059`). Accepting it takes the layer off the GeoLens map;
  its dataset stays on the server.
- data edited in GeoLens since the last publish (`A053`), which accepting overwrites.

Styling edited in GeoLens is kept, and Publish says so. `"styling": "replace"` puts this map's
styling in its place.

The map is sent with its datasets, and again once they are imported if GeoLens had to import any. If
the run stops between the two, because of a cancel or a failed import, the error names each dataset
sent and how its import ended, and the shared item is marked as sent. Save the project and publish
again: the same keys update the same datasets instead of making more.

When the server's answer is lost, or it can't say how an import ended, the error starts with
`(publish.unconfirmed)`: GeoLens may have the map, or a part of it. Look there before you publish
again.

Each thing GeoLens has no setting for is a [loss notice](loss-codes.md#dropped.layer): graphics
layers, web tile layers, layers with no features and basemaps the server doesn't offer are left out,
and styling that GeoLens draws another way is named with its layer. The same list goes to the server,
which writes it in the map's notes. Layouts aren't published.

With `--strict`, run Analyze first: a strict Publish stops only after the map is on the server. A loss
found while a layer's file is made is first said by Publish.
