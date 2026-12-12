# QGIS file corpus

By Dominik Strebel ([@pick2510](https://github.com/pick2510)), for the RustGIS project.

QGIS projects (`.qgs`, `.qgz`) and layer styles (`.qml`) for testing the QGIS importer
(`crates/map/src/qgis/`, the `project.importQgis` and `style.importQgis` commands). QGIS publishes
no specification of these formats, so the corpus stands in for one: `every_corpus_file_reads` in
`src/qgis/tests.rs` reads each file, and the files show what real projects contain.

| Folder | What | Licence |
|---|---|---|
| `generated/qml/` | 137 styles written through QGIS's API (4.2.3; the SVG marker and 2.5D ones, the heat maps, the point cluster and displacement renderers with their settings and the effects drawn with their source 4.4.0), each varying one thing: every symbol layer type with its defaults, raster image markers (a PNG and a JPEG, in a file and embedded; sizes in each unit, rotation, an offset, anchor points, a fixed aspect ratio, opacity, and along a line), SVG markers (an SVG with `param(…)` colours and outline width and one without, in a file and embedded, one from QGIS's own library, which isn't copied here; colours with alpha; sizes in each unit, rotation, an offset, anchor points, a fixed aspect ratio, opacity, and along a line), every renderer (categorized and graduated by expression, rule-based with nested and else rules, 2.5D with its height as a number, a field times a number and an expression, heat maps with their radius in millimetres, map units and points, a weight field or expression, a fixed maximum and gradient and preset ramps, point clusters with their distance and symbol set, point displacement on concentric rings with labels and on a grid in map units), every paint effect, a drop shadow on the renderer and an outer glow on the symbol layer each drawn with its source (as QGIS's Draw Effects dialog makes them), data-defined size, angle and colour, labels (every placement, buffer, background, shadow, font, wrap, expression text, offsets, data-defined settings, scale ranges, curved labels, each callout, rule-based labels), layer settings (opacity, blend mode, scale range, reference scale, subset), diagrams (pie, by fields and expressions, a histogram, a stacked bar and a text diagram, two of them sized between two values) and raster renderers (grey, pseudocolour interpolated, discrete and exact, multiband, paletted, hillshade, contour) | Apache-2.0, like RustGIS: made by Dominik Strebel ([@pick2510](https://github.com/pick2510)) for the RustGIS project |
| `generated/qgs/` | 43 projects: one per provider (OGR, GDAL, memory, delimited text by x/y and WKT, SpatiaLite, virtual (on a file, on another layer, and grouping), WMS, WMTS, XYZ, raster MBTiles, WFS (also with a filter), OGC API Features, WCS, ArcGIS feature, map, image and vector tile services, vector tiles by address, with a MapLibre style, from MBTiles and from PMTiles, PostGIS, SQL Server, GPX waypoints and tracks); project structure (groups, a mutually exclusive group, a map theme, a bookmark, a variable, a relation, a join, a virtual field, time from a field, two styles on a layer); groups nested, hidden, collapsed, empty and drawn as one (a group layer with its opacity and blending); bookmarks (turned, in a group, in degrees), relations (on one pair of fields, on two, a composition, a polymorphic one) and time settings (a span of months; time from a field, from a field for a duration, a fixed range); a layout with every item and an atlas; `layout-sheets.qgs`, print layouts as map sheets (an A4 landscape sheet of two pages with a framed, turned map, a title and a note with an expression, a turned label with a background and frame, a picture, a rounded rectangle, a translucent ellipse, a triangle and a dashed line, items placed in mm, cm, in and pt, a hidden item, one left out of exports and two grouped; and a Letter portrait sheet in inches), written by QGIS 4.4.0; `layout-surrounds.qgs`, a sheet with the surrounds tied to a map (scale bars of a single box, ticks up and a stepped line fitted to their box, a numeric one, a north arrow following the map, and an overview map outlining its extent), written by QGIS 4.4.0; `layout-legends.qgs`, a sheet with legends (one listing the project's layers, its points in two categories; one with its own list, a layer renamed and another left out, in two columns; one filtered by its map), written by QGIS 4.4.0; `layout-grids.qgs`, a sheet with map grids (a measured grid in the map's system with ticks and annotations inside the map, a second grid on the same map and one switched off; a graticule of crosses in degrees, minutes and seconds with a zebra frame and annotations outside), written by QGIS 4.4.0; `layout-tables.qgs`, a sheet of two pages with attribute tables (one of the points as QGIS makes one, every field and the GeoPackage's fid; one with a heading of its own, an expression column, the five largest values first and a second frame; one on the second page, which has no map), written by QGIS 4.4.0; the annotation layer with every item; annotations with their settings (styled marks, lines and a polygon with a hole, text aligned, turned, in HTML and with a buffer, rectangle text with a background and frame or of a fixed size, a picture file and an SVG, text along a line, one switched off, z order, the main annotation layer); `all-styles.qgz`, every style above on its own layer (written before the diagrams were added); `raster-markers.qgs`, each raster image marker style on its own layer, its image files named relative to it; `svg-markers.qgs`, the same for each SVG marker style, written by QGIS 4.4.0 | Apache-2.0 |
| `generated/data/` | The data those files use: `sample.gpkg` (layers `points`, `lines` and `polygons`, 9 made-up features each, fields `id`, `name`, `kind`, `value`, `angle`, `day`), `dem.tif` (3 bands of a linear surface), two CSVs, a GPX file, `picture.png` (a red 40 × 20 picture), `marker.png` (32 × 16, a red square and a blue bar) and `marker.jpg` (24 × 24, green with a yellow corner), the raster image markers' images; `icon.svg` (the same square and bar) and `marker.svg` (a triangle and a rectangle in `param(…)` colours), the SVG markers' images | Apache-2.0 |
| `generated/generate.py`, `scrub.py` | The generator, and the step that removes the user's name and absolute paths from what QGIS writes | Apache-2.0 |
| `generated/types.txt` | The element types QGIS 4.2.3 knows (symbol layers, renderers, providers, label placements, callouts, annotation and layout items, paint effects): the checklist the corpus was made from. A few have no file yet: the single-colour raster renderer, and the text table, fixed table, elevation profile and chart layout items | Apache-2.0 |

## Not included

- **The SMV25 project and its data.** The repository does not bundle third-party vendor styles.
  For a large real-world project to test manually, download the GeoPackage version and its
  QGIS project from
  [swisstopo](https://www.swisstopo.admin.ch/en/national-map-swiss-map-vector-25) (also on
  [opendata.swiss](https://opendata.swiss/en/dataset/swiss-map-vector-25-vektorielle-landeskarte-der-schweiz-1-25-000))
  and place the project beside `SMV25_CHLV95LN02.gpkg` and the four rasters in
  `SMV25_CHLV95LN02_RASTER/` (about 760 MB) to open the whole map. These external files are
  outside the automated corpus test.
- **The QGIS Training Manual's projects and styles**, which were part of the audit: they are
  GPL-2.0, so they live in [qgis/QGIS-Training-Data](https://github.com/qgis/QGIS-Training-Data)
  (`exercise_data/`, 36 `.qgs`, `.qgz` and `.qml` files from QGIS 1.8 to 3.x).
- **`sample.sqlite`**, the SpatiaLite copy of `sample.gpkg` the SpatiaLite project reads (7 MB,
  mostly SpatiaLite's table of coordinate systems): `generate.py` writes it.
- The service and database layers (WMTS, WFS, OGC API Features, WCS, ArcGIS, PostGIS, SQL Server) point at
  `example.invalid` or `db.invalid`; QGIS writes them as configured, without data. The PostGIS
  and SQL Server sources carry a made-up password (`secret`), to test that the importer drops it.

## Regenerating

QGIS 4.2.3 wrote the corpus, and 4.4.0 the SVG marker files, the 2.5D renderers with their
height and angle set, the heat map renderers, the point cluster and displacement renderers with their settings and the effects drawn with their source. The command runs whichever QGIS is installed (here the Flathub Flatpak,
whose `/tmp` is private, so it writes under `~/.cache`) and
writes the whole corpus again, so copy only the files you mean to replace: for the 2.5D renderers,
`qml/renderer-25dRenderer-height-*.qml`; for the heat maps, `qml/renderer-heatmapRenderer-*.qml`; for the point clusters and displacement, `qml/renderer-pointCluster-*.qml` and `qml/renderer-pointDisplacement-*.qml`; for the effects with their source, `qml/effect-*-source.qml`; for the SVG markers,
`data/icon.svg`, `data/marker.svg`, `qml/symbol-svg-marker-*.qml` and `qgs/svg-markers.qgs`; for the map sheets,
`qgs/layout-sheets.qgs`, `qgs/layout-surrounds.qgs`, `qgs/layout-legends.qgs`, `qgs/layout-grids.qgs` and
`qgs/layout-tables.qgs`.

```sh
mkdir -p ~/.cache/qgis-corpus
flatpak run --env=PYTHONPATH=/app/share/qgis/python --env=QT_QPA_PLATFORM=offscreen \
  --command=python3 org.qgis.qgis generated/generate.py ~/.cache/qgis-corpus/out
```

It writes `data/`, `qml/`, `qgs/`, `types.txt`, `log.txt` and `renders/` (QGIS's own PNG export of
each map sheet at 96 dpi, for comparing RustGIS's import with it; not part of the corpus) (what was written, and what this
QGIS couldn't write) into the output folder, then runs `scrub.py` on the projects. QGIS may crash
on exit, after writing everything. When replacing the whole corpus, copy the files here without
`log.txt`, `sample.sqlite`, `dem.tif.aux.xml`, `all-styles.qgs` (the `.qgz` holds it) and the
`_attachments.zip` files QGIS writes beside each project.
