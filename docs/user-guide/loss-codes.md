# Data loss codes

RustGIS never drops or changes data silently. A notice says what happened, how much and where.
This page lists every loss code. A coded notice links to the entry that explains what changed
and what to do about it.

A code is never translated, renamed or reused, so a script can match on it.
[`rustgis-cli run --strict`](../cli.md#strict-runs) stops at a code that no `--allow` accepts,
Python raises it as [`rustgis.DataLossWarning`](../python.md), and the [MCP server](../mcp.md)
returns it under `losses`.

Not every loss has a code yet. Losses said without one are only notices, and don't stop a strict
run.

## Dropped

Dropped means data was left out and is not in the result.

### `dropped.legend` { #dropped.legend }

A map service offered legend pictures that RustGIS does not show, so they were left out. These are pictures with addresses that fail RustGIS's checks, are in another format, or past the limit on legends per layer.

**Where you see it:** adding a map service layer (WMS or similar) that offers legends.

**What to do:** Use a service with short HTTP or HTTPS addresses for its legend pictures.

### `dropped.tile-source-layers` { #dropped.tile-source-layers }

Source layer names that a vector tile service listed were left out of its tile layer: those past the first 64, and blank ones, ones past 200 bytes or ones with control characters. Where the layer keeps names, the source layers left out are not drawn.

**Where you see it:** adding a vector tile layer of an OGC API service with service.add.

**What to do:** Set the tile layer's styleLayers with map.setTiles, with a style layer for each source layer to draw, those it kept included, as styleLayers replaces its layers.

### `dropped.ring` { #dropped.ring }

A polygon ring was left out. Rings that could not be read, or that have no area, are skipped, and a format with no holes keeps only the outer edge of each polygon.

**Where you see it:** reading GeoRSS, GML, DXF, MapInfo or File Geodatabase data, or feature service answers in PBF; exporting polygons to GPX, or exporting 3D models and web scenes; running Generate Tessellation on a layer with a hole that has no usable outline, where the area inside the hole is covered too.

**What to do:** Correct the unreadable polygon ring in the source, or write to a format that holds holes, such as GeoPackage.

### `dropped.ring-side` { #dropped.ring-side }

A layer's source said its polygons lie on the left of their rings, and the file written doesn't keep that. A ring that goes around a pole without being cut at 180 degrees is read back as its smaller side, which may not be the side meant.

**Where you see it:** running a GeoLibre tool on a layer whose source says so, which is given GeoJSON; exporting a layer read from GeoParquet that declares `orientation: counterclockwise`, or from SQL Server geography, whose polygons have rings looping around a pole; Merge where only some of its inputs say so; Copy, whose GeoJSON text doesn't say it; and Paste of features copied in this session into a layer that doesn't say what their source does (pasting GeoJSON text from elsewhere says nothing, as the text declares no side). Each counts only the rings that would be read as another side. A plugin tool given such a layer as GeoJSON, which doesn't say the side, and a plugin reading it with `host.features` are counted the same way.

**What to do:** Cut such rings at 180 degrees and close them along the pole on the side meant before exporting, or save the project, which keeps it. For a GeoLibre tool, cut them in the layer before running it: the tool is given GeoJSON, whatever the project keeps.

### `dropped.extra-attributes` { #dropped.extra-attributes }

A row had more attribute values than the layer has fields, and the extra values were not kept.

**Where you see it:** reading a CSV file with rows longer than its header; the Repair Geometry and Check Geometry tools.

**What to do:** Add fields for the extra attribute values or remove those values from the input.

### `dropped.time` { #dropped.time }

A date-time was written to a date field, which keeps only the day, so the time of day was lost.

**Where you see it:** Calculate Field; editing or pasting table values into a date field; the Update tool.

**What to do:** Write to a date-time field to keep the time of day.

### `dropped.view-extent` { #dropped.view-extent }

An exported frame shows only the middle of the map view, because fitting the whole view into it would zoom the map out past its farthest zoom.

**Where you see it:** an animation exported as frames (`animation.export`) smaller than the map view, with keyframes near the map's farthest zoom; likewise a map (`share.exportMap`, PNG or GeoTIFF), an orbit (`map.exportOrbit`) or a time animation (`time.export`) given a size smaller than a view zoomed out near the farthest zoom. The notice gives how much of the view's width and height the frames hold (for a turned view's GeoTIFF, drawn north up, of the box around the view).

**What to do:** Set the keyframes at a closer scale, or export larger frames (up to 1920 × 1080). A map can be exported up to 8000 points a side, and an orbit up to 4096; zoom in before exporting them.

### `dropped.column` { #dropped.column }

A column was left out because its type cannot be held, its name repeats an earlier column's, or only one geometry column is read.

**Where you see it:** reading FileGDB, GeoPackage, FlatGeobuf, GeoParquet or feature-service PBF data, or a SQL Server geodatabase table.

**What to do:** Keep the source file. Convert unsupported columns to supported types or use a reader that supports them. Give repeated columns distinct names. Export additional geometry columns as separate layers before importing them.

### `dropped.shape-measure` { #dropped.shape-measure }

A File Geodatabase's area or length field (such as Shape_Area or Shape_Length) was left out. The geodatabase keeps these fields for each shape as stored, and RustGIS doesn't keep them in step, so after a clip or an edit they would describe the old shape.

**Where you see it:** reading a File Geodatabase polygon or line feature class.

**What to do:** Use Calculate Geometry to add areas and lengths for the shapes as they are.

### `dropped.copyright` { #dropped.copyright }

Copyright text could not be read or written in a raster's tag, or differs from the first input's and was not kept in the mosaic, or a credit was left out of a map's credit line.

**Where you see it:** reading a GeoTIFF or COG; exporting a raster or map as GeoTIFF or COG; Mosaic Rasters; exporting a map whose credits are longer than its credit line holds (500 characters).

**What to do:** Keep the source credits and include the required attribution when sharing the raster or map; shorten long layer credits (`layer.credit`) so the credit line holds them all.

### `dropped.georeference` { #dropped.georeference }

A GeoTIFF's embedded transform or coordinate system was set aside in favor of the corresponding value in its .aux.xml sidecar.

**Where you see it:** adding a local GeoTIFF whose sidecar and embedded georeferencing differ.

**What to do:** Check which georeference is correct. To use the embedded values, add a copy without the sidecar or correct the conflicting fields in the sidecar.

### `dropped.tile-band-metadata` { #dropped.tile-band-metadata }

A GeoTIFF drawn as a tile layer leaves out its band names, class names, wavelengths or RGB colour interpretations.

**Where you see it:** adding a GeoTIFF as a tile layer for a dated series, a data cube or embeddings.

**What to do:** Add the GeoTIFF with a bounding box to read a window with its band metadata.

### `dropped.value` { #dropped.value }

A value could not be kept and was read or written as empty (null). Examples are spreadsheet error cells, text in a date or yes/no column, and a result that is not a number. A setting of a layer or style that can't be read is left out, as if the file didn't give it, except a colour ramp with an unknown name, which is drawn gray.

**Where you see it:** reading a spreadsheet, Parquet, PostGIS or table-based source; reading DTED or GRIB rasters; Calculate Field; opening a project or importing a layout file whose halos or legend level styles can't be read; opening a project, or a map, layer or style file, whose symbol expressions, fills, colour ramp or reference scale can't be read; opening a project whose geoprocessing environment or measured graticules hold a value that can't be used; Change Detection (`raster.change`): with `"method": "ratio"` or `"percent"`, cells where the first raster is 0; with any method, a result past the range of 32-bit floats; Mosaic Rasters (`raster.mosaic`) with an `operator` other than `first`: values equal to the mosaic's no-data value; Exploratory Analysis (`data.explore`): NaN, infinite and other non-number values it left out; Data Engineering (`data.profile`): the same values, left out of a numeric field's min, max and mean; a GeoLibre Principal Component Analysis whose report can't be made into a table; pasting features (`edit.paste`) whose value for a joined field isn't what the join gives.

**What to do:** Correct the value in the source, or, on export, use a destination field that can hold it.

### `dropped.scale` { #dropped.scale }

A raster band's scale or offset was not applied, so its values are as stored rather than in the units the file says they mean. Examples are a band read with its stored values, a band whose values are indexes or classes, and a scale or offset that is not a usable number.

**Where you see it:** reading a GeoTIFF whose GDAL metadata or `.aux.xml` sidecar gives a band a scale or offset that isn't applied: added with `"scaled": false`, drawn as a tile layer without `"scaled": true` (a dated series, a data cube's file) or as embeddings, in a project saved before RustGIS applied scales, or a band whose values are classes or indexes, a raster with an alpha band, and a scale that isn't usable.

**What to do:** Multiply the values by the band's scale and add its offset (Raster Calculator), or fix the scale in the file's metadata or its .aux.xml sidecar.

### `dropped.cells` { #dropped.cells }

Cells of a raster, or of a tessellation, inside the area asked for were left out, because they could not be laid out in one grid with the rest of the area. An area across the antimeridian on a grid that does not go round the globe is one example, and one past the latitudes a map projection reaches is another. So were the values an ASCII grid holds past the cells its header gives.

**Where you see it:** adding the rows of a box of a GRIB record (`layer.addUrl` with `"bytes"` and `"bbox"`). IDW Interpolation, Ordinary Kriging and the Geostatistical Wizard give it too: a grid in degrees leaves out a row that would be centred past a pole, and a grid in Web Mercator stops at its limit of 85.05°. The notice says where the grid starts or stops instead. Generate Tessellation gives it when its Hexagon grid is laid in Web Mercator (the map's projection, or the globe) and the area goes past 85.05°, as Area: World always does, and Area: Map Extent on the globe or on a map zoomed out past its edge.

**What to do:** Where the notice says a box on each side reaches them, ask for one area on each side of the antimeridian; else read the whole raster. For a tessellation, choose a grid system that covers the globe (A5, H3 or S2), or a map projection that reaches the area. For an ASCII grid, check ncols and nrows in the header. For an interpolation, give a cell size that divides the latitudes asked for, or, near a pole, a `crs` that holds it, such as a polar stereographic one.

### `dropped.overlap` { #dropped.overlap }

Tiles of a raster mosaic overlap and hold different values there. The mosaic shows the first tile listed, so the later tiles' values in those cells were left out.

**Where you see it:** Add Raster Mosaic (`stac.addMosaic`), and **Download as mosaic** in the STAC Search pane. The notice gives how many values differed, at the detail the mosaic was read at.

**What to do:** Put the tile to show first in the list, or clip the tiles so they don't overlap.

### `dropped.outside-input` { #dropped.outside-input }

Cells of a raster were left without a value in a result because they lie outside another raster the result combines them with, so there was nothing to combine them with there.

**Where you see it:** Change Detection (`raster.change`), for cells of the first raster (`before`) that lie outside the second (`after`), or whose centre has no longitude and latitude to place it on the second. The notice gives their count. Cells where the second raster has no value inside its own extent are not counted: they have no value to compare there. Band Math (`raster.function` and `raster.functionChain` with `bandMath`) counts the cells the result leaves without a value that lie outside a raster resampled onto `layer`'s grid, where `layer` has a value in every band the expression reads; the notice gives their count and names the resampled rasters. An expression can leave some of them empty for another reason too, such as dividing by zero.

**What to do:** Use a second raster that covers the first one, or clip the first raster to the area both cover before running the command, so the empty cells are not mistaken for a result of no change.

### `dropped.calculation-result` { #dropped.calculation-result }

A calculation gave no result for some rows, or for some points along a line over an elevation raster, so the field or the elevation was left empty there, or a total the notice gives leaves them out or takes the ground there as level. The input may have no place that can be given in longitude and latitude, the result may be too large to hold, or a point may be off the raster or on no-data.

**Where you see it:** Calculate Field; Calculate Geometry Attributes; table statistics; Dissolve on lines, for repeated pieces it can't measure; an elevation profile (`profile.*`) with points off the raster or on no-data, which its minimum, maximum, gain and loss leave out; a distance over the surface (`raster.measure`) with such points, where it takes the ground as level, and a volume with cells of no data, which it leaves out; Profile Along Selected Lines, for lines it can't place; surface elevation for added features whose label point is outside the surface or has no data (a calculation rule may still supply `z`).

**What to do:** Check the rows the notice names (or its expression, for a calculated field). For an elevation profile or a distance over the surface, use an elevation raster that covers the whole line, or fill its no-data cells first (Fill No Data).

### `dropped.zm` { #dropped.zm }

Z (height) or M (measure) values were not kept.

**Where you see it:** reading malformed or overflowing KML altitudes, unreadable, overflowing or excess GML ordinates, GML boxes and envelopes expanded into flat rings, infinite ordinates in CSV or workbook WKT columns, unreadable DXF heights, unreadable elevations in GPX routes and tracks, infinite heights in LandXML, DXF or city-model lines, GeoJSON or TopoJSON positions with more numbers than a height, infinite values in a GeoPackage, Shapefile, FlatGeobuf, GeoParquet, File Geodatabase, PostGIS or SQL Server table, the curves of a SQL Server table, and its geographies larger than a hemisphere, which its server makes straight without theirs, the measures of a File Geodatabase's multipatches or heights and measures there that can't be read, the measures of an ArcGIS layer read in GeoJSON (its server leaves them out), infinite values in sources read through GDAL or DuckDB, or shapes with curves read through GDAL (it leaves their measures and some heights out as it makes them straight); exporting a layer whose Z or M values were dropped when it was read; exporting, copying, sharing or saving to a database table features that have Z or M values, where what is written doesn't hold them (a GeoPackage, Shapefile, FlatGeobuf, GeoParquet 2.0, PostGIS table or CSV with WKT holds both, GeoJSON, GeoParquet 1.1, KML, KMZ and GPX heights only), or can't be told from no data there (below -1e38 in a Shapefile); a GeoJSON line with Z or M values given to Cut Polygon or Reshape (`edit.cutPolygon`, `edit.reshape`), or a geometry with numbers past the height given to Create Feature or Set Geometry (`edit.addFeature`, `edit.setGeometry`); Set Geometry or Merge Features where the original vertices and edges cannot supply a value, or a shape brought back from an offline area; Cut Polygon or Reshape where vertices at one place had different values, of which one vertex's are kept.

Overlay tools also report a new vertex where its source edges cannot supply a value, and a position where coincident source vertices with different values become one.
Repair Geometry and Check Geometry report features whose unusable geometry was left out. Repair Geometry also counts valued vertices in unusable line parts or polygon rings it discards. Bend Lines counts new arc vertices without source values. Vector to PMTiles counts the features whose heights or measures its tile geometry cannot carry.

**What to do:** Keep the source file where heights or measures matter. GeoPackage, Shapefile, FlatGeobuf, GeoParquet, File Geodatabase, PostGIS or SQL Server tables, ArcGIS layers, GML, CSV and workbook WKT columns, and sources read through GDAL or DuckDB keep both where the geometry supports them. Exceptions include File Geodatabase multipatches, SQL Server curves and geographies larger than a hemisphere, GML boxes and envelopes, and the measures and some heights of layers with curves read through GDAL. GeoJSON, TopoJSON and KML keep heights. LandXML, supported DXF entities and city-model lines also keep vertex heights. To export features with both, write a GeoPackage, Shapefile, FlatGeobuf, GeoParquet 2.0, PostGIS table or CSV with WKT. GeoJSON, GeoParquet 1.1, KML, KMZ and GPX keep heights on export. GPX omits polygon holes and their heights.

### `dropped.unreadable-z` { #dropped.unreadable-z }

A supplied height on an entity could not be read. Vertex heights are left missing. Some entities that supply only an elevation field use zero there. An unreadable block or INSERT placement height stops the import and names the block.

**Where you see it:** reading DXF.

**What to do:** Correct the unreadable height in the source drawing, or remove it if zero is intended.

### `dropped.crs-name` { #dropped.crs-name }

A coordinate system's name or definition could not be written with the data, so the file holds the coordinates without it.

**Where you see it:** exporting to a Shapefile (no .prj file) or to CSV; exporting layers on another body than the Earth; reading Zarr stores; a GeoLibre **Reproject Vector** output that can't be held in the system asked for.

**What to do:** On reading, give the coordinate system in a form RustGIS reads ("crs" when adding the data, or Define Projection); on export, keep the source's coordinate system definition with it, or export in WGS 84, which every format can name.

A **Reproject Vector** output kept in WGS 84 is not one with an unknown system: its coordinates are already longitude/latitude, and it is placed right. Leave it in WGS 84 rather than use Define Projection, which would read those degrees as the asked system's units and move it. To have it in another system RustGIS knows, export it with `share.exportLayer` and that `crs`, to a format that keeps a system (GeoPackage, Shapefile), which converts it.

### `dropped.vertical-crs` { #dropped.vertical-crs }

A vertical system for heights is not kept: one a coordinate system gives, so heights are read as they are, without it, or a layer's own, which an exported file does not say.

**Where you see it:** exporting a layer whose heights are in a known vertical system to GeoJSON, whose heights are above the WGS 84 ellipsoid, to a Shapefile or a PostGIS table, whose `.prj` or SRID gives the horizontal system alone, or to a GeoPackage, FlatGeobuf or GeoParquet in a coordinate system it can't be written beside, such as a local one (otherwise these three are written with it, and GeoParquet refuses a horizontal system with no EPSG code); exporting heights to a coordinate system that names another vertical system than theirs, such as `EPSG:7415`, since they are written as they are, not converted; reading a `.prj` or other coordinate system text that gives a vertical system after its horizontal one, `,VERTCS[...]`, or in a compound system (`COMPD_CS[...]`, `COMPOUNDCRS[...]`), into a layer that keeps no heights, a raster, or when it is not one EPSG has (not every reader says it yet: see [Coordinate Systems and Accuracy](coordinates.md)); reading a GML feature whose compound `srsName` names a vertical system RustGIS can't read, or a GML layer whose heights use different vertical systems; publishing a layer in another system back to a Shapefile with such a `.prj`, which is replaced; adding an ArcGIS layer whose description names a vertical system that isn't one EPSG has, or names one when the layer is read in GeoJSON, which has no place for it. Reading heights above the ellipsoid, from a file or a plugin (`"ellipsoidal"`), gives it when they can't be recorded so: when they are in another unit than metres or on another datum than the coordinates, when RustGIS has no conversion from that datum to WGS 84, when the system is only read as longitude/latitude, such as another body's, and for an ArcGIS layer. They are recorded as in an unknown vertical system. An edit published in the file's own system keeps its `.prj` as it is. A tool that reads several layers, such as Merge, gives it when their heights are in different vertical systems, or one's isn't known: the heights are as they were in each layer, and the result's vertical system is recorded as unknown. Reading KML reports the absolute altitudes whose EGM96 reference is lost when the same layer holds relative or clamped altitudes. KML and KMZ export reports heights whose reference is unknown or differs from EGM96. GPX export reports that it writes the given height numbers, which are read as metres, without recording their vertical system.

**What to do:** Nothing changes in x and y. Where heights matter, note the vertical system the message names, and compare heights only with data in the same one. A layer with heights is never published over a `.prj` that names their vertical system in this way: the publish is refused, so export a copy instead.

### `dropped.epoch` { #dropped.epoch }

The date the coordinates are valid at (the coordinate epoch) was not kept, so positions are read as if the coordinate system did not change over time.

**Where you see it:** adding a GeoParquet file that gives an epoch (reading one for a catalog search or as embeddings is refused instead), or a GeoPackage whose coordinate system row gives one (the `epoch` column).

**What to do:** Keep the source file where the epoch matters, or convert the coordinates to a system that does not move with the ground before adding them.

### `dropped.feature` { #dropped.feature }

Whole features, rows or items were left out because they could not be read, are not supported, or were replaced by a later GeoJSON `"features"` member.

**Where you see it:** reading GeoJSON, GeoRSS, OpenStreetMap, spreadsheet, GRIB, GrADS or point-cloud (LAS and LAZ) files, reading back a GeoLibre tool's vector output, scanning the images in a GeoTIFF read in place, and running the Geostatistical Wizard, IDW Interpolation, Ordinary Kriging, Kernel Density or Aggregate Points to Grid. Points Along Lines gives it for point features and for lines with no measurable segment, and Tabulate Intersection for zone or class features with no polygon. Simulation gives it for a feature it makes no points in: one with no geometry, a point or line, or a polygon with an empty, zero-area or non-finite extent or a place that can't be given in longitude/latitude. Union, Symmetrical Difference and Update give it for a feature of the overlay or update layer left out for having no polygon or no area (Update writes a polygon whose parts have no area as it is): Update writes every usable feature, and Union and Symmetrical Difference write its part outside the input (Union also joins overlapping parts to input rows), so the left-out feature's attributes appear nowhere in the output. Clip, Erase, Split, Intersect and Identity give a plain notice instead (Clip gives the same plain notice for a single polygon with no area): they never write a row of the overlay or mask layer's own, and a feature with no polygon or no area gives them nothing to cut or join, so their output is the same. A feature service read page by page (by a command or the app's service dialog) gives it when a page or a description it needs can't be read, or its pages can't be followed, and the rest of the features aren't read. A layout chart drawn as a range gives it for the rows it leaves out with a value in only one of its two fields, past its "bars" limit or past a number's range, and the features with no number in them.

**What to do:** Correct those features in the source, or read the source in the way the notice suggests.

### `dropped.unread-feature` { #dropped.unread-feature }

A layer read in place held only the features loaded for its view, so the command looked at those and not at the rest of the layer.

**Where you see it:** selecting (Select All, Switch Selection, Select By Attributes and selecting by rectangle, polygon or radius), Explore, Profile, Domain, Similar Records and the Workflows commands on a layer read in place from its file or database, when not all of it is loaded.

**What to do:** Load All Features on the layer (`layer.loadAll`), which clears its selection, then run the command again, first selecting again whatever it started from.

### `dropped.geometry` { #dropped.geometry }

A feature's geometry could not be read or written, or its place can't be given in longitude and latitude. The feature was kept without its place, the place was left out, or the place was kept as the file holds it and doesn't draw.

**Where you see it:** reading CSV with WKT, GPX, LandXML, TopoJSON or MapInfo data; reading a GeoParquet with a feature of several parts, of which only those that can be read, of one type (points, lines or polygons), are kept; exporting layers with a place the target coordinate system cannot hold; exporting 3D models and web scenes, or running Repair Geometry, IDW Interpolation, Ordinary Kriging, Kernel Density, Aggregate Points to Grid or Generate Tessellation; reading data in a coordinate system that cannot give some of its places in longitude and latitude (a File Geodatabase, GML, DXF, LandXML, MapInfo, Shapefile, GeoJSON, LiDAR, CityGML, CityJSON or feature service layer, or any other layer read whole), or Reproject Vector's output.

**What to do:** Correct the geometry in the source; when the notice names a coordinate system, give the one its coordinates are in.

### `dropped.bent-vertices` { #dropped.bent-vertices }

A line with more than two vertices was bent between its two ends, so the vertices between them were left out.

**Where you see it:** Bend Lines; the notice says how many lines.

**What to do:** Keep the input layer where its path matters, or run Split Line At Vertices first to bend each segment on its own.

### `dropped.mask` { #dropped.mask }

A layer's mask was cleared because its map no longer has a compatible mask layer by that name, or
left out of a web map, web scene, web layer or web style, which draw each layer whole.

**Where you see it:** Paste Layers, Add Layer File, and removing a polygon or raster layer that
masks another layer (including as part of removing a group); sharing a masked layer as a web map,
web scene, web layer or web style.

**What to do:** Copy or add the mask layer with the layer it masks. For a web item, clip the layer to
the mask first, or share a picture of the map, which keeps it.

### `dropped.mask-coverage` { #dropped.mask-coverage }

Part of a mask lies past the squares of a raster that have four valid cell centres (outside the raster's edge or on no-data), so the contours stop short of the mask's boundary there.

**Where you see it:** Contour (`contour`), when a `mask` polygon layer reaches past the squares of four valid cell centres (past half a cell inside the raster's edge, or across no-data cells). The notice gives how much of the mask's area has no contour coverage.

**What to do:** Use a raster that covers the whole mask (with at least a half-cell margin outside its boundary), fill its no-data cells first (Fill No Data), or shrink the mask to the valued area.

### `dropped.color-table` { #dropped.color-table }

A raster's colour table was not kept: its colour indexes were resampled as grey values, or written to a plain GeoTIFF, which holds a table only when it is written from band 1 alone of an 8-bit raster whose values and no-data value are all whole numbers from 0 to 255, so the result is drawn in greys, not in the table's colours.

**Where you see it:** a resample by a factor (`raster.process` with the `resample` operation) of a
raster with a colour table, held or read in place from its file, and an export of one to a plain
GeoTIFF (`share.exportRaster`).

**What to do:** Draw the result with a colour ramp or classes; where the table's colours must be kept at a coarser size, export the map at a lower resolution instead of resampling the raster.

### `dropped.class-names` { #dropped.class-names }

A raster's class names were not kept because resampling can mix the values they describe.

**Where you see it:** georeferencing or projecting a raster with bilinear, cubic or average resampling.

**What to do:** Use nearest-neighbour or mode resampling to keep class names, or set the class names again on the resampled values.

### `dropped.transparency-mask` { #dropped.transparency-mask }

A TIFF's internal transparency mask was left out, so masked pixels show their stored values.

**Where you see it:** reading tiles from a GeoTIFF in place.

**What to do:** Read the TIFF whole if it fits, or make a smaller copy that retains its transparency mask.

### `dropped.photo-position` { #dropped.photo-position }

A picture's EXIF held a GPS position that was not used, or one that could not be read: the picture was read as a raster without coordinates.

**Where you see it:** adding a geotagged JPEG with `"as": "scan"`, adding a JPEG whose GPS position can't be read (out of range, or past what the photo reader accepts) so that it opens as a picture without coordinates, and opening a project that holds it.

**What to do:** To see where it was taken, add it without "as": "scan" and with no world file placing it, as a point in the photo layer (not when its position could not be read); to place the picture itself, georeference it.

### `dropped.over-limit` { #dropped.over-limit }

RustGIS included only part of the data because it is past a size limit.

**Where you see it:** reading point-cloud (LAS and LAZ), DXF, GML, KML or photo data, a raster with a very long list of class names, sharing a web map, web layer viewer, web scene or locator, or publishing to GeoLens a layer with more than 500 field aliases, or with an alias or a name longer than 500 characters; opening a project with more layouts than are held; importing a QGIS project or style with label rules past the first 64 (or past 256 read or nested more than 32 deep), diagram categories past the first 16, annotations past the first 100,000, or print layouts or pages past the 200 layouts an import makes; opening a project, or importing a map, layer or style file, with label classes past the 64 a layer holds; opening a project or importing a layout file with more layout elements than are held; importing the maps of a project that holds more than are taken; opening a project, or importing a map, layer or style file, whose label expressions (in the Default class and the named classes that are kept) are longer than 10,000 characters or are written as a list of more than four entries; adding a feature service layer whose server sends only its first features (its record limit) or one page of them, or whose pages reach RustGIS's own limit on rows, linked pages or memory; running Simulation with a field that asks for more than 100,000 points in a polygon, or where its random tries run out, which polygons that fill little of their extent use up fastest.

Opening a project or importing a map, layer, group or style also reports line strokes past the
16 held in each stack, including class-specific stacks.

**What to do:** Use less data at once, such as by filtering or clipping the source first, or keep fewer fields (columns) in it. In Simulation, lower the rate or count, simulate fewer polygons at a time, or split multi-part and thin polygons first.

For a label expression dropped while opening a project, or importing a map, layer or style file, shorten it to
10,000 characters or fewer, or cut its list to at most four entries. One way is to split it across label classes
whose clauses take different features; hide the Default class or give it a clause too, since it otherwise takes
every feature.

### `dropped.glyph` { #dropped.glyph }

Text characters were left out of a drawing because the fonts available to RustGIS do not have glyphs for them.

**Where you see it:** drawing maps, layouts and reports on screen or exporting them. A whole label
may be left out, or a fallback shape may be used for a character marker.

**What to do:** Make a font that covers those characters available to RustGIS and draw or export again.
For Japanese, Chinese or Korean, try Noto Sans CJK.

### `dropped.effect` { #dropped.effect }

A layer's drop shadow or outer glow was left out of a drawing, in whole or in part, because there
wasn't memory for it, because a tilted view's extrusions cast none of it, or because a shadow's
offset moved it mostly outside the layer's legend rows. Or a layer's extruded features were drawn
over one another without its feature blend.

**Where you see it:** drawing a map on screen, or anything that draws one (a map export, a layout,
report or presentation, a preview, an animation or a shared item), with a layer that has a drop
shadow or an outer glow, when:

- there isn't memory for the pictures the effect is cast with, so the layer is drawn without it;
- a heat map's heat just past the map's edge reaches the effect's pad and there isn't memory for
  its grid there, so that heat casts none;
- the view is tilted and the layer's polygons are extruded: the extrusions stood up cast none of
  it, while the flat map under them draws it. This is said for such a layer whether or not its
  extrusions are in view;
- a layout's legend has rows of the layer, and there isn't memory for the pictures a row casts the
  effect with under its swatch, so the row draws its swatch without it;
- a layout's legend has rows of the layer, and the shadow's offset moves the swatch's shape more
  than half out of its row, so the row shows only part of the shadow or none.

And with a layer whose extruded polygons have a [feature blend](cartography.md#layer-effects) other
than Normal, in any view.

**What to do:** Export a smaller map or page, or draw a smaller view, which may leave memory for
it. In a tilted view, set the tilt to 0: a view with no tilt casts the effect under the extruded
layer. In a legend, a taller legend patch or a smaller shadow offset may show it. For extruded
features, turn the extrusion off, or set the layer's feature blend to Normal.

### `dropped.legend-swatch` { #dropped.legend-swatch }

A layer's legend swatch was left out because there wasn't memory for its picture.

**Where you see it:** exporting or drawing a layout, report or presentation whose legend draws a
composited swatch for a layer (a see-through, stacked, reference-scaled or overhanging line or
polygon swatch, a see-through or oversized point swatch, or a block of nested sizes that is
see-through or has a marker too large for its box), when there isn't memory for the swatch's own
picture.

**What to do:** Export a smaller page or at a lower dpi, or make the legend or its patch smaller,
which may leave memory for it.

### `dropped.off-page` { #dropped.off-page }

Part of a layout element lies past the page's edge, so the export cut it there, or the whole element
is off the page and the export left it out.

**Where you see it:** exporting a layout to PNG, PDF or SVG (or a region of its page to PNG), a
map series, or a report whose pages draw a layout, with a line or arrow, shape, picture, legend,
north arrow, profile, table, chart or other element that runs past the page. A map frame is said
only when more than half of it is off the page, as a frame may bleed past the edge on purpose. The
ink of texts and scale bars that run off the page is said by their own notices; their background is
said here. Placing, moving or resizing an element, or changing the page's size, says the same
before any export, without a code.

**What to do:** Move or resize the element so it lies inside the page, or make the page larger.

### `dropped.pdf-appearance` { #dropped.pdf-appearance }

The PDF renderer could not draw some content, a mask or an annotation, so it was left blank or left out.

**What to do:** Check the affected page against the original PDF.

### `dropped.placement` { #dropped.placement }

A PDF page's or world file's coordinates were left out, because the PDF stores them in a form RustGIS does not read (OGC /LGIDict), or the world file or its `.prj` could not be read or used, or differed from a GeoTIFF's own tags: the raster opens without them, or keeps its other coordinates.

**What to do:** For a PDF, export the map again with coordinates in an ISO 32000 viewport. For a world file, put a readable world file and matching .prj beside the image and add it again, or check which coordinates are right.

### `dropped.package-document` { #dropped.package-document }

An ArcGIS package's project, map, layer or layout file (.aprx, .mapx, .lyrx, .pagx, .mxd, .lyr) was left out: RustGIS opens the data the package holds, not how ArcGIS draws it, so its symbols, labels and layout are not used.

**What to do:** Style the added layers in RustGIS, or export the map from ArcGIS as a PDF or a picture to see it as drawn there.

### `dropped.package-data` { #dropped.package-data }

An ArcGIS package held data outside the folders RustGIS opens (its commondata folder and its newest version folder), in folders nested too deep to look through, in folders or files that couldn't be read, in text files, which may be tables (each is read as one when added by itself), or in files no reader of RustGIS opens, so it was left out.

**What to do:** Add what RustGIS reads of that data by itself: by its path in the package with Add Data's "layer", or from the folder the package was unpacked to, in the packages folder. Data in a format no reader of RustGIS opens stays in that folder: convert it with a program that reads it.

### `dropped.unreadable-layer` { #dropped.unreadable-layer }

A layer's data couldn't be read (its file is missing or unreadable, or its source refused the read), so the layer is in the project without its data: maps, exports and tools leave it out until it is read. The layer and its link to the data are kept and saved unchanged.

**Where you see it:** opening a project or importing maps whose vector or raster layers can't be read as they are read with it, or whose tile layers' files are missing, one notice per kind naming the layers, and a layer linked to a local file whose read fails. A raster read after the project shows (in the background or in place) that fails and leaves the layer out of the map also uses this code; an overview that fails or is cancelled while the layer still draws keeps an uncoded notice, and a tile archive that is there but damaged isn't checked as the project opens. A raster whose file is read, however it lands, as the other kind than its map (a local engineering drawing on a map with a place on the globe, or the other way round) isn't shown there, said with this code. `--strict` stops on it; `--allow dropped.unreadable-layer` lets a script go on without those layers.

**What to do:** Restore the file and open the project again, or point the layer at its data with Repair Data Source. A raster read as the other kind than its map: add it to a map of its own.

### `dropped.package-item` { #dropped.package-item }

An ArcGIS package held a geoprocessing toolbox (.atbx, .tbx, .pyt), an ArcGIS style (.stylx, .style), or a style beside a dataset or a text file (.qml, .sld), none of which is used when the package is added, so it was left out.

**What to do:** Use the toolbox or the ArcGIS style in ArcGIS; the package's data is added without them. A QGIS style (.qml) beside a file, with exactly its name, is applied when that file is added by itself, from the folder the package was unpacked to; apply one beside a geodatabase to its layers with Import QGIS Style. RustGIS does not read a .sld style.

### `dropped.anchored` { #dropped.anchored }

A layout element anchored to a place on a map frame was left out of the export, because the frame doesn't show that place.

**Where you see it:** exporting a layout to PNG, PDF or SVG (or a region of its page to PNG), or a
map series, with an element whose anchor the frame doesn't show on the page, or on some page of the
series: the place is outside the frame, off the Earth in its projection, or on the far side of a
globe, or the frame's map isn't in the project. The Layout view leaves it out the same way, without
a code.

**What to do:** Move the frame's centre or change its scale so the place is inside it, change the
element's anchor, or remove the anchor. If the frame's map is missing, put the map back or point
the frame at another one.

### `dropped.section-line` { #dropped.section-line }

A map frame's section line was left out of the layout because the frame can't draw it (its place is outside the frame, for one), or was drawn without the names at its ends because the frame has no room for them, or with tick marks left out (past the first 100, or where the line runs off the ground). The notice says which, and why.

**Where you see it:** adding or changing a section line, the Layout view, and exporting a layout, a
map series or a report. The Format pane says it under the section too, except for ticks.

**What to do:** Move the section line, or the frame's centre or scale, so that all of it is inside
the frame, make the frame larger or its shape wider where the names have no room, and give the
ticks more km between them.

### `dropped.profile` { #dropped.profile }

A layout profile, or part of it, was left out: the whole profile, where it can't be drawn; stretches of its curve, where the section line has no data or runs off its raster; its polygons' colours or patterns, or polygons whose coordinates couldn't be converted to longitude and latitude; labels with no room; or section ticks past the first 100. The notice says which.

**Where you see it:** adding a profile, or changing what it reads or its exaggeration; changing its
frame or section line, or stepping a map series, where that leaves it off its map's scale; the Layout
view; and exporting a layout (or a region of its page), a map series or a report.

**What to do:** Fix what the notice gives as the reason; move the section line to where the raster has data; check the polygon layer's coordinate system for polygons that couldn't be converted; make the profile larger for its labels; and give the ticks more km between them. A profile doesn't draw patterns, so tell those classes apart by colour or labels.

### `dropped.anchor-unlinked` { #dropped.anchor-unlinked }

A layout element that followed a place on a map frame is no longer anchored, because the frame was deleted. It keeps the place its box was set at.

**Where you see it:** deleting a map frame (Delete Element, `layout.removeElement`, a script or a
task) that other elements are anchored to. The notice names them.

**What to do:** Anchor the element to another map frame, or move it to where it should be.

### `dropped.curve` { #dropped.curve }

A curves file held curves a raster layer's tone curve has no channel for, or more than one curve for the same channel, and those were not read: curves past the fourth in a file that lists them in order (often a CMYK or Lab file's), in a slot past blue in a version 1 file whose header is a bitmap of channels, or in a slot past blue of its Crv extension, when they change tones; and a curve its Crv extension replaces with another for the same channel. A curves file doesn't record its colour mode: curves listed in order are read as composite, red, green and blue, a bitmap header's go to the channels its bits name, and an extension's to the channels it names.

**Where you see it:** reading a Photoshop curves file (`.acv`) into a raster layer's tone curve
(`raster.curve`). A curve past the fourth, or past blue, that leaves every tone as it is isn't a
loss and isn't counted, nor is an extension's curve that repeats the one its channel already has.

**What to do:** Make the curve in RustGIS, or save it from an RGB image in the image editor, so the file holds the composite, red, green and blue curves.

### `dropped.class-style` { #dropped.class-style }

Class labels or colours set by hand on a raster layer drawn by Classify were left out because its classes changed (other breaks, another number of classes or another band), another colour ramp replaced the colours, or another Symbology type or a band combination replaced Classify.

**Where you see it:** applying `raster.symbology` of type `classify` again, from a script or the
Symbology pane, when the new classes don't match the old ones, or with another colour ramp, which
replaces the colours set by hand; choosing another colour scheme (`layer.ramp`) does the same, and so
does a mask (`raster.mask`) that changes the breaks a method works out. Another type of
`raster.symbology` (Stretch, Unique Values…) or a band combination (`raster.bands`) replaces
Classify with its labels and colours. Breaks typed by hand (`manual`) keep the labels and colours
while there are as many classes, any method keeps them on the same breaks, and the same colour
scheme keeps the colours. Importing a QGIS style onto the layer (`style.importQgis`) or pasting
another layer's symbology (`layer.pasteSymbology`) replaces its whole style, these included,
without this code.

**What to do:** Set the labels or colours again on the new classes, or apply the earlier breaks again (Undo brings them back).

### `dropped.shapefile-companion` { #dropped.shapefile-companion }

A Shapefile had several spellings of a companion file and was read with just one of them.

**What to do:** Keep only the intended companion file beside the Shapefile before reading it again.

### `dropped.archived-sidecar` { #dropped.archived-sidecar }

A file beside a GeoTIFF in a zip archive was not kept with the layer: its `.aux.xml` or world file applies to this session only, or its world file, `.prj` or external overviews were not used.

**Where you see it:** adding a GeoTIFF member of a zip archive (`layer` naming the member) that has an `.aux.xml`, a world file or an `.ovr` beside it in the archive.

**What to do:** Unzip the archive and add the GeoTIFF by itself, with a readable world file and .prj or .aux.xml beside it (external .ovr overviews aren't read for any GeoTIFF).

### `dropped.recovery-commands` { #dropped.recovery-commands }

Some unsaved changes couldn't be restored after RustGIS closed unexpectedly. Copies skipped because they are damaged or need a newer version stay on disk.

**What to do:** Do the step the message names, and any after it, again. If no step is named, do your last changes again. If the copy needs a newer version, update RustGIS to restore it.

### `dropped.checkpoints` { #dropped.checkpoints }

The oldest checkpoints of the project were dropped, past the number or the memory kept for them.

**What to do:** Save a copy of the project for any state you need to keep longer.

### `dropped.session-commands` { #dropped.session-commands }

A session script leaves out commands, or has them only as comments: the session log no longer held them (past its limit, cleared, or run while it was off), or they can't be run as they ran (they failed, their parameters were cut or had secrets taken out, or a file they read is gone).

**Where you see it:** `project.sessionScript`, which writes the session as a script.

**What to do:** Read the comments in the script: fill in what was taken out, or do the steps it names again by hand. Turn the session log on before work you want a script of.

### `dropped.recorded-step` { #dropped.recorded-step }

A recording stopped while a tool started in it was still running, so the tool's step was left out. When that was its only step, no task was made.

**Where you see it:** Stop Recording in the browser, while a GeoLibre tool started in the recording runs. Such a tool can't be cancelled there, so the recording doesn't wait for it.

**What to do:** Add the tool to the task as a step by hand. With no task made, record again and stop the recording once the tool has ended.

### `dropped.source-details` { #dropped.source-details }

Details of a saved data source were left out: ones this version doesn't support, when this session replaced its configuration, or ones given that can't be kept.

**What to do:** Review the saved data source and give its details as short text, or re-enter unsupported ones in a version of RustGIS that supports them.

### `dropped.sort-order` { #dropped.sort-order }

A file written again no longer says its rows are sorted: they are written in the layer's order, which edits may have changed.

**Where you see it:** publishing a layer's edits back to its GeoParquet (Publish to Source).

**What to do:** If a program relies on the file's sort order, sort the file again with that program after publishing.

### `dropped.reference` { #dropped.reference }

Something that refers to an item that isn't there, such as a layout element or map series tied to a map frame its layout lacks, was left out.

**Where you see it:** opening a project, importing a layout file, or deleting a field
(`edit.deleteField`) used as a relationship key; exporting a layout, or changing the titles, text
size or order of a bivariate key, when the key's layer, or its frame's map, is no longer there, so
the key draws an empty placeholder; giving a bivariate key another layer, whose classes its order
doesn't name.

**What to do:** Correct the file so it holds the item referred to, or add what was left out again. After deleting a relationship's key field, Undo brings the relationship back; otherwise define it again.

### `dropped.symbol-layers` { #dropped.symbol-layers }

Symbol layers of an imported style past the most a layer holds were left out: a line symbol's strokes, a marker symbol's layers or a marker line's own symbol layers past the first 16, a fill symbol's fills past the first 8, or a line or fill symbol's layers past the first 64, so the layer draws its bottom ones. A fill symbol's outlines under its last one are left out too, as a polygon draws one outline, and a symbol nested more than 64 elements deep in its file (pattern fills' and arrow lines' symbols inside one another). An interpolated line's layer is left out where nothing of it is drawn, its values or widths all outside what it draws, where it shows only between two clear ends, or where it has no colour that reads.

**Where you see it:** importing a QGIS project or style (`.qgs`, `.qgz`, `.qml`).

**What to do:** Merge symbol layers in the source style so that it has no more than that, or draw the rest as a copy of the layer above it; for outlines, keep one per fill symbol, or draw the others as a line layer of the polygons' outlines.

### `dropped.style-effect` { #dropped.style-effect }

Draw effects of an imported style were left out: the drop shadows and outer glows of annotations', layout items', marker lines' markers, pattern fills', arrow lines', point clusters' and point displacements' own symbols, a group's draw effects where its layers are drawn as one, a second shadow or glow where one is already read (in one effect stack, a renderer inside another, or symbol layers beside the renderer's), shadows and glows that only change the next effect (QGIS's modifier draw mode), and effects RustGIS has none of (inner shadows and glows, blurs, colour effects, transforms, stacks inside a stack and the like).

**Where you see it:** importing a QGIS project or style with draw effects (`.qgs`, `.qgz`, `.qml`).

**What to do:** To draw one, set the layer's Shadow or Glow in RustGIS (its Effects); for an effect RustGIS has none of, change the source style to a drop shadow or an outer glow on its renderer.

### `dropped.qgis-export` { #dropped.qgis-export }

A layer's look was exported as a QGIS style (`.qml`) without part of it: settings a style written by RustGIS doesn't hold yet (label callouts, other places tried round a point and every label drawn where they crowd, labels moved by hand, which QGIS keeps beside its style, classes of an empty value, diagrams, colours, outline widths and angles from expressions (and a field's angle under one) on a marker of several marks, colours and widths from expressions (widths by a field's range of values too) on a line of several strokes or a polygon of several fills, sizes from fields or expressions on marks of no size or of a symbol of no size, and masks), that a QGIS style doesn't hold (definition queries, which QGIS keeps on the layer as its filter rather than in its style, time windows, and the heading over a layer's classes in the Layers pane), that QGIS has no setting for (hexagon and square bins, display filters, draw priority, an extrusion's base and its walls facing away, labels' viewing distances, two lines or smaller sizes tried where a label doesn't fit, an order by expression, room kept round a label, duplicates left out, crowded labels moved apart, labels curved along or turned square to another layer's lines, names fitted to their lines, and other places tried along a line or inside a polygon), that a QGIS style can't keep undrawn (Merge features or Fill outside polygons, a heat map, clusters or displacement on a layer that isn't of points, clusters or displacement under a heat map, or an extrusion on a layer that isn't of polygons, or sizes, fill colours and angles from fields or expressions on layers RustGIS doesn't draw them on, each kept but not drawn), or that a QGIS renderer can't hold (an extrusion of a layer with classes or proportional symbols, in degrees, or of a height QGIS's 2.5D renderer can't take, written flat, and the point symbols kept under a heat map).

**Where you see it:** exporting a layer's style as a QGIS style (**Export QGIS Style…** in the Symbology pane, `style.exportQgis`).

**What to do:** Set what was left out again in QGIS after loading the style, or keep the layer's own look in a RustGIS project, which holds all of it.

### `dropped.web-blend` { #dropped.web-blend }

A layer's blend mode was left out of a web map, web scene, web layer, web style or web tiles, which draw each layer in the Normal blend.

**Where you see it:** sharing a map or layer as one of these (`share.webMap`, `share.webScene`,
`share.webLayer`, `share.webStyle`, Hosted Imagery's tiles), when a layer in it has a [blend mode](cartography.md#layer-effects)
or [feature blend](cartography.md#layer-effects) other than Normal.

**What to do:** Set the blend again in the program that shows the item, if it has one, or share a picture of the map, which keeps it.

### `dropped.arrow-line` { #dropped.arrow-line }

Arrow lines of an imported style, or parts of them, were left out: an arrow line without its fill symbol, and the data-defined settings of an arrow line (its colours, widths, heads, offset and kinds), of its fill symbol, or of a line symbol holding an arrow line.

**Where you see it:** importing a QGIS project or style with arrow lines (`.qgs`, `.qgz`, `.qml`).

**What to do:** Set the arrow's colours and outline width in the source style without data-defined overrides and give it a fill symbol, or set the layer's arrow in RustGIS (its Symbology).

### `dropped.preset-setting` { #dropped.preset-setting }

A relief preset held settings this version doesn't apply from a preset (a newer RustGIS saved them, or a key a preset doesn't take): the light was applied without them, the preset itself keeping them, or the preset was removed with them.

**Where you see it:** applying a Shaded Relief preset (`raster.reliefPreset`), or removing one (`raster.saveReliefPreset` `"remove"`).

**What to do:** Apply the preset in the RustGIS that saved it, or set those settings on the layer by hand where this version has them.

### `dropped.relief-color` { #dropped.relief-color }

A Shaded Relief's tones (its shadow, flat-ground and highlight colors), its color ramp or its colored light were left out because another way of coloring the relief replaced them: tones replace a color ramp or a colored light, a color ramp or a light color replaces the tones, as a relief takes one of them, and another Symbology type than Shaded Relief replaces the tones with its own colors.

**Where you see it:** giving a toned relief a color ramp or a light color (`raster.symbology`, or a color scheme with `layer.ramp`), giving tones to a relief that has a ramp or colored light (`raster.symbology`), choosing another Symbology type for a toned relief (`raster.symbology`), or applying a relief preset that holds tones to a layer with a color ramp (`raster.reliefPreset`), which leaves the tones out.

**What to do:** Set the one that was left out again, keeping only tones or a color ramp and colored light on the layer (Undo brings back what the layer held before the command); for a preset's tones, make the relief grey (`"grey": true` on `raster.symbology`) and apply the preset again.

### `dropped.legend-setting` { #dropped.legend-setting }

A legend dropped what it held for a layer, such as its label, its class labels or the classes it
leaves out, because the layer was renamed to a name another layer already has, and a legend holds
them by layer name.

**Where you see it:** renaming a layer (`layer.rename`, or `map.setTiles` giving a web layer a
new name) to the name of another layer on the same map, when a legend gives the renamed layer its
own label or class labels, or leaves some of its classes out. The legend then treats the renamed
layer as it treats the other layer of that name.

**What to do:** Rename the layer to a name no other layer has, then set the label, class labels or
hidden classes on the legend again.

### `dropped.legend-detail` { #dropped.legend-detail }

A legend left out a code, title or text it gives a class (`classDetails`), or a `classLabels` text where the class also has a title: sizes drawn one inside another have room for their labels alone, a code is written only in a patch that is a box with room for it, a text is drawn up to its 200th line, and a title takes the `classLabels` text's place.

**Where you see it:** exporting or drawing a layout whose legend gives such classes a title, code, text or a `classLabels` text alongside a title. The notice counts the classes.

**What to do:** List the sizes one under another (`sizes`: `rows`); give a class with a code a larger patch (`patchWidth`, `patchHeight`), a shorter code, or a line's row a patch of `shape` `box`; give a long text a wider `wrapWidth` or fewer line breaks; take off either the classLabels text or the title.

### `dropped.label-move` { #dropped.label-move }

A layer's saved label moves were dropped because the label class they belong to isn't in the labels
put on the layer (a saved style applied, or symbology pasted): the labels are drawn where the
placement puts them.

**Where you see it:** applying a saved style (`style.apply`) or pasting symbology
(`layer.pasteSymbology`) onto a layer whose label classes hold moved labels, when the labels put on
it have no class of the same name. The moves of the labels' own class (Default in Default) are kept.

**What to do:** Move the labels again, or put on labels that have a class of the same name as the one
the moves belong to.

### `dropped.callout-line` { #dropped.callout-line }

A callout's line back to its feature was left out: Convert To Annotation could not give the feature's
point in longitude and latitude, a saved callout line setting of a label class did not read when a
project was opened, the fields its lines start at were deleted or are missing from the layer a style
was put on, or a layer no longer gives them as numbers (a service refreshed, a source replaced, a
project opened or a layer file added). The label is drawn without that line. Or Convert To Annotation
left out the dot a polygon's line starts at, as other lines of its label class have none: the line is
drawn without it.

**Where you see it:** converting a layer's labels (`labels.convert`) whose class has callouts or
repels, for a label with a line; opening a project whose label class holds a callout line setting that is
not two field names; deleting `FROM_X` or `FROM_Y` from an annotation; or applying a style or
pasting symbology onto a layer without the annotation fields (repairing a data source without them,
or with them as text, is refused instead). Refreshing a service, discarding edits on a PostGIS layer (`pg.discardEdits`), replacing a GeoPackage table's
contents, opening a project, importing maps or adding a layer file whose layer lacks the fields
keeps the setting and says so: the labels are drawn without a line, and the lines come back when
the fields do. So does turning labels on (`labels.enable`, `labels.field`, or `labels.by` when the class has a
text expression) while a class's line fields can't be read.

**What to do:** Convert the layer again in a coordinate system that can give longitude and
latitude, or draw the line yourself; for a saved setting, convert the layer's labels again.

### `dropped.label-priority` { #dropped.label-priority }

A label class's priority, which orders its labels where they compete, was removed: a field it reads was deleted, or a style or symbology with it was put on a layer that doesn't have its fields or where it gives no number; or it is kept but can give labels no number: its fields are gone or hold dates when a project is opened, labels are turned on or the layer's source gives other fields, or a refreshed service gives text in them. Labels it gives no number come after any it gives one.

**Where you see it:** deleting a field (`edit.deleteField`) that a label class's priority reads; or applying a saved style (`style.apply`) or pasting symbology onto a layer that can't rank by its priority (with the copied labels on, a paste whose priority doesn't read there is refused instead). Opening a project, importing maps or adding a layer file whose layer lacks the priority's field keeps the priority and says so, as do turning labels on, refreshing a service, discarding edits on a PostGIS layer (`pg.discardEdits`), replacing a GeoPackage table's contents, and reading a source that gives dates in what was a text field: it ranks again when the field gives numbers again.

**What to do:** Set the label class's priority field again, in the Labeling pane or with labels.placement, to a field of the layer.

### `dropped.join` { #dropped.join }

A join, or the fields it adds, was left out.

**Where you see it:** saving a layer, group, map or template file without the table or layer a join reads (the file keeps the join, not its values); Package Map, where a join that has no fields at the time is left out; a field package, which holds no standalone tables; a join whose fields can't be worked out (its table or layer is missing or shares its name with another, a key field is gone, or there isn't the memory for it), as the notice says; and a layer listing more than 16 joins, of which only the first 16 are worked out.

**What to do:** Save or package the project, which holds the table or layer a join reads, and give a layer at most 16 joins.

### `dropped.locked-label` { #dropped.locked-label }

Labels were locked while a labelled layer was still loading, had failed to read or was drawn as a sample, so features whose rows are drawn afterwards have no label while the lock holds.

**Where you see it:** taking Labeling > Lock while a labelled layer read for the view is still loading, failed to read or is drawn as a sample, and opening a project with Lock on when such rows don't arrive in a few seconds.

**What to do:** Turn Lock off and on once the layer is drawn in full: loaded, or zoomed in past a sample. A layer that couldn't be read needs the view moved or its source fixed first.

### `dropped.locked-tile-label` { #dropped.locked-tile-label }

A tile layer's own labels, such as a vector basemap's place and road names, are hidden while labels are locked on a flat Web Mercator map that isn't tilted: a frame drawn with a lock draws none of them. On the globe and in other projections, tile layers draw no labels of their own, so nothing is hidden there.

**Where you see it:** in the map view, for the active map and the second map of a side-by-side view, and with a picture or export of the map drawn while it holds a lock (a map image, PDF, SVG or GeoTIFF, a layout's map frame, a snapshot), when it is a flat Web Mercator map not tilted, for each tile layer drawn at an opacity above 0 that can draw labels: vector tiles, a vector tile archive or a map style whose style has a shown symbol layer drawing from a source in the style (with a `source-layer` for vector sources), or is still loading, and an archive whose type isn't known yet. A layer is named when Lock takes its lock, or when it starts drawing while Lock holds (added, shown, raised from opacity 0, picked as the basemap, read at last after a failed read, or the view flattened), once for each lock on that map (switching to another map and back while the lock holds does not name its layers again), whether or not any of its labels show yet. Renaming a layer or stepping its dated address with the time slider does not name it again. While Pause is on, tile labels are hidden by Pause, and the notice names them all the same. Not named: raster tiles, vector tiles drawn in shapes alone (layers a service named, or your own style layers without a symbol layer), a style of pictures alone (such as a satellite basemap's), or a style whose symbol layers lack a matching vector source or `source-layer` (the style's own notice says what it left out). Labels already on screen can stay until the map next redraws; a tilted view places every label afresh, so it still shows them.

**What to do:** Turn Lock off to see them again, and Pause too if it is on.

### `dropped.hidden-fill` { #dropped.hidden-fill }

Fills that No Fill hid on a layer, which Restore Fill would have put back, were dropped: No Fill was turned off by a change that gives the layer new fills or symbols (a new symbology, a style applied, symbology pasted, or the fills edited), so what it hid no longer matches.

**Where you see it:** on a layer under No Fill, pasting a layer's symbology (`layer.pasteSymbology`), applying a style (`style.apply`, or a QGIS style), changing its symbology, colour scheme or subtypes, or editing its fills or strokes.

**What to do:** Undo the change, then Restore Fill on the layer before making it again.

### `dropped.picture` { #dropped.picture }

A layout picture was drawn as a grey box because it has no image, or its image can't be drawn: it is damaged, or too large to decode.

**Where you see it:** the layout view, and every export of a layout or a report, name the pictures
drawn as a grey box, with their layout's name in a report and their file's name when they keep one.

**What to do:** Read the picture from its file again with layout.update and path (in the app, Choose File in the Format pane, and on the command line; in the browser, give it an image), or give it an image that is not damaged or too large.

### `dropped.north-svg` { #dropped.north-svg }

A layout north arrow's own SVG could not be drawn, so the built-in arrow was drawn in its place: the text is not an SVG image, is over 256 KiB, or is one the reader refuses.

**Where you see it:** the layout view, and every export of a layout or a report, name the north
arrows drawn as the built-in arrow. `layout.update` refuses such an SVG when it is given, so this
is a saved layout that holds one: a file written by another version, or edited by hand.

**What to do:** Give the north arrow another SVG with layout.update and svg (or path, in the app and on the command line), or take it away with svg set to null (unlock the arrow first if it is locked) to keep the built-in arrow.

### `dropped.style-picture` { #dropped.style-picture }

A marker a QGIS style or project draws with a picture it names by file was drawn as a circle: for a call by the Assistant, an agent or a plugin, RustGIS reads only the pictures embedded in the style or project, since one it names by file may be anywhere and isn't among the files the call lists.

**Where you see it:** Add Data's answer (its `qgisStyle` notes), or Import QGIS Style's or Import
QGIS Project's answer, and the notice it gives, for a call by the Assistant, an MCP agent or a
plugin, counting the markers drawn as circles. Your own call reads the pictures.

**What to do:** Run Add Data, Import QGIS Style or Import QGIS Project yourself in RustGIS to read the pictures; or embed the pictures in the style or project.

### `dropped.marker-picture` { #dropped.marker-picture }

A marker of a QGIS style or project was drawn as a circle because the picture it names couldn't be read. For any caller, this can happen when RustGIS doesn't read its address, its file is missing or unreadable, the import has no folder for its relative name, it isn't a PNG, JPEG or SVG RustGIS reads, or it is past an import, image, pixel or memory limit.

**Where you see it:** Add Data's answer (its `qgisStyle` notes), or Import QGIS Style's or Import
QGIS Project's answer, and the notice it gives, whenever a named raster or SVG marker picture
cannot be read. This includes pictures at web addresses or network shares, pictures inside a
`.qgz`, relative names when the import has no folder, missing or unreadable files, images RustGIS
does not read, and pictures past an import or image limit. A style supplied as `qgisStyleText`
has no folder and reads only its embedded pictures, for every caller. Markers with no picture and
markers whose picture comes from a field or expression are plain notes instead, because they do
not name an unread picture. An empty `base64:` value also names no picture. Print layout shapes and
lines take only a symbol's fill, stroke, width and dash (they do not draw marker layers or look up
marker pictures), so a picture named inside a layout symbol gets a plain note instead. A raster
layer does not use a vector style's symbols, so pictures named only by those symbols do not give
this loss; the skipped note says that the symbols were left out.

**What to do:** Embed the picture in the QGIS style or project, or put a readable picture file within the limits beside the style or project and import that style or project from its file.

### `dropped.color-key` { #dropped.color-key }

A layout's colorbar or bivariate key was drawn as an empty placeholder, as its layer is no longer drawn in a way it can show.

**Where you see it:** exporting a layout, after the element's layer was given another symbology or
stacked strokes or fills, and, for a bivariate key, colours set by an expression or classes the key's
order doesn't name, also when the key's titles, text size, layer or order is changed. A key whose
layer is gone is [`dropped.reference`](#dropped.reference).

**What to do:** Draw the layer again in a way the element shows, which its notice says, or pick another layer for it. For a bivariate key whose order no longer names the classes, give the order again, or null for the usual one.

### `dropped.element` { #dropped.element }

An element of an XML file that this reader doesn't keep was left out, such as the extensions, links and satellite counts of GPX points.

**Where you see it:** opening a GPX file whose waypoints, routes, tracks or their points carry
elements other than the name, elevation, time, description, comment, symbol, type and number
RustGIS reads, such as a fitness device's heart rate and cadence in `extensions`, or route points
with details of their own (a route is read as a line, without its points' names or times); or a KML
or KMZ file whose placemarks carry a time (`TimeStamp`, `TimeSpan`), address, phone number, snippet,
link, author or `Metadata`, whose `gx:Track`s carry times (`when`), angles or data of their own, or
that links to other KML files (`NetworkLink`), which aren't read; or a GeoRSS feed (RSS or Atom)
whose items carry elements other than the title, link, description, date, id, category and place
RustGIS reads, such as an earthquake's depth in `georss:elev`, an author or an enclosure, or a second
value for one of those (a `content` beside a `summary`), a category's `label`, or addresses inside the
text that is read.

**What to do:** Keep the source file. Export the details you need to another format before importing, or read them with a tool that keeps them.

### `dropped.time-zone` { #dropped.time-zone }

The time zone set on a date-time field was left out of a file, copy or shared item, which holds the clock times as written: a program that reads them as UTC takes them for other moments.

**Where you see it:** exporting, sharing or copying a layer or table whose field has a [time zone](analysis.md#time-zones) set, to anything but a PostGIS `timestamptz` column; Publish to Source; and saving edits to a GeoPackage or to a PostGIS `timestamp` column, which has no time zone.

**What to do:** Tell whoever uses the file which time zone its times are in, or share a project, which keeps the setting. An export to PostGIS writes the moments themselves.

### `dropped.relief-tiles` { #dropped.relief-tiles }

Elevation tiles of a hillshade or color-relief layer couldn't be read (a server error, a timeout or a tile that isn't heights), so the ground they cover was drawn flat, without shading or color.

**Where you see it:** the map view, an export or a layout map frame with a hillshade or color-relief layer (a tile layer whose style has a `raster-dem` source), when an elevation tile in view fails. A tile the server has no data for (HTTP 404 or 410), as is common over the sea, isn't this loss: the notice for those says how many tiles had no data. The notice gives how many tiles failed and why the first did.

**What to do:** Check the layer's elevation tile address and that its server answers, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for).

### `dropped.relief-light` { #dropped.relief-light }

Shaded Relief was drawn without its cast shadows, sky visibility, texture shading or landform-adapted light, because they couldn't be worked out (the raster is read in place with only its overview held, or they need more memory than is planned for them) or were still being worked out when the picture was made.

**Where you see it:** an exported or shared map, a layout, report or presentation page and its preview, an animation or a 3D block, with a Shaded Relief layer. The notice names the layer and gives the reason. The map view says it too, as a plain notice with no loss code.

**What to do:** Draw a raster read in place from a loaded copy, such as one clipped to the area drawn, and clip one that needs too much memory; where they were still being worked out, export again once the map shows them.

### `dropped.table-detail` { #dropped.table-detail }

A GeoPackage table was replaced, and the old table's indexes, triggers, titles and descriptions (its own or its columns'), metadata links or extension records went with it, as the new table is made without them.

**Where you see it:** exporting a layer or table into a GeoPackage with `"mode": "replaceTable"`. The notice counts each kind. What every export makes again (the spatial index with its triggers) or a program only keeps for speed (a stored feature count) isn't counted, and a table that had nothing else is replaced without this loss.

**What to do:** Add the layer as a new table to keep the old one, or make them again on the new table with a GeoPackage or SQLite tool, from a copy of the file made before replacing.

### `dropped.raster-tiles` { #dropped.raster-tiles }

Tiles of a raster-dem source drawn by a plain raster layer (not hillshade or color relief) couldn't be read (a server error, a timeout or a tile that isn't a picture), so their parts of the layer's picture were left out.

**Where you see it:** the map view, an export or a layout map frame when a plain `raster` style layer draws a `raster-dem` source and a tile in view fails. Ordinary raster tile failures aren't this loss: they remain plain tiles-left-out notices with no loss code. A tile the server has no data for (HTTP 404 or 410) also isn't this loss: the notice for those says how many tiles had no data. The notice gives how many tiles failed and why the first did.

**What to do:** Check the raster-dem source's tile address and that its server answers, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for).

### `dropped.pmtiles-metadata` { #dropped.pmtiles-metadata }

An offline PMTiles extract leaves out the original download addresses and whole-archive statistics when present. They would describe the wrong tiles.

**What to do:** Refer to the source archive for its addresses and statistics. The extract has its own bounds, centre and zoom range.

### `dropped.pmtiles-zooms` { #dropped.pmtiles-zooms }

An offline PMTiles extract skips requested zoom levels outside the source archive's zoom range.

**What to do:** Choose zoom levels within the source range, or use an archive that includes the missing levels.

### `dropped.elevation-tiles` { #dropped.elevation-tiles }

Elevation tiles that were asked for couldn't be read or were not heights, or held pixels that were not opaque, so their cells have no value in the elevation raster made from them.

**Where you see it:** Elevation From Tiles (`raster.elevationFromTiles`), when a tile of the box fails (a server that errors or has none there), doesn't arrive within two minutes, isn't a square image of 16 to 1,024 cells a side matching the first valid tile, or holds pixels that are not opaque. One notice carries the tile count, the non-opaque cell count, or both, and the affected cells have no value. The command checks dimensions and opacity only (not whether an opaque tile's colours encode elevation), so check the tiles address and encoding. Where no tile can be read, or no output cell holds a height, the command stops with an error instead.

**What to do:** Check the tiles address and that its server has tiles over the box, then make the raster again; a tile that failed is asked for again after the tile cache's retry delay (60 seconds, or the delay the server asked for). A smaller bbox or a lower zoom asks for fewer tiles.

### `dropped.display-filter` { #dropped.display-filter }

Display filters that could not be read on a layer's reloaded fields were removed, or, after a cut-short answer, kept but not applied.

**Where you see it:** refreshing a service layer (`service.refresh`), when one or more of a layer's display filters name a field the reloaded service no longer has or fail to parse. Readable display filters on the same layer are kept. When the service cut its answer short, the unreadable ones are kept and aren't applied, as their fields may be in what was left out. Also a display filter that reads a field a join added, when that field is gone or changed: it is kept and isn't applied.

**What to do:** Add the display filters again (Style › Drawing › Display Filters) once the fields return, or rewrite them for the current fields.

### `dropped.value-table` { #dropped.value-table }

An Arc/Info binary grid's value attribute table (`vat.adf` or a `.vat.dbf` beside the folder) was not read, so only the grid's integer cell values were loaded.

**Where you see it:** reading an Arc/Info binary grid folder that holds a `vat.adf` file or has a `<grid>.vat.dbf` beside it.

**What to do:** Keep the source files; add a .vat.dbf beside the grid folder as a standalone table to inspect its class attributes, or convert the grid to GeoTIFF.

### `dropped.exclusion` { #dropped.exclusion }

Exclusions from Needs attention that this version can't use (from a newer RustGIS, or damaged) were not applied, so the features they cover can appear in Needs attention again. The entries are kept when the project is saved, unchanged except that a rejected duplicate gains `"ignored": "duplicate"`, its other fields as they were.

**Where you see it:** opening a project, importing a map or adding a layer or group file whose `exclusions` list holds an entry with an unknown kind, scope, key or fingerprint version, or an unreadable or duplicate entry. When Include removes an active exclusion that was shadowing a duplicate entry, that duplicate is marked `"ignored": "duplicate"` while keeping its original fields so reopening does not reactivate it.

**What to do:** Open the project in a newer RustGIS to apply exclusions from a newer version, or inspect and re-exclude the features in Needs attention.

### `dropped.layer` { #dropped.layer }

A layer or a basemap was left out of a map published to a server, because the server can't show it, doesn't host its tiles or has no matching basemap.

**Where you see it:** publishing a map to GeoLens (`share.analyzeGeoLens` and
`share.publishGeoLens` with `"target": "webMap"`) when it has a graphics layer, a raster whose data
can't be read, a web tile layer, a layer with no features, or a basemap the server doesn't offer. The notice
names up to ten omitted parts. The command result's `loss` field lists them all.

**What to do:** Publish the layer's data on its own, add the tiles to the map on the server, or pick a basemap the server offers there.

### `dropped.table` { #dropped.table }

Tables or views of a database file were left out because they have no geometry column.

**Where you see it:** adding a whole DuckDB database that also has tables or views without a geometry column.

**What to do:** Join the table to one with a geometry column in an SQL query (`layer.addSql`), or export it to CSV and add that as a table.

### `dropped.table-limit` { #dropped.table-limit }

Tables of a database or a GeoPackage added together were left out because they didn't fit in memory beside those loaded before them.

**Where you see it:** adding several tables of a PostGIS, MySQL, MariaDB or SQL Server database, a DuckDB file or a GeoPackage, whose rows are loaded into memory.

**What to do:** Add a table left out by its name (`"layer"` in `layer.addDatabase` or `layer.addData`), read the tables in place with `"stream": true` (a GeoPackage's attribute tables and local engineering drawings are always copied), or raise the whole-read cap if one is set.

### `dropped.rock-hachures` { #dropped.rock-hachures }

A Shaded Relief's rock hachures weren't drawn, as its raster is read in place or memory ran short.

**Where you see it:** drawing or exporting a map with a raster read in place that has rock hachures, or when the row buffer for tracing them couldn't be allocated. The notice names the layer.

**What to do:** Add the raster as a file read whole, or draw a smaller map frame or page.

## Changed

Changed means data is still there but was altered, such as cut short or rounded.

### `dropped.chart-shape` { #dropped.chart-shape }

A layout chart did not draw some of its values in full: a treemap draws no box for a value of zero or below, a box drawn under a point across not to its share, a line of its key wider than the chart cut short with an ellipsis, and nothing but its placeholder when its title or its key leaves its boxes no room; a range draws its rows as bars when its second field is gone from its layer, a row past its maximum to the end of its scale, and nothing but its placeholder when its labels, values and marks leave its rows no room.

**Where you see it:** adding or changing a layout chart drawn as a treemap, and exporting a layout
or a report that shows one. The notice says how many bars got no box, how many boxes are drawn
under a point across, how many lines of its key are cut short, or that its title or its key leaves
its boxes no room. A box too small for its text isn't a loss: the key under the boxes names it.

A layout chart drawn as a range says it too when its second field is gone from its layer, so it is
drawn as bars, when a row runs past its maximum, and when its box leaves its rows no room.

**What to do:** Give the chart a larger box, a shorter title, shorter names or fewer bars (a lower "bars" count, with an Other bar). A chart of a bar per feature can leave its values of zero and below out with a definition query; a grouped chart can't, as the query changes each group's sum.

### `changed.repaired` { #changed.repaired }

A value a file held that RustGIS can't use, such as a size out of range, a repeated id or a reference to something that isn't there, was changed or cleared.

**Where you see it:** opening a project or importing a layout file whose elements, page, grid
labels or map frames needed a repair; setting line strokes, or reading saved line strokes
whose widths, offsets, dash patterns or marker settings needed to be brought into range; opening
a project or importing a map whose terrain exaggeration is outside 0 to 20, which is drawn at the
nearest limit; opening a project, or importing a map, layer or style file, whose label settings
were out of range or didn't read and were adjusted, read as off or dropped, or that dropped a
label class with no name or the name of an earlier class; opening or changing a project so that a
layout's map frame follows a [map theme](maps.md#map-themes) its map doesn't have, as when the theme
is removed.

**What to do:** Check what the notice names, and correct it in the file or set it again.

### `changed.csv-guard` { #changed.csv-guard }

CSV text was prefixed with an apostrophe to protect against spreadsheet formula execution.

**Where you see it:** exporting CSV or WKT CSV. The CSV contains the prefix; RustGIS removes a recognized formula guard when reading the text back.

**What to do:** Keep the protective prefix when opening CSV in a spreadsheet; use GeoPackage when exact text must be stored without a prefix.

### `changed.truncated` { #changed.truncated }

A number lost its fractional part because the field holds whole numbers.

**Where you see it:** Calculate Field; editing table values; the Update tool.

**What to do:** Use a decimal field to keep the fractional part.

### `changed.field-name` { #changed.field-name }

A field name was changed to fit the format it was written to, or prefixed with an apostrophe for CSV spreadsheet protection.

**Where you see it:** exporting to GeoJSON, Shapefile, GeoPackage, CSV or WKT CSV, or passing a layer to GeoLibre or a plugin as GeoJSON.

**What to do:** Use distinct names for GeoJSON. For a GeoPackage or Shapefile, use names that are unique ignoring case. A Shapefile also limits names to 10 bytes. For CSV, use names that do not need spreadsheet protection.

### `changed.cut` { #changed.cut }

Text, or a list a file gave, was cut short to fit a format or a limit.

**Where you see it:** exporting to Shapefile (254 bytes per value); labels and annotations; reading raster band or class names; Paste Layers and Add Layer File; opening a project or importing a layout file with texts or lists in a layout past their limits; opening a project, or importing a map, layer or style file, with label class names longer than a class name holds; exporting a layout or report with a legend that lists more than fits its box.

**What to do:** Shorten the text, name or list in the source; on export, to what the format holds (254 bytes for a Shapefile; nothing past a NUL character), or write to a format without the limit, such as GeoPackage. Make a legend's box larger, or give the legend a fit.

### `changed.body` { #changed.body }

Longitude and latitude on a body other than the Earth were written as Earth coordinates, because the format cannot say which body they are on.

**Where you see it:** exporting layers in a planetary coordinate system.

**What to do:** Export in the layer's own coordinate system, which keeps its body.

### `changed.encoding` { #changed.encoding }

Text could not be represented in its source or destination encoding, so replacement characters or equivalent ASCII text were used.

**Where you see it:** reading a Shapefile or dBASE file, a DXF drawing, a MapInfo file, or feature service answers in PBF; adding a ZIP whose member names aren't UTF-8; exporting copyright text in a GeoTIFF or COG.

**What to do:** For a Shapefile or dBASE table, set the encoding Add Data parameter or provide a matching .cpg file. Save a DXF as UTF-8 or with its $DWGCODEPAGE, or use a service that sends UTF-8. For a MapInfo file, correct the Charset line of its .mif. For a member of a ZIP, rename it and zip it again with UTF-8 names. TIFF copyright tags hold ASCII only. Keep the original credits with the exported file.

### `changed.database` { #changed.database }

The database stored different coordinates, heights, measures or field values for a feature. The layer shows the saved values.

**Where you see it:** Save to PostGIS (`pg.saveEdits`) when a trigger or a column changes a value. Save to GeoPackage (`gpkg.saveEdits`) also reports how many updates the table skipped, for example when a trigger uses `RAISE(IGNORE)`. The layer shows the values read back from the table.

**What to do:** Check the column types, defaults and triggers on the table before you edit the feature again.

### `changed.rounded` { #changed.rounded }

A number or time was rounded to what the format or the field holds.

**Where you see it:** exporting to Shapefile or GeoPackage; reading spreadsheets or File Geodatabases; Calculate Field and table statistics; full-resolution surface elevation samples converted to f32; a tool or raster function that reads a raster file read in place again from its file, whose values were rounded to 32-bit floats as they were read; Mosaic Rasters (`raster.mosaic`) with an `operator` other than `first`, of rasters of an integer type.

**What to do:** Keep the source file where finer values matter, or write to a format that holds them (times finer than the format keeps, numbers past a dBase field's precision, or whole numbers past 2^53 in a decimal field).

### `changed.alpha-scale` { #changed.alpha-scale }

A georeferenced GeoTIFF stores alpha as a fraction of the opaque value. The opacity stays the same but the numbers change.

**Where you see it:** Georeference with a path to a plain GeoTIFF, when the all-band writer
saves an integer alpha band as Float32. For example, UInt16 alpha 21845 becomes 0.33333334.

**What to do:** For calculations in the original units, multiply the saved alpha by the divisor in the notice. Keep the original file.

### `changed.date-type` { #changed.date-type }

A date was changed to a date and time at midnight UTC, because the format it was sent in has no type for dates.

**Where you see it:** publishing a layer with date fields, or a map with one, to GeoLens as FlatGeobuf (Analyze and Publish).

**What to do:** Use only the day of these values where the data is read, or make the field a date there.

### `changed.grid-step` { #changed.grid-step }

A map frame's graticule or measured grid was drawn at a wider step than asked, because its step was too fine for the frame: it would have taken more than about 200 lines (400 across, for a graticule's step across of its own), or 100 lines each way for a measured grid.

**Where you see it:** drawing or exporting a layout whose map frame has a graticule or measured grid with a fine **Interval** (`step`, or `stepY`) over a large extent.

**What to do:** Give the grid a larger step, or draw it over a smaller frame, to keep the step asked.

### `changed.frame-shape` { #changed.frame-shape }

A map frame shaped by a layer's polygons was drawn as its rectangle, because the polygons couldn't shape it: its map has no polygon layer of that name (or more than one), the layer is read in place, the filter doesn't read or picks none of its polygons, they lie wholly outside the frame, an inward buffer leaves nothing of them in the frame, a buffer is too much to work out round so many corners, the frame's map can't place all of them (a tilted frame whose polygons reach past its horizon, or a polygon across the edge of a world projection's map), or the frame is on a globe.

**Where you see it:** adding a map frame shaped by a layer (`"shape": {"layer": …}`) or changing its shape or map (`layout.addFrame`, `layout.update`) says the reasons its map gives (no such polygon layer, one read in place, a filter that doesn't read or picks none, a globe); drawing or exporting its layout says those and the ones only placing the polygons shows (wholly outside the frame, a buffer that leaves nothing in it or is too much to work out, or that the frame's map can't place). The notice names the frame and the reason.

**What to do:** Name one polygon layer of the frame's map, held whole, give a filter that picks some of its polygons, move or untilt the frame's map over them, or use a smaller buffer or a filter that takes fewer polygons.

### `approximated.rock-hachures` { #approximated.rock-hachures }

A Shaded Relief's rock hachures were drawn otherwise than set: seeded farther apart, as the view would hold more seeds than one drawing tries, or as part of the layer's picture in a PDF or SVG, under its mask or tone curve or when memory ran short.

**Where you see it:** drawing the map or exporting it (PNG, PDF or SVG) with rock hachures (`raster.symbology` `"rockHachures"`). The notice names the layer, and the spacing drawn or the reason for the picture.

**What to do:** For the spacing set, use a smaller map frame or page, or wider spacing; for vector strokes, take the layer's mask and tone curve away.

### `approximated.frame-shape` { #approximated.frame-shape }

A map frame shaped by a layer's polygons was cut to a thinned outline of them. The notice says what that lost: rings narrower than the outline's spacing; corners merged to stay under 65535 sides; detail finer than the whole layer's outline, where a polygon that can't be placed on the frame's map, or crosses its edge, keeps the frame from having its own; or holes no wider than 0.3 mm on the page, which an inward buffer closed instead of widening.

**Where you see it:** drawing or exporting the layout (`layout.export`) of a map frame shaped by a layer's polygons. Adding the frame, or changing its shape or map (`layout.addFrame`, `layout.update`), says only which rings the layer's outline left out or merged: detail lost to that outline, and holes a buffer closed, are said once the layout is drawn. The notice names the frame, the layer and what was left out.

**What to do:** Shape the frame by fewer or larger polygons, with a filter, or by a layer of simpler polygons; for detail lost to the whole layer's outline, leave out with a filter the polygons the frame's map can't place or that cross its edge; for a closed hole, draw the frame at a larger scale.

### `changed.series-frame` { #changed.series-frame }

A map series page left its frame showing what it showed before, because its feature has no geometry, or none the frame's map can place (all of it past an orthographic or polar map's horizon, or places that can't be converted).

**Where you see it:** stepping a map series to a page (`layout.series`, `layout.seriesPage`, `layout.seriesRefresh`), and exporting every page of a series, which says once how many pages kept their frame, and which, and opening a QGIS project with an atlas whose first feature has no geometry, or none the map can place.

**What to do:** Give the page's feature a geometry, or show the frame's map in a projection that shows where the feature is.

### `approximated.series-fit` { #approximated.series-fit }

A map series page was fitted to the box round its feature rather than to the feature as the map draws it, so the frame shows more room round it than its margin: on a map in another coordinate system, the feature has more than 20,000 places, which a page step doesn't convert one by one, or places the map can't convert.

**Where you see it:** stepping a map series to a page (`layout.series`, `layout.seriesPage`, `layout.seriesRefresh`), exporting every page of a series (said once, with a count and the pages), and opening a QGIS project with an atlas whose first feature is one of these.

**What to do:** Show the frame's map in the index layer's own coordinate system, or simplify the index layer's features.

### `approximated.profile` { #approximated.profile }

A layout profile was drawn, but not exactly as its raster and settings give: read at 10,000 samples where its section line crosses more cells; cut flat at an end of its value axis; not at its map's scale; or with fill labels changed (cut to 100 characters, control characters replaced by spaces, or taken from the legend where the fill field is missing). The notice says which.

**Where you see it:** adding a profile, or changing what it reads or its exaggeration; changing its
frame or section line, or stepping a map series, where that leaves it off its map's scale; the Layout
view; and exporting a layout (or a region of its page), a map series or a report.

**What to do:** To read every cell, shorten the section line; for values cut flat, widen or remove min and max, or make the box taller or the exaggeration smaller; for the map's scale, change the frame's scale or the section line until an element can be that wide; and for labels, correct the fill field and its values.

### `changed.grid-type-step` { #changed.grid-type-step }

A map frame's grid changed type, between a graticule and a measured grid, so the step it had, and its step across, were cleared, as degrees and map units don't carry over: the grid picks its own step.

**Where you see it:** changing a map frame's grid **Type** in the Format pane, or its `type` with `layout.update` or `layout.addElement`, when the grid had an **Interval** (`step`) or an **Interval across** (`stepY`) of its own.

**What to do:** Give the grid a step for its new type (`step`, and `stepY` for a step across of its own), with the type or after it.

### `changed.overlay-grid` { #changed.overlay-grid }

Polygons or lines were written as the boolean overlay gave them: coordinates rounded to its fine grid and vertices in the middle of straight edges left out, so a border or an end shared with a feature the tool left whole may no longer match.

**Where you see it:** Clip, Erase, Intersect, Identity, Union, Symmetrical Difference, Update and Split, for an output polygon or line feature (the part of one the tool cut, or the union of one of several polygons) whose own vertices it could not put back: doing so would have left a polygon invalid or a stretch of line with one vertex, or the feature's coordinates could not be indexed.

**What to do:** Where shared borders or ends must match, snap the output to the input layer's vertices, or check it with a topology tool.

### `changed.invalid-geometry` { #changed.invalid-geometry }

A valid polygon feature became invalid after simplifying (for example, rings that cross or parts that overlap), because Douglas-Peucker simplification does not preserve topology.

**Where you see it:** Simplify (`simplify`), Mobile Map Package (`map.package` with `"mobile": true`), and Publication Layout (`layout.publication` when building a globe locator), when simplifying turns a valid polygon feature into an invalid one. The notice counts the affected features by Check Geometry problem code.

**What to do:** Run Repair Geometry on the output (its default Shells Minus Holes rule joins overlapping parts; Even-Odd excludes the overlap), or simplify again with a smaller tolerance.

### `changed.position` { #changed.position }

Positions were moved to fit the coordinate system they were written in, for example vertices beyond 85.05 degrees north or south in Web Mercator.

**Where you see it:** exporting in Web Mercator.

**What to do:** Export in a coordinate system that holds the positions, such as WGS 84.

### `changed.elevation-box` { #changed.elevation-box }

The box asked for reached past the area elevation tiles cover (longitudes within 180 degrees, latitudes within 85.05 degrees), so the elevation raster was made for the part of it inside that area.

**Where you see it:** Elevation From Tiles (`raster.elevationFromTiles`), when the box (or the view, by default) reaches past 85.05 degrees north or south, or past 180 degrees east or west. The notice says the box was cut there.

**What to do:** Ask for a box inside the area the tiles cover; elevation tiles have none beyond it.

### `changed.label-field` { #changed.label-field }

A label class of a saved style applied to a layer named a field the layer doesn't have, so it labels another of the layer's fields: the Default class keeps the layer's own label field, and another class takes the Default class's field (or the first field that looks like a name).

**Where you see it:** applying a saved style (`style.apply`) whose labels name a field the layer doesn't have, unless the class labels by an expression the layer can read; refreshing a service layer (`service.refresh`) whose service no longer gives a field a label class labels by. The notice names each class, the field the style gave it and the field it labels now.

**What to do:** Add the field the style names to the layer, or set the label class's field or text in the layer's labels.

### `changed.join` { #changed.join }

Joined fields were written as the layer's own fields, without the join that kept them up to date.

**Where you see it:** Package Map (`map.package`), which holds no standalone tables.

**What to do:** Keep the project: what was packaged no longer follows changes to the joined table.

### `changed.stale-sidecar` { #changed.stale-sidecar }

A companion file was left behind and may no longer match the data written.

**What to do:** Remove the named companion file before using the data in another program.

## Approximated

Approximated means data was kept as a close stand-in for the original.

### `approximated.travel-time` { #approximated.travel-time }

A travel time used a fallback speed, an estimated stop or station time, or a timetable with unknown clock changes.

**Where you see it:** Service Area and OD Cost Matrix with missing speeds, Streets From OpenStreetMap and the transit tools.

**What to do:** Supply missing speeds or set Speed. For transit, check missing stop times, station paths and the timetable on days the clocks change.

### `approximated.area-grid` { #approximated.area-grid }

A reached-area polygon was drawn on a coarser grid than its trim distance asked for, to stay within memory, so its outline is rougher than the requested spacing.

**Where you see it:** Service Area with Output set to Polygons when the reached extent is too large for a grid at a quarter of Trim Distance.

**What to do:** Use smaller breaks or a larger Trim Distance, or run on a computer with more free memory, for a finer polygon outline.

### `approximated.coincident-points` { #approximated.coincident-points }

Several input points of an interpolation lie at one place, so they were averaged into one point there: it goes through their mean, not through each of them.

**Where you see it:** Ordinary Kriging, whose equations can't hold two points at one place.

**What to do:** Where the points differ for a reason (a depth, a date, a repeated reading), interpolate them apart with a filter; a duplicate can be deleted.

### `approximated.datum` { #approximated.datum }

A datum RustGIS does not shift was treated as WGS 84, so places may be a little off.

**Where you see it:** reading DTED rasters; exporting a layer that is not in WGS 84 to a format that holds only longitude and latitude; running GeoLibre's Reproject Vector on a file named by its path, where the runner leaves the datum shift out, or another of its tools on a file whose system has no EPSG code and that RustGIS can't read from it (run it on the file's map layer instead).

**What to do:** On reading, give the coordinate system with a known transformation to WGS 84; on export, export in the layer's own coordinate system.

### `approximated.transformation` { #approximated.transformation }

A more accurate datum transformation, usually a grid shift, wasn't available or wasn't applied, so a less accurate one, or none, was used; places may be off by up to the difference.

**Where you see it:** reading a `.prj` or other coordinate system definition that names a grid shift (NTv2, NADCON, GDAL's `PROJ4_GRIDS` or `+nadgrids`), gives a bound system without a transformation or with a time-specific one (EPSG method 1066), or gives a shift that is set aside for its code's; reprojecting a layer when a datum's best transformation needs a grid that isn't installed.

**What to do:** For a datum's grid, turn on Settings › Datum Grids › Download Datum Grids, or put the grid in the `datum-grids` folder in RustGIS's app data on a computer. A grid the file's own definition names isn't applied: give the layer its EPSG code, or a definition with a shift RustGIS applies.

### `approximated.zm` { #approximated.zm }

A Z (height) or M (measure) value was worked out between the values of the vertices beside it, not read from the data, or a new vertex was left without one where they have none or it lies on no edge.

**Where you see it:** inserting a vertex on an edge of a feature that has Z or M values (`edit.vertex`): the new vertex gets the value as far along the edge as it lies, or none when an end of the edge has none or the vertex follows a line's last. Split gives it where it cuts a line between two vertices (`edit.split`), for the vertex both pieces get there. Cut Polygon and Reshape (`edit.cutPolygon`, `edit.reshape`) give it where the line crosses an edge, and the line's other vertices have none. Reading DXF gives it for heights at vertices inserted along bulged polylines. Points Along Lines gives it for the points it places between two vertices, with those left without a value beside one that has none counted too.

Clip, Erase, Intersect, Identity, Union, Symmetrical Difference, Update and Split report how many vertices get a height or measure interpolated along a source edge.

Repair Geometry, Set Geometry and Merge Features use it when a new vertex is placed on a source edge. Trace Network, Service Area lines and Flowpath Characteristics use it when an output cuts a source segment.

**What to do:** Give the vertex its measured height or measure where it matters: a value worked out is the one a straight edge between its neighbours has there.

### `approximated.curve` { #approximated.curve }

Curves, circles, rotated boxes or edges that follow the Earth's curve were read, drawn or written as straight segments.

**Where you see it:** reading GML or File Geodatabase data, or a GeoParquet file with curved edges; the Buffer tool; exporting circles and rotated boxes drawn in the session.

**What to do:** Keep the source file where exact curves matter: RustGIS draws curves as straight segments.

### `approximated.multipatch` { #approximated.multipatch }

A multipatch was drawn flat instead of as its 3D faces: as its footprint, with its lowest and highest Z in fields, or as the outline of its points where its faces could not be merged or none of them was seen from above.

**Where you see it:** reading File Geodatabase data with 3D multipatch features.

**What to do:** Keep the source file where the 3D faces matter: RustGIS draws a multipatch as its footprint or the outline of its points.

### `approximated.overview` { #approximated.overview }

A raster's overview values were used instead of full-resolution samples, including for a georeference or projection warp.

**Where you see it:** exporting a raster held as an overview whose file isn't read again (a web address's, or a format other than GeoTIFF); georeferencing or projecting a raster from a held overview; reading spectral zones or surface elevations from a reduced raster, or spectral points from a held overview; an elevation profile (`profile.*`) of a raster read in place, read in the app's window from the overview the layer holds; a line of sight (`analysis.lineOfSight`) of a raster read in place, where the app couldn't read its file first (a desktop script's line, the Assistant, or an agent attached to the app); either one where the raster's file isn't there now, or where the line crosses 180° or lies at or past a world raster's edge, read from the overview the layer holds, or read from a coarser level of the file when the part under the line is more than a run holds. Standalone in-place spectral point and zone reads, and feature creation with an in-place elevation surface, use full-resolution values. Synchronous browser scripts and desktop script lines beyond the prepared prefix can still sample a held overview and report this loss.

**What to do:** Run Spectral Analysis directly in the app, through the Assistant or MCP, for full-resolution in-place points or zones. For a script overview fallback, undo the script when appropriate or remove the affected features before recreating them with the feature-creation command separately in the app. Move that command out of the script before future runs to read original elevation pixels before the edit lands. For a reduced raster that cannot be read in place, load the whole raster before assigning heights when full-resolution values matter. Before georeferencing or projecting, load the full-resolution raster when full-resolution values matter. To read the raster's file, run a profile through `rustgis-cli mcp` (not attached to the app) or a script outside the app, and a line of sight there or from the Workflows pane. A profile over a part too large can be read as shorter lines. A line of sight can't be split, which moves its observer or target; a viewshed from the same observer (`analysis.viewshed`) can check a target on the ground, but it can read a coarser level of a large file too, where it can miss ground narrower than a cell of that level, and it doesn't cross the east–west edge of a raster round the whole Earth.

### `approximated.feature-sample` { #approximated.feature-sample }

The map drew a sample of the features in view.

**What to do:** Zoom in to see all features.

### `approximated.grouping` { #approximated.grouping }

Some points of a clustered or displaced layer were drawn alone at their own place, because a view groups only as many points as memory allows.

**What to do:** Filter or clip the layer to fewer points, or turn on the map's View Clipping so that only points near the view are grouped.

### `approximated.levels` { #approximated.levels }

Symbol levels were drawn less strictly than set: part of a layer was drawn a feature, a point or a batch of features at a time instead of level by level, or a style's levels were read in part (levels past 255 drawn together, a symbol's polygon outlines at different levels drawn as its last one, at its level, the ones under it left out, outlines at different levels among a renderer's classes drawn at one, a lone marker drawn at level 0, a saved fill or outline level that isn't a whole number from 0 to 255 read as the nearest one, or as none: a fill at its place in the stack, an outline with its feature's top fill), so where features overlap, one feature's lower marks, strokes or fills may cover another's upper ones.

**Where you see it:** drawing a map or exporting it with **Draw strokes in levels**, **Draw marks in levels** or **Draw fills in levels** on (`layer.strokeLevels`), for a layer read in place from its file, displaced points with marks, or more features than memory lets wait; and importing a QGIS project or style with symbol levels (`.qgs`, `.qgz`, `.qml`).

**What to do:** Where the overlap matters, filter or clip the layer to fewer features, or draw those features without displacement, or as a layer of their own above the rest; for a symbol's outlines left out, draw them as a line layer of the polygons' outlines.

### `approximated.polygons-inverted` { #approximated.polygons-inverted }

A polygon layer set to be filled outside its polygons drew them filled instead: it is read in place from its file, whose features are read a batch and a view at a time; it was drawn on the globe; its features are styled one by one (symbols by expression, sizes by field, Proportional Symbols) or it is extruded, the setting kept; or the rings it cuts out of the view have more vertices than memory allows copying. An imported style's inverted polygon renderer was left out where the layer can't take it: on a layer of lines or points it draws with the renderer inside it, on a graphics layer each graphic with its own symbol; one with no renderer inside it, or none RustGIS reads, or a heat map, draws without it.

**Where you see it:** drawing a map or exporting it with **Fill outside** on (`layer.invertPolygons`) for a layer read in place from its file, styled feature by feature, extruded or with too many vertices in view, or on the globe. Also importing a QGIS project or style (`.qgs`, `.qgz`, `.qml`) whose inverted polygon renderer the layer can't draw so.

**What to do:** Load the whole layer (Load All Features, `layer.loadAll`) to fill outside it; on the globe, switch to a flat map; style the layer by class, not feature by feature, and without extrusion; zoom in, or filter or clip the layer to fewer features. Apply a style with an inverted polygon renderer to a polygon layer, with a renderer inside it.

### `approximated.kept-style` { #approximated.kept-style }

A service refresh got an answer cut short that lacks a field the layer's symbology, marker sizes or labels read, or gives no numbers in one they need numbers from. They were kept, as what was left out may supply them, and may draw as unset until an answer does.

**Where you see it:** refreshing a service layer or group (`service.refresh`) whose service answers with only part of its features.

**What to do:** Refresh again with a filter or limit that returns the whole answer, or set the symbology, sizes or labels to fields the layer has.

### `approximated.merged-features` { #approximated.merged-features }

A layer set to merge its features drew them apart, each with its own outline or line ends: it is read in place from its file, whose features are read a batch and a view at a time; it was drawn on the globe; its features are styled one by one (symbols by expression, sizes by field, Proportional Symbols) or it is extruded, the setting kept; or its lines and polygons have more vertices than memory allows merging. An imported style's merged feature renderer was left out where the layer can't take it: on a layer of points it draws with the renderer inside it, on a graphics layer each graphic with its own symbol; one with no renderer inside it, or none RustGIS reads, or a heat map, draws without it.

**Where you see it:** drawing a map or exporting it with **Merge features** on (`layer.mergeFeatures`) for a layer read in place from its file, styled feature by feature, extruded or too large to merge, or on the globe. Also importing a QGIS project or style (`.qgs`, `.qgz`, `.qml`) whose merged feature renderer the layer can't draw so.

**What to do:** Load the whole layer (Load All Features, `layer.loadAll`) to merge its features; on the globe, switch to a flat map to see them merged; style the layer by class, not feature by feature, and without extrusion; filter or clip a layer too large to merge to fewer features. Apply a style with a merged feature renderer to a line or polygon layer, with a renderer inside it.

### `approximated.style-effect` { #approximated.style-effect }

Draw effects of an imported style were drawn otherwise than QGIS draws them: a symbol layer's shadow or glow under the whole layer, different ones in a layer's symbols as the first, one drawn over its symbols under them, one drawn without its symbols (no Source effect) with them, a ramp-coloured glow in its first colour, a blending mode other than normal (a shadow's default multiply too) as RustGIS blends, an offset, spread, blur or opacity past what RustGIS draws at its nearest, one in map units at a fixed scale or in a unit RustGIS doesn't know as millimetres, or a setting that doesn't read at QGIS's default.

**Where you see it:** importing a QGIS project or style with draw effects (`.qgs`, `.qgz`, `.qml`).

**What to do:** Check the layer's Shadow and Glow in RustGIS (its Effects) and adjust them where the drawing matters.

### `approximated.arrow-line` { #approximated.arrow-line }

Arrow lines of an imported style were drawn otherwise than QGIS draws them: widths, heads, outlines or offsets past what RustGIS draws at the nearest, a length or offset that doesn't read as a number as QGIS's default or none, a kind of head or arrow RustGIS doesn't read at the end or whole, a curve or repeat setting it doesn't read as on, a hairline outline 1 point wide, an outline width too large or not a number as a hairline or QGIS's default width, a fill of a pattern or several layers in one colour with one outline, an arrow line in a line pattern fill as a plain line as wide as its body, without heads or outline, and an annotation's or a print layout line's symbol with an arrow line as one line in its top layer's colour and width (an arrow as wide as its body), without heads, outline, offset, markers or the layers under it, and in an annotation without dashes either.

**Where you see it:** importing a QGIS project or style with arrow lines (`.qgs`, `.qgz`, `.qml`).

**What to do:** Check the layer's arrow in RustGIS (its Symbology) and adjust it where the drawing matters.

### `approximated.line-gradient` { #approximated.line-gradient }

A layer whose strokes change colour along the line (a stroke's gradient) was drawn otherwise than set: from a copy with fewer vertices, as memory has no room for its full shapes, so the colours along a winding stretch may shift a little as the map zooms; or as pictures rather than vectors in a PDF or SVG, which have no such stroke. The layer's own data is not changed.

**Where you see it:** drawing a very large line layer with a gradient on one of its strokes, on a map, in a layout or in an export; and exporting a map or layout with such a stroke, or its legend, to PDF or SVG.

**What to do:** To keep the colours still, filter or clip the layer to fewer features, or close other work that holds memory; for vector lines in a PDF or SVG, take the gradient off.

### `approximated.mark-offset` { #approximated.mark-offset }

Marks of an imported style were put nearer than QGIS puts them: a point's or a marker line's mark offset (with the line's own offset) past the farthest RustGIS puts a mark, 10,000 points along a line or 100 points to its side, drawn at that, and one that doesn't read as a number, or offsets infinite both ways whose sum isn't a number, drawn at none.

**Where you see it:** importing a QGIS project or style with marker offsets (`.qgs`, `.qgz`, `.qml`).

**What to do:** Check the layer's markers in RustGIS (its Symbology) and move them where the drawing matters.

### `approximated.raster-turn` { #approximated.raster-turn }

A raster layer with a rotation set (Style, Rotation) was drawn without it on the globe, where a raster lies as its file places it. The rotation is kept.

**Where you see it:** a map on the globe, or an export or layout map frame of one, with a raster layer turned by **Rotation** or `raster.rotation`. One notice counts the layers and names them.

**What to do:** Switch the map to a flat projection to see the raster turned, or set its rotation to 0.

### `approximated.terrain-tiles` { #approximated.terrain-tiles }

A 3D terrain's elevation tiles couldn't be read, with no coarser tile to stand in for them, so the ground they cover has no known height and was drawn at 0 m. A lake with a level of its own keeps it.

**Where you see it:** a tilted view, export or layout map frame with 3D terrain on elevation tiles (`map.terrain` with `"tiles"`), when a tile its drawn ground reads heights from fails (a server that errors or has none there). A tile still on its way, or one with a coarser tile read to stand in, isn't counted. The notice gives how many tiles.

**What to do:** Check the terrain's tile address and that its server has tiles there, then draw or export again. A map view says this once a project, with the count of the first view that had failures; an export says it again for its own. A tile that failed is not asked for again at once: after fixing the server, wait for the tile cache's retry delay (60 seconds, or the delay the server asked for) before drawing again.

### `approximated.nodata-gap` { #approximated.nodata-gap }

A height or other value was interpolated across cells with no value: a place on a line whose cell is no-data, or that lies between vertices with no-data between them, got a value from the nearest vertices with one on either side.

**Where you see it:** Flowpath Characteristics (`flowpathCharacteristics`), when an end of a longest, 10-85 or centroidal row falls in or across no-data cells of the elevation model.

**What to do:** Fill the no-data cells of the elevation model (Fill Depressions, or Fill No Data) before measuring, or check the rows the notice counts.

### `approximated.resolution` { #approximated.resolution }

A page, or a map frame on it, was drawn at a lower resolution than asked, because a page holds at most 12,000 pixels a side and 100 million pixels in all (25 million in the browser), and a map, on its own or in a frame, at most 8,192 a side.

**Where you see it:** exporting a layout (`layout.export`, Export Layout, Print), a report (`report.export`) or a presentation (`presentation.export`), or viewing a layout for the Assistant, when its page at the dpi asked would pass those limits (an A2 page at 300 dpi in the browser), or a map frame on it would (one that fills an A3 page at 600 dpi, or an A1 page at 300 dpi); or a PDF of the map (`share.exportMap` to a `.pdf`, Print Map) of a view wider or taller than about 2,620 points at 300 dpi, or a PNG or GeoTIFF of one exported with `"fit": true`. A PNG is drawn at the lower dpi; in a PDF or SVG, its pictures and the detail of its vectors are. When only a map frame passes them, that frame is drawn at the lower dpi and the rest of the page as asked.

**What to do:** Export a smaller page to keep the resolution asked. You can also ask for the dpi the notice gives when it is at least the lowest the command takes (36 dpi for a layout, 48 for a presentation, 72 for a report); a lower request is raised to that, so the notice comes back.

### `approximated.scan-turn` { #approximated.scan-turn }

A scan turned over the map was made at a coarser grid than its file's pixels, because the turned picture would hold more samples than this computer's limit for one raster.

**Where you see it:** turning a scan with Move Scan (`raster.moveScan` with `turn`), and opening a project that holds a turned scan, when the turned picture of a large scan would pass the limit for one raster (the limit follows the computer's free memory). The turned scan is drawn with larger pixels than its file's.

**What to do:** Crop the file, or turn a smaller scan, to keep its resolution; a computer with more free memory keeps more of it.

### `approximated.warp-grid` { #approximated.warp-grid }

A raster warped onto its control points was made on a coarser grid than its pixels, because the warped picture would hold more samples than this computer's limit for one raster.

**Where you see it:** `raster.georeference` with a `transform` and no `cellSize` (the Georeference section's Apply and Generate Result), and opening a project whose fitted scan was saved with no `cellSize`, when the warped picture would pass the limit for one raster. The limit follows the computer's free memory, counting what a warp still under way holds. The notice gives the grid and how much wider its cells are.

**What to do:** Crop the file to the part you need, add it, and place the control points on it again; a computer with more free memory keeps more of its resolution.

### `approximated.kriging-fallback` { #approximated.kriging-fallback }

Ordinary Kriging could not solve the kriging equations of some cells or cross-validated points, so each of them took the inverse distance weighting of its nearest points instead, with the variogram's sill as its variance: a stand-in, not a kriging estimate or a measure of its uncertainty.

**Where you see it:** Ordinary Kriging (`kriging`) with no nugget, for example with the Gaussian model and a range much longer than the distance between points, or with points almost at one place. The notice counts the cells of the prediction and variance rasters, and apart from them the points of the `<output>_cv` table when `crossValidation` is on. IDW Interpolation and the Geostatistical Wizard, which use inverse distance weighting by design, never say it.

**What to do:** Run Ordinary Kriging again with a small `nugget`, such as 1% of the `sill`. Joining points that lie almost at one place can be enough, and so can fewer `neighbours` or the Spherical or Exponential `model` when the `model` is Gaussian. Each of these changes the estimates, so check the new surface and its variance.

### `approximated.sight-line` { #approximated.sight-line }

A line of sight read the ground at points more than a cell apart, because it reads at most 10,000 points along a line, so a ridge narrower than their spacing can be missed; or it found no ground under part of the line, off the elevation raster or on no-data, and counted it as hidden.

**Where you see it:** a line of sight (`analysis.lineOfSight`, Exploratory 3D Analysis in the Workflows pane) 10,000 cells of its elevation raster long or more, counted along its longer axis on the grid as its points run, or one on a grid whose scale changes so much along it (Web Mercator toward a pole) that its 10,000 points are more than a cell apart where its cells are smallest, or one part of which has no place in the raster's coordinate system (read as hidden, the points along it unmeasured), or one part of which is off the raster or on no-data (read as hidden). The notice gives the line's length for each point read; for a grid whose scale changes along the line, how many cells apart the points are at most; for a line partly outside the raster's coordinate system, how many points were read and how many of them have no ground; or, for one partly off the raster or on no-data, how many of its points have no ground.

**What to do:** For a target on the ground (`targetHeight` 0), check it with a viewshed from the same observer (`analysis.viewshed`), which reads the ground a cell at a time along each ray; a viewshed sees only the ground, so it can't check a raised target. Splitting the line does not help: each part puts its observer on the ground where it starts. Where part of the line has no place in the raster's coordinate system, or is off the raster or on no-data, use an elevation raster whose coordinate system, extent and data cover the whole line.

### `approximated.overlay-share` { #approximated.overlay-share }

An overlay tool took a feature's share of a zone from the map plane where the ground differs: a feature that crosses the antimeridian without being split there was taken the long way round, as the map draws it, and for a polygon with an edge beyond 85.05 degrees running east or west, or one so narrow next to its zones that the overlay's rounding can move its area by more than 1%, its share and its area on the ground can disagree.

**Where you see it:** Tabulate Intersection (`tabulateIntersection`), and Summarize Within (`countPoints`) with line or polygon summary features, in the analysis plane. One notice says, for each case, how many zone and class (or summary) features it applies to.

**What to do:** Split features at the antimeridian, and keep polygons' edges beyond 85.05 degrees along meridians, before running the tool; for a very narrow polygon, check its result against Calculate Geometry (`edit.calculateGeometry`) on the clipped parts.

### `approximated.line-overlap` { #approximated.line-overlap }

Dissolve kept two slanted line segments apart that may overlap, because their coordinates are too large, too small or too close together to test exactly whether they lie on one line, so any length they share stays in the result twice.

**Where you see it:** Dissolve (`dissolve`) on a line layer whose coordinates are extreme, such as values past 1e100. Ordinary projected and geographic coordinates never reach it. The notice gives how many pairs were kept apart.

**What to do:** Project the layer to a coordinate system whose coordinates are of ordinary size (between 1e-100 and 1e100, and not closer together than 1e-100) before dissolving.

### `approximated.cell-scale` { #approximated.cell-scale }

A terrain result measured a Mercator elevation model's cells as they are stored, not as long as they are on the ground, so its slopes or shading come out too flat (cells shorter on the ground) or too steep (cells longer on the ground), unless a zFactor already makes up for it.

**Where you see it:** slope, percent slope or hillshade (`raster.function`, `raster.functionChain`, the Function Editor) on an elevation model in Web Mercator (EPSG:3857) or another Mercator system (World Mercator EPSG:3395, ESRI:54004), whose cells are shorter on the ground by about the cosine of the latitude (or longer, in a custom definition with a `+lat_ts` farther from the equator than the model, or a `+k_0` below the cosine of the model's latitude). One notice lists each raster and function with that factor at the raster's centre latitude, and how many steps it covers. Aspect isn't affected, and a geographic or other projected model gets no notice.

**What to do:** Pass `"method": "ground"` (removing any Mercator scale correction from `zFactor` while keeping elevation unit conversions) to scale each row's (or column's, for north-first Mercator definitions) cells by latitude on the ground, or project the elevation model to a local system (a UTM zone) before running slope or hillshade; when the zFactor is 1 the notice also gives a zFactor that fits the model's centre latitude, right only near it, unless the zFactor already makes up for it.

### `approximated.resampled` { #approximated.resampled }

A raster on another grid or coordinate system was resampled onto the output grid so its cells could be combined with the primary raster.

**Where you see it:** Band Math (`raster.function` with `"function": "bandMath"`, or a `bandMath` step in `raster.functionChain`) when an expression quotes another raster layer or earlier step `id` (`'cover'`, `'cover'.b2`) whose grid or coordinate system differs from the step's input grid. One notice names each resampled raster, the target grid and the resampling method used (`nearest` by default for integer rasters, `bilinear` otherwise, or the explicit `resampling` parameter). Inputs already on the same grid get no notice. Change Detection (`raster.change`) says it when the second raster (`after`) is on another grid than the first (`before`); it takes each cell's nearest cell and has no `resampling` parameter, so project the second raster onto the first one's grid (`raster.project` with `grid`) to choose the method. A whole-number raster with no no-data value gets 0, a value, in the cells of that grid it doesn't cover, and Change Detection then compares those zeros without counting them as outside it: clip the first raster to the area both cover instead.

**What to do:** Project the raster onto the output grid beforehand (`raster.project` with `grid`), or pass `resampling` to choose how it is sampled.

### `approximated.map-projection` { #approximated.map-projection }

The map couldn't take a coordinate system as its projection, such as a QGIS project's custom system that no EPSG or ESRI code names or a geographic system on another datum or prime meridian, so it is drawn in Web Mercator or in Equirectangular (plate carrée) on WGS 84 instead; the layers keep their own systems.

**Where you see it:** Import QGIS Project (`project.importQgis`) when the project's coordinate system is a custom definition (a `USER:…` code with embedded WKT or PROJ) that no EPSG or ESRI code names, one RustGIS can't read or draw a map in, or a geographic system on a datum other than WGS 84 or a prime meridian other than Greenwich (drawn in Equirectangular on WGS 84, with longitudes taken as from Greenwich when the meridian differs). Layers whose files have no coordinate system of their own still take the definition embedded for them.

**What to do:** Set the map's projection yourself (map.projection) to an EPSG or ESRI code for the system, or for one near it.

### `approximated.staging-scale` { #approximated.staging-scale }

A GeoLibre tool's vector layers were staged in one UTM zone though they reach far from its central meridian, so a tool that measures on the plane measures lengths and areas too large there.

**Where you see it:** a run of a [GeoLibre tool](analysis.md#geolibre-tools) with vector layers from the map and no raster input, whose data reach far enough from the zone's meridian that lengths there come out more than 0.5% too large (about 6° from it at the equator, farther at higher latitudes). The notice names the zone, how far the data reach, and by how much at most lengths and areas come out too large. RustGIS can't tell which tools measure, so every such run said it. Runs no longer report it: layers that reach that far from the zone RustGIS picks for them are refused instead, with the way to run them. The code is kept so that scripts naming it (`--allow approximated.staging-scale`) still run.

**What to do:** Make a layer of the part within a few degrees of one zone (Make Layer From Selected Features, `select.layerFromSelection`) and run the tool on it, as a selection alone is staged in its whole layer's zone; or measure lengths and areas on the ellipsoid with Calculate Geometry (`edit.calculateGeometry`).

### `approximated.style` { #approximated.style }

A web style draws part of a layer's symbology differently from the map, such as line widths by a field that grow by area on the map and in a straight line in the style, labels whose priority the style leaves out, or stacked strokes a web style, layer, map or scene leaves out.

**Where you see it:** sharing a layer's MapLibre style (`share.webStyle`, a web layer) whose line widths by a field grow **By area**: the style's `line-width` grows in a straight line between the two values; or one whose label classes have a priority field, which the style doesn't hold. Sharing a web style, web layer, web map (`share.webMap`) or web scene (`share.webScene`) with a line layer that has stacked strokes, its own or a class's: each line is drawn as one stroke in its symbol's colour, and the notice names the layers. Also publishing a map to GeoLens (`share.analyzeGeoLens` and `share.publishGeoLens` with `"target": "webMap"`), for each part of a layer's symbology, labels or raster display GeoLens has no setting for; the notice names the layer and what is drawn otherwise.

**What to do:** Set the layer's symbology to what the style can draw (for widths by a field, Scaling In a straight line, and no Width expression over them; for stacked strokes, Use a Single Stroke, and Use the Layer's Strokes for each class with its own), then share or export the style again.

### `approximated.qgis-export` { #approximated.qgis-export }

An exported QGIS style (`.qml`) holds part of a layer's look otherwise than RustGIS draws it, such as proportional symbols of a layer that isn't of points written as one symbol of their base size, a blend mode QGIS doesn't have written as Normal, sizes and widths by a field's range of values left out under an expression's, markers smaller than a point, lines of no width or stacked marks larger or farther off than RustGIS draws them by such a range, a range too narrow for QGIS, classes by an expression, label classes by a clause, labels' text, sizes, colours and angles by an expression, or a heat map's weight written as RustGIS has it, which QGIS may read otherwise, a heat map's colour ramp sampled where the style has no room for all the places it turns, a stroke that fades along a dashed or offset line written in one colour, or without its cap and join, image markers written as circles, an extrusion raised on the map by QGIS's 2.5D renderer, labels beside a line's middle written centred on it, polygon labels curved along their centre lines written centred, offsets of labels QGIS doesn't offset left out, a halo in a colour that stands out from each label's own colour written in one colour, how much labels keep off the layer's features written as QGIS's obstacle weight, markers smaller than a point written at a point, classes switched off that only expressions paint written switched on, a class order set by hand that Import QGIS Style sorts again, font markers' characters XML can't hold written as A, a transparency that isn't a number written opaque, or class values, labels, field names, expressions and font names written without the characters XML can't hold.

**Where you see it:** exporting a layer's style as a QGIS style (**Export QGIS Style…** in the Symbology pane, `style.exportQgis`).

**What to do:** Check the layer in QGIS after loading the style, and set the part the notice names by hand there.

### `approximated.qgis-import` { #approximated.qgis-import }

A QGIS style read by Import QGIS Style (or with a QGIS project) draws part of a layer's look otherwise than QGIS draws it: a heat map's radius, its colour ramp where RustGIS's fade from clear can't follow it, its render quality or its legend's colour bar, or the heat map left out on a layer that isn't of points or is drawn as tiles; point clusters' or displacement's colour, opacity, shape, distances, placement or labels, or grouping left out on a layer that isn't of points, is drawn as tiles or is under a heat map; or a 2.5D renderer's features drawn flat, some (a height of 0 or less, or no number) or all (a height or symbol RustGIS's extrusion doesn't take, a layer in degrees or not of polygons, a field the layer hasn't); sizes or widths by a field the layer hasn't are drawn at its symbols' own; an interpolated line is drawn fading between the two colours at its ends, in one colour where a field or an expression sets them or where only one is drawn, and in one width; a curve drawn by hand in a size, width or angle assistant isn't followed; line markers' dashes are drawn solid, their round ends square, and their square or round ends scaled with their length when sized by expression; the offsets of a marker's layers sized by expression are scaled with its size where QGIS leaves them; or a layer's features' blending mode is left out on a raster or on tiles.

**Where you see it:** importing a QGIS style (**Import QGIS Style…** in the Symbology pane, `style.importQgis`) or opening a QGIS project (`project.importQgis`).

**What to do:** Check the layer against QGIS, and set the part the notice names by hand in the Symbology pane where it has the setting (RustGIS picks a heat map's render quality itself and draws its own colour bar in legends, which takes no QGIS legend settings).

### `approximated.service-style` { #approximated.service-style }

A map or feature service layer's own symbology was drawn otherwise than the service draws it, or left out in part or in whole, such as a symbol size or line width past RustGIS's largest drawn at it, hatched fills or dashed outlines drawn solid, a marker's angle or offset left out, a picture marker drawn as a circle, or a description that couldn't be read, so the layer has RustGIS's single symbol.

**Where you see it:** adding an ArcGIS map or feature service layer, whose description gives its symbology (`drawingInfo`): by `service.add`, by address (`layer.addUrl` or Add Data › From URL, read as a service, which `layer.addDownload` adds), from a plugin's service download, or from a portal or web map item, which adds its layers by their services' addresses. A description that can't be read, or isn't read for an address that asks for its own `resultOffset` or `resultRecordCount`, is said with this code too: the layer is drawn with RustGIS's single symbol. Its symbol sizes and line widths, given in points of 1/72 inch, are converted to RustGIS's points of 1/96 inch before they are held to the largest marker (80, which is 60 of ArcGIS's) and the widest line (50, which is 37.5 of ArcGIS's). The notice names the layer and lists each part drawn otherwise, with how many times it came up (one symbol can bring a part up more than once, such as a fill colour and an outline colour that can't be read). Values that a renderer with no default symbol doesn't list are not drawn, as ArcGIS draws them: that is said in a notice of its own, without this code.

**What to do:** Check the layer against the service's own map, and set its symbology by hand (Symbology pane) where it matters; the notice lists what was drawn otherwise.

### `approximated.pictured` { #approximated.pictured }

Part of a page, or all of it, was drawn as pictures and not vectors, because its vectors would pass the size a page's content may come to (256 MB, or 64 MB in the browser).

**Where you see it:** a PDF of the map (`share.exportMap` to a `.pdf`, Print Map), which is then one picture; a PDF or SVG of a layout, and a PDF of a report or a presentation, for the map frames or pages that are too large. The notice gives the dpi of the map's picture, or names the elements and pages.

**What to do:** Zoom in or hide layers with very many features to keep the vectors, or raise the dpi for sharper pictures.

### `approximated.pdf-font` { #approximated.pdf-font }

PDF text may be drawn with a substitute font, or not drawn, because a font the page chooses can't be read or isn't in the file.

**What to do:** Embed the original fonts in the PDF before importing it, and where an embedded font can't be read, regenerate the PDF with a readable copy of it.

### `approximated.north-svg` { #approximated.north-svg }

A layout north arrow's own SVG was drawn as a picture of 256 to 700 pixels on its longer side, not as vectors: a PDF or SVG export records the picture, and a page that enlarges it, such as a large arrow in a high-resolution PNG, draws it softer than the built-in vector arrow.

**Where you see it:** a PDF or SVG export of a layout that has a north
arrow drawn from its own SVG (`svg` on a north arrow), and a PNG export, or the layout view, whose
page makes that arrow bigger than its picture. A PNG that draws it smaller says nothing, and the
built-in arrow is vectors, so it never says it.

**What to do:** Where a sharp arrow matters, use the built-in arrow, or, in a PNG, make the arrow's box smaller so its picture isn't enlarged.

### `approximated.text-hatch` { #approximated.text-hatch }

Letters hatched with lines were drawn filled instead, as a line of text would take more than 50 000 lines at the hatch's spacing.

**Where you see it:** a PNG or PDF export, or the layout view, of a layout text whose fill is a
hatch (`"fill": {"hatch": ...}`), when one line of it is so long and large, at so close a spacing,
that its lines would pass 50 000; for example eighty 100-point capitals hatched upright 0.1 points
apart. One notice is given for each drawing or export, however many texts it fills. The letters
are filled in the text's colour, so they don't vanish. A layout's SVG export fills the text with a
pattern of lines, drawn at any spacing, so it never says it. A PDF's hatched texts count toward the
size of the page's drawing, so a page too large to write as vectors is drawn as a picture, as other
such pages are.

**What to do:** Hatch the text with a wider spacing, make its letters smaller, or break it into shorter lines.

### `approximated.pdf-blend` { #approximated.pdf-blend }

A PDF blends a layer, or a layer's features, set to the Additive blend with Screen, as PDF has no blend mode that sums colours: it looks the same over black, and can be darker elsewhere.

**Where you see it:** exporting the map, a layout, a report or a presentation to PDF, when a
raster, feature or tile layer on it has the [Additive blend](cartography.md#layer-effects), or a
feature layer's features blend so with each other, and the
page is kept as vectors. One notice names the layers, or the map frame that holds them.

**What to do:** Export a PNG, or an SVG to open in a web browser, where the colours are summed; or set the blend that is Additive, the layer's or its features', to Screen, so that the map and the PDF look alike.

### `approximated.label-repel` { #approximated.label-repel }

Labels of a class that moves its crowded labels apart (repel) were placed one at a time, as a class that doesn't repel places them: labels along a line, turned, curved, moved by hand, all shown or whose duplicates are removed, crowded labels past the 300 one drawing moves apart together, crowded labels whose feature is out of sight in a tilted view, and crowded labels whose moving apart took more work than one drawing allows. Or crowded names were left out before every way to break them into lines was tried, as that took more work than one drawing allows.

**Where you see it:** a drawing or export of a map whose label class has `repel` set (Labeling pane ›
Position › **Move crowded labels apart**). One notice
names each layer whose labels along a line, turned, curved, moved by hand, all shown or with
duplicates removed weren't moved apart; another counts the crowded labels past the first 300 of a
drawing; a third counts the crowded labels left when moving them apart took more work than one
drawing allows (a pile of many labels on one spot); a fourth counts the crowded labels whose
feature is out of sight in a tilted view, which it has no point to move from. Those labels are
placed as without `repel`: each takes the first free place its class offers, or is left out. A
fifth counts the crowded names left out of the map that could still break into lines (`breaks`
above 1) when that search had taken all the work one drawing allows, as it often does from about 90
crowded names on; the names then keep the lines they have and go on being moved apart.

**What to do:** Use a point or polygon layer's upright, straight labels for the names to move apart, with Show All and Remove Duplicates off; where many are crowded, zoom in, or filter the layer so that fewer of them are drawn.

### `approximated.label-obstacles` { #approximated.label-obstacles }

Points, lines or polygons in view were left out of the obstacles that labels keep clear of, because a frame holds only as many obstacles as memory allows and walks only so much of its lines, outlines and fills.

**Where you see it:** drawing or exporting a map (or running `labels.report`) when layers marked as label obstacles have more features, line samples or polygon rings in view than a frame's obstacle budget holds.

**What to do:** Zoom in, filter the layer, or set its obstacle weight to zero if labels may overlap its features.

### `approximated.label-report` { #approximated.label-report }

A label report placed names approximately: either the map also shows layers read in place whose features weren't read from their sources (only rows already in memory were drawn, so their names and obstacles may differ from the full layers), or the layout's map frame has a non-rectangular shape and the report counts pre-clip placement inside its bounding box.

**Where you see it:** running `labels.report` when the map shows another visible vector layer that is read in place (not among the layers counted, since a counted layer read in place is refused), or when reporting a layout map frame with a non-rectangular shape (circle, ellipse, polygon, or layer shape).

**What to do:** Load layers read in place whole first (`layer.loadAll`) or hide them before running `labels.report`; for a shaped map frame, check the rendered page to see which labels the frame's shape clips.

## Assumed

Assumed means RustGIS had to guess something the data did not say, so the result may be wrong if the guess is.

### `assumed.null-marker` { #assumed.null-marker }

A value written as the text `<Null>`, which some programs write for a missing value, was read as
empty (null).

**Where you see it:** reading a Shapefile, GeoPackage, GeoJSON, CSV or Parquet file, or point-cloud
data.

**What to do:** Write the value another way if the text Null is meant as text, not as an empty value.

### `assumed.crs` { #assumed.crs }

The file does not say which coordinate system its coordinates are in, or says one RustGIS cannot use, so RustGIS read them as longitude and latitude (WGS 84).

The output of a GeoLibre tool is taken to be in the coordinate system of the tool's input instead, where that is known.

**Where you see it:** XY Table To Point; reading a Shapefile with an unusable .prj file, GeoPackage, GeoParquet, the output of a GeoLibre tool, PostGIS or SQL Server data, Zarr stores, GrADS grids, Arc/Info binary grids (their `prj.adf` isn't read) and point-cloud files.

**What to do:** Give the coordinate system the coordinates are in ("crs" when adding the data, or Define Projection).

An Arc/Info binary grid takes no "crs" (its `prj.adf` isn't read yet): if it isn't WGS 84, convert it to GeoTIFF with its own coordinate system (`gdal_translate` reads it, with the `prj.adf` beside it) and add that GeoTIFF.

### `assumed.engineering-crs` { #assumed.engineering-crs }

The file says its coordinates are on a flat local plane without saying their unit, so RustGIS read them as a local engineering system in metres.

**Where you see it:** reading a GeoPackage table in the undefined Cartesian system (srs_id -1), or a GeoTIFF or a coordinate system given as WKT (a .prj file, a GeoPackage's definition, a command's crs) that names a local system without a unit; a plugin tool's result, run on a local engineering drawing, that names no coordinate system.

**What to do:** If the coordinates are in another unit, or have a place on the globe, give the coordinate system ("crs" when adding the data, or Define Projection).

### `assumed.image-size` { #assumed.image-size }

A control point file says the size of the image it was made for, and the layer's file has another size, so RustGIS read the points' pixel positions as they are.

**Where you see it:** loading an IIIF Georeference Annotation, whose target names the width and height of its image, in the Georeference section (`raster.gcpRead` gives the size as `target`).

**What to do:** Check the points on the layer. If the layer is a scaled copy of that image, scale the columns and rows of the points by the ratio of the two sizes, or load the points on the image they were made for.

### `assumed.points-format` { #assumed.points-format }

A control point file starts its header with mapX, as a QGIS points file does, but has no residual column, so RustGIS read it as a CSV: the rows are the sourceY it holds, not with their sign changed.

**Where you see it:** loading a control point file whose name doesn't end in .points, or a `raster.gcpRead` with no `format`, in the Georeference section.

**What to do:** If the file is a QGIS points file, load it as a QGIS points file (format "points" in raster.gcpRead; the pane does this for a .points name).

### `assumed.band-colours` { #assumed.band-colours }

RustGIS chose bands for the RGB display of a raster because its metadata did not identify all three colour channels.

**Where you see it:** adding a raster with no explicit style when a channel falls back to an available band, and the raster has four or more bands or some colour metadata. The standard band order of an RGB-photometric TIFF is a declared interpretation. A three-band raster with no colour information, including channel wavelengths, uses conventional RGB order without a notice. A layer with a saved mapping reopens with that mapping and no notice. If the project was saved while a COG overview was pending, RustGIS chooses the mapping after reopening when the overview arrives and reports any assumption then.

**What to do:** Choose the intended red, green and blue bands in the Symbology pane or with the Band Combination command.

### `assumed.encoding` { #assumed.encoding }

The file does not name its text encoding, or names one RustGIS does not read, so RustGIS assumed one (UTF-8, Latin-1 for a DXF, or Windows-1252 for a MapInfo file).

**Where you see it:** reading a Shapefile or dBASE file without a usable .cpg file, a DXF drawing without a known code page, or a MapInfo file without a known character set.

**What to do:** For a Shapefile or dBASE table, set the encoding Add Data parameter or provide a matching .cpg file. Save a DXF as UTF-8. Export a MapInfo file again as UTF-8, or correct the Charset line of its .mif.

### `assumed.extrusion-direction` { #assumed.extrusion-direction }

A DXF entity was placed using a fallback extrusion direction because the supplied Z component (group 230) could not be read.

**Where you see it:** importing DXF entities placed by their extrusion direction (circles, arcs, ellipses, 2D polylines, hatches, text, solids and block inserts) with an unreadable extrusion Z. The extrusion direction determines how the entity is placed; it is not its elevation.

**What to do:** Correct the extrusion direction in the source drawing and import it again.

### `assumed.no-query` { #assumed.no-query }

A layer's definition query could not be read, so RustGIS read the layer as if it had no query. A service refresh removes the query, unless the service cut its answer short: the query is then kept, as its field may be in what was left out, and isn't applied. Other operations ignore it for that operation.

**Where you see it:** a chart in the Infographics pane (Chart a Layer), Table Statistics, geoprocessing tools, Polygons to Raster, Process (a raster clipped to a polygon layer), Validate Topology, Route, Neighborhood, Simulate Points, the AlphaEarth similarity's reference layer, refreshing a service layer (`service.refresh`) and discarding edits on a PostGIS layer (`pg.discardEdits`), when a layer's saved query names a field it no longer has or does not parse; and a layer whose query reads a field a join added, when that field is gone or changed (the query is kept).

**What to do:** Fix or clear the layer's definition query (Data › Definition Query). After a service refresh, re-add the query when the field returns.

### `assumed.time-zone` { #assumed.time-zone }

The computer's time zone could not be read, so `{date}` and `{time}` printed the time in UTC.

**Where you see it:** a layout's texts and a map's graphics texts that hold `{date}` or `{time}`, when a layout or map is exported (PNG, PDF or SVG) or its page drawn: on Windows when the system can't give the time zone's rules, and on Linux when `TZ` names a zone the system doesn't have and none is set up (`/etc/localtime`), as in a bare container.

**What to do:** Set the computer's time zone (on Linux, a TZ that names a zone the system has, or its time zone data installed), then draw or export again.

### `assumed.clock-time` { #assumed.clock-time }

A date-time field with a time zone set holds clock times that aren't one moment there: skipped when clocks go forward, taken as the later moment, or shown twice when they go back, taken as the earlier one. Or layers merged into one set different time zones on the same field, which then has none, so its clock times are taken as UTC.

**Where you see it:** setting a field's time zone (`edit.fieldTimeZone`), saving edits or exporting a layer to a PostGIS `timestamptz` column, and the Merge tool.

**What to do:** Check those times where the hour matters: write them with their offset from UTC (2026-11-01T01:30:00-06:00) so the intended moment is kept (PostGIS stores timestamptz values in UTC without keeping the original offset), or correct them. For merged layers whose values were recorded in the same zone, set that time zone on the field in each first; if the layers hold values from different local zones, write explicit UTC offsets before merging.

### `assumed.colour-depth` { #assumed.colour-depth }

A virtual point cloud (`.vpc`) lists tiles whose colours pass 255 and tiles whose colours never do, so all were read as 16-bit colours, as LAS asks: if the dimmer tiles hold 8-bit colours, they show dark.

**Where you see it:** adding a virtual point cloud (`.vpc`) whose LAS or LAZ tiles have colours, when some tiles' colours pass 255 and others' never do. A LAS or LAZ file added by itself whose colours never pass 255 is read as 8-bit, without this notice.

**What to do:** Write the tiles with colours of one depth (16-bit, as LAS asks), or add a dimmer tile by itself, which reads colours that never pass 255 as 8-bit.

### `assumed.vertical-crs` { #assumed.vertical-crs }

A layer's or table's heights are recorded in a vertical coordinate system RustGIS cannot use, so RustGIS takes them as in an unknown vertical system.

**Where you see it:** opening a project, importing maps, or adding a layer or group file whose layers or tables record the vertical system of their heights (`crs_block`) in a form this release can't use, such as one a newer release wrote. The definition is kept and saved again unchanged.

**What to do:** Open the project in a RustGIS release that reads that vertical system (a newer one, if a newer release saved it), or correct the layer's vertical system in the project file.

### `assumed.shapefile-order` { #assumed.shapefile-order }

A Shapefile's `.shx` index couldn't be read or isn't one, so RustGIS paired its shapes with the `.dbf` rows in the order the `.shp` holds them.

**Where you see it:** adding a Shapefile, read whole or in place, when its `.shx` sidecar is damaged, truncated, or not a regular file.

**What to do:** Repair or rebuild the Shapefile's .shx index, or remove a corrupt .shx if file order is intended, then add the layer again.

### `assumed.travel-direction` { #assumed.travel-direction }

A line's one-way value was not understood, so RustGIS took the line as open both ways.

**Where you see it:** Service Area and OD Cost Matrix with a One-Way Field containing values RustGIS does not recognize.

**What to do:** Write the one-way field using supported values (1, yes, FT or F as drawn; -1, reverse, TF or T against it; 0, no, B, both or empty for both ways; N or none for closed).
