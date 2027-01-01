# Coordinate Systems and Accuracy

This page describes how RustGIS keeps coordinates, converts them between coordinate systems,
reads the edges between vertices and measures. Each section links to the pages with the full
detail. Where RustGIS assumes a coordinate system, drops something, or approximates a datum or a
transformation, it says so with a [loss code](loss-codes.md); what it can't detect is listed under
[What isn't kept yet](#what-isnt-kept-yet).

## What it's suited for today

RustGIS is a young project and hasn't reached 1.0, so some of what this page describes will still
change. Its coordinates are kept as the file gives them, transformations follow PROJ, and
measurements on the ellipsoid agree with GeographicLib to well under a millimetre. That makes it a
sound tool for mapping and cartography, for analysis at the scale of a city, region or country,
and for moving data between formats, where an error of a metre or less is invisible.

It isn't yet a tool for survey-grade work. Positions that must hold to the centimetre need checking
against a reference before you rely on them. That includes cadastral boundaries, engineering
layouts, GNSS observations in a frame that moves with the ground, and anything that depends on
heights. The limits below are the reason, and RustGIS says when it meets one: the app shows a
notice for each, and on the command line `rustgis-cli run --strict` stops after the first command
that reports a loss you haven't allowed ([Command line](../cli.md#strict-runs)). Keeping your source files as
the record, rather than a RustGIS export, also keeps those uses open.

## Where coordinates are kept

A feature layer keeps the coordinates its file gives, in the file's own coordinate system: a
Shapefile's `.prj`, or the system a GeoPackage, GeoParquet or FlatGeobuf file declares. They
aren't converted when the file is read, except for a system RustGIS can't read through GDAL,
which is converted to WGS 84 with a notice. A saved project stores the same coordinates with their
system beside them. Rasters keep their own system too.

A layer is held in WGS 84 longitude/latitude when:

- its file gives no coordinate system, and the format's rule is to assume longitude/latitude (a
  notice with [`assumed.crs`](loss-codes.md#assumed.crs) says so);
- it is a new layer drawn by hand, made by a plugin, or made by a tool that works in
  longitude/latitude (most tools do; see [Analysis](analysis.md));
- it comes from a project saved by a release before layers kept their own systems.

A project can have a coordinate system of its own. New empty layers from **Layer Templates**, and
the results of tools that work in longitude/latitude, are then held in it instead.
The `layer.new` command uses the project system unless you give a `crs` for that layer alone.
If the layer cannot use that system, the command stops before adding it.
Exports of a layer with no system of its own use the project system for x and y,
not to assign a vertical system to the layer's heights
([Maps](maps.md#the-projects-coordinate-system)).

[Define Projection](data-formats.md#define-projection) keeps a layer's coordinate numbers and
changes the system they are read in, so the layer moves to where those numbers belong.

## Local engineering drawings

A site plan, a building survey or a CAD drawing is often in a local engineering system: metres on
a flat plane from an origin of the site's own, with no place on the globe. RustGIS reads such a
layer in its own metres when its file says so: a WKT `LOCAL_CS` or `ENGCRS` with Cartesian axes in
metres (a Shapefile's `.prj`, for one), a GeoTIFF's `LOCAL_CS` keys, a GeoPackage table in its
undefined Cartesian system (srs_id -1), or a GeoJSON `crs` named `ENGINEERING`. Typing
`ENGINEERING` as the coordinate system when you add a layer, or as the project's system, does the
same (for a CityJSON or CityGML model in local metres that names no system, give it so). A local
system that names no unit, and srs_id -1, are read in metres, and a notice with
[`assumed.engineering-crs`](loss-codes.md#assumed.engineering-crs) says so; one in another unit,
or with polar axes, or with axes pointing west or south, is refused.

A drawing's file is read whole, never in place: a large GeoTIFF too. A GeoTIFF drawing by its web
address is downloaded in the desktop app; in the browser, download it and add the file. A
GeoPackage table in the undefined Cartesian system that an older RustGIS read as
longitude/latitude and linked in place isn't opened in place again, and its edits held as
longitude/latitude aren't saved to it: add the table again with Add Data. A raster whose file now
reads as the other kind than its map (a drawing on a map with a place on the globe, or the other
way round) isn't shown there, and repairing a layer's source to such a file is refused: add it to
a map of its own.

A drawing is never given a place on the globe:

- It goes on a map of its own, drawn on plain paper in its metres, with no basemap, web tiles or
  graticule. A georeferenced layer or web tiles added there go to another map, and the other way
  round.
- Lengths, areas and Calculate Geometry measure it on its plane, in metres. Tools that work in a
  layer's own plane (buffers, overlays, clips and the like) run on it and their results stay in
  its metres; tools that work on the globe, and a run that mixes a drawing with georeferenced
  layers, are refused.
- Exports keep its metres: GeoPackage, Shapefile, FlatGeobuf and CSV write it, and GeoTIFF a
  raster drawing; GeoJSON, KML and GPX, which hold longitude/latitude, are refused, as are
  GeoParquet (which needs an EPSG code) and web pages.
- What answers in longitude/latitude has none to give on a drawing's map: its centre and a
  drawing layer's extent are left out of the project's information (a layer gives its extent in
  its own metres instead), and map links, bookmark files, Select by Radius, Neighborhood Explorer
  and position conversion are refused there, as are Mensuration, Buffer Point, and placing a
  raster there by longitude/latitude when georeferencing it. Profiles and Line Of Sight refuse a
  raster drawing.
- The status bar and the right-click menu read a drawing's map in its metres, `130.9 mE  -10.7 mN`,
  whatever coordinate format is chosen, and name the system *Engineering (local metres)*. That
  copied row doesn't read back in **Go To XY** or the search box, which take places on the globe.
- **View › Projection › Engineering (local metres)** turns a map into a drawing's map, as adding a
  drawing to an empty map does; a map holding layers with a place on the globe refuses it.

## Coordinate system definitions

A system named by an EPSG or Esri code takes its definition from the catalog bundled with
[terrio-crs](https://github.com/opengeos/terrio): the EPSG dataset v13.102, through PROJ 9.9.0's
database. A file's WKT that RustGIS identifies with an EPSG code (by its `AUTHORITY`, or the code a
GeoPackage, FlatGeobuf or File Geodatabase gives beside it, when the two agree) is read and saved
as that code. A system a file defines only in WKT keeps that WKT, and a project saves it with the
layer. A few codes PROJ 9.9.0 dropped or can't compute keep the definitions earlier releases read
them by; [Data](data.md) lists them.

## Transformations between systems

Transformations are computed by terrio-crs as PROJ 9.9.0 computes them:

- **Drawing.** On a map in a coordinate system made for one area (a UTM zone, a national grid),
  a layer in that system is drawn as it is, and one in another system by the transformation for
  that pair of systems, or through WGS 84 where the pair has none. On Web Mercator, the globe and
  the world projections, layers are drawn through WGS 84 longitude/latitude.
- **Analysis.** A tool that works in its first input's system (see below) converts its other
  inputs into that system by the transformation for the pair. A tool that works in
  longitude/latitude converts each input through its system's transformation to WGS 84.
- **Rasters.** Project Raster shifts datums through each system's transformation to WGS 84.
- **Exports** to GeoPackage, Shapefile, FlatGeobuf and GeoParquet write a layer in its own system
  unless you choose another ([Sharing](sharing.md)).

Between two datums other than WGS 84, going through WGS 84 can differ from the transformation for
the pair by decimetres or more, because each step uses the best transformation it has on its own.

## Datum grids

The most accurate transformation between two datums often needs a grid file (NTv2, NADCON or
PROJ's GeoTIFF grids). RustGIS uses a grid when it is installed. **Settings › Datum Grids**
downloads the grids PROJ publishes; it is off by default. Without the grid, RustGIS uses the next
transformation PROJ lists and says so once, with
[`approximated.transformation`](loss-codes.md#approximated.transformation): for NAD27 without its
grid, positions can be off by up to about 10 m. See [Maps](maps.md) for where grids are read from,
and when a layer opened before its grid arrived follows it.

A grid named in a file's own definition (a WKT `BOUNDCRS`, or GDAL's `PROJ4_GRIDS` or
`+nadgrids`) isn't applied today. When the system has an EPSG or Esri code with its own shift to
WGS 84, that shift is used instead; otherwise the system is read without one. Either way a notice
names the grid, with `approximated.transformation`.

## Which system a tool works in

Most tools work in longitude/latitude. The tools [Analysis](analysis.md) lists (the overlays,
selection and joins by location, Buffer, Simplify, Near, Points Along Lines, interpolation and a
few others) work in their first input's system instead when it is a projected system made for one
area, such as a UTM zone or a national grid. Web Mercator and the world projections are worked on
in longitude/latitude.

## How an edge between two vertices is read

An edge is the line between two vertices. Where it runs depends on the operation:

| Operation | The edge runs |
| --- | --- |
| Drawing on a flat map | Straight in the map's projection |
| A tool working in a projected system: overlays, joins, Buffer, topology checks | Straight in that system |
| A tool working in longitude/latitude: overlays, joins, topology checks | Straight on the Web Mercator map (a rhumb line); beyond 85.05°, straight in longitude and latitude |
| Buffer in longitude/latitude | Straight in an azimuthal equidistant projection centred on the feature, close to the shortest path on the ellipsoid (a long feature is buffered in stretches along it) |
| Areas, lengths and perimeters: Measure, `$area` and `$length`, Calculate Geometry Attributes, Mensuration; Points Along Lines in longitude/latitude | Along the shortest path on the WGS 84 ellipsoid |
| The 3D globe | Along the great circle between its ends |
| Tabulate Intersection's percentages and shares | Straight on the Web Mercator map, as the overlay cuts |

So for a layer worked on in longitude/latitude, the shape an overlay cuts can differ from the
shape that is measured. The gap grows with the square of an edge's length: at 48° latitude, the
middle of an east–west edge straight on Web Mercator lies about 20 cm from the shortest path for a
3 km edge, 2 m for a 10 km one and 220 m for a 100 km one. For long edges, keep the data in a
projected system for the area, or add vertices first.

## Measurements

Areas, lengths, perimeters and distances on the Earth are measured on the WGS 84 ellipsoid, by
Karney's geodesic algorithms, through geographiclib-rs, a port of GeographicLib's. Measure, `$area`
and `$length`, the attribute table's Calculate Geometry, Mensuration, Spatial Join's largest
overlap and the network tools agree for the same feature, and so does the Calculate Geometry
Attributes tool. A ring that loops around a pole without being cut at ±180° is measured as its
smaller side, or the side on its left where the source says so. A ring through both poles that
winds beyond one whole surface bounds no single region, and neither does a loop around a pole whose
two sides are each within 1% of half the Earth, so Calculate Geometry, Calculate Geometry Attributes
and Spatial Join's largest overlap refuse them ([Analysis](analysis.md#geoprocessing-tools)).

The exceptions:

- another body, such as the Moon or Mars, is measured on its sphere;
- radius selections and the Neighborhood Explorer use a local Mercator distance;
- the drawing tools' boxes and circles use the layer's supported projected grid, or for a
  geographic layer the map's supported projected EPSG grid when it is not Web Mercator, or on a Web
  Mercator or longitude/latitude map whose view is at most about 2,000 km wide (18° of longitude at
  the equator, scaled by cos(latitude) up to 60° of longitude, within 80° S to 84° N) the WGS 84 UTM
  zone around the centre of the view, before falling back to Web Mercator grid metres; traverses use
  Web Mercator grid metres ([Editing](editing.md));
- Tabulate Intersection's percentages and shares compare areas as the map draws them.

## Distances and tolerances

When a tool works in a projected system, a distance it takes in metres (Buffer, Simplify's
tolerance, Points Along Lines' spacing, Near, and the search distances of selections and joins) is
measured flat in that system's unit. A flat metre isn't quite a metre on the ground: in a UTM zone
it runs from 1.0004 m on the central meridian to about 0.999 m at the zone's edges at the equator.
In longitude/latitude, the same tools measure on the ellipsoid. [Analysis](analysis.md) gives each
tool's rule.

## What isn't kept yet

These are known limits. Where RustGIS can tell one applies, it says so:

- **Heights and measures.** A GeoPackage, Shapefile, FlatGeobuf, GeoParquet, File Geodatabase,
  PostGIS or SQL Server table, ArcGIS layer, GML, CSV or workbook WKT column, or source read
  through GDAL or DuckDB can keep Z and M ([`dropped.zm`](loss-codes.md#dropped.zm)). A File
  Geodatabase's multipatches hold heights in fields and lose measures. SQL Server loses the
  values of curves and geographies larger than a hemisphere. GDAL loses the measures and some
  heights of [layers with curves](data-formats.md). GeoJSON, TopoJSON and KML keep vertex
  heights. KML, KMZ and GPX write heights on export and report measures left out. GML boxes and
  envelopes become flat rings and report the loss of their ordinates.
  LandXML, supported DXF entities and city-model lines keep vertex heights. City-model footprints
  keep their height ranges as fields. A compound system places data by its horizontal part.
  Layer Properties › Source shows whether none, some or all of a layer's features have heights
  and measures. Features without a geometry aren't counted, and a layer read in place answers for
  the features loaded.
- **Vertical systems.** A layer read from a format whose heights are kept (above) records the
  vertical system its file gives them in: in a GeoPackage's, FlatGeobuf's or GeoParquet's system, in
  a Shapefile's `.prj` or a File Geodatabase's definition (a compound system, or after its own,
  `,VERTCS[…]`), in an ArcGIS layer's description (not when it is read in GeoJSON, which says so),
  or by a compound EPSG code. Heights without one are recorded as in an unknown one. It is only
  recorded: changing the horizontal system or exporting never converts them. Exports to GeoPackage,
  FlatGeobuf and GeoParquet write it beside the horizontal system, as one compound system: EPSG's
  when it has one for the two (`EPSG:7415` for RD New with NAP heights), otherwise a compound
  definition without a code (GeoParquet still needs an EPSG code for the horizontal system). An
  export to GeoJSON, a Shapefile or a PostGIS table can't, and says so, unless the Shapefile's
  coordinate system or the table's own SRID is a compound one that gives it. So does any export when
  the system exported to names another vertical one. KML and KMZ write absolute heights as held
  and report when those heights are in a system other than EGM96 or their system is unknown. GPX
  writes the numbers as held and reports that elevations are read as metres without a vertical
  system. A vertical system EPSG doesn't have can't be recorded, and other readers don't keep
  theirs: a raster `.prj`, a GDAL `.aux.xml`, a raster GeoPackage, a File Geodatabase layer without
  heights, PDF, LAS or LAZ WKT record, or a Zarr store.
  Each says so ([`dropped.vertical-crs`](loss-codes.md#dropped.vertical-crs)), on another body than
  the Earth too, where a vertical system written after the body's own (`…],VERTCS[…]`, as Esri
  writes it) is refused instead, with the reason. Some don't say it yet, such as a GeoTIFF or LAS
  vertical GeoKey, imported QGIS projects and a tool's coordinate system given as WKT.
- **Heights above the ellipsoid**, as GPS gives them, are recorded for a layer in a geographic 3D
  system (`EPSG:4979` for WGS 84), and for a Shapefile whose `.prj` gives them on its own datum
  (`,VERTCS["WGS_1984",DATUM[…]…]`). They are converted with the coordinates when the layer goes to
  another datum, where they can differ by tens of metres, or refused, with the reason, when RustGIS
  has no transformation between the two. In a 3D system it can't convert to WGS 84, such as
  CGCS2000 (`EPSG:4480`) or IGS20 (`EPSG:10177`), nothing is recorded and heights keep their numbers.
  Nor is it for a layer that a project saved with 0.13.0 has: add its file again to record it.
  Those of an ArcGIS layer, in feet, or on another datum than the coordinates are recorded as in an
  unknown system, which is said ([`dropped.vertical-crs`](loss-codes.md#dropped.vertical-crs)).
- **Coordinate epochs.** In a system that moves with the ground (ITRF, a WGS 84 realisation), the
  date the coordinates are valid at isn't kept, so positions are read as if the system didn't
  change over time. GeoParquet and GeoPackage files that give an epoch say so
  ([`dropped.epoch`](loss-codes.md#dropped.epoch)); an epoch in other formats isn't detected.
- **Datums with no known transformation** to WGS 84 are read as WGS 84, possibly a few hundred
  metres off ([`approximated.datum`](loss-codes.md#approximated.datum)).
- **Which transformation was used** isn't recorded with a layer, and a project doesn't record the
  catalog version its systems were defined by. Nothing says so.

## Saved projects

A project saves each layer's coordinates in the system it holds them in, with that system's
definition beside them. A project with a layer held in a system other than longitude/latitude
needs a release that reads them: an older one refuses it, naming `native-coordinates`, rather than
read its coordinates as degrees ([Workspace](workspace.md#projects)). A project saved by an earlier
release keeps the definition it saved for a layer in an Esri code, so that layer is placed as it
was then.
