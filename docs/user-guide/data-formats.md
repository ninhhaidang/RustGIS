# Supported Data Formats

This page lists the data formats RustGIS reads and writes, how to add each one, and the main
limits. [Data](data.md) covers adding data, large files and rasters in more detail; [Maps and
Basemaps](maps.md#basemaps) covers web tile layers.

Most native readers work in the desktop app and the [web app](https://web.rustgis.app).
Formats read through external GDAL or DuckDB programs need the desktop app or `rustgis-cli`;
they aren't available in the web app. Database connections and folder-based File Geodatabases
are desktop-only too. Browser files are uploaded rather than opened by path; GeoPackages use a
pure-Rust SQLite file reader there. Reprojection supports the coordinate systems RustGIS knows,
not every EPSG code; azimuthal equidistant systems such as Equi7 are read, drawn and written in
the web app too. A place far outside a projection's area of use that it can't bring back, such
as the far side of the globe in a UTM zone, is refused rather than put somewhere else: an
export names its feature.

## Vector and tabular files

| Format | Extensions or source | How to add it | Notes |
| --- | --- | --- | --- |
| GeoJSON | `.geojson`, `.json` | Home › Add › Add Data, or drop the file | Features with typed attributes, their fields in the order the features first name them. A single-member `GeometryCollection` is unwrapped, including nested single-member collections. When Add Data reads a file whole, it combines readable members of the same geometry type and gives a mixed collection a layer for each type. Empty or unreadable collections are skipped with an unreadable-geometry notice. A multi-member collection read in place (also by **Load All Features**), from a ZIP, or by a tool is skipped with a notice (see [Features that mix geometry types](#features-that-mix-geometry-types)). A FeatureCollection's legacy `crs` member (`{"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::28992"}}`) is honoured for EPSG codes (`EPSG:28992`, `urn:ogc:def:crs:EPSG::28992`, `urn:ogc:def:crs:EPSG:6.6:28992`) and for `CRS84`: a projected or other non-WGS 84 system is the layer's own: its coordinates are kept as the file holds them and drawn in the map's projection (Layer properties, export in it, Define Projection); `CRS84` and `EPSG:4326` are longitude/latitude already, so the coordinates stay as they are and the layer has no other coordinate system. Coordinates are x/y (easting/northing, or longitude/latitude) whatever the EPSG axis order. A `crs` that isn't understood (a `link`, WKT or PROJ text, any other name, an unknown code) is named in a notice and the coordinates are read as longitude/latitude. A feature whose coordinates can't be converted is kept as the file holds it and counted in a notice; it doesn't draw. One whose coordinates convert to beyond ±180.5° longitude or ±90.5° latitude (the declared system doesn't fit the numbers) is kept too, and a notice says it may draw out of place (see [Places with no longitude/latitude](#places-with-no-longitudelatitude)). A feature read as longitude/latitude (no `crs`, `CRS84` or `EPSG:4326`, or a `crs` that isn't understood) with a position whose longitude is within ±180.5° but whose latitude is past ±90.5° is kept, and one notice counts them: longitude and latitude may be swapped. A `crs` on a feature, a geometry or a lone Feature is ignored. GeoJSON is always written in WGS 84 without a `crs`. Desktop FeatureCollections larger than 32 MiB use an in-place reader (which honours `crs` too, reading the file once more to check the features convert); layers with more than 100,000 features stream a view at a time. Other GeoJSON files load whole: a FeatureCollection up to 32 MiB, or any with `"stream": false`. One past the size read into memory as text (256 MiB in the web app; on the desktop about 512 MiB for every 16 GiB of memory, up to 4 GiB: `fileBytes` in [Environments](analysis.md)) is read on the desktop from its file a feature at a time, as far as the whole-read budget allows, with the same rows and notices. Another GeoJSON document larger than 32 MiB is read up to 256 MiB, as it is read as it is added; save it as a FeatureCollection to open it whatever its size. A GeoJSON read whole whose attribute table (a cell for every field in every feature) would take more than 8 times that size is refused, saying the table's size: many features with properties spread over many fields. |
| Delimited text | `.csv`, `.tsv`, `.txt`, recognised `.dat`; UTF-8 `.csv.gz`, `.tsv.gz`, `.txt.gz`, `.dat.gz` | Add Data, or Home › Add › Add Data › Delimited Text… to choose the columns from the file's header | Comma, semicolon, tab or pipe separated (found from the header, or `"delimiter"`); `info.fileColumns` lists the columns and the ones found. Points from x/y columns (named like longitude/latitude, in English or another language such as `經度`/`緯度`, GTFS `stop_lon`/`stop_lat` or easting/northing, or chosen with `"x"` and `"y"`), or any geometry from a WKT/EWKT column (named like `wkt`, `geometry` or QGIS's `wkt_geom`, or `"wkt"`). When an inferred pair exceeds degree ranges, a recognised longitude/latitude pair is preferred only if its in-range, non-0,0 points cover at least as many rows as the first pair can place, unless a projected `"crs"` is given (see [Delimited Text](data.md) for aliases and sampling). Coordinates in another system are converted from `"crs"` (`EPSG:2263`, or WKT) or an EWKT `SRID=`; rows still read outside longitude/latitude are counted in a notice. Points placed at exactly 0,0 are kept and counted in a notice, as they may represent missing coordinates. Uncompressed text is UTF-8, or UTF-16 with its byte-order mark; other uncompressed files are read as Windows-1252 (Latin-1, as many public sources still publish CSV), with a notice saying so. Gzip input is UTF-8 only, streamed within the size read into memory of expanded text (256 MiB in the web app); decompress other encodings and add as `.txt`. Retained CSV rows and cells have a separate estimated memory budget (256 MiB in the browser; a quarter of physical memory between 256 MiB and 4 GiB on desktop). A file without coordinates opens as a standalone table. |
| Shapefile | `.shp` with `.dbf` (and `.shx`), or zipped (`.zip`) | Add Data or drop the file; in the web app, pick or drop the `.shp` and `.dbf` together, with the `.shx` and `.prj` if there are (they open as one layer; spatial indexes and metadata picked with them, `.sbn`, `.sbx`, `.qix`, `.qpj`, `.qmd`, `.shp.xml`, `.shp.iso.xml` and `.shp.ea.iso.xml`, aren't read), or the zip | A zip may hold several Shapefiles, in folders, and other vector files (GeoJSON, CSV, GeoParquet, FlatGeobuf); each becomes a layer or standalone table, at most 32 layers and tables together for the whole archive (Shapefiles first, so other files are left out when Shapefiles fill it). A `.dbf` without a `.shp` of the same name in its folder (such as a flood map's `L_` tables) opens as a standalone table, with its `.cpg` when present. An orphan MapInfo `.mid` without its `.mif` is skipped and named in the archive's notice. Delimited `.txt` members (including GTFS tables) are read; unrecognised text members and single-column `README.txt` documentation are skipped with a notice and macOS `__MACOSX` entries are passed over, and a member that can't be read is skipped and named in a notice. GeoTIFF members (`.tif`, `.tiff`) aren't layers: without `"layer"` they are named in a notice (and in the error when nothing else in the zip can be read); `"layer"` ending in `.tif` or `.tiff` (a member's path, or its file name when only one member has it) adds that member as a raster layer, with its `.aux.xml`, and its world file with the `.prj` beside it, in the zip applied as ones beside a file are (for this session only, said); a `.ovr` in the zip is named as not read. The archive is read whole, and the member inflated within the memory zip members are read in. From a web address whose server answers byte ranges, only the members a `"layer"` comes from are fetched (with their sidecars), as a zip of their own, from a ZIP64 archive too. In other cases the zip is downloaded whole, among them a server without ranges, `"whole": true`, a ZIP64 archive whose ZIP64 end record is damaged (a ZIP64 archive read whole is refused), a file that changed between answers, more than 64 members for one layer, and a layer that a file of several layers, a city model or a nested zip in the archive could give. `"x"`, `"y"` and `"wkt"` given to Add Data apply to a zip's delimited members and to the first sheet of its workbooks, as to the file by itself, and `"delimiter"` to its delimited members only, so a zip of several tables with the same columns gives points together. A member that lacks a column given is read without them; one notice says how many members took the columns and names those that didn't, with the column each lacks. Other members ignore all of them. Converted to longitude/latitude from the coordinate system in its `.prj` (EPSG, Esri or OGC WKT, or WKT2 as PROJ and QGIS write it; Web Mercator, UTM, State Plane and other common projections); without a `.prj` it must be in longitude/latitude. On the desktop, one with more than 100,000 shapes (counted from its `.shx`), or whose `.shp` or `.dbf` is past 256 MiB, is read in place, a view at a time; copied into the project (`"stream": false`), one past the size read into memory whole (`fileBytes` in [Environments](analysis.md)) is read from its file within the whole-read budget. A shape with a coordinate that isn't a number (NaN, infinity) keeps its attributes without geometry when the whole layer is read, in place too, and is counted in a notice; a view of an area, which holds no feature without geometry, leaves it out. Numeric (`N`) and floating point (`F`) fields are read at full double precision; on whole-file reads, `nan` or `inf` becomes empty and is counted in a notice. Text in such a field that isn't a number (`12,50`) is empty and counted in a notice, read whole or in place; a blank field, or one filled with asterisks, is empty without one. Date (`D`) fields are read as dates; a blank or zero date is empty, and one that isn't a date (`20260230`) is empty and counted in a notice. |
| dBASE table | `.dbf`, with `.cpg` when present | Add Data or drop the file; in the browser, pick or drop the `.dbf` and `.cpg` together, or zip them | Without a `.shp` beside it, opens as an editable standalone table. Uses the same code page, field types and loss notices as Shapefile attributes (including integer, double, Boolean and date fields). On the desktop, picking a `.dbf` with a `.shp` beside it opens that Shapefile instead; in the browser pick its parts together. ZIP tables share the archive's 32-layer/table budget. |
| KML / KMZ | `.kml`, `.kmz` | Add Data, drop the file, or upload it in the web app | A layer for each kind of geometry (points, lines, polygons), with each placemark's name, description, folder path and extended data (a key named like the `name`, `description`, `folder`, `style` or source `id` column, ignoring case, gets a column of its own, such as `NAME_1`, unless it only repeats that column). A placemark's XML `id`, when present, is kept in a text `id` column; a distinct extended-data `id` is renamed with a notice. Fields declared in a Schema, or named by a `Data` element without a `value`, are kept even when every value is null; such a `Data` element reads as null. Extended-data values explicitly typed as XML Schema strings keep their exact text, including surrounding spaces. For descriptions, only the exact `description` key is treated as a repeated copy; case variants keep a separate column and report the rename. Description text, including surrounding whitespace, is kept as written; an empty description is empty text and an absent one is null. Styles are kept: the layer is drawn by unique values of its `style` field, with each KML style's line and fill colours, widths and icon colours (up to 64 styles). Multi-geometries and `gx:Track`s are read. Ground overlays (pictures on a `LatLonBox`, turned by its `rotation`) are raster layers kept in the project: the picture inside a KMZ, or a file beside a KML (not a web address, nor outside its folder); a `gx:LatLonQuad` isn't drawn. On the desktop, a file past 256 MiB is read from the file a placemark at a time, off the UI thread with progress and Cancel, as far as the whole-read budget allows, with the same layers, styles and notices; listing its layers is refused past that size, and the web app takes uploads up to 256 MiB. |
| GPX | `.gpx` | Add Data, drop the file, or upload it in the web app | Waypoints, routes, tracks (one line per track, its segments as parts) and track points (with elevation and time) as separate layers. Elevations are also the heights of the points and of the vertices of routes and tracks. |
| Spreadsheets | `.xlsx`, `.xlsm`, `.xlsb`, `.xls`, `.ods` | Add Data (or Delimited Text… to choose the columns), drop the file, or upload it in the web app | One sheet at a time, read like delimited text: the first non-empty row names the columns, and x/y or WKT columns (found, or given with `"x"`, `"y"`, `"wkt"` and `"crs"`) make the geometry; a sheet without them is a table. The first sheet is added and the others named in a notice; `"layer"` picks one, and `info.fileLayers` lists them. Dates read as ISO 8601. ZIP-based workbooks share a 1 GiB expanded-member budget (256 MiB in the browser), including relationships and metadata, with or without a preamble. Workbooks with ambiguous ZIP directories are refused. A sheet's dense grid is limited to 20 million cells (4 million in the browser); ODS sheets load together and share that cell allowance, with repetition checked before loading. Repeated ODS text shares the expanded-byte allowance; row/column counts beyond the reader's 1,048,576 × 16,384 dimensions are refused, not truncated. Repeated blank margins that need no dense grid remain supported within those dimensions. |
| GeoRSS | `.rss`, `.atom`, `.georss`, or `.xml` | Add Data, drop the file, upload, or From URL… | RSS 2.0, RSS 1.0 and Atom feeds with GeoRSS Simple, GeoRSS GML or W3C Basic Geo places: points, lines and polygons layers with each item's title, link, description, date, id and category. An item's other elements, such as an elevation (`georss:elev`), an author or an enclosure, aren't read, and a notice counts them ([`dropped.element`](loss-codes.md#dropped.element)). So is a second place of another kind on one item, such as a polygon beside the point that is read, or of the same kind somewhere else (`second point`). So is what the element that is read holds beside its place: an altitude in a `geo:Point` (`alt inside Point`), another geometry or sibling element in a `georss:where`, stray text in either, or a child element inside a simple place. A W3C point at the place that is read isn't a second one; one somewhere else is. Each field takes the first element that has a value, and a plain element before a Media RSS (`media:`) one; the notice also counts another value of the same field (a `content` beside a `summary`, a further `link` such as an enclosure), a category's `label` that differs from the category and its `scheme` or `domain`, a link's `title` when neither the item's title nor the link says it, an iTunes category's `text`, and addresses inside an element whose text is read, such as the links in an XHTML `summary`, which are not kept. |
| LandXML | `.landxml`, or `.xml` | Add Data, drop the file, or upload | Coordinate geometry points, parcels (polygons), alignments (lines), with curves as chords and irregular lines through the readable points of their list (omitting unreadable points or incomplete lists with a notice), and TIN surfaces (a triangle per face, with its mean elevation), converted from the file's `epsgCode` or `"crs"`. These layers keep the supplied elevations at their vertices. |
| Encoded polylines | text | `layer.addEncodedPolyline` with `"polyline"` (one or a list) | Google's encoding, precision 5, or 6 (`"precision"`) as OSRM and Valhalla can give: a line layer. |
| GML | `.gml` | Add Data, drop the file, or upload | Simple features in GML 2 and 3 (WFS answers, OGR's GML): a layer per feature type, its simple elements as fields (a property holding nested values, another GML value or a second shape isn't read, and is said). Converted from the `srsName` (EPSG codes, URNs and URLs; the URN and URL forms of geographic systems are latitude first). Arcs and other curve segments are approximated through their control points, and said; a segment given by a centre point (`ArcByCenterPoint`, `CircleByCenterPoint`) has its centre read as a vertex instead, so the line doesn't follow the curve there, also said (a curve with only such a segment has too few positions for a line, and is kept without geometry, said as not read). When the standard search finds no features, a loose GML file can be read through its root-level application elements ending in `Member` or `Members` if at least one feature property directly holds a GML shape, with whole-file import reporting omitted elements and stray text. A root property directly holding a GML shape causes the fallback to refuse the file, and GML inside a ZIP uses the standard search only. In a file with standard members, the application features aren't read, and a notice counts those this search could have read. |
| MapInfo Interchange | `.mif` with its `.mid` (or both zipped) | Add Data, drop the file, or upload the zip | Points, lines, polylines, regions (holes found by nesting), rectangles, ellipses, arcs (as lines) and collections (the parts of the first part's kind, with a notice when there are others); text, and an arc whose two angles are equal, are rows without geometry. A `Transform` clause is applied. Converted from the `CoordSys`: longitude/latitude, Transverse Mercator, Lambert Conformal Conic, Albers or Mercator, on WGS 84, NAD83, NAD27, GDA94 or GRS 80, and Web Mercator (longitude/latitude on NAD83, GDA94 or GRS 80, within a metre or two of WGS 84's, is taken as WGS 84's, as a WKT definition's is); another datum, or an `Affine` clause, leaves the coordinates as they are, with a notice. Text is UTF-8, or in the character set the `Charset` line names (Windows, ISO 8859 and common DOS ones). Date, DateTime and Logical columns are read as dates, date-times and yes/no values, and one that isn't is empty and counted in a notice. A loose `.mif` upload has no `.mid` attributes; zip both files to keep them in the web app. |
| OpenStreetMap PBF | `.osm.pbf`, or `.pbf` containing OSM data | Add Data, drop the file, or upload | Points (tagged nodes), lines and multipolygons (closed ways that are areas, also with a lifecycle prefix such as `destroyed:building` or `demolished:building`; a closed road or barrier, prefixed or not, is a line unless it has `area=yes`, as from Overpass; and multipolygon and boundary relations), with common tags as fields and the rest in `other_tags`, as GDAL gives them. In the native reader, sub-relation members are not expanded; omissions are counted when the parent relation still yields a polygon. Within the relation limit, the native reader refuses a file holding a multipolygon or boundary relation whose member-ID, role and type arrays differ in length. Up to 40 million nodes (4 million in the web app); on the desktop, extracts over 256 MiB open through GDAL when it is installed, which follows its own configuration instead: a closed way whose only area key has a lifecycle prefix is a line there (one with `area=yes` is still a polygon), and a closed road or barrier with an area key such as `landuse` is a polygon. Vector-tile `.pbf` files use Add Tile Layer instead. |
| ArcGIS feature-service answers (protocol buffer) | `.pbf` holding an answer to an ArcGIS query with `f=pbf`, or the query's address | Add Data, drop the file, upload, or From URL… with the query's address (`…/FeatureServer/0/query?…&f=pbf`) | One page of the layer: the fields and values the same query gives as GeoJSON, with the fields' aliases as their display names (dates as milliseconds since 1970, date-only and time values as text), points, lines or polygons held in the answer's coordinate system when RustGIS reads it, with the heights and measures (Z and M) the answer has, which a service gives only when asked (`returnZ=true`, `returnM=true`). Geometry, blob and raster fields are left out, with a notice. A page that stopped at the service's record limit keeps its features, with a notice that the rest aren't in it. A query the service refuses (an empty answer), a count, ids or an extent, curves, multipatches and envelopes give an error. Told from OpenStreetMap data by its content. |
| TopoJSON | `.topojson`, or `.json` | Add Data, drop the file, or upload | Shared arcs (quantized or not) are rebuilt into geometries. A `.topojson` adds a layer per object, up to 64; a topology named `.json` adds its first object and names the others in a notice. Use `.topojson` to add them all. A collection inside one feature is combined or split by geometry type just as in a whole GeoJSON import. |
| CityJSON | `.city.json`, or `.json` | Add Data, drop the file, upload, or From URL… | CityJSON 1.1 and 2.0. A layer per City Object type and geometry family (a name two layers would share, such as two long types cut to their first 64 characters, or two that differ only in ASCII case, gets ` (2)`, ` (3)`… on the later ones: the first number no other layer's name uses). Surfaces and solids become footprints (LoD 0, else the `GroundSurface` surfaces, else the union of the faces of the highest LoD, each tried when the one before gives no area, else the outline of the points; lines and points come from their highest level of detail that draws; lines keep their own vertex heights; a level passed over because its X or Y isn't a finite number, or is too large, is named in a notice; a geometry of more than 200,000 faces is the outline of its points (of its ground's, for a footprint from the ground), with a notice, unless its footprint is its ground and all of its ground faces are within the cap), with `z_min`, `z_max` and `height` fields, from every level of detail and the children's heights included, so Style › Extrusion stands them up, and `base_height`, how far an object's lowest point is above the lowest point of the topmost object it is part of (0 for a building; for a balcony part, its lowest point's height above the building's; a building's lowest point is its basement's when it has one, and a group's members aren't parts of the group). Also `id`, `type`, `parent`, `lod` and the object's attributes; one named as one of these fields, or as another attribute of its layer but for case, takes a number (`height_1`), the same in every row, and a notice lists them. A `.city.json`, or a model from an address, adds every layer, up to 64, as one group named after the file (or `"name"`, for a model added by itself; in a zip `"name"` goes to the first layer) when it gives two or more (in a zip, a group for each such model; the zip's other members stay loose); a file named `.json` adds its first layer with something to draw and names the others in a notice (given `"crs"` or `"layer"`, it is read as a model like a `.city.json`). A file that names no coordinate system and isn't longitude/latitude is refused: for now the way to add it is the `"crs"` parameter of `layer.addData`, from the command line, Python or the AI Assistant. Geometry instances are their template placed by their matrix at their reference point, with its heights, and rings the matrix flattens are left out and said for each instance; one whose template is missing, can't be read or draws nothing, or whose matrix is missing or isn't 16 numbers ending in `0 0 0 1`, is drawn as a point at its reference point, with no height, as are those past what placing may cost (as many points, all instances together, as the file could write out), and a notice says how many. `TINRelief` objects aren't drawn; a notice says so, as it does for addresses. Appearance (materials and textures) isn't read, and a notice says how much is left out. Heights are kept in the file's unit: in a coordinate system that doesn't measure in metres, a notice says so, as Style › Extrusion reads metres. A compound URN (`urn:ogc:def:crs,crs:EPSG::25832,crs:EPSG::5783`) is read by its horizontal part, and its vertical part gives the heights' unit, said as in CityGML when it isn't a height in metres. In a zip, a `"crs"` applies only to a model that names no coordinate system RustGIS knows. In the browser a footprint that needs a union is the outline of the object's points; a notice says so. An extrusion raises each part when it is given a base, such as `base_height` as its base field, or a constant (see [Layer effects](cartography.md#layer-effects)); with no base, parts stand on the ground. Added, a model comes in standing: the polygon layers of its volumes (`Building`, `BuildingPart`, `BuildingInstallation`, `BuildingConstructiveElement`, `Bridge`, `BridgePart`, `BridgeInstallation`, `BridgeConstructiveElement`, `TunnelInstallation`, `CityFurniture`, `SolitaryVegetationObject`, `GenericCityObject`, `OtherConstruction`) are extruded by `height` on `base_height` when one of their objects has a height, with 0 where an object has none (`+GenericCityObject`, CityJSON 1.1's, counts as `GenericCityObject`). A layer whose objects all stand in their parts (a building's outline with its volume in its `BuildingPart`s, a bridge's in its `BridgePart`s) stays flat, so the tallest part doesn't cover the others. Surfaces on or below the ground (roads, railways, squares, waterways, water, land use, plant cover, tunnels and their parts and hollow spaces), what lies inside another object (rooms, storeys, units, and building, bridge and tunnel furniture), any other extension's type, and line and point layers stay flat. A saved project opens with the extrusion it was saved with. |
| CityGML | `.gml`, or `.xml` | Add Data, drop the file, upload, or From URL… | CityGML 1.0, 2.0 and 3.0, read as CityJSON is (the same layers, group, fields, footprints, heights and notices). 3.0 is read by the names it keeps and by its own where they change (thematic surfaces in `boundary`, openings in `fillingSurface`, generic attributes named by `gen:name`, a group's member inside its `Role`), read only in 3.0's namespaces, so an extension of a 1.0 or 2.0 model that uses one of those names keeps its own meaning; its spaces (a `BuildingRoom`, a `Storey`) are objects like any other. The objects are the features of the model's members and those nested in them with a `gml:id` or a geometry (a `BuildingPart`, a `Room`), each with its parent's id in `parent`; thematic surfaces and their openings are their object's faces, and a `GroundSurface` its ground. A geometry's level of detail is the one its property names (`lod2Solid` is 2); one in another property (a group's) has none. Converted from the `srsName`, by its horizontal part for a compound system (the URN and URL forms of geographic systems are latitude first, CRS84 longitude first; heights are kept as they come, and a vertical part that isn't a height in metres, such as one in feet, a depth, or one RustGIS doesn't know, is said; when a vertical part is named, its unit is the heights', not the horizontal system's), or from the coordinate system given (`crs`), which takes the place of the one the file names; a file naming different systems (on its geometries or envelopes) is refused unless a system is given, which reads them all and says how many named another, and one system with its axes in different orders is refused either way. Picked by name (`layer`), a layer keeps the notices the file as a whole gives; zipped, a model keeps the system it names, and the one given applies only when it names none RustGIS knows. Generic attributes are typed by their element, `measuredHeight`, the storey counts, years and any property with a unit in metres are numbers (a measure in another unit than the metre is text with its unit), other simple properties are text (the code list a code names, `codeSpace`, a value's other attributes, such as its language, `xml:lang`, and a generic attribute set's members with no name and its own code list aren't kept, and notices say how many, generic attributes included), a property given twice is a list and a structured one its JSON. Each member of the model is parsed on its own, with the objects nested in it (each object of a `featureMembers` on its own), so no tree of the whole model is built; the file's text and the rows read stay in memory. On the desktop, Add Data reads a file added by its path in the background, with its progress counted a member at a time and Cancel (in a zip, from text, or listed, it is read as the command runs). A member nested too deep or too large to parse is left out whole, with a notice. A geometry given by a link (`xlink:href`) to one written in the file, in the same member or another, as a solid's faces are to its walls' and roof's polygons, is read where the link stands, once its object's own geometries are read, a ground surface's links first: one its object holds already at that level of detail isn't read again (a ground face stays its ground, and a face read as a wall that a ground surface links to is read as the ground too), through links each is read at most once per object and level, so links in a cycle end, and what a member's links read is bounded by the member's size, and what links copy and read from other members by four times the file's, past which the links left are said; a solid whose exterior is a link that is followed and reads something keeps its cavities; a link to a `gml:id` that several elements have reads the one in its member, else the first in the file, and a notice says how many geometries repeat one; a geometry whose coordinates can't be read is said once, whichever object or link reads it first. An implicit geometry is its prototype (`relativeGMLGeometry`, `relativeGeometry` in 3.0, written in place or given by a link, in its member or another) placed by its matrix at its reference point, in the file's axis order (latitude first where the system is), with its heights: the prototype is read once and placed for each instance, and rings its matrix flattens are left out and said for each instance; one whose prototype is in another file (`libraryObject`), can't be read or holds nothing to place, or whose matrix isn't 16 numbers ending in `0 0 0 1`, is drawn as a point at its reference point, with no height, as are those past what placing may cost (as many points, all instances together, as the file could write out), and a notice says how many. A part, a group's member or a group's parent given by a link (`consistsOfBuildingPart`, `buildingPart`, `bridgePart` and `tunnelPart` in 3.0, `groupMember`, a `CityObjectGroup`'s `parent`) makes the object it names a child of the other, as if written in it, so its heights go to it, wherever it is in the file (an object written in a group's `parent` is the group's parent too, not its child); the link stays an attribute too, a link naming no other object of the file is said, and a member's role in its group isn't kept, and is said. Not read, and said in a notice: geometries given by a link to another file, nothing or a member that can't be parsed, to what isn't a geometry, or to one where nothing is drawn (an appearance's, a terrain intersection's), a prototype's geometry linked from outside its implicit geometry, and links inside a prototype; thematic surfaces and openings given only by a link; rings given by one (a hole so given is left out, its face kept), lines and rings with a point or curve given by one, and an oriented curve whose base curve is, terrain intersection curves, appearances, addresses, and the properties of thematic surfaces and openings (a name, generic attributes: their faces are kept as their object's); arcs and splines are read as straight lines through their points (a curve given backwards, `orientation="-"`, in its direction, and one held in a ring counted like a standalone one); an arc given by its centre (`ArcByCenterPoint`, `CircleByCenterPoint`) isn't read as the curve's points, its centre is never a vertex, and an arc that is its curve's only segment leaves the geometry with nothing to read; a `gml:Point` written with more than one position keeps the first one, and is said; a solid with no exterior shell is left out, as is a solid whose exterior has nothing read (a link that isn't followed, an empty shell, or a shell whose surfaces are all links that lead nowhere), its cavities with it (read alone they would be drawn as a footprint), and one whose cavity can't be read is left out whole; a file cut short, even inside a tag, keeps completed members and completed direct children of the truncated member; a part nested inside an unfinished object is lost with that object; `TINRelief` objects aren't drawn; 3.0's relations between objects (`CityObjectRelation`) and the model's versions (`versionMember`, `versionTransitionMember`) aren't read. Added, a model comes in standing as a CityJSON one does, by the same types and by CityGML's own names for them: 2.0's `BridgeConstructionElement` and 3.0's `GenericOccupiedSpace` stand; 2.0's `Room`, `IntBuildingInstallation` and the other interior installations, and 3.0's `Storey`, `HollowSpace`, `GenericUnoccupiedSpace`, `GenericLogicalSpace` and `GenericThematicSurface` stay flat. |
| AutoCAD DXF | `.dxf` (ASCII) | Add Data › DXF…, drop the file, or upload | Points, lines and polygons layers from the drawing's entities: POINT, LINE, LWPOLYLINE and POLYLINE (bulges drawn as arcs; closed ones stay lines; polyface meshes become polygons), CIRCLE, ARC, ELLIPSE, SPLINE, HELIX, LEADER, MLINE (its centre line), TEXT, MTEXT, ATTRIB and constant ATTDEF (points with their text, at the alignment point of justified text), HATCH boundaries (holes found by nesting), SOLID, TRACE and 3DFACE (polygons). Blocks (named in any case) are drawn where INSERTs place them (scaled, rotated, in arrays, nested up to 8 deep), and so are DIMENSIONs' blocks (a linear dimension without one draws its lines and measured text); `"blocks": false` leaves them out, with a notice of how many. Entities in an object's own coordinate system are turned into the drawing's. Fields: `layer`, `entity`, `color` (ACI, BYLAYER and BYBLOCK resolved), `linetype`, `text`, `height`, `rotation`, `block`, `elevation` and `paperspace`. `elevation` keeps the first placed vertex's height; DXF points, lines, polylines, polyface meshes and 3DFACE polygons keep vertex heights after placement. Other entities that lose varying heights give a counted notice. Unreadable POLYLINE XY vertices are left out with a counted notice. In a 3D POLYLINE, a vertex whose supplied Z cannot be read is also left out. In a line or face with supplied vertex heights, an omitted Z stays missing. Spline-path vertices without Y, short HATCH rings and coordinates beyond the per-entity limit in LWPOLYLINE/POLYLINE paths and bulged HATCH boundaries are left out with counted notices. The drawing's layouts (paper space: title blocks, viewport frames) are left out, with a notice, unless `"paperSpace": true`. A drawing never says its coordinate system: give `"crs"` (such as `EPSG:2263`) — the import dialog offers the map's — or its coordinates are kept as they are, with a notice. `"layer"` picks one of the drawing's own layers, and `info.fileLayers` lists them. Text is read as UTF-8, and otherwise in the drawing's `$DWGCODEPAGE` (GBK, Big5, Shift_JIS, Windows-1252…), so Chinese layer names and labels come through; an unknown or missing code page is read as Latin-1, with a notice. Up to 2 million features (500,000 in the web app). Not read: binary DXF, MULTILEADER, WIPEOUT, IMAGE and ACIS solids (3DSOLID, REGION), named in a notice. |
| Geotagged photos | `.jpg`, `.jpeg` | Add Data (several at once in the web app), drop them, upload, From URL…, or `layer.addPhotos` with `"paths"` or a `"folder"` | JPEGs with a GPS position in their EXIF become points in the **Photos** layer (photos added one at a time join it): each with its `name`, `file`, `time` (when it was taken), `altitude`, `direction` (where the camera faced, as written), `direction_ref` (`true` or `magnetic`, empty when missing or invalid), `view_angle` (horizontal angle in degrees from the 35 mm equivalent focal length and the oriented photo's proportions, empty when `FocalLengthIn35mmFilm` is missing or invalid), `camera` and a `thumbnail` of at most 160 pixels, kept with the feature so the project needs no other file. Adding a photo to an older Photos layer adds both fields, empty for the existing rows. Phone compass readings can be off by 10° or more, and GPS altitude by tens of metres. Identify shows the thumbnail. A JPEG with no GPS position (and no world file beside it) isn't a photo to map: it opens as a scan, a picture to place with Georeference (see [Scans with no coordinates](#rasters)), as an untagged PNG does; `layer.addPhotos` still leaves such a file out, named in a notice. A layer holds up to 2,000 photos. A JPEG with a position is read as a photo unless `layer.addData`, `layer.addDataBytes` or `layer.addUrl` is given `"as": "scan"`, which **Add Data From URL** sends for a `.jpg` or `.jpeg` address with **Advanced › Open as a scan (a picture with no coordinates)** ticked (a phone photo of a paper map, say: see [Scans with no coordinates](#rasters)); a local JPEG with a world file beside it is placed by it. |
| LiDAR point clouds | `.las`, `.laz` (COPC too) | Add Data, drop the file, upload, or From URL… | LAS 1.0–1.4 (point formats 0–10) and LAZ, on desktop and web: points with `z`, `intensity`, `classification`, `return` and colour (`red`, `green`, `blue`), coloured by ASPRS class or elevation. An evenly spread sample is read once, at most 2 million points (500,000 in the web app); views use that sample, not the COPC spatial index. LAZ decompression reads at most the first 400 million points (40 million on the web), with a notice when capped. The Add Data commands accept `crs` (an EPSG code or WKT) to assign a coordinate system, even when the file already names one. Otherwise the reader uses the file's WKT or GeoTIFF-key record. With neither, coordinates are kept as longitude/latitude and the reader warns when their bounds fall outside longitude/latitude. The saved layer keeps any CRS assignment. Points with no place in longitude/latitude are kept and counted ([below](#places-with-no-longitudelatitude)); points with a coordinate that isn't a number are left out and counted. A local project keeps the path; uploads keep the file bytes. Remote files download whole. |
| Virtual point cloud | `.vpc` | Add Data or drop the file (desktop, command line and Python) | A list of LAS/LAZ tiles, as PDAL writes it, shown as one point cloud layer. Tiles are local files, by relative or absolute path, so a list can read any LAS or LAZ file on this computer that you can open (as PDAL writes lists, with absolute and `..` paths); web addresses and network paths are not read, and a `.vpc` can't be uploaded or added from a URL. The tiles share the 2 million point sample of a single file, by their point counts. All tiles must be in one coordinate system (`crs` assigns one to all of them). A tile that is missing or unreadable is named in a notice and the rest are shown. The saved layer keeps the path of the `.vpc`. |
| GeoPackage | `.gpkg` | Add Data, or upload in the web app | Local files and browser uploads add every feature and attribute table, up to 32 (with the rest counted in `skippedCount` and up to 100 named in `skipped`); `"layer"` picks one, and `info.fileLayers` lists them. A feature view is read too: by its column named `rowid`, else by its first column, which must hold a different integer in every row (GeoPackage Requirement 150). Attribute tables and views are added as standalone tables, copied into the project whole; `"layer"` picks one by name. QGIS's `layer_styles` isn't listed, and is added only when picked by name. Their integer key stays a field, so other tables can be joined to it. The rows of an attribute view are numbered by the same column as a feature view's; when that column doesn't hold a different integer in every row, the view isn't refused as a feature view is, and its rows are numbered as they are read. A table or view that can't be opened is left out of a whole-file add with a notice, and the rest are added. The tables a whole-file add copies share one memory allowance (three-quarters of the computer's memory less what RustGIS holds, at least 256 MiB, or the whole-read cap when that is less); one that doesn't fit beside those before it is named in a notice and in `skipped`, to add by name. The web app reads tables, not views. Desktop byte uploads and downloads add the first feature table that isn't a view refused for its key, then raster and attribute tables within the 32-table limit; `"layer"` picks one table by name instead. Columns the file computes (generated columns) are left out, with a notice; the web app reads those the file stores. Large local tables use their R-tree. Rows with no geometry (NULL or empty) are kept, with their attributes, in whole reads and exports; a read of an extent leaves them out, as they have no location. A table is read in its coordinate system: by its EPSG code, or, for a system without one (or with a code RustGIS doesn't know), by the WKT definition the file gives it (the WKT2 of GeoPackage 1.2's `definition_12_063` first, as the specification says, else `definition`). The definition also comes before the code when it gives another datum transformation than the code's, or describes another body's system. A coordinate epoch (GeoPackage 1.4's `epoch` column) isn't kept; a notice says so. This holds on the desktop and in the web app alike (an azimuthal equidistant system opens on the desktop only, and the web app says so). Browser tables are scanned, testing each geometry header's envelope first; UTF-16 databases aren't read there. On the desktop, raster tile tables (`tiles`, PNG and JPEG; WebP isn't read) and 2D gridded coverages (`2d-gridded-coverage`, 16-bit PNG with table and per-tile scale/offset and 32-bit float TIFF) open as raster layers alongside feature tables (within the 32-table limit), by `"layer"` name, and are listed by `info.fileLayers`. Each raster table is mosaicked at the finest zoom level whose grid fits the raster memory limit, clipped to `gpkg_contents` bounds when given; when the finest level doesn't fit, the finest coarser level that does is read with a notice (`approximated.overview`), and missing or unreadable tiles stay transparent or no-data (broken tiles are counted in a notice). Saved projects reopen GeoPackage raster layers by file and table name. In the web app, raster tables in a GeoPackage aren't read and are reported in a notice (or refused when picked by `"layer"`). A `BLOB` column other than the geometry is left out, with a notice counting such columns and naming the first 12. `DATE` and `DATETIME` columns are read as dates and date-times (ISO 8601 text, as GeoPackage stores them); a value that isn't one is empty and counted in a notice. Curves are read as straight segments, with a notice; one that takes too much memory that way (16 MiB in the web app, up to 512 MiB on the desktop) stops the read with an error. |
| GeoParquet | `.parquet`, `.geoparquet` | Add Data, or upload in the web app | GeoParquet 1.x and 2.x (and earlier drafts) and Parquet files with a native `GEOMETRY` or `GEOGRAPHY` column; another major version is refused. WKB geometry, from the `geo` metadata's primary column, else a column with a native type (a notice says which when there are several), else a binary column with a usual name. The coordinate system is the native type's when the column has one: PROJJSON, `authority:code` (EPSG, ESRI, OGC), `srid:<EPSG code>` or `projjson:<key of the file's metadata>`; else the `geo` metadata's. None given means longitude/latitude (OGC:CRS84). When the two differ the type's is used and a notice gives both, except that when the type's can't be read at all the metadata's is. A file that says its system is unknown (`"crs": null` or `srid:0`), or gives one RustGIS can't use, is read as longitude/latitude with a notice; when the coordinates can't be degrees, give `layer.addData`'s `"crs"` (also `layer.addUrl`'s and `layer.addDataBytes`'s) or use [Define Projection](#define-projection) on the layer. `"crs"` reads the coordinates in the system it gives whatever the file declares: a usable system the file declares that differs is said set aside (with its epoch), one the file declares that RustGIS refuses is said set aside too and doesn't stop the file opening, a box (`layer.addUrl`'s `"bbox"`) is given and read in it, and a layer read in place keeps it when the project reopens; a Parquet table, which has no coordinates, ignores it and says so. Edges that follow the Earth's curve are read as straight lines, and a coordinate epoch isn't kept (unless the system it belongs to was set aside for the one given); a notice says each. For a layer, a binary geometry column is required; GeoArrow-native geometry encodings aren't read (a file with no geometry column at all is a table, below). Row groups are pruned by the bounding box their geometry column's statistics give (a native `GEOMETRY` or `GEOGRAPHY` column, as GeoParquet 2.0 writes; a geography's box whose longitudes lie within ±180° may cross the antimeridian), else by the bbox covering, and the layer's extent is known as it opens when every row group has such a box; rows are then tested by their geometry, or by the covering's boxes. A box with a missing, NaN, infinite or reversed bound (other than a geography's antimeridian-crossing longitudes within ±180°) isn't used — falling back to a valid covering box when present, or leaving its row group to be read. Whole reads and exports retain rows with null geometry and their attributes; extent-filtered reads exclude them because they have no location. Snappy, gzip, LZ4 and zstd compression are read, in the browser too; Brotli isn't. Text, whole-number, floating-point and true/false columns become fields, as do decimals, stored as 32- or 64-bit integers or as bytes (fixed-length or not), read as floating-point numbers; a value stored in more than 16 bytes may sit a few steps from the nearest floating-point number. A floating-point number holds about 15 digits exactly, so a notice names the decimal columns whose values, before the decimal point is placed, go past 2^53 in the file's statistics, or may (a column with more than 15 digits and no statistics): those values are read rounded. Columns annotated as DATE are read as dates, TIMESTAMP ones and INT96 timestamps as date-times, and TIME ones as text (a time of day such as `00:00:00.000000000Z`); integers with no such annotation, whatever they hold (such as milliseconds since 1970), are read as the whole numbers they are. Other columns are left out: binary, lists, maps, structs and further geometry columns. A notice gives how many were left out and names the first 12, each with its kind. A file of several geometry columns holds a layer for each: `info.fileLayers` lists them, the main one first, Choose Layers offers them, and `"layer"` (of `layer.addData` and `layer.addDataBytes`) adds one, read with its own coordinate system and named after the file and the column (`buildings (centroid)`), its other geometry columns left out as for the main one; a layer read in place reopens at its column. Left out, `"layer"` gives the main one, as does a file of one geometry column, which lists its file name. When the main column can't be read (a GeoArrow encoding, say) but others can, those are listed (with `"named": true`) and each is added by its name; without a name the file is refused, and the message gives them. A layer read in place whose column is gone from the file isn't opened at another one. `layer.addData`'s and `layer.addUrl`'s `"columns"` (from the command line, Python or the AI Assistant) reads some of them as fields too, kept with the layer: a struct's field by its dotted path (`names.primary`), and a list, map or struct by its path (`address_levels`) as one Text field holding the value's JSON text (`[{"value":"MG"},{"value":"Viçosa"}]`); a path the file hasn't, one inside a list, one holding binary values, dates or decimals of more than 38 digits, the geometry's bounding box and paths past the first 64 are said in a notice, not read. `layer.addUrl`'s `"bbox"` reads them for the features of the box too (the layer is an ordinary one, and `"where"` may name one of them); with `"bytes"`, `"cog"` and the like they are refused. Another notice counts date values that couldn't be read (left empty) and date-times rounded to the microsecond, naming the first fields. A row group whose text (times of day read as text too) and geometry values, for the rows a read takes, decode to more than the decoded-column budget (512 MiB at least on the desktop, up to a quarter of the computer's memory and at most 3 GiB; 128 MiB in the browser) is refused with a message naming the group and the column: rewrite the file with smaller row groups. Only the rows a read takes count for text, so a view or a sample of such a file still reads (a view tested on its geometry still charges the geometry of every candidate row, and the text only of the rows it keeps), unless a page does not fit: a WKB geometry, text or byte-decimal page of more than the budget is refused (other numeric pages have no page limit), and so is a DELTA_BYTE_ARRAY or DELTA_LENGTH_BYTE_ARRAY page whose length arrays (4 bytes a value, 8 for DELTA_BYTE_ARRAY) are more than the budget has left when it is fetched, even when a sample would take one short value from it. Where the values fit the budget one by one, a refusal that names the row group's budget is met by rewriting the file with smaller row groups only when each row's values fit the budget together (otherwise reduce or split that row's values), and one that names a page by rewriting it with smaller pages or another encoding for the text column (PLAIN or dictionary). A single WKB geometry (or text value) larger than the budget by itself is not: smaller row groups or pages can't split it, so simplify the geometry or split it into several features before writing the file. A Parquet file with no geometry column at all is added as a standalone table, every row with its columns' types; `layer.addData`'s `"fields"` (from the command line, Python or the AI Assistant) reads only the columns it names, in that order, and the others are never decoded. By its web address (`layer.addUrl` or Add Data from a web address, from a server that answers byte ranges), RustGIS fetches the file's footer and then only those columns' parts; the desktop app fetches and decodes them on a thread of its own (the web app reads the footer and decodes on the page, and fetches the parts in the background), and downloads the file whole instead when the server doesn't answer byte ranges or the columns are more than one read takes (256 MB on the desktop, 96 MB in the browser). |
| FlatGeobuf | `.fgb` | Add Data, or upload | Read in place by its packed R-tree. Binary columns are left out, with a notice counting them and naming the first 12. Coordinates use the header's EPSG code, else its WKT, as a GeoPackage's system does: the WKT comes first when it gives another datum transformation than the code's, or another body's system, and a grid shift it gives beside the code isn't applied, with a notice. Another organization's code (an `ESRI` one, say) or a negative code without a WKT is read as longitude/latitude, with a notice. Another body's IAU code without a WKT is read with a notice, or refused when its coordinates are projected; with a WKT, the WKT is read (see coordinate systems of other bodies, below). Curves are read as a GeoPackage's are. |
| Esri File Geodatabase | `.gdb` folder (desktop) | In Add Data pick a `.gdbtable` file inside it; or double-click the `.gdb` in the Browser, or drop the folder | The native reader loads up to 512 datasets (feature classes, tables and raster datasets), up to 2 GiB per table: those past the 512th are left out with one notice counting them and naming the first 5 (`info.fileLayers` counts them in `"leftOut"`), and one named in `"layer"` is read wherever it is. A table file that isn't a regular file (a named pipe, a folder) isn't opened: that table is named in a notice (asked for alone by `"layer"`, the command fails with it), and the catalog's own files fail the read. A geodatabase holding such a file isn't given to GDAL at all, whose open would wait on a pipe; its tables that need GDAL (compressed ones, raster datasets) are said as not read. Feature classes become layers and non-spatial tables standalone tables; dates are text. Coordinates use the EPSG/Esri code, else WKT; the WKT comes first when it gives another datum transformation than an EPSG code's, or another body's system. An Esri-only code still comes first, as ArcGIS keeps transformations apart from the system, with a notice when the WKT gives another one; a grid shift the WKT gives isn't applied, with a notice. `"layer"` picks one; `info.fileLayers` lists them. Added whole (in **Choose Layers**, with everything ticked), the layers of each feature dataset go in a group named after it, and the root classes stay outside; standalone tables aren't grouped, nor are layers picked one at a time. `info.fileLayers` also gives `items`, each with its `name`, `kind`, feature `dataset` and `path`; feature datasets, network datasets and topologies are listed there but aren't layers to add. `info.fileLayers` and **Choose Layers** don't list a network dataset's internal tables (`N_…`, `ND_…_DirtyAreas`, `ND_…_DirtyObjects`); adding the whole geodatabase leaves them out with a notice, and `"layer"` opens one by name. Binary fields, and geometry fields after the first, are left out, with a notice (by the table's name) counting them and naming the first 12. A polygon, line or multipatch class's area and length fields (the ones its definition names; for a class with no definition, Double fields named `Shape_Area` and `Shape_Length`) are left out too, with a notice (a table read through GDAL keeps them): they describe the shapes as stored and would be wrong after a clip or an edit, and Calculate Geometry adds areas and lengths for the shapes as they are. Multipatches become footprints with `z_min`, `z_max` and `height`; large or wall-only ones may use a convex hull. Curves become straight segments between their ends. Raster datasets are listed in `info.fileLayers` (under `"rasters"`, with their internal `fras_*` storage tables hidden) and read on the desktop through GDAL 3.7 or later (`gdal_translate` and `gdalinfo`, using the `OpenFileGDB` driver, cached as a cloud-optimised GeoTIFF), alongside feature classes and tables when adding the whole geodatabase or by `"layer"`; without GDAL 3.7+, they are left out with one notice (or adding a raster alone fails with that reason). Other unreadable tables (compressed storage, standalone raster fields or unsupported row indexes) are tried through GDAL when installed; otherwise they are named in a notice. When the whole geodatabase falls back to GDAL, its layers are added without feature-dataset grouping or network-table filtering, and a notice says so if the catalog had either. |
| ArcGIS package | `.ppkx`, `.mpkx`, `.lpkx`, `.mpk`, `.lpk` (desktop and command line) | Add Data, Open Project, the Browser, From URL…, or drop it | Unpacked to its own folder in the [packages folder](../installation.md#settings-data-and-cache-folders) (reused on a second open) and the data in its `commondata/` and newest version folder added, the folder taken said; `"layer"` picks a dataset by its path inside the package (`p30/chile.gdb`) or a layer of one (`p30/chile.gdb/roads`), as `info.fileLayers` lists them, and `"layers"` several of them in one request (one Undo step). A geodatabase added whole (with neither `"layer"` nor `"layers"`, or named by its own path, `p30/chile.gdb`) has its feature datasets as groups; layers named inside it aren't grouped, so neither are those ticked in **Choose Layers**, which adds them by name. Its project, maps and layers (`.aprx`, `.mapx`, `.lyrx`) and its toolboxes and styles are left out, with a notice and its [loss code](loss-codes.md). A package whose datasets would take more memory to read together than RustGIS plans for a job is refused with the way out: add them one at a time with `"layer"`. The memory is estimated from each file's format, as measured for Shapefile, GeoPackage, GeoJSON, CSV, FlatGeobuf, GeoParquet, KML and File Geodatabase (measured on points, not lines or polygons); a GeoTIFF is estimated from its header's decoded pixels (falling back to the figure measured on uncompressed files when its header can't be read), and a file of any other format at four times its size on disk. Not in the web app: unpack it and add the data inside. |
| Standalone tables | CSV, or any layer without geometry | Add Data | Listed under the map in Layers; join or relate them to layers. |

### Features that mix geometry types

GeoPackage, GeoParquet, FlatGeobuf, GeoJSON, TopoJSON and PostGIS, MySQL, MariaDB and SQL Server
tables can hold a collection of several geometry types in one feature (a point, a line and a
polygon). When Add Data loads such a file or table whole, each type gets a layer of its own, named
like `sites points`, `sites lines` and `sites polygons`. In a database column that also holds plain
geometries of several types, a collection is read with the layer of its highest dimension, and that
layer splits into layers such as `sites (polygons) polygons` and `sites (polygons) points`. The
feature is in the layer of each of its types, with the same attributes, so counts and sums over
several of these layers count it more than once. A notice says how many features were split. A file
whose features each have one type still loads as one layer, even when their types differ. Layers
split from a GeoJSON file can be edited in the project and exported as new files. Publish to Source
is unavailable because each layer holds only part of the file. Layers split from a database table
are ordinary project layers too: they can be edited and exported, but edits aren't saved back to
the table.

When GeoPackage, GeoParquet and FlatGeobuf files are linked (read in place), inside a zip, read
by a tool, or too large to split within the memory for whole reads, only the parts of a feature's
first type are kept. A notice counts the affected features. The same applies to database tables
read a view at a time, PostGIS tables loaded for editing (a save refuses an edited shape of such a
feature), and tables opened with
[GeoPackage editing](data.md#editing-geopackage-tables). GeoJSON and TopoJSON skip an unsupported
collection with a notice when it is read in place, read from a zip or by a tool, or exceeds
the import's split budget. TopoJSON can keep its attributes as a feature without geometry.

**Load All Features** (`layer.loadAll`) reads a linked file into the layer it already is, with its
style, joins and place in the map, so it adds no layers for the other types: it keeps and counts
the same parts as the linked layer does. To get a layer for each type, add the file again and choose
**Copy into the project** (`layer.addData` with `"stream": false`).

Text is read as the file has it: spaces around a value are kept, as GeoPackage, GeoParquet and
FlatGeobuf keep them, in delimited text, spreadsheets, dBASE tables and Shapefiles, MapInfo and
GML. Text of spaces only stays text, except in dBASE, which pads a value with spaces after it and
drops only those, so its text of spaces only is empty. In GML, line breaks and indentation around a value are layout and are dropped. An empty cell is empty, as delimited text
can't tell empty text from a missing value. In these formats, which store every value as text,
`<Null>` (any case) is the missing value other programs write: it is read as empty, doesn't make a
column of numbers text, and a notice counts those values and names their fields. A GeoPackage,
GeoParquet or FlatGeobuf text column holding `<Null>` keeps it as text. Number, date and yes/no
fields read past the spaces (`' 2535'` in a number column is 2535). To clean the spaces, use
`trim()` in Calculate Field; text typed into the attribute table is trimmed.

For Shapefile and standalone dBASE text, an explicit `encoding` (for example, `"Shift_JIS"`
or `932`) takes precedence over file metadata. Use it in `layer.addData` or `layer.addDataBytes`
for loose or zipped dBASE data. The host can also supply it in the internal
`layer.addDownload` completion command. Other formats report that they ignored the option.
Without an override, Shapefile text uses a supported `.cpg` first, then the language-driver
code in the `.dbf` header. Include the `.cpg` when picking or dropping loose files in the web app.
UTF-8 (including `65001`), DOS code pages such as CP437 and CP850 (numeric, `CP` or `IBM`
labels), Windows code pages such as `1252`, `CP1252` and `Windows-1252`, ISO-8859 encodings
and common East Asian encodings are supported. The Esri `0x57` DBF marker
is read as Windows-1252. An unreadable, empty, invalid, oversized or unsupported `.cpg` gives a notice and
falls back to the DBF code page; an unsupported DBF code page gives a notice and falls back to
UTF-8. Files without encoding metadata keep the UTF-8 default. Unsupported characters become
replacement characters. When text isn't valid in the encoding it is read in (say, Big5 text with
no `.cpg`, read as UTF-8, or a byte that isn't valid in the Shift_JIS, GBK, EUC-KR or Big5
encoding a file declares), a notice counts those values, names their fields and names that
encoding. This applies to zipped files and large files read in place too.
See the [DBF language-driver support inventory](shapefile-encoding.md) for every recognized
marker and the legacy code pages that still use the UTF-8 fallback.

Files with more than 100,000 features (GeoPackage, GeoParquet, FlatGeobuf, and Shapefile on the
desktop) are read in place, a view
at a time, rather than loaded whole: see [Large files](data.md#large-files). They draw, label,
identify and run through tools like any layer; **Load All Features** loads one to edit it.

## Formats read through GDAL

With [GDAL](https://gdal.org) installed (its `ogr2ogr` and `ogrinfo` on the `PATH`, GDAL 3.8 or
later), the desktop app also reads the vector formats below. Each layer is converted once into a
cached, indexed FlatGeobuf in its own coordinate system (or WGS 84, with a notice, when RustGIS
can't read that system), so large ones stream too: see [Formats through
GDAL](data.md#formats-through-gdal).

| Format | Extensions or source | Notes |
| --- | --- | --- |
| AutoCAD DWG | `.dwg` | Through GDAL's CAD driver, when it is built in. Give `"crs"` (such as `EPSG:2263`) when the drawing doesn't say its coordinate system. |
| MapInfo tables | `.tab` | Keep the companion files together. |
| OpenStreetMap XML | `.osm` | |
| GeoJSON Lines, GMT | `.geojsonl`, `.geojsons`, `.gmt` | |

## Files on the web

**Home › Add › Add Data › From URL…** (`layer.addUrl` with `"url"`) downloads a file by its `https://`
(or `http://` or `s3://`, see [S3 buckets](data.md#s3-buckets)) address and adds it like an
uploaded file. Native formats include GeoJSON, delimited text, GeoParquet, FlatGeobuf, GeoPackage,
zipped Shapefiles, KML/KMZ, GPX, spreadsheets, GeoRSS, GML, DXF, TopoJSON, CityJSON, CityGML, LiDAR and rasters.

A web service's features come a limited number at a time. For an ArcGIS layer's query (`f=json`,
`pjson`, `geojson` or `pbf`, without its own `resultOffset` or `resultRecordCount`), a WFS 2.0 `GetFeature`
request for GeoJSON (without its own `STARTINDEX` or `RESULTTYPE=hits`, and with no `COUNT` or
`COUNT=50000`) or an OGC API Features `items` address (asking for JSON or no format), tick
**Advanced › Read every page (up to the limit)** in the dialog (`"allPages": true` in
`layer.addUrl`; `"service": true` is its older name) to read the rest page by page. Without it only
the first answer is added, and a notice says when that answer shows it was cut (a record-limit flag,
totals above the features it holds, or a `next` link; a GML answer isn't checked).

A Shapefile published as loose files, one address per part, is added by its `.shp` address: the
`.dbf` beside it (same name and folder) is fetched too, and the `.shx`, `.prj` and `.cpg` when they
are there, within the same download limit together. Their extensions follow the `.shp`'s case: a
`.SHP` asks for `.DBF`, `.SHX`, and so on. An optional part that answers 404 or 410, or 403 to an
address without keys or a user and password (S3's answer for a missing file), or a web page in its
place, is left out, and a notice names it. The parts are looked up beside the address as given
(each follows its own redirects), not beside where a redirect took the `.shp`. A presigned address
(S3's `X-Amz-*`) signs one file, so its Shapefile's parts can't be fetched with it: add that
Shapefile zipped.
Downloads are limited to 512 MiB on desktop and 256 MiB on the web (except the files
`stac.download` saves to a folder, which go to disk and may be up to 16 GiB: see
[Web data](web-data.md#downloading-several-items)); each reader has its own limit too, which still
applies when a saved file is added with **Add Data**. The whole-file vector readers, including
CityGML, take up to the size read into memory: 256 MiB in the web app; on the desktop it follows
the computer's memory, about 512 MiB for every 16 GiB, from 256 MiB up to 4 GiB (`fileBytes` in
`gp.env`'s limits). A larger file is refused, saying its size and the limit. KML, KMZ, LandXML,
RSS, Atom and GeoRSS files, which are read as they are added, stay at 256 MiB, and so does every
file on a phone. In the web app the server must allow
requests from web pages (CORS). On the desktop, with
[GDAL](https://gdal.org) installed, a JPEG 2000 file (`.jp2`, `.j2k`: Sentinel-2's imagery on S3)
is downloaded too, converted to a GeoTIFF that the project keeps, and added. Desktop byte uploads
(`layer.addDataBytes`) of `.jp2` and `.j2k` use the same conversion. The web app rejects both JPEG
2000 uploads and downloads with an explicit GDAL limitation; convert them to GeoTIFF first.
The format comes from the address, or from the contents when the address has no extension (an API
endpoint, say), JPEG 2000 included: its signature is recognised in the contents, so the desktop
converts it and the web app gives the same GDAL limitation. The
app downloads in the background and adds the layer when the file arrives (to the project it was
started in: opening another meanwhile drops it). A `.pmtiles` address is added as a tile layer
and read a tile at a time instead.

For JPEG 2000 uploads and downloads on the desktop, the converted GeoTIFF must fit within 512 MiB.
The private conversion workspace (source file, output and GDAL scratch files together) is monitored
every 50 ms against a budget of the input file's byte length plus three times that output limit
(1.5 GiB). Conversion stops when the workspace exceeds the budget, but files can grow between
checks: this is not a strict operating-system disk quota. Ordinary conversions of files opened
from disk do not use this workspace budget.

Conversion runs synchronously while the layer is added and can temporarily make the app
unresponsive. The original JPEG 2000 byte buffer is released once it has been staged on disk,
before GDAL runs or the GeoTIFF is read back. The converted GeoTIFF and decoded raster still
occupy memory together; the 512 MiB file limit is not a limit on total process memory.

A GeoTIFF inside a zip (research data often comes so) is not one of the zip's layers: without
`"layer"`, `layer.addData`, `layer.addUrl` and the other adding commands name the GeoTIFF members
(`.tif`, `.tiff`) in a notice, and in the error when the zip holds nothing else readable. `"layer"` ending in `.tif` or `.tiff`
(the member's path, or its file name when only one member has it) adds that member as a raster
layer; `"crs"`, `"x"`, `"y"`, `"wkt"`, `"encoding"` and `"delimiter"` given with it are not applied, and a notice says so. Only that member and its
`.aux.xml`, world file and `.prj` are inflated (the archive itself is read whole, and ZIP64 archives are refused; from a web
address whose server answers byte ranges, only the member and the files beside it named after it (`x.*`, its `.ovr` among them) are fetched, from a ZIP64 archive too). The project keeps the GeoTIFF as it is in the zip. With `"bbox"`, a GeoTIFF stored uncompressed in a zip at such an address gives a window, only its tiles fetched; a deflated one, or one with a world file, `.aux.xml`, `.ovr` or `.msk` beside it, is refused (leave out `"bbox"` to read it whole). The `.aux.xml` in the zip
(`x.tif.aux.xml`, else `x.aux.xml`: the first that reads is used, and a skipped one is named) applies as one beside a file does, its no-data
value, band names and classes, or the coordinate system or place it gives, for this session only, and a notice says so: they aren't kept when the project is saved and opened again. A scale and
offset apply as for a GeoTIFF by itself, and `"scaled": false` keeps the stored values. A world file in the zip (`x.tfw`, `x.tifw` (`x.tiffw` for a `.tiff`) or `x.wld`, in any case) places a GeoTIFF without coordinates of its own
in the system of the `x.prj` beside it, as one beside a file does, for this session only, and a notice says so; a GeoTIFF with
its own coordinates keeps them, and a notice says when the world file places it differently. A `.ovr` in the zip is named in a
notice and not read: an external `.tif.ovr` isn't read for a GeoTIFF by itself either. On the desktop, `layer.addData` of a zip's path reads the member in the background;
`layer.addUrl`, `layer.addDownload` and uploads read it as the command runs. Add Data's file list and dropping a zip can't pick a member yet: they add the zip's layers and name its GeoTIFFs.

The raster tables of a GeoPackage inside a zip aren't added either: its feature and attribute tables
are, and a notice counts and names the rasters. Unzip it and add the
GeoPackage by itself on the desktop, as the web app doesn't read raster tables.

A tiled GeoTIFF (a cloud-optimised one) is read in place rather than downloaded: its header
first, then, by HTTP range requests, only the parts the map needs. It is a raster layer like a
GeoTIFF file, saved by its address: the Symbology pane, the raster commands (`raster.symbology`,
`raster.bands`, `raster.stretch`, `raster.dra`, `raster.enhance`, `raster.mask`…), its legend,
identify and the raster tools work on it as on a file's. The layer holds an overview of the image
(every band, about two million values), from which its statistics, histograms and tools read, as a
file too large to hold whole is opened from an overview; zoomed in past it, the map reads the part
in view at the resolution it needs as it draws, and draws it with the layer's style and the
overview's statistics, so the image looks the same at every zoom. Identify reads the original,
full-resolution pixel of every band, even where the overview has no data. Its pop-up says it is
reading until the values arrive, and reports no-data or a failed read without substituting overview
values. Values rounded to 32-bit floats are labelled. Spectral point picks also read full-resolution
values, with a reading state and Cancel in the profile pane. Spectral zones and surface elevation
still use the held overview and give a notice when they do. Until a part's tiles arrive, the
level zoomed from stands in for them. A turned layer (Rotation in the Symbology pane) is drawn from
the overview it holds: zoomed in past it, the map says so and an export refuses it. The Source tab
of its properties says the image's full size and that it is read in place. The desktop app adds the
layer at once and reads its overview as the map draws (the Source tab says so until it is in), so a
slow host doesn't hold the window; the command line and Python wait for it, up to two
minutes, so a command's result is complete. A saved S3 connection chosen for such layers (Choose
S3 connection…) counts them as still being read until their overview is in, apart from what it
opened. A file whose smallest image is too large to hold as the overview (a large image saved
without overviews) is refused where the session waits for it (the command line, Python); the desktop
app and the browser add the layer, which says why it can't be read. GDAL's COG driver or `gdaladdo`
makes the overviews. A tile a sparse file leaves out holds its no-data value, or 0 where it gives none, as GDAL reads it. A tile, the file's header or the
overview a layer holds, that fails to arrive is asked for again a minute later, or when its server
says to in a `Retry-After` header (with a 429 or 503 answer, within the hour); the map draws again
then. On the desktop, the command line and in Python, a part of the file whose connection the server
drops before it is in is first asked for again, up to four times over about four seconds; if a
COG's header still drops, adding the layer again asks for it at once (this is for COGs only: a
PMTiles header, a tile or an overview waits the minute). An overview that fails again waits
twice as long each time, up to an hour. On the command line and in Python, which don't draw, the
next command run once the wait is over reads a failed overview again, waiting for it as the
project did.
Exporting the layer (Raster to PMTiles) waits for its tiles on the desktop, up to two minutes,
and isn't written without them; the web app can't wait, so an export whose tiles aren't all in
says so and asks for the rest: export again once they are in (a large archive may take a few
tries).

A raster added from a file opens as an RGB composite when it has at least three data bands
and uses a default stretch or RGB style. An explicit style, a palette or a default unique-values
style takes precedence. RustGIS uses RGB colour interpretations or literal band names (Red,
Green, Blue), including metadata in a GeoTIFF or its `.aux.xml` sidecar. For each unidentified
channel it uses the standard band position of an RGB-photometric TIFF if available, then looks
for the nearest central wavelength in that channel's visible range. RustGIS fills any remaining
channels from the available data bands. The composite uses the default raster stretch and
resampling settings. With the built-in stretch preference, an RGB-photometric UInt8 raster using bands 1, 2
and 3 displays its stored channel values without percent clipping. A different default stretch
applies to that composite too. The standard band order of an RGB-photometric TIFF is a declared
interpretation. When RustGIS fills one or more channels from the available bands, it reports
[`assumed.band-colours`](loss-codes.md#assumed.band-colours) for a raster that has some colour metadata
or four or more bands in total, including alpha. A raster with exactly three bands and no
colour information uses conventional RGB order without a notice.
Band numbers in names such as B4 do not identify a colour. When Add Data adds a raster from a file,
its `rgb` result lists the one-based red, green and blue band numbers, or is null when there is no
RGB mapping yet.
Zarr variables keep their existing default renderer, typically a grey stretch of the first band
for variables with four or more bands.

A palette image uses its colour table, and a greyscale image with fewer than three data bands
stretches its first band. An alpha band supplies transparency. For greyscale with 0 as white
(MinIsWhite), the grey stretch is reversed. Identify, tools and exports give the stored values.
A palette image without its colour table is drawn in grey, and says so. You can change the
band combination in the Symbology pane.

Planar files (bands stored apart), 8- to 64-bit integer and floating-point data,
signed-byte data and bottom-up images work too. A tile may take up to 32 MiB once read, each value
as 4 bytes (8 for 64-bit data): a 512-pixel tile holds up to 32 bands stored together (16 of 64-bit
data), and each tile up to 16 MiB as stored. A file with larger tiles is refused, saying so. Written
with smaller tiles it opens; storing its bands apart helps only when one band's tile then fits both
limits. A dated series of GeoTIFFs (an address with date placeholders), a data cube's files and
AlphaEarth's embeddings are tile layers that follow the time slider or dequantise their values; see
[Satellite embeddings](web-data.md#satellite-embeddings).
A GeoTIFF in strips, a rotated image or an unsupported tiled image downloads whole, as does a
GeoTIFF added with `"whole": true` (for raster tools that need every pixel at full resolution).
The web app needs the server to allow range requests (CORS with the `Range` header).

On the desktop, the command line and in the web app, `"bbox"` reads just an area of a
cloud-optimised GeoTIFF as a raster layer, for files too large to download whole (a national
land-cover map, a 1° elevation tile), without a STAC catalogue:

```json
{"url": "https://…/mapbiomas_brazil_2024.tif", "bbox": [-42.971, -5.587, -42.599, -4.786], "name": "MapBiomas 2024"}
```

- The box is `[west, south, east, north]` in degrees, or `"view"` (refused when the view reaches
  past 180°). It is turned into the file's coordinate system and snapped outwards onto its pixels,
  within the file; the raster stays in the file's coordinate system.
- Only the tiles the window crosses are read, at full resolution. `"cellSize"` reads the coarsest
  overview whose cells are no larger, in the file's units (metres for a longitude/latitude file, a
  degree taken as 111.32 km); one finer than the full image's cells reads the full image, with a
  notice. Without it the window takes no overview's values. Reading the header reads nothing
  more: a GeoTIFF read in place as a raster layer takes its stretch from the overview it holds,
  and a tile layer (a dated series, a data cube's file) reads a few tiles of its coarsest
  overview for its stretch when a tile first needs it.
- A window holds 64 million values at most, all bands together (256 MB), and 4,096 of the file's
  tiles a band. A window over the first limit is refused, naming the cell size that fits when an
  overview does, or asking for a smaller box; one over the second asks for a coarser level or a
  smaller box. The tiles a window crosses are held decoded while it is read, so a window whose
  tiles would take more than the read may hold (what the computer can spare, from 1 GiB to
  16 GiB, on the desktop; 256 MiB in the web app), such as a narrow strip across very large tiles,
  is refused once the file's header is read, before any of its tiles are asked for, asking for a
  smaller box or a larger `"cellSize"`. The header and then each band's tiles are waited for up
  to two minutes each. No band is started after five minutes in all, the header's read counted
  (the last one started may take two minutes more): past that the window is given up, saying how
  many bands were read.
  A read of more than 1 MiB (a large tile) is no longer cut at the 30 seconds of a map tile, but the
  transfer and the waits above still apply; a server that sends nothing is given up on after seven
  minutes.
  A window reads 256 bands at most. A window near the limit takes several hundred MB of memory
  while it is read and kept.
- The Add Data From URL dialog has no box to fill in, so a window is asked for by a command. On
  the command line and in Python, `layer.addUrl` waits for it and answers what was added. In the
  desktop app, `ui.addUrl` with `"bbox"`, and `layer.addUrl` with it from a plugin's command or
  from a script or model run there, read it off the frame: the map stays in use, and the layer is
  added when the read lands (a plugin's command then runs again with what adding it answered; a
  script or model is answered `"pending"` and goes on, as with a whole file it downloads). These
  are read one at a time, with 16 under way at most, and the next starts once the app has taken
  the last. If another project is opened meanwhile, one still waiting isn't read, and one being
  read is stopped and isn't added; Cancel in the status bar stops one too. Each is said in a
  notice.
  In the web app every window of a cloud-optimised GeoTIFF (`layer.addUrl` with `"bbox"`) is read
  this way, from a script or a plugin's command alike, with callbacks on the page's later turns
  instead of a thread, under the same limits and with the same notices; the rows of a GRIB
  record's box (`"bytes"` with `"bbox"`) are still read on the desktop and the command line only.
  There the waits above don't apply (the browser's own request limits do, and a request that
  sends nothing for 30 seconds is given up), and windows are read one at a time, as on the
  desktop: the others wait their turn in the status bar, where each can be cancelled. Cancel in the status
  bar, or another project opened, asks for no more of its tiles and starts no next batch of bands;
  tiles already asked for may still be fetched and decoded.
- The file's no-data, colour table (a palette file draws in its colours) and band names come
  with it, and class names given as `CLASS_<value>` items in GDAL's metadata tag, as the MapBiomas
  files on Source Cooperative give theirs. These come from the file's own tags: an `.aux.xml`
  sidecar beside the address isn't read, so a no-data value set only there (as `gdal_edit` may
  set it) doesn't apply; give the file one, or a local copy with its sidecar.
- The window is kept in the project as a GeoTIFF, with its colour table and class names, not
  read again from the address. A window of several bands that aren't colour (or grey and alpha)
  keeps only its first band once the project is reopened, with a notice. Files stored bottom up
  aren't read this way yet. An address that names another kind of file (`.geojson`, `.fgb`) is refused
  with `"bbox"` before anything is read; `"cog": true` takes a GeoTIFF by another name. A
  window is a raster layer that the time slider doesn't step through, so `"cube": true` is
  refused with it.

A GeoParquet or FlatGeobuf file by its address is read in place too, a view at a time, however
large: the layer is streamed like a large local file, and the view's features are fetched in the
background by HTTP range requests and drawn as they land. A FlatGeobuf's header and packed R-tree
index are read first (a level of the tree per round of requests), then only the features in the
view. A GeoParquet's footer is read first, then the row groups the view meets, by the bounding box
their geometry column's statistics give (GeoParquet 2.0) or by their bounding box covering column
(`bbox`) and its statistics: the covering of groups on the view's edge, then the geometry and
attribute columns of the rows taken. A view holding more than a read takes (60,000
features on the desktop, 30,000 in the web app) shows an evenly spread sample of it, in patches;
zoom in for more detail. The project keeps the address and reads it the same way when it opens.
A FlatGeobuf without an
index, a GeoParquet with neither a covering column nor a box in each row group's statistics, or a server that doesn't answer range requests
means the file is downloaded whole instead, as is any file added
with `"whole": true`. A download of more than 100,000 features is then read in place from the
downloaded copy like a large local file, so `"whole"` saves the range requests, not memory.
`info.project` gives such a layer's `features` as the source's total (null when the source doesn't
say, as for a FlatGeobuf whose header says 0; an estimate for a large PostGIS table) and `loaded` as
the features held now. With a definition query, `shown` counts the loaded features it lets through
(`"shownOf": "loaded"`), not the file's. Load All Features and the geoprocessing tools fetch the whole
file on the desktop, while in the web app they need the file downloaded first.

On desktop, `layer.addUrl` waits for downloads, up to a minute; the From URL… dialog (`ui.addUrl`)
and a plugin's `layer.addUrl` work in the background. In the web app the same dialog handles asynchronous downloads.
`layer.addUrl` can add PMTiles archives and GeoTIFFs read in place directly, but an ordinary
download returns `{"pending": true, "url": "…"}` and is added later by the app. To open a remote
GeoParquet or FlatGeobuf whose header hasn't been fetched yet, use the From URL… dialog or a
`?data=` link.

## Map and feature services

**Home › Add › Add Data › From Service…** connects to a service by its address, lists what it offers from
its capabilities. For OGC API feature collections, enter a group name (initially **My OGC Layer**)
and choose **Import All**. The group expands into ordinary point, line and polygon layers with
the same legends, styling and attribute tables as file imports. A collection already imported
shows **On the map** in the listing; its layer is removed or refreshed from the group in the
Layers pane. Other offerings have individual **Add** buttons (`service.layers` and `service.add`
from scripts, the command line and MCP).
A layer already on the active map shows **Remove** instead: the row removes it with
`layer.remove` (`map.removeTiles` for a tile layer), so the removal is undone like any other edit.
A layer is known by the address it was added from (a tile layer's template), never by its title,
so one of yours or of another service with the same name is left alone. The same service added
under another key counts as the same layer, and so does a project reopened from disk, whose saved
address carries no keys: the row shows **Remove** rather than an **Add** that would duplicate it.
A layer saved by an older version, which kept the file name it was downloaded under rather than
the service's address, shows **Add**; RustGIS won't guess by name. A service's downloaded layers
are grouped under the service's host in the Layers pane's **Data Source** view, and **Copy Path**
gives that address without its keys or tokens.

**Mask**, shown when the service lists a layer added as map tiles (a WMS, WMTS, OGC API map tiles
or map service layer), picks one of the map's polygon layers: such a layer is then added drawn only
inside its shapes (`service.add` with `"mask"`), and another layer (features, a coverage, a style
or vector tiles) is refused until **No mask** is picked again, as is **Import All**. Another
service starts with **No mask**.

Adding a layer or importing a group leaves the view where it is: only the first content added to an
empty map (beyond its basemap) is framed. A map holds content once it has a layer (hidden or not), a
tile overlay, or a cloud-optimised GeoTIFF, PMTiles or MBTiles tile layer (hidden, or drawn as a
basemap, included). A plain basemap does not count, and neither does a map style a service offers:
it draws as a basemap, under the layers.

A PMTiles or MBTiles archive added as a file is the exception: it is framed on its bounds whatever
the map holds, unless it covers the whole world. Features asked for over an area keep the view, or
go to the box given. Layer files (`.rgislyr`) retain the current view even on an empty map.
STAC searches frame their result footprints, in the browser and the commands, so the searched
area is visible. Adding administrative boundaries follows the ordinary first-content rule.
If several archives or styles request a view while their metadata loads, the latest request
supersedes earlier pending requests. Panning or navigating elsewhere cancels pending framing.
MBTiles metadata normally loads in the background. A read still pending after 30 seconds, or
a worker pool saturated by stalled storage, reports an error; retry once the storage responds.

An OGC API landing page works directly: RustGIS follows its advertised
JSON collections link, so you don't need to append `/collections`. If the landing page also
offers map tiles, they remain listed alongside the collections. A failed collections request
leaves any available map layers usable and shows the error.

When a service can't be reached or refuses the request, the dialog says what happened in plain
words and what to try next: a sign-in or token it needs (401), access refused (403), nothing at
that address (404), too many requests (429), a problem on the server (5xx), or a server that
couldn't be reached or took too long. When a firewall in front of the server (Cloudflare,
Akamai, Imperva, Sucuri or AWS WAF) blocked or challenged RustGIS itself, told by its own block
page or a header it sends only then, it says so: only the service's administrator can let
RustGIS through. A firewall that only passed on the service's own refusal (a private service
wanting a token) isn't blamed for it. **Details**, folded below, lists
what the server said for an expert or the administrator: the address (without keys or tokens),
the status, the server, the firewall and the request's id, the `User-Agent` RustGIS sent, and
the title or first words of the server's answer (as text). **Copy details** copies them to send.
In the web app the browser hides most of a refused answer, so it tells the status only.

Right-click the group and choose **Refresh** to rediscover its collections and update them all,
including newly added or removed collections. Right-click a child and choose **Refresh** to
update only that collection. Existing children keep their names, styles and visibility (a changed
geometry type gets a suitable default symbol); selections are cleared because row positions can
change. Refresh replaces local feature edits with the service's data. Failed imports or refreshes
leave the map intact; a successful operation is one undo step. Groups and their source connections
are saved in the project. Group downloads are limited to 2000 collections and 64 MB in total and
use the existing per-collection feature limits.

Scripts use `service.import {"url":"…","name":"My OGC Layer"}` and
`service.refresh {"group":id}` or `service.refresh {"layer":id}`. The browser uses
`service.groupPlan` to discover the requests, then supplies `text`, `documents`, and
`responses: [{"url":"…","text":"GeoJSON"}]` to import or refresh without blocking network calls.

| Service | What it lists | How a layer is added |
| --- | --- | --- |
| WMS 1.1.1 / 1.3.0 | Named layers offered in Web Mercator or in a coordinate system RustGIS can transform (an EPSG code, CRS:84) | A layer of GetMap images (PNG when the service offers it, else JPEG): one picture of the view, or tiles; see [One picture of the view, or tiles](#one-picture-of-the-view-or-tiles) and [Services in other coordinate systems](#services-in-other-coordinate-systems) |
| WMTS | Layers whose tile matrix set is Web Mercator's pyramid, or a tile matrix set in a coordinate system RustGIS can transform | A tile layer from the tile template (or KVP GetTile) |
| WFS 1.1 / 2.0 | Feature types | Their features downloaded as GeoJSON, following next links. Without a next link, WFS 1.x reads only the first response (requested limit: 50,000) and gives an incomplete-read notice when the server's reported `totalFeatures` exceeds the features read or, without a total, when the requested limit is reached. A server may cap this response below the requested limit. WFS 2.0 verifies the hits total and uses offset requests when needed, up to 100,000 features or more on a computer with more memory; unknown totals, repeated offset pages, repeated feature ids across offset pages (ignored, and counted), possible overlap between pages of rows without ids, and interrupted reads produce a notice. If the first offset is rejected with HTTP 400 and the schema identifies one candidate sort field, WFS 2.0 retries from the start in that order. It keeps the original rows unless the first sorted page has usable boundary values and at least as many distinct features. The read stops with a notice if a boundary value is missing or unusable, or if a sort value spans two pages. A `sortBy` parameter in the service address is carried into each feature type's requests, KVP `GetFeature` next links and offset pages; if the server refuses it on the first request for a feature type, RustGIS drops it for that layer, carries on without it, and notes that the address's sort wasn't applied (if refused after rows are already read, those rows are kept and the read stops with a notice). When unsorted WFS 2.0 offset pages repeat feature ids and end short of the reported total, RustGIS checks the feature type's schema and makes one ordered second pass from the start to fetch any missing ids, keeping the rows already read and noting why if any are still missing |
| OGC API Features | Collections | Their items downloaded as GeoJSON, following the service's `next` pages up to 100,000 features, or more on a computer with more memory (see Environments in the analysis guide; a command such as `service.add` waits a minute at most) |
| OGC API Tiles | Collections' map and vector tiles; a landing page's dataset map tiles | A tile layer in WebMercatorQuad, from the tile template the tileset advertises (its `item` link; `…/tiles/WebMercatorQuad/{z}/{y}/{x}`, the usual path, when that can't be read), keeping the tiles link's query (a token), map tiles in the server's image format, vector tiles drawn layer by layer in colours of their own |
| WCS 1.0 / 2.0 (a 1.1 service is asked in 1.0) | Coverages, with their bounds | A raster: GetCoverage of the map's view within the coverage's bounds (or its whole extent: `"bbox": "full"`), as a GeoTIFF in the coverage's own projected system when RustGIS reads it, else in EPSG:4326, at most 2048 pixels on a side |
| ArcGIS REST | FeatureServer and MapServer layers; a MapServer's map; an ImageServer; a VectorTileServer | Layers queried as GeoJSON, or in protocol buffers (`f=pbf`, smaller and quicker to read) when the layer's description lists them and names its record limit (the description read first, or given up on after 15 seconds; a first protocol buffer page that can't be fetched or read has the layer read in GeoJSON, with a notice saying why), page by page past the server's record limit (`resultOffset`) up to 100,000 features or more on a computer with more memory (in protocol buffers, also no more than a quarter of the computer's memory once read, from 512 MB, the web app's limit, up to 3 GB; a later page past it ends the read with a notice, and the first page is always kept, within the reader's own limits for a page) (a command such as `service.add` waits a minute at most for the features), where the layer supports paging (ArcGIS Server 10.3 and later; otherwise up to the record limit); with the layer's heights and measures, which are asked for unless the query says `returnZ=false` or `returnM=false` (services leave measures out of GeoJSON, so a layer with measures that is read in it says they are dropped); a layer comes in drawn as its description's `drawingInfo` says when its renderer is a simple one (fill, line and marker symbols, dashes), by the unique values of one field (as Unique Values, with the service's labels and its default symbol for the rest) or by class breaks (as Graduated Colors with the service's bounds and labels), others keeping RustGIS's symbol with a notice; its symbol sizes, line widths and dashes are converted from ArcGIS's points of 1/72 inch to RustGIS's of [1/96 inch](cartography.md#sizes-and-units), so they draw as large as in ArcGIS (dashes are measured in line widths, and a line narrower than 1 point once converted has a 1-point line's dashes, as wide as before the conversion), before they are held to RustGIS's largest marker and widest line, and what is drawn otherwise is said as an [`approximated.service-style`](loss-codes.md#approximated.service-style) loss; a picture marker draws its image at its width, its height following the image's own proportion (without a width, its height is taken as its width, with a notice), and one whose image isn't in its description, or isn't a PNG, JPEG or SVG of at most 2 MiB of base64 that RustGIS can draw (a PNG or JPEG of at most 2048 × 2048 pixels by area, an SVG as [image markers](cartography.md#symbology) take one; within the pixels and memory of marker images it decodes until it restarts), is a circle, grey or, among classes, in a ramp's colours, with a notice; and with its transparency whatever its renderer (a description that can't be read, or a query asking for its own `resultOffset` or `resultRecordCount`, which skips it, keeps RustGIS's symbol with a notice saying why); a map as its tile cache when it is Web Mercator's pyramid, else exported images; an ImageServer as exported images; a VectorTileServer as its MapLibre style |

A long list stops at its first 2,000 layers, and a note says how many the service has. An OGC
API service stops at its first 2,000 collections instead, and each can make up to three layers
(features, map tiles and vector tiles), so its list can be longer. Which ones come first is up to the service, and some change their order between
answers. `service.add` still takes any of them by name, up to 100,000 in one document, fewer
when the document's request addresses (an OGC API's, its own; a WMS's GetMap, GetFeatureInfo
and legend addresses together), which each layer's repeat, are very long: at least 2,000 up to
about 32 KB, and fewer than are listed past that, at least one, with a note. A list also stops
early, with a note, once its layers' document addresses (each layer's `source_url`) reach
64 MiB: 2,000 layers each repeating an address over 32 KB, or the more layers of an OGC API's
list each repeating a somewhat shorter one. An ArcGIS service or directory is an exception: it is read up to
2,000 layers, folders and services, and lists all it reads.
A dynamic MapServer offers each of those layers twice, as features and as a
map, so its list can be twice as long. A note says how many are left out past either limit.

When a list stops short of the layers read, Add From Service's filter searches every layer
read, not only those listed: once typing pauses, the documents it already has are read again
for the layers whose title or name contains each word (`service.layers` with `"filter"`), and
the first 2,000 matches are listed, with how many match and a note when more match. Layers past
the read limits above, and an ArcGIS service's past its first 2,000, aren't read, so the filter
doesn't find them either.

A WMS or WMTS layer's tiles are asked for down to the detail its service gives, and stretched
only past it: a WMTS layer's over the zooms of its tile matrix set (or those its
`TileMatrixSetLimits` name; swisstopo's SWISSIMAGE goes to zoom 20), a WMS layer's between the
scales it is drawn at (WMS 1.3.0's `MinScaleDenominator` and `MaxScaleDenominator`, 1.1.1's
`ScaleHint`, its parent's when it gives none), else down to zoom 22 (about 4 cm a pixel at the
equator), since a WMS draws at any scale. `service.layers` lists these zooms, `minZoom` and
`maxZoom`, for each WMS and WMTS layer.

The type is guessed from the address (`?SERVICE=`, `/wmts`, `/wfs`, `/wcs`, `/collections`, `/rest/services`…) or
chosen (select **OGC API Features and Tiles** when a landing page's address doesn't identify
its type). A WebMercatorQuad tileset is found by its
tile matrix set, whatever the server calls it. A service that asks for a token says so. In the web app the server must allow requests
from web pages (CORS).

For an address ending in a layer id, such as `…/NFHL/MapServer/21`, list the service root
(`…/NFHL/MapServer`) with `service.layers`, then pass `"layer":"21"` to `service.add`
with that same root. Both MapServer and FeatureServer services can offer feature layers.

When an ArcGIS feature page fails with a server error, a timeout or a reset connection, RustGIS
retries that offset with half as many features, down to one feature per page. A page of more than
one feature has 10 seconds to arrive; one that takes longer counts as a timeout and is retried the
same way. Subsequent pages keep the smaller size for the rest of the read, never growing back, so
a slow server is read in more, smaller requests. A notice counts the requests retried with smaller
pages. Persistent failures identify the layer and offset; features already received are kept with
an incomplete-read notice. When the pages fail from the layer's very first feature, the query is
read as it is (as many features as the server sends at once), with a notice saying why the pages
failed and how many smaller pages were tried. The feature, byte, memory and overall wait limits
still apply, and Cancel stops the read.

A coverage is read once, for the view when it was added (its DescribeCoverage first, for its axes,
format and bounds; `service.coverage` gives the GetCoverage address alone). Moving the map doesn't
ask for it again: add it again for another area. A coverage whose own system is a projected
system RustGIS reads is asked for in it: the area's box there, within the coverage's envelope,
and no conversion by the server, so it is resampled once, by the map. Its own system is WCS 2.0's
envelope's, whose axis labels are needed (`E N` or `N E` say the order; otherwise EPSG's order of
the system's axes does, as `X` and `Y` mean either), or WCS 1.0's native CRS with an envelope of
the spatial domain in it, when the server lists it among the systems it takes in requests and
answers (or lists none). Its longitude/latitude bounds then come from that envelope, so
`"bbox": "full"` works for it too; a coverage across the antimeridian has none, and the view is
asked for unclipped. Otherwise (a geographic system, or one RustGIS doesn't read)
the server reprojects it to EPSG:4326 (WCS 2.0 through its CRS extension); one that can't answers
with an error, which is shown. The request names the system it asks in (WCS 2.0's `OUTPUTCRS`,
WCS 1.0's `CRS`). A GeoTIFF answer that doesn't name its system is read in that one, with a
notice, unless its coordinates are degrees or it declares a geographic model: then it is read as
longitude/latitude, with a notice. Without a system asked for, one whose coordinates aren't
degrees and that declares no geographic model is refused.

A feature type whose own system (its default one) is a projected system RustGIS reads is asked
for in it, as `EPSG:<code>`, and the layer is held in it, without a conversion by the server or
RustGIS. A server that refuses it (an error, or an exception report where features were
expected) is asked once more in `EPSG:4326`, as before, and a notice says so. Likewise an
ArcGIS layer is asked for in its service's coordinate system (`outSR`, by its
EPSG code: 3857 for 102100). Positions within degrees' range are read as longitude/latitude (a
server that didn't convert), whatever the answer names. Others are checked against the layer's
longitude/latitude bounds (from the capabilities, or an ArcGIS service's full extent),
converted to that system: positions written north first are turned round, and an answer that
names no system is read in the one asked for. A notice says when a system is assumed: an answer
naming no system whose positions can't be checked against the bounds (there are no bounds, or
the positions fit neither way), one naming a system RustGIS doesn't read, one naming
longitude/latitude or the asked system against what its positions show, and one naming none
whose positions are in degrees (a server that didn't convert). A protocol-buffer page naming no
system is held in the system asked for (in longitude/latitude when its positions are in
degrees), and that is said too. Otherwise (a geographic
system, or one RustGIS can't ask a server for: a code it doesn't read, an `ESRI:` code, a
service's WKT without a code; the listing says which) the request is the one below.

A feature type is otherwise asked for in CRS84 when it offers it, else in `EPSG:4326`. Every
server tried answered those requests longitude first, but a server may answer latitude first
(deegree does when asked in the URN form, `urn:ogc:def:crs:EPSG::4326`). The `crs` a GeoJSON answer names
doesn't tell the order (GeoServer names its longitude-first answers `urn:ogc:def:crs:EPSG::4326`),
so the features' positions are turned round only when they miss the layer's longitude/latitude
bounds from the capabilities and fit them turned (give or take a tenth of the bounds' size, or
half a degree). An OGC API collection's extent counts as such bounds only in CRS84, the
standard's default. A layer listed without bounds, or whose features fit both ways, is read as it
comes.

A WFS, OGC API Features or ArcGIS feature layer comes whole, as in other GIS programs. A large
one (a country's municipalities, hundreds of megabytes) can be asked for over an area instead:
tick **Only the map's area** in the dialog, or give `service.add` a `"bbox"`
(`[west, south, east, north]` in longitude/latitude, or `"view"`). The service then sends only
the features that cross the area, whole, not clipped. `service.add` then zooms to the box given
(not to the whole layer's bounds), and leaves the view as it is for `"view"`. The box is asked in
each service's own terms:

- **WFS 1.1 and 2.0:** `BBOX`, in CRS84 when the features are asked for in it, else in
  `urn:ogc:def:crs:EPSG::4326`, latitude first as that name fixes.
- **OGC API Features:** `bbox`, longitude first; the `next` pages keep it.
- **ArcGIS:** an envelope in EPSG:4326 the features intersect; the pages past the record limit
  keep it.

For an ArcGIS feature layer, `service.add` also accepts a SQL `"where"` clause in the service's
field names. It is sent as one query value, combined with `"bbox"` when given, and kept by every
page, including retries. Without it the query stays `1=1` (the whole layer). A clause rejected
by the server gives an error; it is never retried without the filter. Other service types do not
accept this parameter.

```sh
rustgis-cli run --cmd 'service.add={"url":"https://hazards.fema.gov/arcgis/rest/services/public/NFHL/MapServer","layer":"28","where":"DFIRM_ID=\u002747157C\u0027"}'
```

A WFS 1.0 service reads its box in the feature type's own coordinate system, so it is asked for
the whole layer, as is an area across the antimeridian; a note says so. When a whole layer takes
longer than `service.add` waits (a minute for its features), the layer isn't added, even when
some of its pages were read: the error says how many features were, when any were, and suggests
`"bbox"` when none was given and, for an ArcGIS feature layer asked for without a `"where"`
clause, `"where"`:

```sh
rustgis-cli run --cmd 'service.add={"url":"https://geoservicos.ibge.gov.br/geoserver/wfs","layer":"CGMAT:qg_2024_030_munic","bbox":[-45.99,-10.93,-40.37,-2.74]}'
```

That includes a WFS whose request for its total, which checks that no server cap cut its
features, is the one the minute cuts short.

A page, or a layer's description, that a busy server refuses (429 or 503) with a `Retry-After` of
30 seconds or less is asked for once more after that wait, which counts toward the minute (an
ArcGIS description, read before the features, has a minute of its own). A page refused again, or
with a longer wait, leaves the layer with the features read before it, and a notice says so. So
does a minute that runs out after such a wait.

The layer holds the features of the area it was added for: moving the map doesn't ask for more.

For callers that fetch documents themselves (including the web app), `service.layers` accepts
`text` for the initial document and `documents: [{"url": "…", "text": "…"}]` for subsequent
responses (at most 31 additional documents). It returns `next` while another discovery document is needed; supplied documents
never cause a blocking capabilities fetch. Each listed layer includes `source_url`; pass it
and the same documents to `service.add` to distinguish layers with the same name. Discovery
follows at most 32 documents and rejects loops and disallowed addresses. Collection lists
aren't paged. On the desktop, feature downloads follow their `next` pages (see the table above).

An OGC API landing page without collections can advertise dataset tilesets and a style
catalogue. Dataset discovery reads at most 64 MiB of linked metadata. RustGIS reads the
advertised Web Mercator tilesets, offering map tiles and vector
tiles with named layer metadata. It checks at most 16 MapLibre styles, matching every source
against the advertised tiles before listing a style. Other projections, missing vector layer
names and offers left out by the discovery bounds are reported in the service notes.

### One picture of the view, or tiles

A WMS layer and an ArcGIS map or image service's export draw their pictures on request, for any
area and size. Added from **Add Service**, the Library or the National Map (its drawn maps; its
imagery stays in tiles), such a layer is asked for **one picture of the view**: the service lays
out its symbols and labels over the whole view, so none is cut at a tile edge, and it is asked
once a view instead of for every tile (#1162). So is one added by its address (`map.addTiles`
with a GetMap or export address that has its size: `WIDTH` and `HEIGHT`, or `size`), unless
it's given `"singleImage": false` or a `"tileSize"`.

- The picture reaches past the view, its middle on a grid, so small pans and zooms (most of a
  quarter of a level) ask for nothing new; while the next picture loads, the last one stays in
  place.
- On a high-density (HiDPI) screen it is asked for in the screen's own pixels, up to about twice
  the map's logical pixels (its detail rounded a little finer, as for any picture), as tiles are
  (see [Sharp tiles on HiDPI displays](#sharp-tiles-on-hidpi-displays)). A WMS picture then says
  the resolution it is for, unless its address names one: `DPI` (QGIS Server, from 96) and
  `FORMAT_OPTIONS=dpi:` (GeoServer, from the OGC standard pixel's 90.7), so those servers keep
  their symbols and text at their size. A service that reads neither draws them smaller. A picture
  that fails is asked again, in turn: without them; at most 2048 pixels a side, with them; then at
  a standard screen's detail. A layer whose picture the server refuses with them (a 4xx answer
  other than 408 or 429, or a document that isn't a picture, such as a WMS exception) and draws
  without them is asked without them for five minutes; a server error, a timeout, a lost
  connection or an empty answer doesn't count. One whose HiDPI picture the server refuses so and
  whose standard one draws is asked at a standard screen's detail for five minutes, while its
  HiDPI pictures would be at least as wide and as tall. The picture is at most 4096 pixels a side
  (2048 for five minutes after a larger picture of the layer fails, other than with an empty
  answer), coarser for a view larger than that. A picture the service fails to draw leaves the
  layer drawn in tiles there.
- Nothing is asked for zoomed out past the layer's scale range or outside its bounds, and closer
  in than its finest zoom its picture there is stretched, as its tiles are.
- It is drawn so on a flat map, north up or turned, in Web Mercator or in a projection with an
  EPSG code. The picture is asked for in the map's own system when the service offers it (a
  map service's export takes any: the service projects it); otherwise in one it does offer
  (Web Mercator, or the WMS layer's [own system](#services-in-other-coordinate-systems)), and
  warped into place piece by piece. On the globe, a tilted map, a projection without an EPSG
  code (the presets), or a Web Mercator or longitude/latitude picture across or near the
  antimeridian (a little larger than the view, it would cross it; tiles wrap), the layer is
  drawn in tiles. Exports
  and layouts ask for their own picture.

Right-click the layer in the Layers pane, **Draw as**, to switch to **Tiles** and back to
**Single image** (`map.setTiles` with `"singleImage"`). A layer asked for in Web Mercator takes
tiles of 256, 512 or 1024 pixels (`"tileSize"`): larger tiles cut fewer labels and ask fewer times.
Tiles are fetched while the map moves, and kept for panning back. A layer in a project saved
before keeps its tiles until you switch it.

### Sharp tiles on HiDPI displays

On a high-density screen (a Retina or 4K display scaled 2x, a phone), raster tile layers (XYZ,
WMTS, WMS in tiles, raster archives, raster DEMs, and those in a system of their own) and pictures
of the view are fetched for the screen's own pixels, up to about twice the detail of its logical
pixels (#2390; a zoom or picture is rounded a little finer, as on a standard screen). On the Web
Mercator tile pyramid a 2x screen takes the next zoom's tiles; on a 5K or 6K screen, where those
would be too many for the view, it takes a zoom between that and the usual one whose tiles fit, if
any does, else the usual one (or the layer's coarsest zoom, where it has none coarser). A layer in
a system of its own (a WMTS matrix set) takes a matrix of its service's near that detail, or a
coarser one where the view would need too many of its tiles. Text and lines drawn into them come
out sharp, and smaller, as in QGIS. A screen at more than 2x (most phones), and a map export or
layout at a high resolution, still take tiles at twice the detail, not more: three times would ask
for nine times the tiles, with their text too small to read.

Only a WMS layer drawn as one picture says the resolution it is for (above); in tiles it doesn't,
and its symbols come out smaller.

**Settings › Map Tiles › Sharp Tiles on HiDPI Displays** (on by default; `ui.sharpTiles`) turns it
off: tiles and pictures are then fetched for the logical pixels and stretched, softer but with
their text at its usual size. Vector tiles are drawn for the screen's pixels either way. The
command line and Python have no such setting: their exports and layouts above one pixel a point
take sharp tiles. A tile layer exported as a GeoTIFF without a zoom takes about the zoom the view
shows at one pixel a point.

### Services in other coordinate systems

National and regional services often draw their maps in a coordinate system of their own
(Switzerland's LV95, EPSG:2056; Austria's EPSG:31287) and sometimes not in Web Mercator at all. A
WMS layer offered in any system with an EPSG code that RustGIS can transform (or in CRS:84), and a
WMTS layer whose tile matrix set is in one, is listed and added like any other (#769):

- **On a Web Mercator map**, a layer the service offers in Web Mercator is asked for in it, as
  before. Otherwise a WMS layer drawn as [one picture of the view](#one-picture-of-the-view-or-tiles)
  is asked for one picture in its own system, warped into place; drawn as tiles (and a WMTS
  layer), each of the map's tiles is made from what the service gives for its area in the
  layer's own system, warped into place on your computer: one GetMap image, or the tiles of the
  WMTS matrix nearest the map's detail (a coarser one where that would take more than 16 tiles;
  of a set of more than 40 matrices, its 20 coarsest and 20 finest are kept). A WMS layer is
  asked for in the projected system it lists first, else in CRS:84, else in another
  longitude/latitude system.
- **On a map in another projection** (**View › Projection**, `map.projection`) that the layer is
  offered in, a WMS layer is asked for in that system, as
  [one picture of the view](#one-picture-of-the-view-or-tiles) or, drawn as tiles, in tiles of its
  own 256 pixels a side, and drawn as the service draws it: nothing is warped, so its lines and labels stay sharp. A WMTS
  layer is drawn so on a map in its tile matrix set's system. Change the map's projection and the
  layer follows: in Web Mercator again, it is asked for in Web Mercator (or warped), and in a
  projection the layer isn't offered in, it is drawn warped as before. A WMS layer is drawn so in
  up to 64 of the systems it lists that RustGIS can transform (projected ones first, then
  CRS:84, then other longitude/latitude ones, each kind in the order listed), and warped in the
  rest. A tilted map draws every layer warped.
- **Identify** asks a WMS layer drawn in a system of its own (GetFeatureInfo) in that system.
- **Axis order.** A WMS 1.3.0 bounding box and a WMTS `TopLeftCorner` are in the order of the
  system's axes as EPSG defines them, as the standards ask: latitude first in EPSG:4326 and other
  longitude/latitude systems (not in CRS:84), north first in EPSG:3035 (LAEA Europe), the German
  Gauss-Krüger zones, SWEREF99 TM, Poland's CS92, Austria's Lambert and the ETRS89 "UTM (N-E)"
  codes (EPSG:3040 and its neighbours), east first in Web Mercator, the other UTM codes and LV95.
  RustGIS carries that order for the systems it knows (from the EPSG dataset); for a system newer
  than its table, the layer's own `BoundingBox` is read the way that holds the layer, and a WMTS
  corner the way its matrix covers the layer. A longitude/latitude WMTS corner, which services
  often write longitude first, is read longitude first when its first number can't be a
  latitude, or when its matrix read in EPSG's order misses the layer and read the other way
  doesn't; otherwise in EPSG's order.

A layer offered in no system RustGIS can transform (an `AUTO:` system, a planet's) is still left
out, and the dialog says how many were.

```sh
rustgis-cli run --cmd 'service.add={"url":"https://wmts.geo.admin.ch/EPSG/2056/1.0.0/WMTSCapabilities.xml","layer":"ch.swisstopo.pixelkarte-farbe"}' --cmd 'map.projection={"type":"EPSG:2056"}' --cmd 'map.goToXY={"lon":7.4474,"lat":46.948,"scale":20000}' --cmd 'share.exportMap={"path":"bern-lv95.png"}'
```

### Secured ArcGIS services

A secured ArcGIS service answers error 499, "Token Required". There are two ways in:

- **Sign in to ArcGIS** (in Add From Service, shown for ArcGIS addresses; `arcgis.signIn`) signs in
  to ArcGIS Online, an ArcGIS Online organization (`https://myorg.maps.arcgis.com`) or an ArcGIS
  Enterprise portal (`https://gis.example.org/portal`) on the portal's own page, with its single
  sign-on and multi-factor checks: RustGIS never sees the password. It uses OAuth 2.0 with PKCE.
  ArcGIS Online needs no setup: leave **Client ID** blank and RustGIS's own app is used. An
  Enterprise portal needs the client ID of an app registered on it (**Content › New item ›
  Developer credentials › OAuth 2.0 credentials**) whose redirect URLs list RustGIS's callback:
  `http://127.0.0.1:7290/arcgis/callback` for the desktop app and the command line (give
  `"port"` to `arcgis.signIn` for another port, and register that address instead), and
  `oauth-callback.html` next to the web app's page for the browser (for example
  `https://web.rustgis.app/oauth-callback.html`), where the sign-in opens in a pop-up window.
  ArcGIS accepts only an address the app registers, port and path included. The portal and
  client ID are remembered; the session is not.
- **A token with the address**: a service address given with `?token=…` (from the portal, or
  `arcgis.token` with `"url"` and `"token"`) keeps the token for that ArcGIS Server and takes it
  out of the address the layer keeps.
  If you instead choose **Move token to a saved connection**, the
  [connection's login](data.md#web-service-logins) supplies it, not the portal session.

A token is sent (in the `X-Esri-Authorization` header; in the browser, as the request's `token`
parameter, since ArcGIS's query endpoints refuse the header from web pages) only where its session
reaches: the portal
and, for ArcGIS Online, the organization's own hosted services (`services*.arcgis.com/<org id>/…`,
`tiles.arcgis.com/tiles/<org id>/…`), or, for ArcGIS Enterprise, the portal's host and its
federated servers; a token given with an address goes to that server alone. Its layers, tiles and
feature pages are then read with it. Tokens live in memory for the session, never in a project or
a connection, and a sign-in renews itself until the portal's session ends (two weeks at most).
**Sign out** (`arcgis.signOut`) forgets it (and, on the desktop, revokes it with the portal); `arcgis.status` lists
the sessions and, on the desktop, the tokens a portal didn't confirm revoking since RustGIS started
(`unconfirmed`), which may stay valid there until they expire.

**Google Earth Engine** signs in the same way, on Google's page, from a script on the desktop, the
command line or Python (not in the browser): `ee.signIn` with `"project"`, your Google Cloud project
registered for Earth Engine, and `"clientId"`, the client ID of a Desktop app OAuth client of that
project, whose loopback redirect (`http://127.0.0.1:7291/`) needs no registration. If Google answers
that the client secret is missing, add `"clientSecret"`, shown beside the client ID; it stays in
memory. It asks for read-only access to Earth Engine. The session lives in memory; `ee.status`
shows it and says when its access token has expired, and `ee.signOut` forgets it and revokes it at
Google. The sign-in waits for the browser while
RustGIS keeps running: a one-shot `rustgis-cli run --cmd 'ee.signIn={…}'` prints the sign-in address
and exits before the browser comes back, so sign in from the desktop app, Python, or an MCP session
(`rustgis-cli mcp`).

Scripts and the command line can sign in without a browser with a Google service account's key:
`ee.signIn` with `"project"` and `"serviceAccountKey"`, the path of the account's JSON key file
(Google Cloud console › IAM & Admin › Service Accounts › Keys), in place of `"clientId"`; the account
needs Earth Engine access in the project. RustGIS signs a request with the key and trades it at
Google's token endpoint for a read-only access token, renewed the same way. The session lives in memory, so a one-shot
`rustgis-cli run` holds it only for the commands chained after `ee.signIn` in the same run. The file is read again for each token and
never kept, shown or saved; a key whose `token_uri` isn't Google's token endpoint is refused.
`ee.status` shows the account's address and why the last renewal failed, if it did, and `ee.signOut` forgets the token without revoking it:
it stays valid at Google until it expires. Not in the browser.

Signed in, `ee.add` shows an image asset as a tile layer drawn by Earth Engine:
`{"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "min": 0, "max": 4000, "palette": ["0000ff", "ff0000"]}`.
`bands` takes one band, or three for red, green and blue (a list, or one text with commas); `min` and `max` go together; a palette
colours one band. Earth Engine makes a map of the asset in your project, and every tile shown is a
request to Earth Engine, counted against the project's quota. Earth Engine keeps that map for a
limited time: the project saves the layer's address and what it shows (the asset ID, bands, values and
palette), never the sign-in. Reopened later, its tiles say when the map has expired (HTTP 404) or when
there is no sign-in for its project (HTTP 401); then sign in if needed and run `ee.renew` (Renew Earth
Engine Layer in Command Search). It makes the map again in the project you are signed in to, and the
layer keeps its place and settings; with several such layers, pick one in the Layers pane or give its
`name`. RustGIS never renews one by itself, since each map is a request against your quota. A layer
saved by a RustGIS before this doesn't keep its asset: add it again.

`ee.composite` (Add Earth Engine Composite) makes one image of a collection's images in a range of
dates, without any code. A Sentinel-2 NDVI for a summer, from images with few clouds and with the
cloudy cells of each left out:
`{"collection": "COPERNICUS/S2_SR_HARMONIZED", "start": "2026-06-01", "end": "2026-09-01", "area": "view", "maxCloud": 40, "maskClouds": true, "index": ["B8", "B4"], "min": 0, "max": 0.8, "palette": ["ffffff", "006400"]}`.
`end` is the day after the last one taken, as in Earth Engine. `method` is `median` (the default),
`mean`, `min`, `max` or `mosaic`, and `area` keeps only the images that reach into a box; `bbox` and
`cellSize` read a raster as for `ee.add` below. `maxCloud` works for Sentinel-2 and Landsat 4 to 9
Collection 2, and `maskClouds` for Sentinel-2 surface reflectance (cells the scene classification
calls saturated, cloud shadow, medium or high probability cloud, or cirrus) and the same Landsat
collections (fill, dilated cloud, cirrus, cloud and cloud shadow in `QA_PIXEL`); another collection is
refused rather than left cloudy. `index` is computed from the one image made, not from each image
first, and Earth Engine leaves out cells where either band is negative. It is refused for the
collections whose stored values have an offset (Landsat Level 1 sensor values and Level 2, and
Sentinel-2 other than the harmonized collections), as the result would be wrong; the message names the
one to use.

To show what another computation gives (your own cloud mask, a difference of two dates, a model), write
it with Earth Engine's Python library and give `ee.add` its JSON as `expression`, in place of `asset`:

```python
image = (ee.ImageCollection("COPERNICUS/S2_SR_HARMONIZED")
    .filterBounds(area).filterDate("2026-06-01", "2026-09-01")
    .median().normalizedDifference(["B8", "B4"]))
s.run("ee.add", expression=image.serialize(), min=0, max=0.8, palette=["ffffff", "006400"], name="NDVI")
```

The result must be an image; numbers and feature collections are refused by Earth Engine. The other
parameters are the same, `bbox` too. RustGIS sends the expression as it is, in requests of at most
10 MB, and gives Earth Engine's own message when it refuses the computation or gives up on it (for a
tile layer often only as the tiles are drawn). RustGIS itself stops waiting after 30 seconds for a
new map (longer when the expression is large, to send it) and 6 minutes for a part of a box, and
then says it couldn't reach Earth Engine. A computation can use far more of the project's quota than
an asset, and Earth Engine computes it again for each tile or part of a box. The project keeps the
expression with the layer, so `ee.renew` works for a computed tile layer too (a tile layer saved
before this keeps no expression and must be added again), and anyone given the project can read the
asset IDs and coordinates written in it.

With `bbox` (`[west, south, east, north]` in degrees, or `"view"`) and `cellSize` (in degrees, such as
0.00025, about 28 m), `ee.add` reads a box of the image as an ordinary raster layer instead, ready
for clipping, zonal statistics or export:
`{"asset": "USGS/SRTMGL1_003", "bands": ["elevation"], "bbox": [10, 46, 10.5, 46.3], "cellSize": 0.00025}`.
`bands` names the bands to read (one or more), and `min` and `max` become the layer's stretch; a
palette doesn't go with a box (colour it with Symbology). The cells are read with Earth Engine's
`getPixels` (`computePixels` for an expression) on a longitude/latitude grid of whole cells
from the box's west and north edges, so its
east and south edges may reach up to one cell further. Earth Engine answers at most 32,768 cells a
side and 48 MiB a request: RustGIS counts each value at 8 bytes, the widest Earth Engine has, and
reads a larger box in several requests, one after another, which it puts together. Each request
counts against the project's quota, and the notice says how many were sent. A box is at most 64
million values, all bands together, as a cloud-optimised GeoTIFF's window; a larger one is refused
with its size. When Earth Engine's answer gives no no-data value, cells it masks may come as 0, and
the notice says so: unmask the image to another value in Earth Engine to tell them apart. Requests
name your project (`X-Goog-User-Project`), whose quota they count against. An answer that isn't the
size or place asked for is refused, and Cancel stops between
requests, adding nothing. The project keeps the raster's cells (as a GeoTIFF in the project)
and where they came from: the asset or expression, bands, box (the view's, for `"view"`) and cell
size, which `raster.info` gives you as `earthEngine`, by `ee.add`'s own parameters
(`map.tiles` does for a tile layer; the Assistant and agents see only whether the image is stored or
computed). It never keeps the
sign-in, and reopening it doesn't ask Earth Engine.

### Catalogues

The same dialog's **Catalogue search (CSW)** type searches a CSW 2.0.2 catalogue (GeoNetwork,
pycsw, geocat.ch…) by words anywhere in its records and, if you like, the map's area
(`catalog.search`). Its records are listed 20 at a time (**More** asks for the next), with their
titles, abstracts (on hover) and bounds (**Zoom**), and a button per link RustGIS can follow: a WMS,
WMTS, WFS, WCS, OGC API or ArcGIS service connects in the dialog, a download is added as From URL…
does. Links pointing where a document on the web may not send RustGIS (the local network) are left
out.

## PostgreSQL and PostGIS

The desktop and phone apps read the geometry and geography columns of a PostGIS database live, talking to the
server itself: see [PostgreSQL and PostGIS](data.md#postgresql-and-postgis).

| Source | How to add it | Notes |
| --- | --- | --- |
| PostGIS table or view | Home › Add › Add Data › Database… (`layer.addDatabase`) with a libpq connection string or `postgresql://` address | Large tables read a view at a time by their spatial index, others loaded whole. Kept in the column's own coordinate system when RustGIS knows its SRID (edits are written back in it, with no round trip through longitude/latitude); otherwise converted to longitude/latitude by the server. `"crs"` for geometry that doesn't say. A column of mixed types becomes a layer per type. The password is kept for the session only. |

## MySQL and MariaDB

The desktop and phone apps read the spatial columns of a MySQL (8 or later) or MariaDB (10.2 or later)
database live, talking to the server itself: see [MySQL and MariaDB](data.md#mysql-and-mariadb).

| Source | How to add it | Notes |
| --- | --- | --- |
| MySQL or MariaDB table or view | Home › Add › Add Data › Database… (`layer.addDatabase`) with a `mysql://user@host:3306/database` or `mariadb://…` address | Large tables read a view at a time by their spatial index, others loaded whole. Kept in the column's own coordinate system when RustGIS knows its SRID, else treated as longitude/latitude, with a notice; `"crs"` for an SRID of 0. A column of mixed types becomes a layer per type. `ssl-mode` sets the encryption. The password is kept for the session only. |

## SQL Server and Azure SQL

The desktop and phone apps read SQL Server 2012 or later and Azure SQL spatial tables live, without an
external client: see [SQL Server and Azure SQL](data.md#sql-server-and-azure-sql).

| Source | How to add it | Notes |
| --- | --- | --- |
| SQL Server table or view | Home › Add › Add Data › Database… (`layer.addDatabase`) with an `mssql://user@host:1433/database` address | Read only; large tables read a view at a time. Geometry and geography, including curves, are kept in the column's own coordinate system when RustGIS knows its SRID, else treated as longitude/latitude, with a notice. `"crs"` supplies SRID 0; mixed types become separate layers. TLS and certificate checking are on by default. SQL Server logins on every desktop platform; Windows logins on Windows only. Passwords are kept for the session, never in projects. |

## SQL queries and DuckDB databases

With [DuckDB](https://duckdb.org) installed (the `duckdb` program on the `PATH`, DuckDB 1.5 or
later), the desktop app adds the result of an SQL query as a layer, and opens DuckDB database files.
Results are written as cached GeoParquet, so large ones stream too: see [SQL queries and DuckDB
databases](data.md#sql-queries-and-duckdb-databases).

| Source | How to add it | Notes |
| --- | --- | --- |
| SQL query | `layer.addSql` with `"sql"` | One DuckDB `SELECT` with DuckDB Spatial: Parquet, CSV, GeoParquet and `ST_Read` files, web addresses (`https://`, `s3://`). Give `"crs"` for a geometry that doesn't say its coordinate system. A geometry that says its system, or is given one by its EPSG code, is kept in it; others come in WGS 84. `ST_Read` of a KML or KMZ file may give only the name and description, without the ExtendedData fields, and a notice says so. |
| DuckDB database | `.duckdb`, `.ddb`: Add Data | Every table with a geometry column becomes a layer (`"layer"` picks one); a notice counts the others. Converted once, until the file changes. |

## Rasters

| Format | Extensions or source | How to add it | Notes |
| --- | --- | --- | --- |
| GeoTIFF / Cloud-optimised GeoTIFF | `.tif`, `.tiff` | Add Data, or upload | Regular or cloud-optimised, striped or tiled; grey, RGB(A), palette (with its colour table) or multiband; Deflate, LZW, PackBits, JPEG, WebP, Zstandard or LERC compression (LERC alone or wrapped in Deflate or Zstandard, as GDAL writes it, in the browser too). Supported EPSG systems or the file's own GeoKey projection are reprojected as it draws. Rotated or skewed images are resampled north-up. Large files open from an overview, or one made while reading. A GDAL internal transparency mask (a 1-bit image in its own IFD, as written for JPEG/YCbCr RGB) is read as transparency: masked pixels are see-through, as no-data is, using the mask of the image or overview opened; one that can't be read is said, and the image still opens. Tiles read in place from a cloud-optimised file don't apply the mask, and say so; external `.msk` sidecars aren't read. Browser uploads over 256 MiB read only the parts needed for a fitting overview, provided those parts fit the upload limit; the project keeps those parts, not the full-resolution file. |
| JPEG 2000 | `.jp2`, `.j2k` | Add Data, byte upload (`layer.addDataBytes`), or From URL… (desktop, with [GDAL](https://gdal.org) installed) | Converted through GDAL. Uploads and downloads keep the converted GeoTIFF in the project, so reopening it needs neither GDAL nor the original file or address; their output and workspace limits are described under [Files on the web](#files-on-the-web). The web app rejects JPEG 2000 uploads and downloads with an explicit GDAL limitation: use GeoTIFF instead. |
| PDF and GeoPDF | `.pdf` | Add Data, upload or From URL… (desktop, command line and Python; the browser and phones say to open it there) | A page drawn as a picture at 150 dots an inch (less when that wouldn't fit in memory, and a notice says so). A GeoPDF page is placed by its map frame's coordinates (ISO 32000 viewports, as layouts export them), which run across the whole page, its title and legend included; a turned frame is resampled north up. A page with several map frames is placed by the largest, the others counted in a notice. A page without coordinates opens as a scan to georeference, as does any page with `"as": "scan"`. A world file beside a PDF isn't read: only its own coordinates place it. The first page is added and the others named in a notice; `"layer": "2"` adds page 2, which a project keeps. A page with PDF layers (optional content groups) opens as a group of them, named after the file or `"name"`: one raster each (red, green, blue and alpha), the PDF's first on top, each shown or hidden as the PDF opens it, and **Not in a PDF layer** for what is in none. A layer nested in another is named after it (`Mapa / Rios`) and lies over it. Each layer holds what changes on the page when it is turned on, so where it draws the very colour already under it, that part stays with the layer under it. Only the first 64 are read as layers of their own; the others are counted, and the notices say what the PDF shows outside the layers read; a layer that draws nothing on the page is left out, and a notice names it. Content the PDF shows only when several layers are on together can be in none of them, and a layer whose content lies partly in a layer that is off can show all of it; a notice says how much of the page as the PDF opens is in no layer shown, and which layers show content it hides. The check compares each pixel of the page as it opens with the page drawn with no layer on and with where the layers shown have content, so it can miss some differences or count some that are not. Uploaded and downloaded PDFs open alike, and a project opens each layer again by its page and name; it keeps an uploaded or downloaded PDF once for all its layers, so a RustGIS older than this refuses such a project by name rather than open the other layers empty. `"pdfLayers": false` opens the page as one picture. Encrypted PDFs aren't read. |
| Scans with no coordinates | an untagged `.tif` or `.png`, or a PDF page without coordinates; any `.tif`, `.png`, `.jpg`/`.jpeg` or `.pdf` with `"as": "scan"` | Add Data, or upload (`layer.addData`, `layer.addDataBytes`) | Grey or RGB(A), 8- or 16-bit pixels. An untagged TIFF or PNG opens as a scan by default; a JPEG with no GPS position opens as a scan too, and one with a position needs `"as": "scan"` (otherwise it is a photo). `"as": "scan"` also discards a GeoTIFF's coordinates, and opens a TIFF whatever its GeoTIFF tags say (one whose coordinate system can't be placed too). A world file beside a TIFF, PNG or JPEG (`.tfw`, `.jgw`, `.pgw`, the four-letter `.tifw`, `.jpgw`, `.pngw`, or `.wld`), with a `.prj` beside it for the coordinate system, places it instead (a JPEG too, which is then not a photo): a turned or skewed one is resampled north up; without a `.prj`, with one RustGIS can't use, or with a world file that can't be read or places the picture nowhere it can be drawn (UTM meters with a longitude/latitude `.prj`), a TIFF or a PNG stays a scan and a notice says why. A JPEG whose world file can't place it keeps the route it had: with a GPS position it opens as a photo, and with none it is left out and named, not opened as a scan. `"as": "scan"` passes the world file over. World files are read for files added by their path (an upload doesn't bring the files beside it). A picture added by upload or download is saved in the project with its original bytes, so its EXIF (camera, time, and a GPS position a notice says wasn't used) stays in the project file: strip it from the JPEG first to share the project without it. A project reopens a picture as it was added: one that opened as a scan stays one (add it again once its `.prj` is there), and one a world file placed still opens if its `.prj` or world file is gone, at a stand-in place, with a notice saying it has no coordinates now. A world file is compared with a GeoTIFF's own tags only when both are north up (a turned GeoTIFF is resampled as it is read). A GeoTIFF keeps its own tags, and a notice says when a world file places it differently. The scan initially covers the current view and is marked not georeferenced (`georeferenced: false`) until **Georeference** places it. Export and tools needing ground coordinates refuse it until then. PNG/JPEG decoding is bounded and may reduce the image; large TIFFs can be read at reduced resolution. |
| Control point files | `.points`, `.json`, `.csv`, `.txt` | **Load Points…** and **Save Points…** in the Georeference section (`raster.gcpRead`, `raster.gcpWrite`) | The points of the Georeference table. **QGIS `.points`**: `#CRS: ` and the target system as WKT, then `mapX,mapY,sourceX,sourceY,enable,dX,dY,residual` (`sourceY` is the row with its sign changed; `dX`, `dY` and `residual` are the fit's offsets in pixels: written when the chosen transformation is one the Georeference pane's fit makes (`0` with *Shift and scale only*, and for a thin plate spline over 250 points, which a notice says), and ignored on load). A `.points` or CSV file doesn't hold the transformation. A file is read as `.points` when its header is QGIS's, which names the `residual` column; a CSV headed `mapX,mapY,sourceX,sourceY` is read as CSV, its `sourceY` being the row. **IIIF Georeference Annotation** (the Georeferencing extension 1.0): a `georeferencing` annotation whose body is a FeatureCollection of points with `resourceCoords` in pixels and WGS 84 `coordinates`, and the `transformation` (`polynomial` of order 1 to 3, or `thinPlateSpline`); it targets the layer's file by name and size, so a layer with no file can't be saved this way, it has no switch for a point, so the points switched off are left out and a notice says how many (a table with none switched on can't be saved this way); an annotation over 2 MB is refused, as it is read whole and one of 1000 points is a few hundred kilobytes and its resource mask isn't read or written. **CSV/TXT**: a header (`sourceX,sourceY,mapX,mapY`, optional `enable`) or four numbers a line, separated by a comma, semicolon, tab or space (numbers take a decimal point: `1,5` is two cells in a comma file and no number in a semicolon one, so a file with decimal commas is refused), with `#` comment lines and an optional `#CRS: ` line. A file with no system is read in the table's, and a notice says so. A row that can't be read is skipped and counted with its line; a file of more than 1000 points, over 8 MB or not text is refused. |
| ASCII grid | `.asc` (with an optional `.prj` on desktop) | Add Data, or upload | A single numeric band with square `CELLSIZE` or separate `DX` and `DY` pixel sizes. Desktop files use the neighbouring `.prj`; uploaded and downloaded grids have no sidecar and must have coordinates that fit WGS 84 longitude/latitude. A grid with no `.prj` is read as WGS 84, and a notice says so. |
| Zarr | a store's folder (`.zarr`, desktop) or web address (desktop and browser), format 2 (consolidated) or 3 | Home › Add › Add Data › Zarr… (`layer.addZarr`), Add Data on a local folder, or a `?zarr=` link | A variable's latitude/longitude (or y/x) map at the steps picked of its other dimensions (time, level), read chunk by chunk in pure Rust (blosc, zlib, gzip, zstd, LZ4; the shuffle and fixedscaleoffset filters; sharded arrays too). See [Zarr stores](data.md#zarr-stores). |
| GRIB | `.grb`, `.grib`, `.grb2`, `.grib2` | Add Data, or upload | Weather and climate model output, editions 1 and 2, read in pure Rust: each field on the grid of the first one read is a band, named from its message (`d=2026111800:kpds5=61:…` in GRIB1, as wgrib's inventories write it; discipline, category, number and surface in GRIB2). Simple packing, GRIB2's complex packing with or without spatial differencing (as NCEP's GFS and CPTEC's MERGE use), and its CCSDS packing (template 5.42, as ECMWF's open data uses; not with signed values or restricted code options, which are left out with a notice naming them), on regular latitude/longitude grids, with bitmaps (points masked, or that complex packing marks missing, have no value), in any scanning order, laid out north up and, round the whole globe, from −180° (a last column that repeats the first, 360° on, is left out with a notice). Values are in the file's units (kelvin stays kelvin). Other packings (GRIB1's second-order, JPEG 2000, PNG) and grids are left out with a notice naming them; fields on another grid are left out with a count. A sphere's or another earth's latitudes and longitudes are read as WGS 84's, and a notice says so. One record of a large remote file is added by its octets, as its wgrib inventory gives them: `layer.addUrl` with `"bytes": [first, last]` (desktop and command line; at most 64 MiB; `"format": "grib"` for an address whose name doesn't say GRIB) asks the server for that range only, and refuses a server that answers the whole file or fewer octets. With `"bbox": [west, south, east, north]` (degrees, or `"view"`) beside `"bytes"` (desktop and command line), only the record's headers and the rows of the box are downloaded: its first 4,096 octets, then, when its sections or its bitmap go on past those, the rest of them, where the section lengths say (at most eight reads), then one range for the rows, unless the headers' reads already hold them: the layer holds the cells the box touches, placed and named as in the whole record, and is kept in the project as a GeoTIFF, with the address, the range and the box it was read from (Layer Properties' Source tab shows them and Copy Path gives the address, without its keys, as a saved file keeps it): a project opened again holds the same window, read from the project alone; a notice says how many rows and octets were read. Rows are read alone from a record of one field with simple packing and rows stored one after another (alternating rows too), with or without a bitmap: with one, the bitmap is read whole and its bits counted to find where each row's values start, and the points it masks have no value. Any other record (complex or CCSDS packing, a predefined bitmap, columns stored one after another, a constant field, headers in more than eight reads, several messages or fields in the range) is downloaded whole and cut to the same box, and a notice says why. A box that reaches past the record's grid gives a layer that ends where the grid does, and a notice says so once it reaches more than a cell past (a grid round the globe ends within a cell of the world's edges); a box outside the record is refused. A box across the antimeridian (west greater than east, such as `[170, -50, -170, -30]`) is read too: its rows hold every longitude, so the layer is the box's cells on each side, laid out as one from its west edge (longitudes past 180° on its east side). A grid round the globe is read across its seam; a grid that ends short of the antimeridian gives its side of the box, and the notice that the box reaches past the grid. Where such a grid has cells inside the box on both sides that don't meet in one grid, the side of fewer columns is left out, and a notice says how many columns and where (loss code `dropped.cells`), and how to have them: a box on each side of the antimeridian where the grid, as laid out, has them within ±180°, else the whole record (without `"bbox"`). The record's closing `7777` isn't looked at when rows are read alone. Keys for other kinds of address (`"crs"`, `"layer"`, `"x"`, `"y"` and the like) are refused with a box. Values past the range of 32-bit floats are counted over the box's cells; with a bitmap, whose masked cells have no value either, the notice counts them over the rows read, and in a record downloaded whole over the whole record. In the app, and for a plugin's command it runs, the rows are read off the frame, listed in the status bar with how much has come and a Cancel, as a download is; each request waits at most a minute. |
| GrADS gridded binary | `.ctl`, with the data file its `DSET ^name` names in the same folder | Add Data by path (desktop, command line and Python), or From URL… by the `.ctl`'s address (`layer.addUrl`; the browser takes the same download path, which hasn't been tried there yet) | Weather and climate grids as GrADS writes them (INPE's GOES products, for one), read natively: the descriptor's `XDEF`/`YDEF` (`LINEAR`, or evenly spaced `LEVELS`), `ZDEF`, `TDEF`, `VARS`, `UNDEF`, `OPTIONS yrev`, `zrev`, `sequential`, `big_endian`, `little_endian` and `byteswapped`, and the file, time and grid headers and trailers (the last four in whole 4-byte words, as GrADS reads them; `THEADER`, `XYHEADER` and `XYTRAILER` not with `sequential`). Values are 4-byte floats, or the integers a variable's units give (`-1,40,1`, `-1,40,2`, `-1,40,2,-1`, `-1,40,4`), as stored (a scale written in the description, such as "(x10)", isn't applied). A file that names no byte order is read little-endian. Unless another is chosen, the first variable is read, at its first level and first time, a row at a time; a notice names what else the file holds (loss code `dropped.feature`). `"variable": "rr"` and `"index": {"level": 2, "time": 0}` (`layer.addData`, `layer.addUrl`, with `"bbox"` or `"ctl"` too) choose it: levels in `ZDEF`'s order and times are counted from 0, and one the file doesn't have is refused, saying what it has (with `"bbox"`, a time past the data file's end as its rows are read). The layer's name says what was chosen. An `.aux.xml` beside the `.ctl` describes its first grid: it isn't applied to another, which a notice says. A `.ctl` added by path keeps the choice, so the project reads the same grid again (and requires `grads-grid`). Reload Data isn't offered when only the data file changes on disk, as the `.ctl` alone is watched. Cells equal to `UNDEF` are no data, and a notice counts them; `"undef": false` (`layer.addData`, `layer.addUrl`) keeps them as values instead, the grid then having no no-data value, and the notice says they are kept (an `UNDEF` that isn't a finite number, such as NaN, still reads as no data). A grid with no cell equal to `UNDEF` is left as read. A `.ctl` added by path whose cells were kept keeps that choice, so the project reads them as values again (and requires `grads-undef-kept`); by address, or for a data file read with `"ctl"` (below), the GeoTIFF the project keeps of them has no no-data value. A `TDEF` that disagrees with the file's size is said, and the first grid is still read. The grid is read as WGS 84 longitude/latitude, which a notice says is assumed, and one whose longitudes lie at or past 180° is moved to −180…180°. Templates, `PDEF`, `EDEF`, `DTYPE` and the other layouts are refused, naming the keyword, as is a data file named outside the descriptor's folder, and a grid off the globe (rows past ±90°, or columns starting past ±360° or spanning more than 360°). By address, the `.ctl` is fetched, then the data file its `DSET ^name` names beside it (same folder, the address's query kept; a name that starts with a letter or digit and holds only letters, digits and `. _ - + ~`), whole and within the download limit the two share, and a grid too large to hold is refused before the data file is asked for; the same grid is read, with the same notices, and the grid is kept in the project as a GeoTIFF (a notice says so): the `.ctl` and its data file aren't fetched again when the project opens. An upload of the `.ctl` alone is refused, as its data file doesn't come with it; a `"layer"` or `"crs"` given is ignored, and a notice says so. A data file published without a `.ctl` (INPE's daily `.bin` files) is read with a descriptor given as text: `"ctl"` on Add Data by path (`layer.addData`) or on `layer.addUrl` with the data file's address. Its `DSET` line and any `OPTIONS template` are set aside (a notice says so), the file is read whole, and the grid is kept in the project as a GeoTIFF; `"ctl"` with a `.ctl`, or with a file of another format, is refused; a `null` one is the same as none, and read options a data file has no use for (`"layer"`, `"crs"`, `"x"`, `"y"`, `"where"`, `"start"`, `"bounds"`, `"coverageCrs"`…; `"format"` too, though `layer.addUrl` refuses `"format": "grib"` without `"bytes"` first) are said ignored. |
| SRTM height tile | `.hgt` | Add Data, or upload (desktop and browser) | One 1° tile of 16-bit heights in meters, 1201 × 1201 (3 arc-seconds), 3601 × 3601 (1 arc-second) or 7201 × 7201 (0.5 arc-second), read natively; a tile larger than the memory budget (a 0.5 arc-second tile in the browser) is read at every second sample or fewer, each kept sample still at its cell's center. The file name places it (`N37W122.hgt` is the tile whose south-west corner is 37°N, 122°W; an upload keeps its name), so a file whose name isn't a tile's, or whose size is neither grid's, is refused. Samples sit on the whole-degree lines, so each is a cell centered on its point and the layer reaches half a cell past the tile's edges. WGS 84; voids (−32768) are no data, and a notice counts them. Heights are above the EGM96 geoid (mean sea level), not the ellipsoid, and a notice says so once as the layer is added. SRTM and DTED files hold one band and give their own coordinates (read as WGS 84; a DTED file naming another datum says so), so a `"crs"` or `"layer"` given for one (or kept by a project saved when these files went through GDAL) is ignored, and a notice says so. |
| DTED | `.dt0`, `.dt1`, `.dt2` | Add Data, or upload (desktop and browser) | DTED levels 0, 1 and 2, read natively per MIL-PRF-89020B: the UHL header gives the south-west post, the spacing (wider in longitude at high latitudes) and the counts. Posts are cells centered on them, as for SRTM. Voids (−32767) are no data and counted in a notice. In a two's-complement file, a void stored as 0x8001 reads as −1 m and no notice counts it; a height of −1 m stored as 0xFFFF reads as no data. A column whose record lacks its 0xAA sentinel is read as no data, and a notice counts those columns; a whole cell whose longitude counts number its columns from 1 rather than 0 is read by place, and a notice counts those columns; a file with any other longitude count that doesn't match its place (leading columns left out, counts offset, or a stray count), or a record whose latitude count isn't 0, is refused, naming the record, since its heights would land in the wrong place; a column whose checksum doesn't match its heights (some producers write them wrongly) is read as stored, and a notice counts those too. Heights some producers write in two's complement rather than signed magnitude (those that would read below −16000 m) are read as two's complement, and counted in a notice. A complete cell cut short opens with its missing columns as no data, and says so. A partial cell is read in the full-grid layout of CD-ROM files, its missing posts as voids; one in the magnetic-tape layout is refused when its DSI counts only the lines that have heights. A tape cell with a height on every line counts the whole cell too, but its file is shorter than the full grid's, so it's refused as well; a partial cell cut short is refused the same way, since the two can't be told apart. The level is the one the DSI record names (the extension's when it names none, and a notice says when the two differ). A spacing other than the specification's for the level and latitude, a DSI record that disagrees with the UHL, or a horizontal datum other than WGS 84 is said. The vertical datum (EGM96, or mean sea level) is said once, as for SRTM. |
| Arc/Info binary grid (ESRI GRID) | a folder holding `hdr.adf`, or that `hdr.adf` | Add Data by path (desktop, command line and Python) | A folder of `.adf` files as ArcGIS wrote them by default, read natively as one band of whole numbers (integer cells; constant, raw and run-length blocks; grids of several tile files). The layer is named for the folder and saved with it, whichever of the two was added, and a folder is a grid whatever its name ends in (`rain.lpk`, `x.dbf` and an `x.gdb` without its `a00000001.gdbtable` included); when the folder wouldn't be read from the header added (an `Hdr.Adf` alone in it, or `HDR.ADF` beside a `hdr.adf`, which is read first), the layer is saved with that header instead (on a file system that ignores case, `HDR.ADF` and `hdr.adf` are different names to this check, so a header added in the other case is saved too, which reads the same file). A folder that is also a Zarr store or a File Geodatabase is read as that (its `hdr.adf` named on its own is still a grid). Mosaic Rasters and a STAC mosaic's list take no grid folder: it is not read as a grid (a folder named like a raster or list file is refused as not a regular file), so add the grid first and mosaic the layer. A block holding a run of no cells is refused as corrupt. An empty block and the no-data cells are no data. Not read yet, and refused with a message that says which: CCITT-compressed blocks (type `0xFF`), floating-point grids, a grid with a tile file missing, and one larger than RustGIS holds at once. The grid's own `prj.adf` isn't read: a grid whose bounds fit longitude/latitude is read as WGS 84, and a notice (`assumed.crs`) says so; any other is refused. A `"crs"` or `"layer"` given is ignored, and a notice says so. `vat.adf` and the `.vat.dbf` beside the folder aren't read yet, and a notice (`dropped.value-table`) says when either is present; a grid in a zip or by address isn't read (#4633). |
| HDF4 (HDF-EOS2, MODIS land products) | `.hdf` | Add Data, From URL…, or upload (desktop, browser, command line and Python) | Read natively, without GDAL. A file holds several rasters (the fields of its grids): the first is added and a notice names the others; `"layer"` picks one, by its field's name, or by its grid's too (`"MODIS_Grid_500m_2D":sur_refl_b01_1`) when two grids share it (the field's name alone reads the first, and a notice names the other). Fill values are no data, and a scale and offset the file gives are applied as for a GeoTIFF (value × scale + offset; some MODIS products mean their scale factor as a divisor, so check the product's guide, and add with `"scaled": false` for the values as stored). Values 32-bit floats can't hold are rounded, and a notice counts them. A grid larger than RustGIS holds at once is read at every second cell or fewer. Damaged variables, and ones of an unknown type, are left out, and a notice counts and names them. A raster that doesn't say its coordinate system is read as WGS 84 when its bounds fit, and a notice says so; otherwise give `"crs"`. Swaths, plain arrays without a grid, rotated grids and longitudes from 0 to 360° aren't read; a file added by its path on the desktop goes through GDAL for these, where it is installed. An uploaded or downloaded file is kept whole in the project. HDF5 files named `.hdf` are in the next row. |
| Rasters GDAL reads | `.img`, `.dem`, `.nc`, `.nc4`, `.hdf`, `.hdf5`, `.h5`, `.he5`, `.bil`, `.bsq`, `.bip`, `.envi`, `.grd`, `.rst`, `.sdat`, `.kea`, `.ers`, `.ntf`, `.nitf`, `.ecw`, `.sid`, `.gsb`, `.bt`, `.rsw` | Add Data (desktop, with [GDAL](https://gdal.org): `gdal_translate`, `gdalinfo` and `gdalwarp`; the installed build must include the driver) | Converted once to a cached cloud-optimised GeoTIFF. NetCDF/HDF variables are subdatasets: the first is added, the others named in a notice; `"layer"` picks one. Without a declared coordinate system, longitude/latitude-like coordinates use WGS 84 (0–360° longitudes are moved to −180–180°) and a notice says so, every time the file is read, not only when it is added; otherwise give `"crs"`. JPEG 2000 is listed separately above. |

A local GeoTIFF can take its north-up transform and coordinate system from the adjacent GDAL
`.aux.xml` sidecar. For each field it supplies, the sidecar takes precedence over the embedded
georeferencing, matching GDAL's default order.
A [loss notice](loss-codes.md#dropped.georeference) names the fields that differ and are replaced.
Loading records the selected sidecar and its metadata. Original image grids, Identify, and tools
reading part or all of a displayed TIFF use the same metadata. Use Reload Data after editing the
TIFF or its sidecar. A usable embedded no-data value takes precedence over sidecar no-data.
If unsupported sidecar metadata prevents reading in place, Add Data reports the reason and
uses the ordinary file reader.
[GDAL GeoTIFF georeferencing](https://gdal.org/en/stable/drivers/raster/gtiff.html#georeferencing)

For GDAL subdatasets, the notice counts the other variables, names at most the first 20, and
counts any names omitted from that list.

Pixels are held as 32-bit floats: whole numbers are exact up to ±16,777,216 and decimals to about 7
significant digits. A file with values past that (Int32 or UInt32 IDs above 16,777,216, Int64,
Float64 with more digits, long decimals in an ASCII grid) opens with a notice counting the values that
were rounded, and Export Raster, which writes the rounded values, says so again.

## Tiles and web services

| Format | Extensions or source | How to add it | Notes |
| --- | --- | --- | --- |
| Raster tiles | XYZ/TMS template (`{z}/{x}/{y}`, `{-y}`, `{s}`, `{q}`), WMS (`{bbox-epsg-3857}`), or a TileJSON address | Home › Add › Basemap › Add Tile Layer | PNG, JPEG and WebP. |
| Vector tiles | Mapbox Vector Tiles (`.pbf`, `.mvt`) template, or TileJSON | Add Tile Layer | Drawn in a built-in style that knows the OpenMapTiles, Protomaps and Shortbread schemas. |
| MapLibre styles | `style.json`: a web address, or a desktop file | Add Tile Layer (or **Style File…**) | A supported subset of vector and raster sources, sprites, expressions and zoom functions; see [Maps and Basemaps](maps.md#basemaps) for styling limits. |
| PMTiles | `.pmtiles`: a web address, or a desktop file | Add Tile Layer (or **Tile Archive File…**), Add Data, or drop a local file on desktop | Version 3 archives only: PNG, JPEG or WebP rasters, or MVT vectors; uncompressed, gzip, Brotli or Zstandard. Read a tile at a time by byte ranges (CORS on the web). Browser local-file uploads aren't supported; use an archive's web address. The map moves to the archive's bounds, except a world archive. Vector archives use the built-in basemap style, or a colour per layer when added as an overlay. |
| MBTiles | `.mbtiles`: a file | Add Data, drop the file, Add Tile Layer's **Tile Archive File…** button, or upload in the web app | Raster (PNG, JPEG, WebP) or vector tiles, as its metadata says, drawn as PMTiles archives are. The desktop reads the file in place, a tile at a time; on Windows the file can't be moved or deleted while a map draws it, until its layer is removed. The web app reads an upload into memory (the plain `tiles` table and the deduplicated layouts of mbutil, TileMill and Planetiler) and keeps it for the session: a project saved there asks for the file again. |

## Writing

| Format | How to write it | Notes |
| --- | --- | --- |
| GeoJSON (`.geojson`, `.json`), CSV | Data › Export (`share.exportLayer`) | The Export Features dialog picks the format; the chosen extension is appended when needed. In the web app it downloads any vector format below except GeoPackage (a Shapefile as one zip). A streamed layer exports its whole source: on the desktop, to GeoJSON, CSV, FlatGeobuf, GeoPackage or GeoParquet a chunk at a time with no limit on its size (a GeoParquet source's row groups are read whole, so on the desktop each holds at most 16,777,216 rows; a layer read in place from the GeoPackage it goes into is read whole first), otherwise loaded whole (see [Streamed layers](data.md)); remote sources on the web must be downloaded first. GeoJSON writes each feature's properties in the layer's field order, and so does Publish to Source (`source.publish`) to a `.geojson` file. On export, GeoJSON keeps the first occurrence of each exact name and reports any repeats it renames. For example, fields `v`, `v`, `v_1` become `v`, `v_2`, `v_1`. |
| GeoPackage | Data › Export to `.gpkg` (desktop) | A new file with one feature table (an attributes table for a layer without geometry) in the layer's coordinate system (see below), with an R-tree and GeoPackage 1.4 triggers to maintain it. An existing destination is refused unless the export adds a table to it or replaces one of its feature or attribute tables (`mode`, see [Exporting](sharing.md)), leaving its other tables as they were. A layer holding more than one kind of geometry (a GeoJSON of points and polygons, say) is written whole, in a `GEOMETRY` column, which holds any kind; a layer of one kind gets that kind's column. Unique feature ids that fit signed 64-bit integers are kept; otherwise SQLite assigns new ids. A standalone table's whole-number `fid` field is written as the key when every row has a value of its own there (as GDAL writes it), so a table added and exported again keeps its columns; otherwise, and in a feature layer, a `fid` field is a column beside a new key named `fid_1` (or the next such name free; without a `fid` field the key is `fid`), which a standalone table keeps as its key when exported again. Date fields are written as `DATE` and date-time fields as `DATETIME` (`2026-03-05T12:30:00.000Z`): one with a zone in UTC, as GeoPackage asks, with a notice counting those that had another offset (the moment is kept, the offset isn't); one without a zone without the `Z`. The table's `last_change` is the time of the export; with `SOURCE_DATE_EPOCH` set (whole seconds since 1970, as reproducible builds use it) it is that time instead, so the same export run twice writes the same file. |
| GeoParquet (`.parquet`, `.geoparquet`) | Data › Export | GeoParquet 1.1 by default: WKB geometry in the layer's coordinate system when it has an EPSG code (given as PROJJSON in the file), else WGS 84, Zstd level 3 compression (favouring export speed over maximum compression, so files are roughly a fifth larger than at level 9), row groups of up to 65,536 features (fewer when they'd hold more than about 128 MiB of coordinates and values, so a layer of very large polygons is written in smaller groups) and a `bbox` covering column with byte-stream-split encoding. The covering keeps spatial range reads available. Reading the file needs Zstd support, and reading its `bbox` column needs byte-stream-split support, which current GDAL, PyArrow and DuckDB have and some older readers lack (some of those refuse the file). **Version** in Export Features (`"geoparquet": "2.0"`) writes GeoParquet 2.0 instead: the geometry column takes Parquet's `GEOMETRY` type, with the coordinate system inline as PROJJSON (none for WGS 84 longitude/latitude, the type's default), and each row group's statistics give its bounding box and geometry types, which readers use to skip row groups outside an area, so the `bbox` column is left out (`"covering": true` keeps it). GeoParquet 2.0 also writes the rows reordered by location, along a Hilbert curve through the centres of their boxes, so each row group covers a small area and a read of one area skips more of the file; **Reorder rows by location** in Export Features (`"spatialOrder"`) turns that off, or on for 1.1. A layer read in place that is written from its source a chunk at a time keeps the order it is read in, and one exported through a definition query that reads `@row_number` keeps the layer's order; the export says so when the rows would otherwise have been reordered. A reader that predates Parquet's geometry type sees a plain binary column or refuses the file, so 1.1 is read more widely. A standalone table without geometry writes plain Parquet, which these options don't change. |
| Shapefile | Data › Export to `.shp` (or `.zip` for the files zipped) | Writes `.shp`, `.shx`, `.dbf`, `.prj` (the coordinate system, see below) and `.cpg` (UTF-8). Field names are cut to 10 bytes (made unique ignoring case, and reported), text to at most 254 bytes, and numbers that do not fit their dBase field are left empty. Date fields are written as dBase dates; date-time fields as ISO 8601 text, since dBase has no date-time field other programs read (said in a notice). Export notices count shortened text, non-null values left empty (including incompatible types), and numbers rounded to the field's precision, and name the affected source fields; features without geometry, and lines of a single point, are left out (and reported). An export in longitude/latitude leaves out vertices with a missing (NaN) or infinite coordinate; an export in a projected system refuses any coordinate that doesn't project to a finite one, naming its feature. In either, line parts and polygon rings too short to draw (fewer than 2 or 3 drawable vertices, whether written so or left so) and the holes of a polygon whose outer ring goes are left out. The export counts the vertices, and the parts or rings, in the features it writes; a feature with nothing drawable left is counted with the features left out. |
| FlatGeobuf | Data › Export to `.fgb` | In the layer's coordinate system (see below), with a spatial index. Features are written in spatial-index order, so record order can change; keep an attribute key to match records after export. Features without geometry are left out (and reported). The web app estimates up to 256 MiB for writer staging, with a separate 256 MiB cap on reading features for a download. It also holds the finished download in memory. If an export exceeds these limits, export a smaller layer or use the desktop app. |
| KML, KMZ, GPX | Data › Export to `.kml`, `.kmz` or `.gpx` | Placemarks named by a `name` field, if there is one; KML/KMZ writes a text field named exactly `description` as the placemark description, keeping its text and column name on re-import. A description containing characters XML 1.0 cannot represent is refused with a count and feature location. KML/KMZ write non-null attributes to extended data. A text field named exactly `id` is explicitly typed as a string, preserving numeric-looking identifiers and whitespace on re-import. Fields with no value in the first placemark are named there without one, so a column that is null throughout is kept when RustGIS reads the file. A file with no placemarks names them in a Schema. Blank field names and empty declarations coalesced into fixed KML columns cannot retain their original definition and are reported. Reserved-name collisions are reported when read. KML/KMZ write heights as absolute altitudes in metres above EGM96, leaving out the third number at a vertex without one. Some programs read such gaps as zero, which the export reports. GPX writes names and geometry, with an elevation in metres at each waypoint or track point that has one, and reports other attributes it leaves out. An `ele` field value that matches the elevation of its waypoint is already in the file. Polygon holes and their heights are left out of GPX. Both formats report measures left out and write height numbers as held, reporting an unknown or different vertical reference. Features without geometry are left out. |
| GeoJSON, KML, GPX, CSV, CSV with WKT | Analyze › Workflows › Data Interop (`data.convert`; `"format": "geojson"`, `"kml"`, `"gpx"`, `"csv"` or `"wkt"`) | Returns text when `"path"` is omitted; a streamed layer requires a path to avoid returning only its loaded view. Desktop conversion asks for a file first, then reads the whole source in the background with progress and Cancel. GeoJSON and CSV read a chunk at a time where supported; KML, GPX and WKT need the whole layer within the memory limit. |
| Excel (`.xlsx`) | Data › Export, or Export Table | The attributes on one sheet named after the layer (cut to what Excel allows, and said), with a bold header row that stays in view. Text stays text (`0123` keeps its zero, and a value starting with `=` is not a formula), numbers, yes/no values and dates are written as such, and a missing value is an empty cell. Adding the file back reads yes/no cells as the text `true` and `false`. Whole numbers over 15 digits, dates before 1 March 1900, date-times with a zone or finer than a millisecond, and numbers too small for Excel (nearer to 0 than about 2.2e-308) are written as text, and the export says how many. A record with no values is an empty row, which adding the file back leaves out; the export says how many. Geometry isn't written (said), so `"crs"` doesn't apply. For a point layer, `"xy": true` (a parameter of `share.exportLayer`; the Export dialog has no choice for it) writes each point's longitude and latitude in WGS 84, in two columns before the attributes: `longitude` and `latitude`, or `lon` and `lat` and so on where a field has that name (said). A multipoint gives its first point, and a height is left out; the export says how many. An export past 1,048,576 rows (header included), 16,384 columns or 32,767 characters in a cell is refused. So is one written to a file that would take more memory than RustGIS plans for it (at least 256 MiB, more on a computer with memory to spare): export fewer features or fields, or write CSV or GeoPackage. A streamed layer is loaded whole. |
| GeoTIFF / Cloud-optimised GeoTIFF | Data › Export Raster (`share.exportRaster`) | Untiled GeoTIFF by default; `"cog": true` writes 512-pixel tiles, Deflate compression and overviews. Writes the loaded raster's resolution (the full raster of a GeoTIFF on this computer held as an overview, on the desktop; [else the overview](data.md#rasters)), the selected band (`"band": 2`; the first by default) or, for a colour raster, its colour bands. The menu's Export Raster has no band choice and sends no `band`, so it exports band 1 of a raster that isn't a colour one (a colour raster's colour bands); `"band"` is a parameter of the `share.exportRaster` command ([example](data.md#rasters)). `"band": "all"` writes every band of a multiband raster that isn't a colour one in one GeoTIFF (not with `"cog"`, which holds one band; a colour raster, with or without `"cog"`, still writes its colour bands), with the layer's band names, no-data value and, as a single band does, 8-bit bytes or 32-bit floats (a file read a block at a time keeps 16-bit whole numbers too, and has [limits of its own](data.md#rasters)). One exception to the no-data value: in a float file of an integer raster with an alpha band, alpha is divided by its opaque value, and when a valid alpha then equals the no-data value (a 16-bit grey-and-alpha raster with no-data 1 and opaque alpha 65535, say) no-data is written as NaN instead. A WMS, WMTS or XYZ tile layer (`"tiles"`) is written as its tiles at one zoom, RGBA in Web Mercator (see [Sharing](sharing.md#exporting)). The web app's Export Raster downloads an ordinary GeoTIFF. |
| PNG | Publish › Export Map (`share.exportMap`) | Configurable DPI, with labels, scale bar and credits. |
| GeoTIFF of the map view | Publish › Export Map to `.tif` (`share.exportMap`) | The view as an RGB GeoTIFF in the map's projection, with labels but no scale bar; the map's credits (its tile layers' and other layers') in the Copyright tag; `"cog": true` for a cloud-optimised one. Flat, untilted maps of the Earth only (see [Exporting](sharing.md#exporting)). |
| PDF | Layouts, reports, presentations and the map view (Publish › Export Map to `.pdf`, `share.exportMap`, or Print Map), as vectors; a layout's map frames georeferenced (GeoPDF) | |
| Wavefront OBJ, STL, glTF | Publish › Export To 3D, Share As › Web Scene | Polygons extruded by a field. STL is binary and triangles only (no lines). |
| Web map, OGC API Features, MapLibre style | Publish › Share As | Open-format files that need no server: see [Sharing](sharing.md). |
| Raster tiles | `imagery.hostedImagery` | A zip of `tiles/z/x/y.png` tiles, `tiles.json` and a viewer page; at most 5,000 tiles and 256 MiB of tile data. |

CSV writes signed decimals such as `-093.1445780` as stored, including leading zeros, when
they fit double precision and have at most 15 significant digits. The file keeps the
padding, but a spreadsheet opens these as numbers and shows them without it (`-93.144578`).
Text that starts like
a spreadsheet formula is prefixed with an apostrophe, including signed zero-padded
integer codes such as `-007` and signed numbers that exceed those precision limits.
The export reports the number of prefixed values and the affected fields.

GeoPackage, Shapefile, FlatGeobuf and GeoParquet exports default to the layer's original coordinate system.
A system with an EPSG code is written by its code; one without (a Shapefile whose `.prj` names
State Plane by its parameters, say) is written by its WKT definition, which a GeoPackage and a
FlatGeobuf carry too. A system WKT can't describe goes into a Shapefile in its own coordinates
without a `.prj`, and into a GeoPackage or FlatGeobuf in WGS 84; a notice says which. GeoParquet
takes a system by its EPSG code only, which older RustGIS releases read too; a system without one
is written in WGS 84, with a notice. A reader that ignores the file's `crs` takes projected
coordinates for degrees. For a layer without a system of its own, the default is the
[project's coordinate system](maps.md#the-projects-coordinate-system) where usable, otherwise
WGS 84. If the project's vertical system doesn't match the layer's heights or their reference is
unknown, the notice names the system used for x and y. GeoPackage, FlatGeobuf and GeoParquet can
still record the layer's own named vertical system alongside it. If a known height reference can't
be written, the export says so ([`dropped.vertical-crs`](loss-codes.md#dropped.vertical-crs)).
`share.exportLayer` takes `"crs"` to choose
another, such as `{"layer": "Parcels", "path": "parcels.gpkg", "crs": "EPSG:4647"}`. GeoJSON, KML
and GPX are always written in WGS 84. CSV is written in WGS 84 (`longitude` and `latitude`) unless
a `"crs"` is given: a point layer's coordinates are then written in that system, in `longitude`
and `latitude` columns for a geographic one, and for a projected one in an x and a y column. Each
takes the first name no field has: `x`, then `easting`, then `x_1`, `x_2` and so on, and `y`, then
`northing`, then `y_1` and so on. A notice says which system it is, since a CSV file can't; give
the same system when adding the file back.

GeoJSON and TopoJSON keep the heights of their vertices: the third number of a position is its
height, 0 is a height, and a vertex without one has none. A number past the third has no meaning
there, so it is dropped, with a notice. A GeoPackage, a Shapefile, a FlatGeobuf, a GeoParquet and a
PostGIS table keep heights and measures, read whole or in place, and Save Edits writes them back to
a GeoPackage or PostGIS table with a place for them. A SQL Server table's are kept too, except those
of curves and of geographies larger than a hemisphere, which the server makes straight without them,
and so are a File Geodatabase's, except the measures of multipatches. Sources read through GDAL or
DuckDB keep them too, and a layer converted to longitude/latitude keeps its heights as they were.
GDAL makes curves straight without their measures, and without the heights of a `MULTISURFACE`; with
a collection of curves, every shape of its kind is read in x and y. Adding the file says so.
When a reader drops Z or M values (heights or measures), adding the layer says so.
Exporting or converting that layer (or exporting a standalone table that holds geometry), or sharing
it as a web map, web layer or OGC API Features, says what's written lacks them. A project keeps the
heights and measures its features have, and GeoJSON written from it (an export, copied text, a web
layer, OGC API Features, a tool or plugin given its features) has each vertex's height as the third
number of its position; a vertex without one has two (GDAL, and programs that read through it, take
such a vertex in a line or polygon with other heights as at 0, which an export says). GeoPackage,
Shapefile, FlatGeobuf, GeoParquet 2.0 and PostGIS hold both, and a vertex without a value is NaN there. In a Shapefile
every shape has heights when one does, and the format has a value for a missing measure but none for
a missing height: an export with such a vertex writes NaN, never 0, and says how many features have
one, as some programs may not take it. GDAL, and programs that read through it, take a Shapefile's
measures only when its first shape has one, unless opened with `ADJUST_GEOM_TYPE=ALL_SHAPES`.
GeoJSON and GeoParquet 1.1, which exports write unless 2.0 is asked for, have no place for measures,
and CSV export with a WKT column holds heights and measures. KML, KMZ and GPX export heights
and report measures left out. GPX omits elevation at vertices without a height. An export says
how many features had values the output could not hold.
RustGIS checks File Geodatabase multipatches, GeoJSON, KML, GML and WKT columns, and the
curves of a SQL Server table or a source read through GDAL. LiDAR heights and photo altitudes are
kept as fields, and a File Geodatabase multipatch's heights as `z_min` and `z_max`.

CSV and workbooks keep WKT heights and measures. WKT curves are read as straight segments, with
heights and measures interpolated along them and the rows counted in a notice. Collection members of one kind become one
geometry in source order. A collection with several kinds gives each kind its own layer with the
same attributes. Data Interop writes CSV with WKT Z, M or ZM and uses NaN for missing ordinates.

GPX keeps the elevations of waypoints, routes and tracks as heights in an unknown vertical system
(the format doesn't name one), and counts those of routes and tracks that aren't numbers.

KML keeps vertex altitudes, including nonzero altitudes stored in clamped geometries.
A clamped geometry with only zero altitudes has no stored heights. A layer with only absolute
altitudes records EGM96 (EPSG:5773). Layers containing clamped or relative altitudes use an
unknown vertical system, and report the relative altitudes and any EGM96 reference lost from
absolute altitudes. Tracks use the enclosing MultiTrack's altitude mode when they do not declare
one. GML keeps vertex heights and fourth ordinates as measures. GML records the vertical system or
ellipsoid when the retained heights agree, and reports an unreadable vertical system. GML reports
the loss of Z and M when boxes and envelopes become flat rings.

LandXML points, alignments, parcels and TIN faces keep vertex elevations. Supported
DXF points, lines, polylines and faces keep their placed vertex heights as well as the elevation
field. Bulged DXF segments with different endpoint heights report the heights interpolated at
sampled vertices. CityJSON and CityGML lines keep their vertex heights. City-model footprints
keep height ranges as fields.

An ArcGIS layer keeps the heights and measures its service gives, added whole or read by view.

Exporting, converting or sharing a layer also repeats what adding it said about its positions. A
coordinate system defined in a file whose datum has no shift to WGS 84 (a NAD 27 `.prj` without
`TOWGS84`, say) makes positions approximate, possibly a few hundred metres off, so an export in
another system says so; written back in that same system they are exact, and nothing is said.
Coordinates beyond ±180.5° longitude or ±90.5° latitude (a CSV of eastings and northings without its
`"crs"`, a Shapefile without its `.prj`) aren't longitude/latitude: an export says they're out of
place, and Define Projection, below, places them. Web Mercator (EPSG:3857) ends at 85.05° north and
south: an export in it writes a latitude beyond (Antarctica near the South Pole, say, or an infinite
one) at 85.05°, and says how many of the vertices the file holds it moved; a layer read in place and
written a chunk at a time is counted as it's written.

### Places with no longitude/latitude

A feature can have a place its file's coordinate system can't give in longitude/latitude: one far
past where that system reaches (a UTM easting of a billion metres, say), or every feature of a file
whose `.prj` or declared system doesn't fit its numbers. Shapefile, GeoJSON (with a `crs`), CSV and
other delimited text, File Geodatabase, ArcGIS feature service answers, MapInfo, DXF, LandXML,
CityJSON and CityGML, GML and GeoLibre projects keep such a feature as the file holds it, and one
notice counts them; so do LiDAR point clouds, GeoPackage, FlatGeobuf, GeoParquet, PostGIS, MySQL,
SQL Server and Shapefiles read in place, and the files RustGIS reads through GDAL or DuckDB (a layer
read a view at a time is counted by the map, as it draws). When none of a Shapefile's, GeoJSON's,
CSV's, LiDAR cloud's, MapInfo, DXF, LandXML or city model's features has a place there, the notice says its system doesn't seem to fit, and Define
Projection can set the one that does. Such a feature doesn't draw (the map says how many it leaves
out), and each step that needs longitude/latitude (an export in WGS 84, a tool, an edit) leaves it
out and says so, or refuses naming it where leaving it out would lose it (a write-back, a sync of an
offline area holding it, a Field Package's list of changes brought back to a layer held in
another system) or a plugin tool takes the layer; written back in its own system, it is exact.
A system that converts a place to beyond ±180.5°
longitude or ±90.5° latitude (Web Mercator a billion metres east is 8983°) doesn't fit either: such
a feature is kept and draws out of place. Shapefile, GeoJSON, CSV, MapInfo, DXF, LandXML, ArcGIS
feature service answers, LiDAR point clouds, city models and whole reads of GeoPackage, FlatGeobuf,
GeoParquet and PostGIS say so.

Coordinate systems of other bodies than the Earth (Mars, the Moon and the rest of the IAU's
`IAU_2015` codes, or any datum whose ellipsoid isn't the Earth's) aren't read as such yet: every
layer is placed on the Earth. An EPSG or Esri code that comes with another body's WKT (in the WKT
itself, a GeoPackage, a FlatGeobuf or a File Geodatabase) names an Earth system, so it is
ignored. So is an IAU code beside an Earth WKT (a GeoPackage or a FlatGeobuf), with a notice.

- **Read, with a notice.** A layer whose coordinates are the body's longitude/latitude, counted
  east, is read as it is: a geographic `.prj` or WKT, a GeoTIFF's own keys, an IAU code ending in
  `00` or `02`, or a projection RustGIS unprojects. Adding it says that the map, its scale bar and
  measurements take it for the Earth.
- **Refused.** A layer whose coordinates would land in the wrong place as longitude/latitude is
  refused, and the error says why:
  - projected metres the reader can't convert: a GeoParquet or GeoJSON whose system is another
    body's projection, a GeoPackage or FlatGeobuf one known only by its IAU code, or a projection
    RustGIS doesn't read;
  - geocentric X/Y/Z (a GeoParquet system);
  - longitude/latitude in another unit than degrees (a GeoParquet or GeoTIFF one);
  - longitudes counted west: planetographic systems, and projections of them, unless their axes
    say they count east. An Esri `.prj` has no axes, so a planetographic one is refused.
- **Exported.** Exporting such a layer as WGS 84 longitude/latitude says so. Exported in its own
  system, a vector file (a Shapefile's `.prj`, say) gives its datum only by the ellipsoid's axes,
  and that is said too. A GeoTIFF read with its own GeoKeys is written back with them and their
  citation. Projecting such a layer onto another ellipsoid (the Earth's) is refused. A layer known
  to be another body's only by an IAU code, or by an ellipsoid its reader doesn't keep
  (GeoParquet), keeps no system, so its export can't tell. Adding it says so instead: an export
  takes its coordinates for WGS 84 longitude/latitude, and one in a projection projects them as
  the Earth's.

## Define Projection

When a Shapefile's `.prj` is missing or incorrect, right-click its layer and choose
**Define Projection…** (also in Command Search). Enter the **source** coordinate system, such
as `EPSG:2263`, `ESRI:102033` or a WKT/PROJ definition, or search it by name (see
[Finding a coordinate system](maps.md#finding-a-coordinate-system)), then Apply. This reinterprets the native coordinate
numbers: it changes the layer's position, preserves attributes and selection, and can be undone
in one step. Use **Zoom To Layer** to see its corrected position. It does not modify the original
file. Saving the project keeps the definition. Shapefile, GeoPackage and FlatGeobuf exports use
it by default (see [Writing](#writing)).

This differs from changing the map's coordinate system, which only changes the display, or
exporting to another CRS, which converts coordinate numbers while preserving locations.
A layer read from a file keeps the file's own numbers, so Define Projection only relabels them. So
does a layer kept in a project saved by this release, which keeps its numbers in its own system.
A layer kept in a project saved by an older release holds its geometry in longitude/latitude, as
those releases saved it: its native numbers are first reconstructed through the previous CRS,
where small floating-point rounding differences are possible. A layer read from its file again
when the project opens keeps the file's numbers.
Edits already made to the layer are reinterpreted too. If the wrong CRS already discarded or
clamped coordinates, import the original file again to recover them accurately.

A feature whose `.prj` (or other declared system) gave it no place in longitude/latitude is kept
as the file holds it, so Define Projection places it once the right system is given. A layer
an older release read may have lost such features on import (it says so); Define Projection cannot
restore them. Choose **Import Original File…** in the dialog, or search for **Import Shapefile with
Projection…**. Enter the correct CRS before choosing the file. In the browser, pick the `.shp`
and `.dbf` together, with any sidecars, or choose a ZIP. The override replaces the `.prj` before
any conversion and applies to every Shapefile in a ZIP; other formats keep their own CRS.
This adds a new layer, so existing layer edits and styles are not transferred.

A member of a ZIP is named by the name stored, read as UTF-8, or, where that name isn't UTF-8, by
its Info-ZIP Unicode Path field if it has a valid one. In a name stored in a code page such as Big5 without that field,
the bytes that aren't UTF-8 become the replacement character (U+FFFD), and Add Data says how many
names did.

For Shapefiles in a ZIP, RustGIS matches decoded paths and base names ignoring ASCII case.
If two members match the same `.shp`, `.dbf`, `.shx`, `.prj` or `.cpg` component, the entire
ZIP is refused, even if it also contains unrelated layers. Keep each set in its own folder
or remove duplicate copies. An explicit CRS replaces the `.prj` and an explicit dBASE
encoding replaces the `.cpg`, so duplicates of a replaced component are ignored.

A streamed layer cannot be changed by Define Projection. Use **Load All Features** first (up
to the read limit), or import again with the override; streamed Shapefiles remember that
override when the project reopens. Layers whose import lost geometry must be imported again.

The same operations are available to scripts and the CLI:

```json
{"cmd":"layer.defineProjection","params":{"layer":"Parcels","crs":"EPSG:2263"}}
{"cmd":"layer.addData","params":{"path":"parcels.shp","crs":"EPSG:2263"}}
```

`layer.addDataBytes`, `layer.addUrl` and `layer.addDownload` also accept `crs` for zipped
Shapefiles. The source files and their `.prj` sidecars are never rewritten by either operation.

## RustGIS files

| File | Extension | Notes |
| --- | --- | --- |
| Project | `.rgis` (older `.rgisx` open too) | Saves streamed layers' local file paths relative to the project, not their features; a browser upload is kept inside. |
| Map, layer, style, color ramp, template, task, bookmark and layout files | `.rgismap`, `.rgislyr`, `.rgisstyle`, `.rgisramp`, `.rgistemplate`, `.rgistask`, `.rgisbookmarks`, `.rgislayout` | See [Project items](data.md#project-items). |
| Project package | `.rgispkg` | Everything, rasters included. |
| Plugin | `.rgplugin` | See [Plugins](../plugins.md). |
| Color ramps from other tools | QGIS style `.xml` and layer style `.qml`, GDAL color-relief `.txt`, GMT `.cpt` | Read as custom color ramps; see [Custom color ramps](cartography.md#color-ramps-from-other-tools). |
| Tone curves | Photoshop curves `.acv` (versions 1 and 4) | Read and written as a raster layer's tone curve; curves listed in order are composite, red, green and blue (a version 1 file's bitmap header sends each to the channel its bit names). A `Crv ` extension after the curves names each curve's channel: each channel it names takes its curve (a different curve it replaces is counted as `dropped.curve`), and the others keep theirs. Other bytes after the curves refuse the file. A curves file dropped on the desktop window opens as the selected raster's tone curve. See [Tone curve](data.md). |
