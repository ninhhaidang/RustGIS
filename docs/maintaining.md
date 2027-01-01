# Maintaining RustGIS

This page is for the [maintainers](https://github.com/orgs/opengeos/teams/rustgis-maintainers):
who approves a coordinate-first change, what happens when a proposal gets no reply, and what
reviewers check on saved files and dependencies. Contributors need only
[CONTRIBUTING.md](https://github.com/opengeos/RustGIS/blob/main/CONTRIBUTING.md).

## Who approves a coordinate-first change

CONTRIBUTING.md asks some changes to wait for a maintainer's reply. Who gives it depends on how
hard the change is to undo.

**Any maintainer**, for changes that only add. A maintainer can open the pull request without
proposing first; propose first when you're unsure which kind of change it is, or when the work is
big enough that a "no" would waste it. Say in the pull request which kind it is.

- an optional command parameter, whose default keeps today's behaviour;
- a field in a command's output;
- an optional field in the project file or another saved file, whose absence means today's
  behaviour, and whose loss when an older RustGIS saves the file costs a setting rather than data
  or a different result;
- a feature of an existing dependency, a dev-dependency or an xtask-only crate, unless it brings in
  a large set of new dependencies.

**Two maintainers**, for changes that break something that can still be put right, and for most
new dependencies. A maintainer who proposes the change counts as one of them.

- removing or renaming a command or parameter, or changing what one means, returns or defaults to;
- a new renderer, symbology or layer kind;
- a new project format version for a feature, following [saved files](#saved-files-and-settings);
- an addition to the plugin interface that plugins declare through `minRustgisVersion`;
- any other new dependency, answering the questions under [new dependencies](#new-dependencies).

**The project lead, [@giswqs](https://github.com/giswqs)**, has the final say on:

- the shape of the core types: `Coord`, `Feature`, geometries and field types;
- how a project stores its data;
- a dependency that is a C, C++ or system library, brings in a large tree such as `tokio`, or
  replaces or overlaps code RustGIS already has;
- a new crate in the workspace;
- a plugin ABI change, or removing something from the plugin interface;
- a new top-level ribbon tab;
- _Exploratory_ roadmap items, and anything that changes what RustGIS is for.

The lead also settles a disagreement between maintainers. When you approve, say which kind of
change it is, so the reply can be found later.

## When a proposal gets no reply

A contributor's proposal waits for the approval its kind needs. If a week passes without a reply,
mention @opengeos/rustgis-maintainers on the issue once.

If a maintainer proposes a change any maintainer could approve and nobody objects within a week of
the proposal or its last change, they can go ahead. An objection says what would go wrong, so that
it can be answered or the plan changed. Silence doesn't approve the other two kinds.

For a change the lead decides, ask once, on the issue: the question in a sentence, the options and
your recommendation. Link that comment from other threads rather than asking again.

## Saved files and settings

Projects, map, layer and style files, models, saved connections and sources, plugin state and
preferences outlive the release that wrote them, and people run an older and a newer RustGIS on the
same files. New and changed code follows these rules; not every existing reader does yet.

- A reader checks the version it is given.
- An older RustGIS refuses a file or setting newer than it understands, or keeps it unchanged. It
  doesn't save it again without what it couldn't read.
- A format's version goes up only when a file uses something an older reader would lose or
  misread.
- A key a project file has that this version doesn't read (a hand edit, another program) is left
  out on open and said: one notice per part of the project, with a count and the first few
  places. Keys inside a setting read leniently or flattened into another (a layer's labels) aren't
  seen, so they go unsaid (#2639).
- Where a change allows it, reading a new version ships at least one release before anything
  writes it.
- A project, map or layer file, a model or a web tool lists in `requires` each capability it needs
  that an older reader would lose or misread: a reader refuses one it doesn't know, naming it.
  A style file does too: it stays a bare list of styles unless one uses a capability, and is then
  `{"format", "requires", "styles"}`, which a release reading only the list refuses.
  A task file does too (#2818): `task.save` lists what its steps need, a `model.run` step's inline
  graph included, and `task.import` refuses one it doesn't know. Shortcut files
  (`rustgis_shortcuts` version 1) and saved keymap preferences list `requires` whenever any saved
  binding's `params` need a capability (using an object envelope `{"requires", "bindings"}` in
  preferences so older builds expecting a plain array refuse instead of misinterpreting them), and
  refuse unknown capabilities on load (#2642). A presentation (`.rgispres`) or notebook
  (`.rgisnb`) saved on its own has the header only when it needs a capability. Reports, bookmarks,
  colour ramps and locators hold nothing that needs one yet, so they are written without a header,
  but their readers refuse one they don't know. A deep learning package has its version in
  `package.json`. A release reads
  `.rgis` format 2 before any writes it (`READ_FORMAT` and `CAPABILITIES` in
  `crates/engine/src/project.rs`), so what is added to format 2 after that comes with a capability
  name, added to `CAPABILITIES` where it is read.
  Independent sizes on classified point layers use `classified-point-size`; only documents
  containing a `size_by` mapping list that requirement, and those where it widens a line layer's
  lines also `line-width-by-field`.
- `schema/project.schema.json` is the JSON Schema of the project file, generated from the types
  it is saved from by `cargo xtask schema`. A pull request that changes what a project saves
  regenerates it and commits it in the same pull request; CI's `cargo xtask schema --check` fails
  otherwise. A pull request that changes how it is read adds or updates a fixture project in
  `schema/fixtures/`, which must open and validate against the schema. A schema change alone
  doesn't raise the format: the rules above say when that happens.
- RustGIS releases, file formats, the plugin ABI and the GeoLibre runner protocol are versioned
  separately.
- A program RustGIS installs from elsewhere, such as the native GeoLibre runner, is pinned to a
  known release and moved forward by a pull request.

### Saved-file compatibility

`crates/engine/src/project.rs::FORMAT` is the saved-document compatibility version that
RustGIS writes, separate from the application release version; `READ_FORMAT` is the newest it
reads. Project, map, layer and style imports check a top-level `format`, and a top-level
`requires` (the capabilities a document needs, `CAPABILITIES` listing those this RustGIS knows),
before interpreting their payloads. Missing metadata remains supported legacy content. Current companion writers keep their existing output.
Every project serialization, including templates and packages, writes the current `FORMAT`,
even when the project was loaded from an older supported file.
These reader checks prepare for future writers; they do not protect already released readers
or detect new information in files that omit the required version.

When a future change would cause an older reader to misinterpret or lose meaningful saved
information on resaving, name it in the document's `requires` and add the name to `CAPABILITIES`
where it is read; a format beyond `READ_FORMAT` is for a change a capability can't describe. This
includes additive fields that parse successfully but disappear when an older writer saves. Task,
presentation and notebook (`.rgisnb`) documents follow the same rule; a notebook saved as `.ipynb` has no
`requires`, and none is checked when it is read. A style file needing
metadata is written as an object, never as the legacy array, which can't hold it.
A payload or wrapper for such a new format belongs in that future change. Keep existing legacy
readers and test that unsupported versions fail before typed deserialization, normalization or
source reopening, including alternate import and package paths.

Changes to saved or generated output must classify each new owning field: address, executable
parameters, generated text or user data. Use the shared durable-output transaction and keep
credential removal separate from execution and approval identity. Review every writer that
consumes the owner, including packages and peer exchange. Reuse a focused regression that checks
the written output, restoration of live fields on failure, counted notices and clean-input
silence. Opaque data needs an explicit preservation policy; recursive removal by key name can
destroy user data.

### Release fixtures

Keep historical projects and preferences in the
[release fixtures](https://github.com/opengeos/RustGIS/blob/main/crates/engine/testdata/releases/README.md). These are the original bytes
written by the release named in each filename: never regenerate, reformat or resave them.
The [Release fixtures workflow](https://github.com/opengeos/RustGIS/blob/main/.github/workflows/release-fixtures.yml) captures a small project
and preferences file from each published release once its Linux archive is available, then opens
a pull request. Actions must be allowed to create pull requests in the repository settings. If
that setting is disabled, open a pull request from the `release-fixtures/<tag>` branch or use the
workflow's artifact to submit the fixtures. Approve the CI runs on the generated pull request.
The `released_projects_and_preferences_still_open` test discovers
the files by version and checks that the current reader still opens them correctly. Record a skip
in the fixtures' README and in the test's `SKIPS` when a release has no such file format.

### Capabilities

New project saves, map/layer exports and layout files write format 2. Their `requires` header names only
features present in the saved payload: `terrain-block`, `terrain-block-shape` (a block
diagram cut to a circle or to polygons), `terrain-block-polygon` (one cut to polygons),
`terrain-water`,
`terrain-water-shore` (a terrain water's shore band other than the default),
`terrain-block-water` (water in a block diagram's walls),
`terrain-block-water-bed` (that water's floor read from a bed raster),
`terrain-block-walls-layer` (the layer a block diagram's walls are coloured by),
`terrain-block-walls-top` (the band along the top of its walls from a second layer),
`layer-raster-mask` (a layer masked by a raster's values, stored as `raster_mask` or set by a saved
`layer.mask` step whose `"mask"` is an object),
`layer-shadow` (a vector layer's drop shadow, stored as `shadow` or set by a saved `layer.shadow` step),
`layer-glow` (a vector layer's outer glow, stored as `glow` or set by a saved `layer.glow` step),
`layer-tone` (a raster or tile layer's own saturation, brightness and contrast, stored as `tone` or
set by a saved `layer.tone` step),
`layer-tone-mask` (a tone applied only inside or outside a polygon layer, stored as `tone.mask` or
given as `mask` by a saved `layer.tone` step),
`layer-joins` (joins kept on a layer, stored as `joins` or made by a saved `layer.addJoin`,
`layer.removeJoin`, `layer.removeAllJoins` or `script.run` step),
`blend-add` (a layer or tile layer of additive blend, stored as `"blend": "Add"` or set by a saved
`layer.blend`, `map.addTiles` or `map.setTiles` step),
`feature-blend` (a layer whose features blend with each other, stored as `feature_blend` or set as
`features` by a saved `layer.blend` step),
`blend-tones` (a layer or tile layer blended with Soft Light, Hard Light, Color or Luminosity, or a
layer's features so, stored or set by the same steps),
`layer-credit` (a layer's own credit, stored as `credit` or set by a saved `layer.credit` step),
`layer-credit-sources` (the credits a layer made from others joins, stored as `credit_sources`: an
older reader shows the same text and would save it without the list, which can't be had back),
`add-data-credit` (a saved `layer.addData` or `layer.addDataBytes` step with `"credit"`, except
`null`: a reader with `layer-credit` alone would add the data without it),
`unique-keep-order` (Unique Values classes kept in the order they are listed in, stored as
`keep_order` on a layer or in a saved style, or brought by a saved `style.add`, `style.import`,
`layer.addLayerFile`, `map.import` or `project.openText` step whose inline text has it),
`unique-heading` (a heading over Unique Values' classes, stored as `heading` on a layer or in a
saved style, or brought by a saved step's inline text as `unique-keep-order` is; or a saved
`layer.symbology` step of type `unique` with `"heading"`, `null` included: given alone it leaves the
classes as they are, where an older reader ignores it and makes them anew),
`graduated-normalization` (a Graduated Colors divisor field on a layer or in a saved style,
or a saved `layer.symbology` step setting or clearing it. An older reader would compare the
raw values to the breaks of the ratio),
`shaded-relief-effects` (cast shadows, sky visibility, fill light or rock colour),
`shaded-relief-rock-hachures` (a Shaded Relief's rock hachures, stored as `rock_hachures`, left out
when none, or set by a saved step's `"rockHachures"` object on a Shaded Relief or in a recorded
relief preset's settings, where `false` and `null` are none),
`raster-color-stops` (a Stretch's or a Shaded Relief's colours at fixed values, stored as `stops`,
left out when none, or set by a saved step's `"stops"` or `"stepped": true`, or in a recorded relief
preset's settings),
`shaded-relief-light` (a Shaded Relief's ambient or balanced light),
`shaded-relief-shadow-softness` (a softness stored for a Shaded Relief's cast shadows, or set by a saved step;
`raster.symbology` stores the default as none),
`shaded-relief-aerial` (a Shaded Relief's aerial perspective, stored or set by a saved step; 0 and
`null` are none),
`shaded-relief-terrain-type` (a Shaded Relief's terrain type, stored as `terrain_type`, left out at
0, or set by a saved step's `"terrain"` on a Shaded Relief, where 0 and `null` light as before),
`shaded-relief-flats` (a Shaded Relief's detail on flat ground, stored at any amount, or set by a
saved step, where `false`, `null` and an amount of 0 are none),
`shaded-relief-generalize` (a Shaded Relief generalised, its lights read from its heights smoothed
over `generalize` metres, left out at 0, or set by a saved step's `"generalize"` on a Shaded
Relief, where 0 and `null` are none, or held by a style, layer, map or project a saved step gives
inline),
`shaded-relief-light-color` (a Shaded Relief's coloured light, a sun or shadow colour stored or set by a
saved step or a recorded relief preset's settings; `null` is white),
`raster-tone-curve` (a raster layer's tone curve, stored when it changes a tone, or a saved
`raster.curve` or `raster.saveCurve` step, which an older reader doesn't have),
`shaded-relief-adapt` (a Shaded Relief's light adapted to the landforms, stored as `adapt`, left out
at 0, or set by a saved step's `"adapt"` on a Shaded Relief or in a recorded relief preset's
settings, where 0 and `null` are one light),
`shaded-relief-z-scaling` (a Shaded Relief whose Z factor is adjusted to the scale, stored as `z_adjust`,
left out when none, or set by a saved step's `"zScaling": "adjusted"` on a Shaded Relief or in a
recorded relief preset's settings, where `"none"` and `null` are none),
`shaded-relief-tones` (a grey Shaded Relief's shadow, flat-ground and highlight tones, stored as
`tones`, left out when none, or set by a saved step's `"tones"` object on a Shaded Relief or in a
recorded relief preset's settings, where `null` and `false` are none),
`raster-relief-preset` (a saved `raster.reliefPreset` or `raster.saveReliefPreset` step, which an
older reader doesn't have; presets themselves are preferences, and a project holds only the values
applied),
`raster-classify-manual` (a saved `raster.symbology` step of type `classify` with `"method":
"manual"` or `"breaks"`, which an older reader refuses, or runs as five Natural Breaks classes with
at most an "ignores 'breaks'" notice (#4074); a Classify layer saved with manual breaks needs
nothing, as an older reader draws and keeps it as saved),
`scan-fit` (a scan fitted in its own layer by `raster.georeference` with `keepSource`: the layer's `georef`, the points and parameters the pixels are made from again on open, which an older reader would draw unfitted),
`scan-turn` (a scan turned about the centre of its box by `raster.moveScan` with `turn`: the layer's `turn`, the degrees clockwise its pixels are made from the file again on open, which an older reader would draw unturned in the box),
`scan-exif` (a placed JPEG's file grid, stored as `scan_exif`, or a saved import that may
apply JPEG orientation). A box over the original JPEG records a turn or mirror. Reopening checks
the tag and computes the sampling step anew. A placement embedded as a GeoTIFF keeps the original
orientation and any sampling step, even for an unturned JPEG, so file-based control points still fit.
Saving steps never opens linked files or fetches URLs. A linked PNG may contain a JPEG and a KML or
KMZ may supply an overlay, so these steps also require the capability, even for a genuine linked PNG
or vector-only KML. Picking a vector layer excludes overlays. An inline upload can be checked by its
bytes, so an ordinary PNG or plain KML upload needs no marker,
`raster-scaled` (a raster layer whose values are in physical units, a band's scale and offset
applied, stored as `scaled`, which an older reader would read as stored and save without; or a
GeoTIFF tile layer's `#scaled=1`, or a saved step that adds or switches one so),
`tile-public-dates` (a dated tile layer some of whose dates are read from public storage without a
login, stored as `timePublic`, which an older reader would send the layer's login with, and save
without saying which dates are public),
`shaded-relief-texture` (a Shaded Relief's texture shading, stored as `texture`, left out at 0, or
set by a saved step's `"texture"` on a Shaded Relief, where 0 and `null` are none),
`shared-item-remote` (a shared item published to a server, such as a GeoLens dataset, whose
`remote` holds the dataset key every publish of it sends, which an older reader would save without),
`shared-item-map` (a shared item of a whole map published to a server, whose `remote` lists each
layer's dataset key, which an older reader would save without),
`blank-paper` (a blank basemap's paper colour), `blank-paper-white` (a saved command that fixes a Blank map's paper to white) and
`normalized-legend-urls` for normalized legend addresses. Project
requirements include offline map snapshots. `table-export-order` protects saved task commands,
command notebook cells and replayable history using Export Table sort or limit options.
Earlier format-2 readers refuse unknown required
capabilities instead of opening and later saving away those settings; legacy format-1 files
still open.

Projects, map files and layer files whose symbology draws an image as a marker (`Marker::Picture`:
a symbol's, a stacked stroke's or a dot fill's, saved styles included), or whose replayable
commands set one (an `image` in `layer.marker`, a `layer.lineStrokes` stroke's markers or a
`layer.fillLayers` fill), require `picture-markers`:
an older reader must refuse them rather than fail on the marker or lose it. Where such an image
is an SVG, they also require `svg-markers`: a reader of PNG and JPEG markers only would draw it
as a circle and refuse the command that sets it.

A layer file holding a group (#2870) lists `groups` and `layers` in place of the one layer and
requires `layer-group`, so a reader of one layer refuses it by that name rather than as damaged.
Add Layer File, Add Data and a drop place it as Paste Layers places a copied group.

Projects, map files and group layer files with an empty layer group anchored above a sibling in
the outline (`before` on a `LayerGroup`, #4065) require `empty-group-order`, so an older reader
refuses them instead of moving the empty group to the end of its level and saving the file again
without the anchor. Groups that hold layers, and unanchored empty groups (`before` omitted),
require nothing.

Projects and map files with a map theme (`themes` on a map, #4887), or with a saved `map.theme.*`
step, require `map-themes`, so an older reader refuses them instead of saving the map again without
its themes. A map without themes leaves the key out.

Projects, model files and web tools that save a percent-slope function require `slope-percent`:
an older reader must refuse them rather than run the saved function in degrees. Project
requirements also cover executable task steps, replayable history and notebook command cells.
The same saved containers require `terrain-method` for `raster.function` or `raster.functionChain`
terrain steps (`slope`, `aspect`, `hillshade`) with `"method": "ground"`, so older readers refuse
instead of running them as planar; omitted `method` and `"planar"` require nothing extra.
They require `terrain-edges` for those steps when `"computeEdges"` reads as false (`false`, `0`,
`"false"`, or unreadable text such as `"maybe"`), so older readers refuse instead of computing
the clamped or centre-filled edges the step asks to leave empty; omitted `computeEdges`, `true`,
and ignored non-text values require nothing extra.
The same saved containers require `tabulate-intersection-unit` for Tabulate Intersection
with a non-default `areaUnit`, so older readers refuse instead of silently using km².
Omitted units and explicit `km2` require nothing extra; omitted zone fields need no
capability because older tools refuse them.
The same containers require `tabulate-intersection-empty-zones` when
`includeEmptyZones` is on, so older readers refuse the file instead of omitting the zero rows.
The same containers require `dggs-system` when Generate Tessellation or Aggregate Points to Grid
(`a5Grid`, `a5Aggregate`) is given a `system` other than A5: those were A5's tools, and an older
reader would make A5 cells, warning only that it ignored the key. A blank `system`, `A5` or none
needs nothing.
The same containers require `raster-pmtiles-format` for Raster to PMTiles with a non-default
`format`, so older readers refuse the file rather than writing PNG tiles instead of WebP.

The `model-layer-lists` capability protects array inputs on multi-layer step ports, wired
names containing a semicolon and tool results feeding multi-layer ports. A result can inherit
a semicolon from its source or get one at run time. Older runners split one such name into
several layers. The same capability protects a literal such as `" %1 "` on a single-layer
port because older converters trim it and connect the first step instead. A text list of
ordinary names still needs no capability.

Every capability a saved command can need, except `table-export-order` (no tool node runs
`share.exportTable`), also reads a `model.run` whose `graph` is given inline, in a saved task step,
script line, notebook cell or history entry: each of the graph's tool nodes needs what the same
tool as a step needs.

`report.existingTemplate` imports a layout file as `layout.import` does. Wherever this section says
a saved `layout.import` whose `text` has something requires a capability, so does a saved
`report.existingTemplate` step that passes it as `text` or as base64 `data`. Each step is read as
its command reads it: `layout.import` reads `text`, never `data`; `report.existingTemplate` reads
`data` before `text`, and neither when `layout` names a layout.

Projects with a background on a layout element, or a saved task step, script, notebook command
cell or history entry that gives one (`layout.addElement` or `layout.update` with a
`background` other than `null`), require `layout-element-background`, so an older reader
refuses them instead of opening the layout and saving it again, or running the command,
without the background. Layout files (`.rgislayout`) carry a header of their own, as map files
do, and require what their elements use, as the project does;
`layout.import` refuses a newer format or an unknown `requires` entry by name, and reads a file
without a header as a legacy layout (#2277).

Projects, map files and layer files with a window of a Zarr variable that follows the time slider
(`layer.addZarr` with `"time": true` and `"cells"` or `"bbox"`) require `zarr-window`, so an older
reader refuses them instead of reading the whole map at each step. A saved `layer.addZarr` command
with both needs nothing: an older RustGIS refuses it when it runs.

ASCII-grid layers with a nonempty explicit `crs` require `ascii-grid-crs` (#2285). Older readers
ignore that override and may assume degrees or fail to reopen the grid. The field already exists;
the requirement covers both path-backed grids and embedded `.asc` bytes, including layer files.
Saved `layer.addData`/`layer.addDataBytes` commands naming an ASCII grid and supplying a CRS need
it too. A `layer.addUrl` with a CRS needs it when its name identifies ASCII or its contents are
sniffed (no recognised suffix, or ambiguous `.json`), since a service can return a grid. Scripts inherit the
requirements of their commands. A grid without an explicit CRS keeps its old requirements.

Projects, map files and layer files with the rows of a box of a GRIB record (`layer.addUrl` with
`"bytes"` and `"bbox"`, #3055) require `grib-rows-source`: the layer keeps the record's address,
range and box beside the box's cells, and an older reader refuses it instead of saving it again
without them.

Projects, map files and layer files with a GrADS descriptor added by path with `"undef": false`
(#3888) require `grads-undef-kept`: the layer keeps the descriptor's `UNDEF` cells as values, and an
older reader refuses it instead of reading them as no data and saving it again without the choice.
The same files with a GrADS descriptor added by path with `"variable"` or `"index"` require
`grads-grid`, as does a saved `layer.addData`, `layer.addUrl` or `layer.addDownload` command that
gives either, and a saved `layer.repairSource` whose `"table"` names a grid of a descriptor: an older
reader would read the first variable, level and time instead.
By address the grid is kept as a GeoTIFF with no no-data value, which needs nothing. A saved
`layer.addData`, `layer.addUrl` or `layer.addDownload` command with `"undef"` needs nothing either:
an older RustGIS says it ignores the key when it runs.

Projects, map files, layer files and saved styles with a label class curved along a guide line
layer (`labels.placement` with a `guide`) require `label-guide`, so an older reader refuses them
instead of placing those labels as without it and saving them again without the guide. So does a
saved `style.add` step whose inline text or data holds such a style. A saved `labels.placement`
command with a guide needs nothing: an older RustGIS refuses the key when it runs.

Projects, map files and layer files with a label class weighing other than 5 (`labels.placement`
with a `weight`) require `label-weight`, so an older reader refuses them instead of placing their
labels as without it and saving them again without the weights. So do projects with such a class in
a saved style, or a saved `labels.placement` step (in a task, a model or a script) with a weight
other than 5: an older reader would apply the style, or run the step, without the weight, saying
nothing.

Likewise a label class keeping other than 2 points free round its labels (`labels.placement` with a
`clearance`) requires `label-clearance`, in a layer, a saved style or a saved `labels.placement`
step: an older reader would place the labels 2 points apart and save them again without the
clearances, or run the step without it.

A layer whose features are obstacles for labels (`labels.placement` with an `obstacleWeight` other
than 0) requires `label-obstacles`, in a layer, a saved style or a saved `labels.placement` step:
an older reader would place the labels over the features and save the layer again without the weight,
or run the step without it.

A label class removing duplicates (`labels.placement` with a `removeDuplicates` distance) requires
`label-duplicates`, in a layer, a saved style or a saved `labels.placement` step: an older reader
would place and save every label, or run the step without it.

A label class stacking (`labels.placement` with `"stack": true`) requires `label-stack`, in a layer,
a saved style or a saved `labels.placement` step: an older reader would keep its labels on one line
and save the layer again without the setting, or run the step without it.

A label class with a minimum size (`labels.placement` with a `minSize`) requires `label-shrink`, in
a layer, a saved style or a saved `labels.placement` step: an older reader would leave out the labels
that don't fit at their size and save the layer again without the setting, or run the step without it.

A label class with an overrun (`labels.placement` with an `overrun`) requires `label-overrun`, in a
layer, a saved style or a saved `labels.placement` step: an older reader would place the labels with
the usual overrun and save the layer again without the setting, or run the step without it.

A label moved along its line (`labels.move` with `along` or `side`) requires `label-along-line`, in
a layer, a saved style or a saved `labels.move` step: an older reader would draw it straight across
the line, and save it so. The label class's `slide` alone (`labels.class.update` with `"slide": true`)
requires nothing: it only says how a drag goes, so an older reader, whose drags don't slide, shows
every label where it is, and would save the layer again without it. It isn't a setting of
`labels.placement`, which an older reader refuses with none of the settings it knows, stopping a task at
that step; `labels.class.update` it runs, says that it leaves `slide` out, and goes on.

A layer loaded for editing from a GeoPackage that lists rows whose stored geometry holds more than the
layer does (`gpkg.not_whole`: curves, or parts that weren't loaded, #6170) requires `gpkg-not-whole`, in
a project, a map file, a layer file or a saved step whose inline text is one of them: an older reader
would merge or cut those rows without the list, and its next save to the table would delete the only
copy of their curves or other parts. An empty list, or none (a project saved before it), requires
nothing.

A label class that repels its crowded labels (`labels.placement` with `repel` on) requires
`label-repel`, in a layer, a saved style or a saved `labels.placement` step: an older reader would
place the labels one at a time and save the layer again without the setting, or run the step
without it. It requires `label-repel-breaks` too, whatever its `breaks`: a reader with repel alone
would keep every name on one line and save the layer again without that setting, which a later
reader then takes as the default, 3, even where it was 1.

A label class starting its callout lines at fields (`callout_from`, set by Convert To Annotation for
the labels the map draws a line from) requires `label-callout-from`, in a layer or a saved style: an older
reader would start every line at the annotation's own point, drawing none, and save the layer again
without the setting.

A label class that ranks its own labels (`labels.placement` with a `priorityField`, or with
`priorityReversed` on) requires `label-priority`, in a layer, a saved style or a saved
`labels.placement` step: an older reader would place the labels in the rows' order and save the layer
again without the setting, or run the step without it.

A label class that underlines the names with a line back to their feature (`labels.placement` with
`"lineStyle": "underline"`), or whose lines start at a dot (`callout_dot`, set by Convert To
Annotation for polygons' labels), requires `label-callout-line`, in a layer, a saved style or
a saved `labels.placement` step: an older reader would draw the lines to the letters, or without
their dot, and save the layer again without the setting, or run the step without it.

Projects and map files with a tile layer drawn nearest (`map.setTiles` with `"resampling":
"nearest"`) require `tile-resampling`, so an older reader refuses them instead of drawing the layer
blended and saving it again without the setting. So do projects with a saved `map.addTiles` or
`map.setTiles` step (in a task, a model or a script) that sets it: an older reader would run the
step without it, saying nothing.

A saved `map.setTiles` step that sets or clears `layers` or `styleLayers` requires
`tile-source-style`: an older reader would run it without changing the look. The tile layer
itself and `map.addTiles` already keep both and need nothing new.

A saved `map.addTiles` step choosing a Protomaps basemap `flavour` requires `pmtiles-flavour`.
An older reader would replay it with the automatic style. The tile layer itself keeps ordinary
`styleLayers` and needs no new capability.

A saved `raster.mosaic` step whose `operator` isn't `first` requires `raster-mosaic-operator`. An
older reader would warn that it ignores the key and keep the first input's value in every overlap.
`"first"` and `null` need nothing.

Projects and map files that keep what an Earth Engine layer shows (`earthEngine` on a tile layer or a
raster read from a box, written by `ee.add`) require `earth-engine-source`, as do saved `ee.add` steps
with an expression and `ee.renew` steps. Saved `ee.composite` steps require `earth-engine-composite`.
A reader that can renew a layer from its expression may still lack the command to build one.

Projects with an ink on a legend, colorbar, table or chart (`color` on those elements) require
`layout-element-ink`, so an older reader refuses them instead of drawing those elements in dark
grey and saving them again without it. Saved `layout.addElement` and `layout.update` commands
that set one need nothing: an older reader refuses `color` on those elements, so the command
fails there instead of losing the ink. A saved `layout.import` whose `text` gives an element an
ink requires `layout-element-ink`, and one whose `text` gives an element a background requires
`layout-element-background`, since an older reader would read that layout without them.

Projects with a layout text that wraps to its box (`wrap` on a text element) require
`layout-element-wrap`, so an older reader refuses them instead of drawing the text on its own
line breaks and saving it again without the option. Saved `layout.addElement` and `layout.update`
commands with `"wrap": true` require it too, since an older reader warns that it ignores the key
and adds the text unwrapped; `"wrap": false` needs nothing. A saved `layout.import` whose `text`
has a wrapped text requires it as well.

Projects with a layout text placed in the middle or at the bottom of its box, with a line spacing
other than 1, or drawn in upper or lower case (`valign`, `line_spacing`, `case` on a text element)
require `layout-text-block`, so an older reader refuses them instead of drawing the text at the
top, at the usual spacing and as typed, and saving it again without them. Saved
`layout.addElement` and `layout.update` commands that set one require it too, since an older
reader ignores the keys; giving the defaults (`"top"`, `1`, `"none"`, as the commands read them:
`"1"` too) or `null` needs nothing. A saved `layout.import` whose `text` has such a text once read
into range requires it as well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a justified layout text (`justify` on a text element, #5198) require
`layout-text-justify`, so an older reader refuses them instead of drawing its lines at the left and
saving it again without it. Saved `layout.addElement` and `layout.update` commands with
`"align": "justify"` require it too, since an older reader refuses the alignment; any other
alignment needs nothing. A saved `layout.import` whose `text` has a justified text requires it as
well, and a layout file (`.rgislayout`) with one lists it in its header.

A text with a polygon boundary requires `layout-text-polygon` in a project, a layout file
or a layout saved as a report template. The optional `flowPolygon` array holds 3 to 128
corners in fractions of the text box, measured from its top left. The source stays in
`text`, including words outside the polygon. Saved `layout.addElement` and `layout.update`
commands giving a boundary require it, as do inline layouts in `layout.import` and
`report.existingTemplate`, including in scripts. Omission leaves a boundary unchanged on
update. An explicit `null` removes it. Rectangular text requires no new capability.

Projects with a layout text whose marks are read (`markup` on a text element, #5198) require
`layout-text-markup`, so an older reader refuses them instead of drawing the marks as typed and
saving it again without it. Saved `layout.addElement` and `layout.update` commands with
`"markup": true` require it too, since an older reader ignores the key; `false` and `null` need
nothing. A saved `layout.import` whose `text` has such a text requires it as well, and a layout
file (`.rgislayout`) with one lists it in its header. A part in a size of its own
(`{size=8}…{/size}`) requires `layout-text-markup-size` besides, since a reader of the other marks
draws that one as typed, also with nothing in it: in a layout, a layout file or a saved
`layout.import`, and in a saved `layout.addElement` with `"markup": true` or `layout.update` without
`"markup": false` whose `text` has one. A saved `layout.update` with `"markup": true` and no `text`
requires it too, since the element it changes, known only when it runs, may hold one.

Projects with a layout text drawn as typed (`literal` on a text element, #5303) require
`layout-text-literal`, so an older reader refuses them instead of filling in its dynamic text and
saving it again without the setting. Saved `layout.addElement` and `layout.update` commands with
`"literal": true` require it too; `false` and `null` need nothing. A saved `layout.import` whose
`text` has such a text requires it as well, and a layout file (`.rgislayout`) with one lists it in
its header.

Projects with a layout line or arrow curved through points (`points` on a line element, #5199)
require `layout-curved-lines`, so an older reader refuses them instead of drawing the line straight
and saving it again without its points. Saved `layout.addElement` and `layout.update` commands that
give a line `points` require it too, since an older reader's `layout.update` ignores them; `null`
needs nothing, nor do a map frame's `points`, given with its `shape`. A saved `layout.import` whose
`text` has such a line requires it as well, and a layout file (`.rgislayout`) with one lists it in its
header.

Projects with a layout chart grouped by a field, or with a statistic, an order or a number of bars
other than the defaults, or with an Other bar (`group`, `statistic`, `order`, `bars`, `other` on a
chart element) require `layout-chart-data`, so an older reader refuses them instead of drawing a
bar per feature, the 20 largest, and saving the chart again without them. A statistic counts
grouped or not: one kept while a chart is ungrouped would be lost too. Saved `layout.addElement`
and `layout.update` commands that set one of them require it too, and so does a `layout.update`
that gives a chart's `label` (`""` too), which an older reader's update doesn't take; giving the
defaults, or `"group": ""`, needs nothing. A saved `layout.import` whose `text` has such a chart
requires it as well.

Projects with a layout chart drawn as columns, with its values or their decimals, its own title
or none, a bar colour or labels against its bars (`orientation`, `values`, `decimals`, `title`,
`bar_color`, `label_align` on a chart element) require `layout-chart-look`, so an older reader
refuses them instead of drawing bars running across in the default blue, with the title the
chart is given, and saving it again without them. Saved `layout.addElement` commands for a chart
that set one of them require it too. A saved `layout.update` requires it for `values`,
`decimals`, `barColor` and `labelAlign` only: its `title` and `orientation` may be a legend's or
a colorbar's, which the command alone doesn't tell, and the project the update ran on requires it
for its chart anyway (`decimals` may also be a scale bar's, so such an update requires
`layout-scale-bar-details` as well). Giving the defaults needs nothing. A saved `layout.import`
whose `text` has such a chart requires it as well.

Projects with a layout chart coloured by its layer's classes (`classes` on a chart element)
require `layout-chart-classes`, so an older reader refuses them instead of drawing every bar in
the chart's bar colour and saving it again without. Saved `layout.addElement` commands for a
chart and `layout.update` commands that set `"classes": true` require it too (only a chart takes
the key); `false` needs nothing. A saved `layout.import` whose `text` has such a chart requires it
as well.

Projects with a layout chart stacked by a second field (`stack` on a chart element) require
`layout-chart-stack`, so an older reader refuses them instead of drawing each bar whole and
saving it again without the field. It is required whenever the field is stored, even where the
chart doesn't draw it stacked (ungrouped, or not summing or counting, which commands refuse or
let go). Saved `layout.addElement` commands for a chart and `layout.update` commands that set a
`stack` field require it too (only a chart takes the key); `""` needs nothing. A saved
`layout.import` whose `text` has such a chart requires it as well.

Projects with a layout chart that faces another (`mirror`, a `max` or `hide_labels` on a chart
element; a `max` not above 0, only in a hand-edited file, is let go on read and said as a value out
of range) require `layout-chart-facing`, so an older reader refuses them instead of drawing
the chart the usual way round, on its bars' own scale and labelled, and saving it again without
(#2487 part 4). Saved `layout.addElement` commands for a chart and `layout.update` commands that
set `"mirror": true`, a `max` above 0 or `"hideLabels": true` require it too (only a chart takes
the keys); `false`, `null` and `"auto"` need nothing. A saved `layout.import` whose `text` has
such a chart requires it as well.

Projects with a layout chart that draws a line round its bars (`bar_outline` with a width above 0
on a chart element) require `layout-chart-outline`, so an older reader refuses them instead of
drawing the bars without and saving the chart again without (#2487 part 4b). In a hand-edited
file, a width past 5 is held to 5 and one below 0 let go on read, both said as values out of
range; a width of 0 draws none and is let go. Saved
`layout.addElement` commands for a chart and `layout.update` commands that give a `barOutline`
object without a width or with one above 0 require it too (only a chart takes the key); `null` and
a width of 0 need nothing. A saved `layout.import` whose `text` has such a chart requires it as
well.

Projects with a layout chart drawn as a treemap (`"form": "treemap"` on a chart element)
require `layout-chart-treemap`, so an older reader refuses them instead of drawing its bars and
saving the chart again without (#2860). It is required whenever the form is stored, even where
the chart draws bars (grouped and taking a mean, minimum or maximum, which commands refuse or
turn back to bars). Saved `layout.addElement` commands for a chart and `layout.update` commands
that set `"form": "treemap"` require it too (only a chart takes the key); `"bars"` and `null` need
nothing. A saved `layout.import` whose `text` has such a chart requires it as well. Each further
form takes a capability of its own (`ChartForm::capability`).

Projects with a layout chart that writes its values as shares of the whole (`"percent": true` on a
chart element) require `layout-chart-percent`, so an older reader refuses them instead of writing
the values themselves and saving the chart again without (#2860 part 2). It is required whenever
it is stored, even on a chart that doesn't read it (bars, or values off). Saved
`layout.addElement` commands for a chart and `layout.update` commands that set `"percent": true`
require it too (only a chart takes the key); `false` and `null` need nothing. A saved
`layout.import` whose `text` has such a chart requires it as well.

Projects with a layout chart drawn as a range (`"form": "range"` on a chart element), or with a
range's second field, end colours, end names, minimum or order by difference (`field2`,
`end_colors`, `end_names`, `min`, `"order": "difference"`), require `layout-chart-range`, so an
older reader refuses them instead of drawing its bars and saving the chart again without them
(#5314). It is required whenever they are stored, even where the chart draws bars. Saved
`layout.addElement` commands for a chart and `layout.update` commands that set `"form": "range"`, a
`field2` other than `""`, `"order": "difference"`, or `endColors` or `endNames` other than `null`
require it too, as does a `min` in a chart's `layout.addElement` (in a `layout.update` it may be a
profile's); a saved `layout.import` whose `text` has such a chart requires it as well.

Projects saved with a layout open (`open_layout`) require `project-open-layout`, so an older
reader refuses them instead of saving them again without it (#3446). A project saved on the map
view has no such key and requires nothing for it.

Projects with a dBASE encoding override in a layer, table or saved command that may read
dBASE text require `dbf-encoding`. Older readers refuse the project before they can drop the
setting or read a linked Shapefile with a different decoder. An override on a command whose
source names a format that ignores it adds no requirement.

Projects with a time zone set on a date-time field (`zone` on a field of a layer or table, #1994),
or with a saved `edit.fieldTimeZone` command that sets one, require `field-time-zone`, so an older
reader refuses them instead of comparing those date-times as UTC and saving the project without
the zone. The zone is an IANA name; a reader whose time-zone database lacks it refuses the project,
naming it.

Projects with a non-empty definition query on a standalone table (`definition_query` on a table in
`tables`, #4075) require `table-definition-query`, so an older reader refuses them instead of
opening the table without the query and saving it again without. Saved `layer.definitionQuery`
commands with a non-null `"table"` (including inside tasks, notebooks, models and `script.run`)
require it too, so an older reader refuses them instead of ignoring `"table"` and querying the
active layer. A project whose tables and saved commands use neither omits the field and requires
nothing for it.

A saved `select.byAttributes` with a non-null `"table"` (#4254, #4602) requires `select-table`, so
an older reader refuses the project instead of ignoring `"table"` and selecting in a layer. A
`"layer"` that names a standalone table requires nothing: the saved command doesn't say which it is.

A saved `edit.delete` with a non-null `"table"` (#3594, #6501) requires `delete-table-rows`. RustGIS
0.7 to 0.9 ignore the command's parameters and would delete the features selected in the layers, so
they refuse the project instead. 0.10 to 0.14 delete the rows, but don't know the name, so they
refuse it too. Without `"table"` the command requires nothing.

The cell that a saved `notebook.addCell` or `notebook.editCell` writes requires what its command
lines would where they are saved themselves (#4602). A cell added as text requires nothing. A cell
whose lines write command lines in another cell isn't followed: it requires every capability, as
created task steps that create steps again do.

Projects with a layout table whose columns are chosen (`fields` on a table element), whose text
isn't 8 points (`text_size`) or whose header is off (`header`) require `layout-table-look`, so an
older reader refuses them instead of drawing the whole table and saving it again without (#3409).
In a hand-edited file, a text size outside 4 to 100 points is brought into that range on read, said
as a value out of range. Saved `layout.addElement` commands for a table with any of them, and
`layout.update` commands that give `fields` or `header`, require it too; `null` needs nothing. A
saved `layout.import` whose `text` has such a table requires it as well.

Projects with a layout table that is sorted (`sort`), largest first (`descending`) or lists only
selected features (`selected_only`) require `layout-table-rows`, so an older reader refuses them
instead of drawing the layer's first rows and saving it again without (#3409). Saved
`layout.addElement` commands for a table with any of them, and `layout.update` commands that give
one, require it too; `null` needs nothing. A saved `layout.import` whose `text` has such a table
requires it as well.

Projects with a layout table that lists only what its map frame shows (`in_frame_only`) require
`layout-table-in-frame`, so an older reader refuses them instead of listing every row and saving it
again without (#3409). Saved `layout.addElement` commands with `inFrameOnly` on, and
`layout.update` commands that give it, require it too, as does a saved `layout.import` whose `text`
has such a table.

Projects with a layout colorbar whose labels aren't 8 points (`text_size`) or have their decimals
chosen (`decimals`) require `layout-colorbar-labels`, so an older reader refuses them instead of
drawing the default labels and saving the colorbar again without (#3437). In a hand-edited file, a
text size outside 4 to 100 points or a count of decimals past 6 is brought into range on read, and
one that is no count reads as automatic. Saved `layout.addElement` commands for a colorbar with
either require it too, as does a saved `layout.import` whose `text` has such a colorbar.

Projects with a layout colorbar whose `layer` names a vector layer of its frame's map (its
Graduated Colors classes, #5197) require `layout-colorbar-classes`, so an older reader, which
takes rasters only, refuses them instead of drawing an empty placeholder; a layout file saved
from such a project requires it too (the file doesn't hold the maps, so it is told when saved).
Saved `layout.addElement` and `layout.update` commands naming such a layer need nothing: an older
reader refuses them, as it has no raster layer of that name.

Projects with a layout north arrow whose `N` has a font of its own (`font` or `font_name` on a
north arrow) require `layout-north-arrow-font`, so an older reader refuses them instead of drawing
the sans-serif and saving the arrow again without (#3467). Saved `layout.addElement` commands for a
north arrow with a font other than the sans require it too. A saved `layout.import` or
`report.existingTemplate` carrying such an arrow requires it as well, as does a saved
`project.openText` whose project needs it. A saved `layout.update` doesn't: it names no element
kind, and an older reader refuses a font on a north arrow when the step runs.

Projects with a layout scale bar whose halo is on (`halo.on` on a scale bar) require
`layout-scale-bar-halo`, so an older reader refuses them instead of drawing the labels bare and
saving the bar again without (#3633). Saved `layout.addElement` commands for a scale bar with
`"halo": true` require it too, as do a saved `layout.import` or `report.existingTemplate` carrying
such a bar and a saved `project.openText` whose project needs it. A saved `layout.update` doesn't,
for the reason given for a north arrow's font. A halo turned off keeps its colour and width without
requiring it: an older reader draws the same bar and, saving it again, forgets only those.

Projects with a layout scale bar whose divisions have a length asked for (`division_value` on a
scale bar, #3741) require `layout-scale-bar-division-value`, so an older reader refuses them
instead of fitting another bar to the box and saving it again without the length. Saved
`layout.addElement` and `layout.update` commands with a `divisionValue`, and a saved
`layout.publication` whose `scaleBar` has one, require it too, as do a saved `layout.import` or
`report.existingTemplate` carrying such a bar and a saved `project.openText` whose project needs
it. `null` needs nothing.

Projects with a layout north arrow whose halo is on (`halo.on` on a north arrow) require
`layout-north-arrow-halo`, so an older reader refuses them instead of drawing the `N` bare and
saving the arrow again without (#3645). Saved commands require it as for a scale bar's halo, and a
saved `layout.update` doesn't, for the reason given for a north arrow's font.

Projects with a layout north arrow drawn from an SVG (`svg` on a north arrow) require
`layout-north-arrow-svg`, so an older reader refuses them instead of drawing the built-in arrow and
saving it again without the SVG (#4308). Saved commands require it as for a north arrow's font,
and so does a saved `layout.update` with an `svg` text; one with a `path` doesn't, since it doesn't
say what kind of element it changes.

Projects with a layout text whose halo is on (`halo.on` on a text) require `layout-text-halo`, so
an older reader refuses them instead of drawing the text bare and saving it again without
(#3690). Saved commands require it as for a scale bar's halo, and a saved `layout.update` doesn't,
for the reason given for a north arrow's font.

Projects with a layout text that has an outline or a fill other than solid (`outline`, or `fill`
`"none"`, on a text) require `layout-text-outline`, so an older reader refuses them instead of
drawing the letters solid and saving them again so (#3459). Saved `layout.addElement` commands
for a text or dynamic text that give an outline or `"fill": "none"` require it, and imported
layouts as for a text's halo; a saved `layout.update` doesn't, for the reason given for a north
arrow's font.

Projects with a layout text whose letters are hatched (`fill` `{"hatch": {...}}` on a text) require
`layout-text-hatch`, so an older reader refuses them instead of drawing the letters solid and
saving them again so (#3459). Saved `layout.addElement` commands for a text or dynamic text that
give a hatch (`{"hatch": ...}` or `"hatch"`) require it, and imported layouts as for a text's
outline; a saved `layout.update` doesn't, for the reason given for a north arrow's font.

Projects with a layout legend whose halo is on (`halo.on` on a legend) require
`layout-legend-halo`, so an older reader refuses them instead of drawing its texts bare and
saving it again without (#3722). Saved commands require it as for a scale bar's halo, and a saved
`layout.update` doesn't, for the reason given for a north arrow's font.

Projects with a layout element anchored to a place on a map frame (`anchor` on the element) require
`layout-element-anchor`, so an older reader refuses them instead of drawing the element at the box
it was saved with, which the map no longer shows it at (#3925). Saved commands require it as for a
scale bar's halo, and a saved `layout.update` that gives an anchor does too (`null` doesn't), as it
does for a background.

Projects with a soft shadow on a layout element (`shadow` on a rectangle, an ellipse, a map frame, a
picture or a text with a background) require `layout-element-shadow`, so an older reader refuses
them instead of drawing the layout without the shadow and saving it again without (#3458). So does a
saved `layout.update` or `layout.addElement` that gives one (`null` doesn't), and a saved
`layout.import`, `report.existingTemplate` or script step whose layout has one on an element that
casts it. A shadow on another element needs nothing, as the read drops it. One on an ellipse also
requires `layout-ellipse-shadow`, in a project and in such an import (and a saved
`layout.addElement` of an ellipse or a circle), since a reader whose rectangles alone cast one would
drop it. A saved `layout.update` doesn't say which kind it changes, and needs no more: that reader
refuses the shadow there, saying so. One on a map frame, a picture or a text with a background
requires `layout-frame-picture-text-shadow` too, in a project, in such an import and in a saved
`layout.addElement` of a picture or a text that gives one, since a reader whose rectangles and
ellipses alone cast one would drop it on load and save the layout without it; a saved
`layout.update` needs no more, for the same reason.

Projects with an animation keyframe keeping the view's bearing or pitch (`bearing` or `pitch` on
a keyframe, which `animation.add` always sets) require `keyframe-turn`, so an older reader refuses
them instead of playing and exporting the animation at the camera's own bearing and pitch and
saving the keyframes again without (#4497). A north-up, untilted keyframe (0) requires it too:
saved again without its fields, it would follow the camera when read back. A keyframe without the
fields (one saved before them) needs nothing and follows the camera, as it did. A saved
`animation.add` needs nothing: it takes no new parameter, and the keyframe it adds is the view.

Projects with a layout element other than a text turned (`rotation` on the element) require
`layout-element-rotation`, so an older reader refuses them instead of drawing it upright and
saving it again without. Saved commands require it as for a scale bar's halo, and a saved
`layout.update` doesn't, for the reason given for a north arrow's font.

Projects with a map frame whose grid's halo isn't the usual one (`halo` on a grid, written only
then) require `layout-grid-halo`, so an older reader refuses them instead of drawing the usual
white border and saving the grid again without. A saved `layout.addElement` for a grid, and a
saved `layout.update` or `layout.publication` with a `"grid"` object, require it when they give
`halo`, `haloColor` or `haloWidth`.

Projects with a map frame whose grid writes its labels outside the frame (`label_position`,
written only then, and required even with the grid's labels off) require
`layout-grid-labels-outside`, so an older reader refuses them instead
of drawing the labels inside and saving the grid again without. A saved `layout.addElement` for a
grid (unless it turns the grid off), a saved `layout.update` or `layout.publication` with a `"grid"`
object, and a saved script with any of them, require it when they give `"labelPosition": "outside"`;
a saved `layout.import` or `report.existingTemplate` requires it when the layout text it carries
inline holds `"label_position": "outside"`; one that names a file by `path` isn't read, and what it
brings in requires the capability once it is in the project.

Projects with a map frame whose grid has a step across of its own (`step_y`, written only then)
require `layout-grid-step-y`, so an older reader refuses them instead of drawing one step both ways
and saving the grid again without it (#4019). A saved `layout.addElement` for a grid, and a saved
`layout.update` or `layout.publication` with a `"grid"` object, require it when they give `stepY`
(`null` doesn't); a saved `layout.import` or `report.existingTemplate` requires it when the layout
text it carries inline holds `"step_y"`.

Projects with a map frame holding more than one grid (`grids`, written only then) require
`layout-multi-grid`, so an older reader refuses them instead of drawing the first alone and saving
the others away (#4019). A saved `layout.addElement` for a grid, and a saved `layout.update` with a
`"grid"` object, require it when they give `index` (`null` doesn't); a saved `layout.import` or
`report.existingTemplate` requires it when the layout text it carries inline has a map frame with a
non-empty `"grids"` array, even one holding a single grid (an empty array doesn't).

Projects with a layout scale bar whose labels have a font of their own (`font` or `font_name` on a
scale bar) require `layout-scale-bar-font`, so an older reader refuses them instead of drawing the
sans-serif and saving the bar again without (#3468). Saved `layout.addElement` commands for a scale
bar with a font other than the sans require it too. A saved `layout.import` or
`report.existingTemplate` carrying such a bar requires it as well, as does a saved
`project.openText` whose project needs it. A saved `layout.update` doesn't, for the reason given for
a north arrow's.

Projects with a map frame whose border isn't the default dark grey 0.8 pt line (`border_color`,
`border_width` on a map frame, a width of 0 drawing none) require `layout-frame-border`, so an
older reader refuses them instead of drawing the default border and saving the frame again
without its own (#2557). A saved `layout.update` that gives a frame a `border` object requires it
too, since an older reader warns that it ignores the key; `"border": null` only gives the default
back and needs nothing. A saved `layout.import` whose `text` has such a frame requires it as well.

Projects with section lines on a map frame (`sections`) require `layout-section`, so an older
reader refuses them instead of drawing the frame without them and saving it again so (#2863). A
saved `layout.addElement` of a section requires it too, and so does a `layout.update` with a
`section` object, which an older reader warns that it ignores. A saved `layout.import` whose `text`
has such a frame requires it as well.

Projects with a section over the ground (`direction` line or path), or a profile with an
`exaggeration`, require `layout-section-line` (#5194), and so do the saved commands and layout
files that add one.

Projects with a section that has `ticks`, or a profile at its frame's scale (`scale`, saved as
`frame_scale`), require `layout-section-scale` (#5194), and so do the saved commands and layout
files that give them.

A profile with a `highlight` (#5194) requires `layout-profile-highlight`, and so do the saved
commands and layout files that give one. A saved command that gives a path section its `points`
requires `layout-section-points`; the section it saves is a path as any other.

A profile with `fills` (#5194) requires `layout-profile-fills`, and so do the saved commands and
layout files that give it one.

Projects with a profile beside a map frame (an element of kind `Profile`) require `layout-profile`,
so an older reader refuses them instead of dropping the element (#2863 part 2). A saved
`layout.addElement` of a profile requires it too, and so does a `layout.update` with a key only a
profile reads (`band`, `side`, `gap`, `thickness`, `unit`, `lineColor`, `lineWidth`, `guides`,
`min`, or a `section` given as a name). A saved `layout.import` whose `text` has one requires it as
well.

Projects with the key of a layer drawn by two variables (an element of kind `Bivariate`) require
`layout-bivariate`, so an older reader refuses them instead of dropping the element (#5197). A saved
`layout.addElement` of one requires it too, and so does a `layout.update` with a key only it reads
(`xTitle`, `yTitle`, `xClasses`, `yClasses`, `shares`) and a saved `layout.import` whose `text` has
one.

Projects with a bivariate key that writes its cells' shares (`shares`) require
`layout-bivariate-shares` besides, so an older reader refuses them instead of drawing the key without
the numbers (#5197). A saved `layout.addElement` or `layout.update` that gives `shares` requires it
too, and so does a saved `layout.import` whose `text` has such a key.

Projects with a legend, a scale bar or a grid whose text isn't its default size (`text_size` on
a legend, 9 points by default, or on a scale bar, 8; `label_size` on a frame's grid, 8) require
`layout-text-size`, so an older reader refuses them instead of drawing that text at the default
and saving it again without its size (#2581). A saved `layout.addElement` that gives a legend or
a scale bar `textSize`, or a grid `labelSize`, of another size requires it too, and so does a
`layout.update` with `"grid": {"labelSize": …}` of another size; `null` or the default need
nothing. A saved `layout.update` isn't told which element it changes, so any `textSize` but
`null` requires it there. A saved `layout.import` whose `text` has such an element requires it
as well.

Projects with a legend that fits its box by shrinking its text or adding columns, that leaves its
layer names off, or that has more than three columns (`fit`, `show_layer_names`, `columns` on a
legend element) require `layout-legend-fit`, so an older reader refuses them instead of drawing
the legend at its size, its names shown and in three columns, and saving it again without them.
Saved `layout.addElement` and `layout.update` commands that set one require it too;
`"fit": "manual"`, `"showLayerNames": true`, three columns or fewer, `null`, and a scale bar's own
`fit` values need nothing. A saved `layout.import` whose `text` has such a legend requires it as
well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that gives a class its own text (`class_labels` on a legend element)
require `layout-legend-class-labels`, so an older reader refuses them instead of drawing the
layer's labels and saving the legend again without its own (#3187). Saved `layout.addElement` and
`layout.update` commands whose `classLabels` give a text require it too; `null`, a blank text and
an empty object need nothing. A saved `layout.import` whose `text` has such a legend requires it as
well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that leaves a class out (`hidden_classes` on a legend element) require
`layout-legend-hidden-classes`, so an older reader refuses them instead of listing every class
and saving the legend again without them (#3735). Saved `layout.addElement` and `layout.update`
commands whose `hiddenClasses` name a class require it too; `null`, an empty list and an empty
object need nothing. A saved `layout.import` whose `text` has such a legend requires it as well,
and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that gives a class a code, title or text (`class_details` on a legend element) require
`layout-legend-class-titles`, so an older reader refuses them instead of drawing the labels alone
and saving the legend again without them (#5196). The first readers of this name keep a code and
say that they don't draw it, so a code asks for no other name (a saved
command that gives one is refused there, which is said). They keep a text too and say that they don't
draw it, so a legend with one asks for no other name, but a saved command that gives one requires
`layout-legend-class-texts` as well, even with a `null` or blank `text`: those readers refuse the
key whatever it holds. Saved `layout.addElement` and `layout.update` commands whose `classDetails`
give a code, a title or a text require `layout-legend-class-titles`; those that only take them off,
with `null`, a blank one or an empty object, don't. A saved `layout.import` whose `text` has such a legend requires it as
well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that gives a layer or class a patch of its own (`patches` on a legend
element) require `layout-legend-patches`, so an older reader refuses them instead of drawing the
symbols and saving the legend again without them (#3735). Saved `layout.addElement` and
`layout.update` commands whose `patches` give a layer or class a patch require it too; `null`, an
empty object and a layer's or class's `null` or `{}` need nothing. A saved `layout.import` whose
`text` has such a legend requires it as well, and a layout file (`.rgislayout`) with one lists it
in its header.

Projects with a legend that has a subtitle (`subtitle` on a legend element) require
`layout-legend-subtitle`, so an older reader refuses them instead of drawing no subtitle and
saving the legend again without it (#3324). Saved `layout.addElement` and `layout.update` commands
whose `subtitle` is text require it too; `""` and `null` need nothing. A saved `layout.import` or
`report.existingTemplate` carrying such a legend requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a legend whose line and polygon patches aren't at their default size
(`patch_width` other than 16 or `patch_height` other than 9 on a legend element) require
`layout-legend-patch-size`, so an older reader refuses them instead of drawing the patches at the
default and saving the legend again without the size (#3559). Saved `layout.addElement` and
`layout.update` commands whose `patchWidth` or `patchHeight` is a number other than the default
require it too; `null` and the defaults need nothing. A saved `layout.import` or
`report.existingTemplate` carrying such a legend requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a legend whose area patches aren't rectangles (`patch_shape` on a legend element)
require `layout-legend-patch-shape`, so an older reader refuses them instead of drawing rectangles
and saving the legend again without the shape (#3835). Saved `layout.addElement` and
`layout.update` commands whose `patchShape` is `rounded` or `circle` require it too; `rectangle`
and `null` need nothing. A saved `layout.import` or `report.existingTemplate` carrying such a
legend requires it as well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend whose line rows are straight (`line_patch` on a legend element) require
`layout-legend-line-patch`, so an older reader refuses them instead of drawing zigzags and saving
the legend again without it (#3736). Saved `layout.addElement` and `layout.update` commands whose
`linePatch` is `straight` require it too; `zigzag` and `null` need nothing. A saved
`layout.import` or `report.existingTemplate` carrying such a legend requires it as well, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend whose point symbols or rows aren't sized and spaced as usual (`scaling` on a
legend element) require `layout-legend-scaling`, so an older reader refuses them instead of saving
the legend again without it (#3736). Saved `layout.addElement` and `layout.update` commands whose
`pointSymbols` is `text`, or whose `pointScale` or `rowGap` isn't 1, require it too; `null` needs
nothing. A saved `layout.import` or `report.existingTemplate` carrying such a legend requires it as
well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend whose names and labels are broken at a width (`wrap_width` on a legend
element) require `layout-legend-wrap`, so an older reader refuses them instead of drawing one line
each and saving the legend again without the width (#3854). Saved `layout.addElement` and
`layout.update` commands whose `wrapWidth` is a width require it too; 0 and `null` need nothing. A
saved `layout.import` or `report.existingTemplate` carrying such a legend requires it as well, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend whose title, layer names or class labels have a weight or a colour of their
own (`styles` on a legend element) require `layout-legend-level-style`, so an older reader refuses
them instead of drawing the usual weights in the legend's ink and saving the legend again without
them (#3676). Saved `layout.addElement` and `layout.update` commands whose `titleBold`,
`titleColor`, `layerNameBold`, `layerNameColor`, `labelBold` or `labelColor` is set require it too;
`null`, and `""` for a colour, need nothing. A saved `layout.import` or
`report.existingTemplate` carrying such a legend requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a legend whose title, layer names or class labels have a size of their own
(`styles.<level>.size` on a legend element) require `layout-legend-level-size` too, so a reader that
knows only their weight and colour refuses them instead of drawing the usual sizes and saving the
legend again without them (#3676). Saved `layout.addElement` and `layout.update` commands whose
`titleSizeFactor`, `layerNameSizeFactor` or `labelSizeFactor` is a number other than 1 require it;
`null` and 1 need nothing. A saved `layout.import` or `report.existingTemplate` carrying such a legend requires it as
well.

Projects with a legend in a font of its own (`font` other than the sans, or `font_name`, on a
legend element) require `layout-legend-font`, so an older reader refuses them instead of drawing
its texts in the sans and saving the legend again without the font (#3639). Saved
`layout.addElement` commands that add a legend with a `font` other than the sans require it too. A
saved `layout.update` isn't told what kind of element it changes, so it requires nothing: an older
reader refuses a font on a legend when the step runs. A saved `layout.import` or
`report.existingTemplate` carrying such a legend requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a legend that nests a layer's sizes (`"sizes": "nested"` on a legend element)
require `layout-legend-nested-sizes`, so an older reader refuses them instead of drawing rows and
saving the legend again without the setting (#3347). Saved `layout.addElement` and `layout.update`
commands with that value require it too; `"rows"` and `null` need nothing. A saved `layout.import`
or `report.existingTemplate` carrying such a legend requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a map frame that outlines more than one other frame (`more_extents` on a map frame
element) require `layout-extent-indicators`, so an older reader refuses them instead of drawing
the first outline and saving the frame again without the others (#3394). Saved
`layout.addElement` commands that add an extent indicator require it too, since an older reader
replaces the frame's indicator instead of adding one, as do saved `layout.update` commands whose
`extentIndicator` gives `of` or `"remove": true`; its colour, its width and `false` need nothing. A saved
`layout.import` or `report.existingTemplate` carrying such a frame requires it as well, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a map frame that numbers its extent indicators (`extent_numbers` on a map frame
element) require `layout-extent-numbers`, so an older reader refuses them instead of drawing the
outlines without their numbers and saving the frame again without the setting (#3394). Saved
`layout.update` commands whose `extentNumbers` is `true` require it too; `false` and `null` need
nothing. A saved `layout.import` or `report.existingTemplate` carrying such a frame requires it as
well, as does a saved `project.openText` whose project has one, and a layout file (`.rgislayout`)
with one lists it in its header.

Projects with a map frame that leaves out its map's graticule (`hide_graticule` on a map frame
element) require `layout-map-graticule`, so an older reader refuses them instead of drawing the
graticule and saving the frame again without the setting (#3261). Saved `layout.addFrame`,
`layout.update` and `layout.publication` commands whose `mapGraticule` is `false` require it too;
`true` and `null` need nothing. A saved `layout.import` or `report.existingTemplate` carrying such a
frame requires it as well, as does a saved `project.openText` whose project has one, and a layout
file (`.rgislayout`) with one lists it in its header.

Projects with a map frame that follows a map theme (`theme` on a map frame element) require
`layout-frame-theme`, so an older reader refuses them instead of drawing the layers the map shows and
saving the frame again without the theme (#4887). Saved `layout.addFrame` and `layout.update`
commands that give a `theme` require it too (`null` doesn't). A saved `layout.import` or
`report.existingTemplate` carrying such a frame requires it as well, as does a saved
`project.openText` whose project has one, and a layout file (`.rgislayout`) with one lists it in its
header.

Projects with a map frame whose extent indicator is filled (`extent_fill` on a map frame element, or
`fill` on one of its `more_extents`) require `layout-extent-fill`, so an older reader refuses them
instead of drawing the outlines unfilled and saving the frame again without the fill (#4019). A saved
`layout.addElement` for an extent indicator, and a saved `layout.update` with an `"extentIndicator"`
object, require it when they give `fill` (`null` doesn't); a saved `layout.import` or
`report.existingTemplate` requires it when the layout text it carries inline holds a filled
indicator, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a map frame shaped by a layer's polygons (`{"Layer": {"layer": …}}` as a map frame's
`shape`) require `layout-frame-layer-shape`, so an older reader refuses them by name instead of failing on a
shape it doesn't know (#3457). Saved `layout.addFrame` commands that give `shape` as an object
require it too (a string shape needs nothing there), and so does a saved `layout.update` with any
`shape`, which an older reader doesn't take at all. A saved `layout.import` or
`report.existingTemplate` carrying such a frame requires it as well, and a layout file
(`.rgislayout`) with one lists it in its header.

Projects with a map frame whose polygons have a buffer round them (`buffer` beside the shape's
`layer`) also require `layout-frame-shape-buffer`, so a reader that knows the shape but not its
buffer refuses them instead of drawing the polygons' own outline and saving the frame without it
(#3457). A saved `layout.addFrame` or `layout.update` requires it when its `shape` gives a `buffer`
other than 0, and a saved `layout.import` or `report.existingTemplate` when the layout text it
carries inline holds such a frame; a layout file (`.rgislayout`) with one lists it in its header.

Projects with a map frame shaped by a layer's selected features alone (`selected_only` beside the
shape's `layer`) also require `layout-frame-shape-selected`, so a reader that knows the shape but not
this refuses them instead of showing every polygon and saving the frame without it (#5083). A saved
`layout.addFrame` or `layout.update` requires it when its `shape` gives `"selectedOnly": true`, and a
saved `layout.import` or `report.existingTemplate` when the layout text it carries has such a frame.

Projects with a legend that shows feature counts (`show_counts` on a legend element) require
`layout-legend-counts`, so an older reader refuses them instead of drawing no numbers and saving
the legend again without the setting (#3237). Saved `layout.addElement` and `layout.update`
commands with `"showCounts": true` require it too; `false` and `null` need nothing. A saved
`layout.import` or `report.existingTemplate` carrying such a legend requires it as well, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that orders its layers itself (`layer_order` on a legend element) require
`layout-legend-order`, so an older reader refuses them instead of listing the layers as the map
draws them and saving the legend again without its order (#3279). Saved `layout.addElement` and
`layout.update` commands whose `layerOrder` names a layer require it too; `null` and an empty
list need nothing. A saved `layout.import` or `report.existingTemplate` carrying such a legend
requires it as well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend that says where its columns start (`column_breaks` on a legend element)
require `layout-legend-column-breaks`, so an older reader refuses them instead of sharing the rows
out itself and saving the legend again without its breaks (#3445). Saved `layout.addElement` and
`layout.update` commands whose `columnBreaks` names a layer require it too; `null` and an empty
list need nothing. A saved `layout.import` or `report.existingTemplate` carrying such a legend
requires it as well, and a layout file (`.rgislayout`) with one lists it in its header.

Projects with a legend in one row (`one_row` on a legend element) require
`layout-legend-one-row`, so an older reader refuses them instead of drawing its rows in one column
and saving the legend again without its row. Saved `layout.addElement` and `layout.update` commands
whose `oneRow` is `true` require it too; `false` and `null` need nothing. A saved `layout.import`,
`report.existingTemplate` or `project.openText` carrying such a legend requires it as well, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a layout picture that remembers the file it was read from (`source` on a picture
element) require `layout-picture-source`, so an older reader refuses them instead of drawing the
word Picture for a picture with no image and saving it again without its file. A saved
`layout.update` that gives a picture an `image` or a `path` requires it too, since an older reader
ignores both; `layout.addElement` with a `path` needs nothing (an older reader adds the same
picture), and `null` needs nothing. A saved `layout.import` or `report.existingTemplate` whose
`text` has such a picture requires it as well, and a layout file (`.rgislayout`) with one lists it
in its header. A source that is blank, an address, over 4096 bytes, without a file name, or holding
control or direction characters isn't kept, so it needs nothing.

Projects with a layout picture cut to a shape (`clip` other than `rectangle` on a picture element),
or with a rectangle picture that keeps a `radius` above 0, require `layout-picture-clip`, so an
older reader refuses them instead of drawing the whole image in its box and saving it again
without its shape or radius (#5200). A saved `layout.addElement` or `layout.update` that gives a
`clip` other than `"rectangle"` on its own (`null` doesn't) requires it too, as does a saved
`layout.import`, `report.existingTemplate` or script step whose layout has such a picture, and a
layout file (`.rgislayout`) with one lists it in its header.

Projects with a scale bar that has subdivisions, divisions before zero, labels below, a unit
label of its own or placed elsewhere, decimals or a fit other than the defaults
(`subdivisions`, `divisions_before_zero`, `label_position`, `unit_label`, `unit_label_position`,
`decimals`, `fit` on a scale bar element) require `layout-scale-bar-details`, so
an older reader refuses them instead of drawing a plain bar and saving it again without them.
Saved `layout.addElement` and `layout.update` commands that set one require it too, since an
older reader ignores the keys; giving the defaults, `"decimals": "auto"` or `"unitLabel": null`,
needs nothing. Decimals fixed at any number, 0 included, are a detail. A chart takes `decimals`
too: a saved `layout.update` can't tell whose they are, so a number there requires both this and
`layout-chart-look`, while a `layout.addElement` says which kind it adds. A saved
`layout.import` whose `text` has such a bar requires it as well, and a layout file
(`.rgislayout`) with such a bar lists it in its header, so an older reader refuses the file too.
A scale bar's text size isn't one of its details: it requires `layout-text-size`, as above.

Projects with a layout whose `{date}` reads day first (`day_first_date` on the layout, #3740)
require `layout-day-first-date`, so an older reader refuses them instead of printing the date year
first and saving the layout again without. A saved `layout.page` with `"date": "dd/mm/yyyy"`, a
saved `layout.publication` in a language that dates so (`pt`, `es`), and a saved `layout.import`
whose `text` has such a layout require it too.

Projects with a layout whose page isn't white (`paper` on the layout, #2855) require
`layout-page-color`, so an older reader refuses them instead of opening the page white and saving
it again without its colour. A saved `layout.page` that gives a `color` other than white requires
it too; `null` or `"#FFFFFF"` need nothing. A saved `layout.import` whose `text` has a coloured
page requires it as well. A translucent page colour, which only a hand-edited file holds, is read
as it looks on white paper (a clear one is the white page) and counted with the page settings the
project says it repaired.

Projects with a layout text that holds a layer statistic (`{count:Layer}`, `{sum:Layer:field}`,
`{mean:…}`, `{min:…}` or `{max:…}`, #2853) require `layout-text-statistics`, so an older reader
refuses them by name instead of printing the token as written. A saved `layout.addElement` or
`layout.update` whose `text` holds one requires it too, as does a saved `layout.publication` whose
`title`, `subtitle`, `note`, `sources`, `reference`, `author` or `headings` do, and a saved
`layout.import` whose `text` has such a text, or a saved `report.existingTemplate` that reads one.
A presentation's map page draws its title over its map frame, where a statistic is filled in, so a
saved presentation with one in a map page's title requires it too, and so does a saved
`presentation.mapPage` or `presentation.updatePage` whose `title` holds one, or a saved
`presentation.import` whose `text` has such a map page (a blank page's text is drawn with no map
frame, so no figure fills in there). Other braces (`{scale}`, `{foo}`, `{count:}`) need nothing.
Files read by `path` are not looked into, as for every other layout capability. A presentation file
(`.rgispres`) with one in a map page's title lists it in its header.

Projects, map files and layer files with a layer or table held in a coordinate system of its own
(`Dataset::held_in`: a file's system, kept since #2580) save its features in that system, exactly,
with `held_in` beside them, and require `native-coordinates`: an older reader would read those
coordinates as longitude/latitude, and one that saved the project again would lose its system and
its exact coordinates. That holds for one with no features too (a template's layers), whose system
an older reader would also save away. A layer or table in longitude/latitude, or a window onto a
streamed source, is saved as before and requires nothing (#2032 C2d).

A layer or table may also record the vertical coordinate system of its heights in a block beside
`held_in` (`crs_block`, `Dataset::crs_block`, #1853 piece 7): `{"vertical": {…}}` with a PROJJSON
`VerticalCRS`, `{"vertical": "unknown"}` when it has heights in a system the file didn't give, or
`{"vertical": "ellipsoidal"}` for heights above the ellipsoid of the layer's own datum, which a
release from before that word takes as unknown and keeps.
Its horizontal system is `held_in`, so the two can't disagree. Converting the layer into another
horizontal system leaves the block as it is, and the heights too, but for ellipsoidal ones: they are
above the ellipsoid of the new system's datum then. Projects, map files and layer files
with one require `crs-block`, a window onto a streamed source too. A vertical system this version
can't use, or any other word, is taken as unknown, said once as the file is read
(`assumed.vertical-crs`), and saved again unchanged. Reading a file with heights records it
(`Dataset::record_vertical`), and exports to GeoPackage, FlatGeobuf and GeoParquet write it into the
file's own system (`file_crs`). A layer saved without a block opens without one, in a geographic 3D
system (`EPSG:4979`) too, as 0.13.0 saved them: its heights may be from another surface. A coordinate epoch is left for a capability of its own.

A layer or table whose source says each polygon lies on the left of its rings (GeoParquet's
`"orientation": "counterclockwise"`, SQL Server's `geography`) is saved with `polygon_on_left: true`
(`Dataset::polygon_on_left`, #1354), a window onto a streamed source too: a ring that loops around a
pole then encloses the side on its left rather than its smaller side. Projects, map files and layer
files with it require `polygon-on-left`, as an older reader would read such a ring as its smaller
side and save the project again without the flag.

A feature whose vertices have heights (Z) or measures (M) is saved with `z` and `m` beside its
`geometry` (#726): a number for each vertex, in the order the geometry lists them, and `null` for a
vertex without one; a feature in x and y alone has neither key. Projects, map files and layer files
with either require `feature-heights`, in a layer, a table, a layer's archive of edits or a conflict
an offline area keeps, as an older reader would open the features in x and y alone, say nothing, and
save the project again without them. Lists that aren't one value for each vertex of the geometry are
refused as the file is read, naming the feature: there is no telling which vertices the values are
of.

A coordinate system read from WKT is saved with its PROJ definition, which older readers read,
and its WKT beside it (`wkt`), which this release reads first. Projects, map files and layer
files require `crs-wkt` when a saved system's definition doesn't place points as its WKT does
(within a centimetre, at its centre and a few degrees around it): angles in grads, a datum
transformation the definition can't hold, or no definition. An older reader refuses those
instead of misplacing the layer. Others need nothing: an older reader opens them by the
definition and, saving them again, drops only the WKT.

A saved `layout.publication` that leaves out or sets up a part of the sheet (`grid` or
`scaleBar` as `"none"` or an object that gives something, or `northArrow` as any object, #3094)
requires `layout-publication-parts`, so an older reader refuses it instead of making the default
sheet or failing on the object. `null`, a `grid` or `scaleBar` of `{}`, and the north arrow given
as the text `"auto"`, `"always"` or `"none"` need nothing.

A saved `layout.publication` that leaves out or sets up its legend (`legend` as `"none"` or an
object that gives something, #3095) requires `layout-publication-legend`, so an older reader
refuses it instead of making the default legend. `null`, a `legend` of `{}`, a blank `title` and
an empty `exclude` need nothing.

A saved `layout.publication` that gives its extent in the map's coordinate system (`crs`, #3322)
requires `layout-publication-crs`, so an older reader refuses it instead of reading the extent as
degrees. A `crs` of `null` needs nothing.

A saved `layout.publication` that asks for its main frame's `scale` (#3739) requires
`layout-publication-scale`, so an older reader refuses it instead of fitting the extent at a round
scale; one with a `locatorMap` requires `layout-publication-locator-map`, so an older reader refuses
it instead of drawing the active map in the inset. One written in a `language` other than English
(#3740) requires `layout-publication-language`, so an older reader refuses it instead of writing
the sheet's words in English. `null` needs none of them.

## New dependencies

A proposal for a dependency answers:

- Does it build for `wasm32-unknown-unknown`, or does it sit behind a native-only feature?
- Does `deny.toml` allow its licence?
- What does it add to build time and package size, measured, with only the features we need?
- What does it do better than the code we have, shown by tests (accuracy, malformed input, the
  browser)?

## The release quality pass

One maintainer takes the [release quality pass](#releases) for each release and
says so in the version-bump pull request. Each point left for the pass is fixed, filed as an issue,
or dropped with a reply on its comment; none carries into a second release unrecorded.

## Releases

1. Handle the review points left for the release quality pass since the last pass, in a few pull
   requests.
2. Bump `version` in the workspace `Cargo.toml` and merge it.
3. Refresh third-party notices if dependencies changed (`cargo xtask notices`).
4. Run the **Release dry run** workflow, which checks the version and builds the desktop/CLI
   packages without publishing anything:
   `gh workflow run release-dry-run.yml -R opengeos/RustGIS --ref main -f version=<version>`
5. When it passes, publish a GitHub release tagged `v<version>` (the tag must match `Cargo.toml`).

The **Release** workflow then builds and attaches the Windows installers, zip and MSIX, the
macOS DMGs, the Linux tarballs, `.deb` and `.rpm` packages and AppImages, the MCP bundles
(`.mcpb`) and `SHA256SUMS`.
The **Docker images** workflow publishes the web app and command line images for the release, then
lists its version in the MCP Registry (**MCP Registry** workflow, from `server.json` plus the
release's MCP bundles, which it waits for; not for pre-releases). Nothing needs doing for that; if
the listing fails, rerun the failed job, or run
`gh workflow run mcp-registry.yml -R opengeos/RustGIS --ref main -f version=<version>`, which
publishes the `server.json` of that release's tag. The listing records each bundle's checksum, so
don't replace a `.mcpb` on a release once it's listed: clients would refuse the new file. Fix it in
a new release instead. To try the packaging locally:

```sh
cargo build --release --locked -p rustgis -p rustgis-cli
packaging/package.sh <version>  # writes dist/ for the host platform
```

## Labels and approvals

A maintainer's `automerge` label approves a pull request and adds it to the merge queue once its
required checks pass. The labeller needs write access, and can't use it on their own pull request
(unless the workflow runs as them). Pushing again removes the label. Whenever it comes off,
auto-merge is turned off and the approval it gave is dismissed.

A maintainer's `claude-autofix` label has Claude bring a pull request up to date: it merges the base
branch and resolves any conflicts, then fixes the open review comments it agrees with, replies to
each and resolves the ones it fixed or found already fixed, and pushes the commits to the branch (a
fork's too, when edits by maintainers are allowed). The label comes off when it's done; add it again
for another round.

The Claude review ends each inline comment with its category (`Category: bug`, security,
performance, quality or agents-md). CI's **Preflight** job (`No defect left for the release quality pass`), which runs on pull requests and again in the
merge queue, fails when a reply leaves a bug, security or AGENTS.md finding for the release quality
pass, or any finding that someone else has edited. A maintainer can override it for one finding by ending a reply in its thread with
`<!-- deferral-approved -->` and running the check again. The override isn't a reason: it records
that a maintainer accepts the finding for the release quality pass, or judges it misclassified. A maintainer here is the repository's owner, a member of its organization or a
collaborator, and the pull request's author may be that maintainer. Comments from
other reviewers carry no category, so the check lets them through: those reviewers answer the
reply themselves.

The limits in `xtask/row-uses.txt` and `xtask/memory-limits.txt` only go down. CI's **Preflight**
job (`No limit raised`), which runs on pull requests and again in the merge queue, fails when a pull request raises
or removes one against the base commit; a new memory scenario is fine. A maintainer
approves a deliberate raise (or a removed scenario) by commenting on the pull request, or reviewing
it, with the line the failure prints for it on a line of its own, such as
`<!-- ratchet-raise-approved: xtask/row-uses.txt count=790 -->` (a maintainer as for the deferral
override above), and the check is run again. The line names the limit and its value, so a later
push that raises it further needs a new approval.

## Review outcomes

The review-deferral check also reports **advisory** missing outcomes for categorized defects
and human replies deferring a finding (including other reviewers' findings). It does not decide
whether an unclassified suggestion is a defect. A PR author or maintainer records the outcome
on a line of its own in the review thread:

- `Review outcome: fixed <commit or other verification evidence>`
- `Review outcome: rejected <reason the finding does not apply>`
- `Review outcome: tracked https://github.com/opengeos/RustGIS/issues/123`

Resolved threads are checked too: resolving a thread alone does not record its disposition.
The latest explicit outcome is used. Tracked links must name an accessible issue in this
repository; a privately drafted issue is not tracking. Open and closed issues both count, so a
follow-up already fixed stays linked. Fixed/rejected explanations are human evidence, not proof
that CI independently validates. These advisories leave the existing release-quality deferral
rule in force and do not block merging. Categorized security findings are excluded from these advisories; they stay in private
reporting and need no public issue or sensitive explanation. Categorized quality points use the
existing quality marker instead of a defect outcome. The check never creates issues or posts replies.
