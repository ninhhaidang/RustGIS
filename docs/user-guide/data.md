# Data

## Formats

Every format, with how to add it and its limits, is listed on [Supported Data
Formats](data-formats.md).

| Format | Read | Write |
| --- | --- | --- |
| GeoJSON (`.geojson`, `.json`) | Yes | Yes |
| Delimited text (`.csv`, `.tsv`, `.txt`, recognised `.dat`; also UTF-8 gzip-compressed text) with x/y columns in a supported coordinate system, or WKT geometry | Yes | CSV |
| Shapefile (`.shp` + `.dbf`, or zipped in a `.zip`) | Yes (the web app also accepts sidecar files picked or dropped together) | Yes (`share.exportLayer`) |
| GeoPackage (`.gpkg`, feature and attribute tables) | Yes | Yes (desktop) |
| GeoParquet (`.parquet`, `.geoparquet`, WKB geometry) | Yes | Yes |
| FlatGeobuf (`.fgb`) | Yes | Yes (`share.exportLayer`) |
| KML/KMZ (with their styles), GPX | Yes | Yes |
| Spreadsheets (`.xlsx`, `.xls`, `.ods`), GeoRSS feeds, LandXML, encoded polylines | Yes | No |
| GML, MapInfo MIF/MID, OpenStreetMap PBF, TopoJSON, CityJSON and CityGML (footprints with heights), AutoCAD DXF (ASCII) | Yes | No |
| LiDAR point clouds: LAS, LAZ, COPC (an evenly spread sample) | Yes | No |
| Geotagged photos (JPEG with EXIF GPS): points with their thumbnails | Yes | No |
| Esri File Geodatabase (`.gdb` folder; 3D multipatches as footprints) | Yes (desktop) | No |
| Through GDAL: AutoCAD DWG, MapInfo TAB, OpenStreetMap XML, File Geodatabases RustGIS can't read itself… | Yes (desktop, when GDAL is installed) | No |
| PostgreSQL/PostGIS databases, read live (large tables a view at a time) | Yes (desktop and phones) | No |
| MySQL and MariaDB databases, read live (large tables a view at a time) | Yes (desktop and phones) | No |
| SQL Server and Azure SQL databases, read live (large tables a view at a time) | Yes (desktop and phones) | No |
| DuckDB databases (`.duckdb`, `.ddb`) and SQL queries | Yes (desktop, when DuckDB is installed) | No |
| GeoTIFF and cloud-optimised GeoTIFF (`.tif`, `.tiff`) | Yes | Yes |
| ASCII grid (`.asc`, with an optional `.prj`) | Yes | No |
| GRIB editions 1 and 2, simple packing, GRIB2's complex packing and its CCSDS packing on latitude/longitude grids (`.grb`, `.grib`, `.grb2`, `.grib2`) | Yes | No |
| SRTM height tiles (`.hgt`) and DTED (`.dt0`–`.dt2`) | Yes | No |
| Arc/Info binary grids (a folder with `hdr.adf`; integer cells, by path) | Yes (desktop, command line and Python) | No |
| GrADS gridded binary (a `.ctl` descriptor and the data file it names) | Yes (by path on the desktop, command line and Python; by address, where `layer.addUrl` with `"bbox"` fetches only the data file's rows that hold the box, by range) | By address (the same download path; not yet tried in a browser) |
| Unreferenced TIFF and PNG scans; JPEG with `"as": "scan"` | Yes | GeoTIFF after georeferencing |
| PDF pages: GeoPDFs placed by their coordinates, other pages as scans; a page with PDF layers as a group of them | Yes (desktop, command line and Python) | GeoTIFF after georeferencing |
| Through GDAL: JPEG 2000, ERDAS Imagine, NetCDF, HDF, ENVI, SAGA… | Yes (desktop, when GDAL is installed) | No |
| Web tiles: XYZ/TMS/WMS rasters, Mapbox Vector Tiles, MapLibre styles, PMTiles and MBTiles archives | Yes | Yes (Imagery › Create Hosted Imagery) |
| RustGIS project (`.rgis`; older `.rgisx` files open too) | Yes | Yes |

Add data with **Home › Add › Add Data**: its main button opens the file picker, and its menu offers
other ways to add data, including **Delimited Text…**, **From URL…** and **From Service…**. Files
can also be dropped on the window or passed on the command line (`rustgis places.geojson`). The
file picker opens formats listed on [Supported Data Formats](data-formats.md), including
cloud-optimised GeoTIFF, GeoParquet and FlatGeobuf (read in place, a view at a time; see [Files
on the web](data-formats.md#files-on-the-web)). **Home › Add › Data Sources** opens the pane with
saved connections, favourites, recent data and the public-source library.
On the desktop, a file that holds several layers (a File Geodatabase, a GeoPackage, a DuckDB
database or a file read through GDAL) asks which to add when it is picked, dropped or
double-clicked in the Browser: **Choose Layers** lists them, all ticked, with **Select All**,
**Select None** and a filter for a long list. Turn **Ask Which Layers to Add** off in the Add Data
menu to add every layer, as before. The layers ticked are added together, so one Undo takes them
away; one that can't be added is said, and the others are added. Scripts pick one with
`layer.addData`'s `"layer"`, or several with `"layers"`; `info.fileLayers` lists them. A File
Geodatabase added whole (everything ticked) puts the layers of each feature dataset in a group
named after it.
A DXF drawing opens **Import DXF** when it is picked, dropped or double-clicked: it asks for the
coordinate system the drawing's coordinates are in (the map's, to start with; blank keeps them as
they are) and whether its blocks (图块) are drawn. Drawings dropped together ask one after the
other, so each keeps its own answers.

If two files in a ZIP match the same Shapefile component, RustGIS stops the whole import.
Give each Shapefile a distinct name, rename its sidecars to match and zip the files again.
You can also put each set in a separate folder.

A KML, KMZ, GPX, OpenStreetMap, DXF, LandXML or GeoRSS file, a zip of Shapefiles or a File
Geodatabase that RustGIS reads itself, with layers of several geometry types, adds its polygons
first and its points last, so its points are drawn on top (in a geodatabase with feature
datasets, within each dataset), and a KML's ground overlays go under them. A name given goes to the
first map layer added, the bottom one (a standalone table only gets it when the file has no map
layer). A GeoPackage adds its feature tables, then its rasters and
attribute tables, each in name order, and a file read
through GDAL keeps its layers in the file's order and orders only the types within each layer.
GeoPackage attribute tables and views (`attributes` in `gpkg_contents`) are added as standalone
tables, after the feature and raster tables and within the same 32 (the web app reads tables,
not views). An attribute view needs no column of different integers: without one, its rows are
numbered as they are read. One that can't be read is left out with a notice, and
the rest are added. QGIS's `layer_styles` table, which holds its layer styles rather than data, is
neither listed nor added with the file, which a notice says; `"layer"` still picks it. Tile and
other unsupported GeoPackage contents are counted by type in one notice. The omission counts cover
catalog entries without a registered geometry column; unknown content types are combined into one
counted "other" group. Only contents registered in `gpkg_contents` are considered; arbitrary
unregistered SQLite tables are ignored. Desktop uploads add their first feature table (with the
existing note naming how many feature tables the file contains), then raster and attribute tables
within the 32-table limit. Browser uploads with virtual
generated `table_name` or `data_type` catalog columns cannot be evaluated and are refused with an
explanation; materialize these columns or select a table explicitly. A file containing only tile
tables that can't be read is refused with the count. Selecting a table explicitly adds only that
table.

One layer of a GPX, KML, KMZ or GeoRSS file picked with `"layer"` brings the notices of what that
layer lost, and of what no layer holds, such as a feed's items with no place. What the other layers
lost isn't said.

On the desktop, **Home › Add › Add Data › Add Folder…** connects a folder to the Browser; the web
app does not offer folder connections.
On the desktop, a file Add Data reads whole (a GeoTIFF or another raster, one GDAL converts, a
GeoJSON of up to 32 MB, delimited text, a ZIP archive or a spreadsheet) is read in the background, so the map
and the rest of the window stay in use: the status bar shows **Add Data**, how many files wait
after it, and **Cancel**. Files dropped or added together are read one at a time and added in
that order; one that asks which layers to add joins them once you choose. Cancel drops the file
being read and those waiting; opening another project, or switching to another map, drops them
too, and a message says so (the files waiting are counted, not named). A file read in place, a web
service or a database adds as before, and scripts read the file where the command runs. So does
**Delimited Text…**: it reads the file with the columns picked as you press **Add**, so a read
that fails (a column that isn't in the file, a coordinate system it doesn't know) keeps the
dialog open for another try.

Published pipe-delimited `.dat` files open as tables when their header and rows reveal a
separator; otherwise give `"delimiter":"|"` to `layer.addData`, or rename a text file to `.txt`.
Gzip-compressed UTF-8 `.csv.gz`, `.tsv.gz`, `.txt.gz` and `.dat.gz` open directly, including by
URL or upload. Decompression streams records, checks the gzip checksum and stops at the size read into memory
(256 MiB in the web app; on the desktop it follows the computer's memory) of expanded text. Table rows are still kept in memory for type inference; CSV imports also refuse
a retained-table estimate above a quarter of physical memory, between 256 MiB (the browser
budget) and 4 GiB. This estimate includes cell objects and the dataset built alongside the rows. Delimited members
in one ZIP share this allowance, including gzip-compressed members.
For another encoding, decompress the file and add the `.txt` file, whose reader detects the encoding. Delimited text
is exported as `.csv`; gzip is an input format.

A GTFS zip adds its delimited `.txt` members as standalone tables; `stop_lon` and `stop_lat`
place stops as points. This imports the tables, not a transit routing network. The archive's
usual 32-layer/table limit applies, and skipped readable members are named in a notice. Text
members that do not resemble tables, including single-column `README.txt` documentation, are
skipped with a notice. Give `"crs"` when the archive's text tables use projected coordinates.
A zipped File Geodatabase must be unzipped first: on the desktop, add the
`.gdb` folder. The archive reader says this when it finds one, including beside readable files.
An ArcGIS Pro package (a project package `.ppkx`, map package `.mpkx` or layer package `.lpkx`),
or ArcMap's `.mpk` or `.lpk`, is added as the data it holds. On the desktop and the command line,
Add Data (and Open Project, the Browser pane and a drop) unpacks it to a folder of its own in the
[packages folder](../installation.md#settings-data-and-cache-folders) (`RustGIS/Packages` among
your documents; `RUSTGIS_PACKAGES_DIR` names another), on its read thread with progress and Cancel,
and a second open reuses that folder. A different package of the same name goes to `Name (2)` and so on.
It adds what is in the package's `commondata/` folder and in its newest version folder (`p30`
over `p20`, `v107` over `v10`: ArcGIS keeps a copy of the data for each version it was saved for),
and says which folder it took. When Add Data asks which layers to add, it lists each dataset by its
path inside the package (`p30/chile.gdb`), and a layer of one holding several by that path and its
own name (`p30/chile.gdb/roads`); `"layer"` takes those names, and `info.fileLayers` lists them.
**Add** sends two or more datasets ticked as one request, so one Undo takes them all away, and the
package is looked through and sized once for them (one ticked by itself isn't sized with the rest).
A script names several with `"layers"` instead of `"layer"`
(`"layers": ["p30/a.geojson", "p30/b.geojson"]`): one that isn't found or fails is said and the
others are added, and Cancel adds none.
`"name"` names the layer when one dataset is added; when several are, they keep their own names and
a notice says so.
What isn't data is left out and said once, with its
[loss code](loss-codes.md): the package's project, maps and layers (`.aprx`, `.mapx`, `.lyrx`,
`dropped.package-document`), which RustGIS doesn't read yet, so the layers are added with
RustGIS's own symbols, and its toolboxes and styles (`dropped.package-item`). A QGIS style
(`.qml`) beside a dataset or a text file inside a package isn't applied either, and is counted with
them. One beside a file, with exactly its name (`roads.qml` beside `roads.shp`), is applied when
that file is added by itself, from the folder the package was unpacked to; one beside a geodatabase
(a folder) isn't, so apply it to its layers with Import QGIS Style. A QGIS style beside the package
file itself (`Chile.qml` beside `Chile.ppkx`) is applied to every layer the package adds, read as
Add Data reads one beside any file. Data the package holds outside those folders, or in folders nested
too deep or that can't be read, is counted and said too (`dropped.package-data`), as are its text files (`.txt`, `.dat`) and
an `.xml` that is neither a dataset's metadata nor a CityGML model: a text file may be a table or
notes, which can't be told apart surely, so it isn't guessed. Add one by itself with `"layer"` and
its path in the package (`p30/stations.txt`, in any letter case). A CityGML model named `.xml` is told by its root
(read from the start of the file, not its name), and is listed and added like any other dataset, picked
by its path (`p30/city.xml`). The browser has no folder to unpack to,
and can't open a `.gdb` folder either: open the package in the desktop app, or convert its data
to a format the browser reads (such as a GeoPackage) and add that.

On the desktop and the command line, a package on the web is added by its address, with
**From URL…** or `layer.addUrl`: its file name must be in the address (`…/Chile.ppkx`, whatever query follows).
It is downloaded whole (512 MB at most), unpacked to the packages folder and added as above, all its datasets, the
one `"layer"` names or those `"layers"` lists; **From URL…** doesn't list them to choose from. The project keeps the path of the
data in that folder, not the address, and the same package downloaded again, or opened from a file,
reuses the folder.

To choose the folder instead, turn **Ask Where to Unpack Packages** on in the Add Data menu of the
desktop app. It then asks for a folder each time you open a package with Add Data, Open Project, the
Browser pane, a saved data source, **From URL…** (before it is downloaded) or a drop, and unpacks it to a folder of its own inside the one
chosen. The folder is for that one add. Choose a folder only you can change: a package already
unpacked there is used as it is. It doesn't ask while `RUSTGIS_PACKAGES_DIR` is set, or for a file
named on the command line, a script, a model or the Assistant: those use the packages folder.
Listing its datasets with **List Datasets** in Repair Data Source doesn't ask either, and unpacks it
to the packages folder.

**Home › Add › Add Data › Delimited Text…** asks for a CSV or a spreadsheet first, then lists its columns to pick the x and y (or WKT)
ones from, with the coordinate system (such as `EPSG:2263`) and the separator (changing it reads
the columns again); `info.fileColumns` lists them for scripts. Add Data finds them itself
(columns named like longitude/latitude, including GTFS `stop_lon`/`stop_lat`, easting/northing or
geometry, and EWKT's `SRID=`). With no projected coordinate system or explicit column choices,
RustGIS compares complete longitude/latitude and X/Y pairs regardless of column order.
X/Y includes planar aliases such as easting/northing. RustGIS counts in-range, non-0,0 positions
for each pair, preferring longitude/latitude when the counts are equal and nonzero.
A comma in X or Y could group thousands of metres, so that row does not count towards X/Y
when the pairs compete. X/Y is still used if it has numbers and longitude/latitude is empty.
That pair is used for the whole file. Automatic detection keeps X/Y and longitude/latitude
separate. If it finds candidate names for both axes but no matching pair or WKT column,
the file opens as a table with a notice naming the candidates so you can choose x and y.
The published aliases `Longitude Decimal Degrees`/`Latitude Decimal Degrees` and
`Longitutde`, `Longtitude` and `Lattitude` are recognised too, and so are longitude and latitude
in other languages and scripts: Chinese (`經度`/`緯度`, `座標經度`/`座標緯度`, `经度`/`纬度`), Japanese
(`経度`/`緯度`), Korean (`경도`/`위도`), and the words for them in Vietnamese, Thai, Indonesian, Hindi,
Arabic, Persian, Hebrew, Russian, Ukrainian, Greek, German (`Längengrad`/`Breitengrad`), Dutch,
Spanish (`longitud`/`latitud`), Italian, the Nordic languages, Polish, Czech, Hungarian, Turkish
and others, in any case. A note in brackets after a name (`經度(X)`, `Longitude (WGS84)`,
`lat [deg]`) is set aside; a name as written comes before one with a note, in English and in
other languages. A word that is also an object's length or width (German `Länge` and `Breite`)
isn't taken as a coordinate, nor named in the notice; Spanish `longitud`, which is also a length,
is taken only as written and beside `latitud`. English names come first when a file has both,
and export writes English names. A name whose accents a file saved as separate marks (as some
Macs save Vietnamese) reads as one typed with them. The dialog checks the first 1,000 rows
of delimited text, or every row of a spreadsheet, to pick defaults. It recomputes unchanged defaults when you
leave the coordinate-system box or press Enter; columns you picked stay picked. With a projected
coordinate system, defaults prefer X/Y or easting/northing columns when the file also has
longitude/latitude columns.
If you leave the suggested columns untouched, Add Data checks all rows before choosing the pair.
Coordinates still outside degree ranges are counted in a
notice. Points placed at exactly 0,0 are also counted in a notice: these often mean missing
coordinates, but the points are kept. A CSV without coordinate columns, or a layer without geometry, opens as a
standalone table, listed under the map in Layers; right-click it to open or remove it. Tables
can share a name: commands and tools take a table's id (`info.project` lists them) as well as its
name, which stands for the first table of that name. An id given as a number is never taken for
a name. The Tools pane and Geocode Addresses send the id of the table picked; a tool's run keeps
the table's name beside it (`input_name`). The **XY Table To Point** tool
([Geoprocessing](analysis.md), and a table's right-click menu) makes points of a table already in
the project, from two fields of coordinates and their coordinate system. The points keep the table's
numbers, held in that system, which exports use by default; a row whose numbers have no place in
longitude/latitude gets no point.

Add Data places points from the same field values as XY Table To Point. In a numeric column,
the grouping rules below apply. For example, with `1.5` in the column, `1,234` means 1234.
With `12,5` in the column, `1,234` means 1.234.

When the field stays text, both accept a decimal point or a single decimal comma. In text,
`1,234` means 1.234 and `1,234.5` gives no point. If commas separate the columns, quote the
cell (`"1,234"`). When a column with grouped-looking values stays text, a notice names the
column and counts the cells whose commas were read as decimal marks to place points. XY Table To
Point counts them too. A comma that can only be a decimal mark (`-18,48261`) isn't counted.

**Numbers written with thousands separators.** A delimited-text column whose values are all
plain numbers or grouped numbers (`"12,345"`, `"1,234,567.5"`, or `"1.234.567,5"` with `.` as the
group mark) is read as a numeric field when the whole column fits one convention and at least one
value only that convention allows: two or more groups, both marks, or a value the other
convention can't read (`1.5` beside `1,234` makes the comma the thousands separator). A notice
says so: `'affected': read as numbers, ',' taken as thousands separator (3 values)`. A column of
single groups only (`1,234` and `5,678`: 1234 or 1.234) stays text, and so does a column that mixes
grouped numbers with other text; the notice says why. A column grouped with `.` and holding no
decimal comma (`100.200.300`, more often a code than a number) stays text without a notice, as do
columns with no grouped-looking value.

**Use a polygon's published interior point.** To place TIGER interior points, run **XY Table
To Point** with the polygon layer as **Input Table**. Set **X Field** to `INTPTLON` and **Y Field**
to `INTPTLAT` (use `INTPTLON20` and `INTPTLAT20` when the fields have that suffix). The tool
reads signed, zero-padded text directly, such as `-093.1445780` and `+44.9500000`.
Set the tool's **Coordinate System** (`crs`) to the fields' system: NAD83, `EPSG:4269`, for
TIGER/Line. Left empty, it places them as WGS 84. The new layer
keeps the attributes and places points at the published coordinates. Check the tool's messages
for any rows kept without a point.

Excel `.xls` records, formula operands and sheet bounds are checked before opening, including
sheets that were not selected. The workbook shares a memory budget across its sheets and retained
metadata. Value and formula grids are counted separately, with conservative allocation estimates
for formula strings, defined names and sheet state. Formula-heavy workbooks can reach this budget
before their value-grid limit. A file with damaged records or excessive allocations is refused
with the reason. Normal cached formula values are read. A formula's direct cell reference to
row 65,536 is currently refused because the XLS reader cannot handle that reference safely.

**Home › Add › Add Data › Graphics Layer** adds a layer for [drawn graphics](cartography.md#graphics),
and **Data › Layer Templates** adds empty layers with ready-made schemas to draw into.
The `layer.new` command creates a project-only editable point, line or polygon layer with no template fields.
Give `geometry`, optional `name`, `crs` (the project's by default) and `fields` as
`[{"name":"…","type":"text"}]`. It doesn't write a file or support Z/M geometry or
storage-specific field widths and precision. If the map already has a layer named Roads,
asking for Roads again returns the name `Roads (2)`. The name must fit within 200 characters
including the suffix. Use the returned name or layer ID in later commands.

Dates and date-times remain typed when reading Shapefile, GeoPackage, GeoParquet, local
FlatGeobuf, FileGDB, workbook date cells and GPX timestamps. Ordinary spreadsheet text that
looks like a date stays text. A workbook column mixing date cells with ordinary text is read
entirely as text; clean that column in the workbook before using date operations. Empty cells and
`<Null>` cells don't count as text there: they are read as empty values.
Invalid dates become empty values with a notice naming the fields
and counting the values; dates cover years 1–9999. Fractional seconds are kept to microseconds:
digits past the sixth (nanosecond timestamps in Parquet, text read from a GeoPackage, FlatGeobuf,
GPX timestamps or workbook date cells, or converted by Convert Field) are rounded to the nearest
microsecond, and a read says how many values it rounded and in which fields. Text typed in, kept in a
project or compared in a where clause isn't rounded: with more digits than that it isn't a date.
Floating-point serial dates in workbooks and FileGDB are rounded the same way, with a notice only
when the serial holds more than a microsecond can say (a whole minute or second isn't reported).
A FileGDB serial is a binary number: it counts as holding no more than its microsecond when it is
the nearest such number to it, or what a program computes for it (days plus the day's fraction,
or seconds or milliseconds since 1970 turned into days). A workbook's serial may also be the
number's 15-digit text, which holds a time to only a few microseconds: a whole second or
millisecond written that way reads as itself, not the nearest microsecond, so a time stored to the
microsecond near a whole second or millisecond may read as that second or millisecond, without a
notice. How near depends on the day: about 4 microseconds before 2173, up to about 43 to the year
4637, and up to about 432 after. A workbook's 1900-02-29 (serial 60, a day
that never existed) is read as empty and counted, in a column of dates or any other.
Times without a day stay text. In a workbook of the 1904 date system, though, a time-only cell
reads as a date-time on 1904-01-01: the reader can't tell a time format from a date format there.
Parquet clocks retain `Z` when declared UTC.

GeoParquet exports use native dates and microsecond timestamps. Zoned date-times are written
as UTC instants, with a notice when their displayed offsets change; unzoned times stay unzoned.
A column mixing zoned and unzoned times is written as ISO text, with a notice, to preserve both.
The writer makes a cancellable pass over timestamp columns before writing to choose that policy;
a streamed export reads its source twice.
If newly available date columns no longer match a saved layer's field positions (for example,
a formerly unsupported INT96 column), reading or exporting that layer is refused. Add the file
again to use its current schema; the saved fields are kept unchanged. Saved GeoParquet layers that still list dates as epoch integers are also refused: add the source
again. Their saved fields, filters and styles are kept unchanged rather than partially migrated. An old integer field that
now reads as time-only text is refused in the same way.
FlatGeobuf exports use its native DateTime column type for both dates and date-times. Local
files are scanned to distinguish date-only columns, date-times and time-only text. With no value
to scan, a date field comes back as a date-time field, and the export says which fields. Reopening
a saved desktop layer runs that scan off the window thread, with progress and Cancel in the
status bar. Remote
FlatGeobuf date/time columns stay ISO text with a notice so opening them can keep reading by
range without downloading every feature.

A layer keeps its file's own coordinates and coordinate system; Shapefiles use their `.prj`, and
formats such as GeoPackage, GeoParquet and FlatGeobuf carry their coordinate system in the file.
Rasters keep theirs too. The map uses Web Mercator by default, but **View › Projection** can
change it; see [Maps](maps.md). On a map in a coordinate system, a layer or raster in that system
is drawn as it is. On a map in a system made for one area (a UTM zone or a Gauss-Krüger strip,
say), one in another system is drawn by the transformation PROJ picks between the two (between
two datums, the one for that pair, not one through WGS 84); on a world projection, such a layer
goes through WGS 84 longitude/latitude. On a map in a coordinate system, Zoom To Layer, Zoom To
Selection and Full Extent frame a layer in the map's system by its own coordinates, and its
simplified drawing at small scales is made from them, with nothing converted. Labels, the
selection and hit-testing read its coordinates too, so the map keeps no second copy of such a
layer; a layer read in place keeps none of the view it reads either.

Coordinate systems are read and transformed as PROJ 9.9.0 does, through terrio-crs. A few EPSG
and ESRI codes PROJ 9.9.0 dropped or can't compute (EPSG:3752 and 22700, ESRI:10820 and 65162)
keep the definitions RustGIS read them by before, so they don't follow PROJ exactly. A project
saved by an earlier release keeps the definition it saved for a layer in an ESRI code, so that
layer is placed as it was then (ESRI:102144 246 m from PROJ 9.9.0, for one); the same code read
from a file now is placed as PROJ places it.

ESRI `.prj` files without an EPSG code use their projection parameters, and their datum is recognized by
the name Esri gives it (ED50, OSGB36, DHDN, `D_Philippine_Reference_System_1992`,
`D_Pulkovo_1942`, `D_Tokyo` and others): it takes the transformation PROJ uses for that datum
and place. In a `.prj` or other WKT:

- A transformation in the file (a `TOWGS84`, or a WKT2 `BOUNDCRS`'s) takes precedence, also over
  the built-in one of an EPSG code in the WKT, as in PROJ and GDAL. It also takes precedence over
  the EPSG code given beside the WKT in a GeoPackage system, a FlatGeobuf header or a File
  Geodatabase. A system
  RustGIS can read only by that code keeps the code's transformation, with a notice. Web Mercator
  is on WGS 84, so a transformation its file gives is set aside, with a notice.
- A `BOUNDCRS` whose transformation goes to another datum than WGS 84 continues with that
  datum's own transformation to WGS 84: the one the file gives it, else none for a datum treated
  as WGS 84 (such as RDN2008, IGM95 or NAD 83), else the built-in one. It is refused when there is
  none of these, when the target gives a zero transformation where its datum has another (a
  writer's placeholder, as for ED50 or NAD 27), or when combining the two transformations'
  rotations could be off by a centimetre. When it is refused beside the EPSG code of a GeoPackage
  system, a FlatGeobuf header or a File Geodatabase, the code is used instead, with a notice.
- A grid transformation (NTv2 or NADCON, a `BOUNDCRS`'s, or GDAL's WKT1 `PROJ4_GRIDS` or
  `+nadgrids` in its `PROJ4` extension), or another without Helmert translations, isn't applied:
  the system is read without it, with a notice naming it and its grid file, as positions may be
  off by as much as that shift. A system read by an EPSG or Esri code that has its own shift to
  WGS 84 uses that shift instead, and the notice says so. A `BOUNDCRS` without a transformation, which
  PROJ refuses, is read as its source system, with a notice unless the source is on WGS 84. A
  ballpark offset is no known shift (the datum's own notice says so), and a null offset is none.
- The notices come with WKT read from a Shapefile's or ASCII grid's `.prj`, a GeoPackage's,
  FlatGeobuf's or FileGDB's system, a LAS file or a Zarr store. WKT given as a command's `crs`,
  and a GeoPackage or FlatGeobuf system read by its EPSG code, say of these only the two above: a transformation that isn't
  applied, and a `BOUNDCRS` without one (typed WKT also says its projection method's formula, as
  below). A Zarr store's `crs` says them only when the slice uses it: a store that gives its own
  system, or a longitude/latitude grid, doesn't. A Zarr store whose axes are longitude/latitude is
  read in the geographic system it gives (a datum such as ED50, or another body's, said once).
  With no system, or a projected system on degree axes, it uses WGS 84 and says so once for a
  slice or a point series. When the store gives no system, the notice names a caller's
  non-WGS84 `crs` that is ignored on those axes; explicit WGS 84 is not an assumption.
  A declared store system takes precedence over the caller's fallback. A PROJ definition that names an ellipsoid
  and no datum shift says so, as a WKT's datum without one does. Point time series use the
  geographic system too when locating a WGS 84 query. A web store's slice or a directory window
  is kept in a project as a GeoTIFF; if its keys cannot preserve the declared system (such as
  another body's or a custom datum shift), adding it is refused rather than relabelling it
  WGS 84. Imported slices retain the read notices that the GeoTIFF cannot carry.
  A PostGIS, MySQL or SQL Server layer's `crs` is
  read only for a geometry with no SRID of its own, by its EPSG code, with the same two notices; a
  geometry that has an SRID ignores it, so nothing is said of it. A DuckDB query's `crs` isn't
  read by RustGIS: it goes to DuckDB, which transforms the geometry from it even when the
  geometry's type gives a system, so none of these notices come with it.
- A UTM name (`WGS_1984_UTM_Zone_31N`) gives its EPSG code only when the parameters are that
  zone's.
- Transverse Mercator (South Orientated), the method GDAL and Esri write South Africa's Lo grids
  with, counts westings and southings, and is read so, its false easting and northing as a false
  westing and southing. Read from its parameters, a system declaring other axes is refused; one
  with an EPSG code (EPSG:2048, say) is read by the code, as the code defines it, whatever axes
  its WKT declares.
- Projected axes pointing west or south, as in South Africa's Lo grids, are read as such, or
  refused where they can't be (Web Mercator, Krovak, sinusoidal, or such axes declared northing
  first, as in Austria's Ferro grids).
- A WKT1 or Esri projection's angles (its latitude of origin, central meridian, standard
  parallels, azimuth) and its prime meridian are in its geographic system's unit, such as grads
  for NTF (Paris)'s Lambert zones, as PROJ reads them. The Paris meridian written as 2.33722917,
  in degrees as GDAL and Esri write it whatever the unit, is read in degrees.

RDN2008 and IGM95 are treated as WGS 84-like datums. These transformations do not replace
regional grid corrections for survey accuracy. An unrecognized datum keeps its ellipsoid and
produces a notice when no transformation is available. Swiss oblique Mercator, the standard
Krovak East/North variant, the oblique Mercator in its azimuth forms (the two-point form, with
no azimuth, is refused), and the Cassini-Soldner, polyconic and Equal Earth methods are
supported from their parameters, as are sinusoidal (MODIS), Robinson, orthographic and Mercator
(variant A), in `.prj` files and in GeoTIFF keys. Natural Earth, Winkel Tripel and Eckert IV are
read from WKT as GDAL, Esri and PROJ write it, and by their ESRI codes (Natural Earth and Eckert
IV, on WGS 84 and on a sphere: `ESRI:54077`, `53077`, `54012`, `53012`). They're computed on a
sphere of the datum's semi-major axis, as PROJ computes them. Winkel Tripel's standard parallel
is the file's; a definition or WKT without one is at 0, as PROJ and GDAL take a coordinate
system without one (PROJ's `proj` program, which runs the bare projection, takes Winkel's own
instead). The map's Winkel Tripel is at Winkel's own, acos(2/π) (about 50.46°), and its
definition and WKT say so. A parameter that isn't a finite number, or a scale factor other than
1, is refused rather than left out. Esri's orthographic is a spherical projection:
on an ellipsoid it is refused, with a notice, rather than computed as EPSG's ellipsoidal one.
The equidistant cylindrical projection (EPSG:4087, World Equidistant Cylindrical) is computed on its
datum's ellipsoid (EPSG method 1028), as [PROJ 9.8](https://proj.org/en/stable/operations/projections/eqc.html)
computes it, both for data and for a map drawn in it (including the Equirectangular preset); on
a sphere it is the spherical formula. PROJ 9.7 and earlier, and so files they wrote, used a
sphere of the semi-major axis on an ellipsoid too: such coordinates are placed up to tens of
kilometres away from where that software put them (about 25 km at 55°N). Shapefile and ASCII-grid
`.prj` files and GeoPackage WKT definitions that name EPSG method 1028 on an ellipsoid say so;
code-only identifiers and GeoTIFF's coordinate transformation 17 don't name the method and say
nothing. The datum's ellipsoid is retained for datum transformations and
exported coordinate system definitions.

For a loose Shapefile on the desktop, enter a **dBASE encoding** in the Add Data dialog to
override the file's encoding. Leave it blank to use the file metadata. The `encoding` command
parameter also works for standalone dBASE tables and Shapefiles or dBASE tables inside a ZIP.
For example, add a Japanese Shapefile without encoding metadata using
`layer.addData {"path":"places.shp","encoding":932}` or Python
`project.add_data("places.shp", encoding="Shift_JIS")`. For a browser upload, pass `encoding`
to `layer.addDataBytes` with the dBASE file or zipped Shapefile. For a web address, use
`layer.addUrl {"url":"https://example.org/places.dbf","encoding":932}`. An app completing a
download can pass the same option to `layer.addDownload`. Saved projects keep the choice.

Without an override, Shapefile text uses a supported `.cpg` encoding, otherwise the `.dbf` code page, with UTF-8 as
the fallback. Keep the sidecar files together. RustGIS does not decode using `.cst`. When neither
a usable `.cpg` nor a supported DBF language driver declares the encoding, an accompanying
`.cst` produces an advisory: if you trust its encoding label, write that label to a
same-basename `.cpg` (replacing an unusable declaration if present) and reopen the data, or
confirm the encoding with the provider. This applies to local whole and streamed Shapefiles,
standalone DBF files, ZIP members, and loose files
picked together in the browser or phone app. Encoding selection does not read CST contents.
Loose URL imports do not probe for CST; a downloaded ZIP can report it from the member names.
This is an informational reminder about
unused metadata, including for ASCII-only text, rather than a report of changed or lost values.
The advisory changes no decoded values, saved project data, sync tracking or Publish behavior.

A shape with a coordinate that isn't a number (NaN,
which some programs write for an empty point, or an infinity) has no place: its feature keeps its
attributes without geometry, and a notice says how many (a large Shapefile read in place on the
desktop leaves the whole record out, counted with its unreadable shapes). A project, project package or map package is never saved with such a
coordinate, since it couldn't be opened again: the save is refused, saying which layer, and a file
already there is kept as it was.

## Attribute tables and fields

Open a feature layer's table with ++ctrl+t++ (++cmd+t++ on macOS), **Home › Selection › Attributes**
or **Attribute Table** on a feature layer's **Data** tab (`table.open`). Rows and map selections stay in sync.
Standalone tables open from their right-click menu and are edited the same way
([editing a standalone table](analysis.md#editing-a-standalone-table)). See
[The attribute table](analysis.md#the-attribute-table) for sorting, filtering, selection and the SQL `WHERE` clause syntax used by **Select By Attributes**
and **Definition Query** (the full grammar is in [Expressions](expressions.md)). These clauses filter a layer; they are not DuckDB queries.

For an editable feature layer, double-click a cell to change it. The table's toolbar also adds
fields, calculates field [expressions](expressions.md) and opens **Calculate Geometry** (`edit.calculateGeometry`).
The geometry calculator fills a new double field or an existing numeric field with area,
perimeter, length or point X/Y, for all or selected features. Point coordinates can be WGS 84
degrees or a supported projected EPSG system's units. Areas, perimeters and lengths measure on
the WGS 84 ellipsoid, or planar in a projected system given as `epsg` (see [Editing](editing.md)); how full-turn rings (globe-wide bands) and rings split at the antimeridian
are measured, and the exception for polar rings, are under
[Geoprocessing](analysis.md#geoprocessing-tools).
See [Editing](editing.md) for field
calculations and data-design rules. Streamed layers must first be loaded with **Load All
Features**.

**Joins kept on a layer.** `layer.addJoin` adds the fields of a standalone table, or of another layer
of the map, to a feature layer by a key, one row to one (the first row of a repeated key), without
making a new layer:

```bash
rustgis-cli run --data areas.geojson --data census.csv \
  --cmd 'layer.addJoin={"layer":"areas","field":"code","joinTable":"census"}'
```

The fields are named `census.people` and are read-only; quote the name in an expression
(`"census.people" > 100`). The join is saved with the project, its values follow changes to the keys,
the layer's rows and the joined side, and an export keeps the values as fields of its own. Saving to the layer's source
leaves them out. `layer.removeJoin` and `layer.removeAllJoins` take them away. Layers read in place,
and layers edited in a GeoPackage or PostGIS table, can't have joins. A saved project keeps which
table or layer is joined, so a rename, or another layer given its name, changes nothing. A layer
file or a layer copied elsewhere finds the joined side by its name, among tables for a join of a
table and among layers for a join of a layer. A map imported from a project (`.rgis`) or a saved map
(`.rgismap`) reads a joined layer that comes with it, and finds a joined table by name. A layer copied,
saved in a group file or taken offline together with the layer it joins reads that copy.
A definition query or display filter that can no longer read a joined field, as after that column is
deleted, filters nothing, and a notice says so.

**Codes for missing values.** Some published tables write a missing value as a number, such as
-99997, which then counts in means, sums and class breaks. When a layer or table added from a file
has a numeric field with -999, or a number of four digits or more that is all nines but the last,
which isn't 0 (-9999, -99997, -999999), in three or more rows, and every other value not itself
written this way is above a tenth of that number, a notice names the number, the field and the
count. No value is changed, since a file doesn't say which numbers are codes: [Set Values To Null](analysis.md#geoprocessing-tools)
makes them null. A layer read in place isn't checked.

## Formats through GDAL

When [GDAL](https://gdal.org) is installed (its `ogr2ogr` and `ogrinfo` programs on the `PATH`,
or the folder holding them in `RUSTGIS_GDAL_BIN`; GDAL 3.8 or later), the desktop app also opens
the vector formats GDAL reads: DWG, MapInfo TAB, OpenStreetMap XML, File Geodatabases RustGIS
can't read itself (compressed ones, or ones with raster fields)
and more. RustGIS doesn't link to GDAL: each layer is converted once, by `ogr2ogr`, into a
FlatGeobuf with a spatial index in the layer's own coordinate system (in WGS 84, with a notice,
when RustGIS can't read that system), kept in the cache folder
(`~/.cache/rustgis/gdal` on Linux, `~/Library/Caches/RustGIS/gdal` on macOS,
`%LOCALAPPDATA%\RustGIS\cache\gdal` on Windows, or `RUSTGIS_GDAL_CACHE`). Adding the file again
reuses the conversion and its layer listing until the file's path, size or modification time
changes (for a File Geodatabase folder, RustGIS checks its files too). Missing or unreadable
cached listings are rebuilt; **Reload** always reads the source afresh. The first listing skips
spatial extents but keeps feature counts to check for conversion losses. Large layers stream
like any large FlatGeobuf (below). Every layer of the file is added; a layer mixing geometry
types is added as one layer per type, its points on top and its polygons at the bottom. Curves become straight segments, and
3D surfaces (an Esri multipatch, such as the buildings of swissBUILDINGS3D, is read as a TIN)
become flat polygons, one part per face, without their heights. The conversion leaves out a
feature it can't index, such as a polygon with no coordinates; when GDAL gives the layer's feature
count, adding the file says how many were left out, also when it reuses a conversion. Projects
remember the original file and convert it again if the cached copy is gone. A listing that runs
past five minutes, or a conversion past thirty minutes, stops with an error naming the source
file and the operation that exceeded its limit.

## SQL queries and DuckDB databases

When [DuckDB](https://duckdb.org) is installed (the `duckdb` program on the `PATH`, or the folder
holding it in `RUSTGIS_DUCKDB_BIN`; DuckDB 1.5 or later), the desktop app adds the result of an SQL
query as a layer, with the `layer.addSql` command (Add Data From SQL in command search):

```json
{"sql": "SELECT name, geometry FROM read_parquet('places.parquet') WHERE country = 'FR'", "name": "French places"}
```

**Analyze › SQL** opens the SQL pane, a workspace for these queries: an editor (Ctrl+Enter runs
the query) that completes table and column names of the database named above it and DuckDB
Spatial's common functions, the result's first 200 rows as a table, **Add to Map** for a result
with a geometry column, and a history of the queries run (kept by the app with its preferences,
without the database's password; a query that seems to hold a credential, such as `user:password@`
in an address, a signed URL or a secret, isn't kept). Queries run in the background, so the app keeps drawing while DuckDB works. The
commands behind it are `sql.query` (a query's first rows, up to 1,000, without adding a layer) and
`sql.schema` (a database's tables and their columns); both take `"database"` as `layer.addSql`
does. The web app has no DuckDB, so the pane says to open the project in the desktop app.

The query is one DuckDB `SELECT` (or `FROM …`, `WITH …`), with [DuckDB
Spatial](https://duckdb.org/docs/stable/core_extensions/spatial/overview)'s `ST_` functions: it can
read Parquet, CSV, JSON and GeoParquet files, anything `ST_Read` reads, and web addresses (`https://`,
`s3://`), so a bounding box of [Overture Maps](https://overturemaps.org) is one query:

```sql
SELECT id, names.primary AS name, geometry
FROM read_parquet('s3://overturemaps-us-west-2/release/2026-09-23.1/theme=places/type=place/*', hive_partitioning = 1)
WHERE bbox.xmin BETWEEN -83.95 AND -83.89 AND bbox.ymin BETWEEN 35.94 AND 35.98
```

A KML read with `ST_Read`, including one inside a KMZ (`/vsizip/places.kmz/doc.kml`), may give only
each placemark's name and description, without its ExtendedData fields; `layer.addSql` says so.
**Add Data** reads those fields, up to its size limit.

The first geometry column becomes the layer's geometry; other columns become its attributes (types
RustGIS doesn't read, such as lists, as text). `DATE` columns become dates, `TIMESTAMP` columns
date-times without a zone and `TIMESTAMPTZ` columns instants in UTC; a `TIMESTAMP_NS` is a
date-time too, rounded to the microsecond, with a notice. A geometry that says its coordinate system
is converted to longitude/latitude; give `"crs"` (such as `EPSG:2263`) for one that doesn't. A
result mixing geometry types becomes a layer per type (points on top, polygons at the bottom), and
rows without a geometry are left out.
`"database"` opens a DuckDB database (read only) so the query names its tables plainly; the
database is trusted like the query, since its views run as part of it.

**Home › Add › Add Data** opens a DuckDB database file (`.duckdb`, `.ddb`): every table with a geometry
column becomes a layer (`"layer"` picks one).

### Count GTFS departures per stop

To count scheduled departures from 07:00 up to but excluding 09:00 on Tuesday, 8 December 2026,
unzip the feed and run this in **Analyze › SQL** with DuckDB installed. Use the extracted files'
full paths in `read_csv`. Reading the fields as text keeps IDs such as `006` distinct from `6`.

```sql
WITH exceptions AS (
  SELECT service_id, exception_type
  FROM read_csv('calendar_dates.txt', all_varchar = true)
  WHERE date = '20261208'
), active AS (
  SELECT service_id
  FROM read_csv('calendar.txt', all_varchar = true)
  WHERE tuesday = '1' AND '20261208' BETWEEN start_date AND end_date
    AND service_id NOT IN (SELECT service_id FROM exceptions WHERE exception_type = '2')
  UNION
  SELECT service_id FROM exceptions WHERE exception_type = '1'
)
SELECT s.stop_id, count(*) AS departures
FROM read_csv('stop_times.txt', all_varchar = true) AS s
JOIN read_csv('trips.txt', all_varchar = true) AS t USING (trip_id)
JOIN active AS a ON a.service_id = t.service_id
WHERE lpad(s.departure_time, 8, '0') >= '07:00:00'
  AND lpad(s.departure_time, 8, '0') < '09:00:00'
  AND s.stop_id IS NOT NULL
  -- With frequencies.txt in the feed, also leave out its template trips:
  -- AND t.trip_id NOT IN (SELECT trip_id FROM read_csv('frequencies.txt', all_varchar = true))
GROUP BY s.stop_id
ORDER BY s.stop_id
```

Match date exceptions to the weekly calendar by `service_id`. Type 2 removes service and
type 1 adds it, even when the ID has no weekly row. Then match active services to trips by
`service_id` and trips to stop times by `trip_id`. For another date, change both date literals
and the weekday column. If the feed uses only `calendar_dates.txt`, keep just the additions
in `active`. If it uses only `calendar.txt`, keep the weekly rule and omit the exception checks.

The time filter pads one-digit hours and uses the feed's local service-day times, where
`24:30:00` is after midnight on that service day. The result counts timed rows per `stop_id`,
including repeat visits by a trip. Stops with no departures in the window have no row. The SQL
pane previews the first 200 rows. This query uses the times in `stop_times.txt`. Frequency-based trips need a
separate calculation using [`frequencies.txt`](https://gtfs.org/documentation/schedule/reference/#frequenciestxt),
and their `trip_id`s left out of this query: their stop times are a template, which it would
count as one departure. When the feed has that file, remove the `-- ` before the
`AND t.trip_id NOT IN …` line.

### PostgreSQL and PostGIS

**Home › Add › Add Data › Database…** (`layer.addDatabase`, desktop) connects to a PostgreSQL database with
PostGIS and reads its tables live. The dialog takes a saved connection or a typed one, a password,
a table (**List Tables**, or all tables with geometry) and a coordinate system for geometry that
doesn't say its own. RustGIS talks to the server itself (nothing else to install;
TLS as libpq does it). `sslmode=prefer` (the default) uses TLS only when the server offers it, and otherwise connects
without encryption, so a server in the middle can force a plaintext connection. `require` always
uses TLS but doesn't check the server's certificate. On networks you don't trust, use
`verify-full` or `verify-ca`; both check the host name here. The certificate is checked against `sslrootcert` (a private authority's PEM file) or the
web's roots. `disable` turns TLS off. The connection is a libpq connection string
(`host=localhost port=5432 dbname=gis user=postgres`) or a `postgresql://user@host/dbname`
address; what it leaves out comes from `PGHOST`, `PGPORT`, `PGUSER` and `PGDATABASE`, as with
libpq. Multiple hosts can be listed and optionally ordered with `load_balance_hosts=random`, and
an explicit `password` in the connection string takes precedence over `PGPASSWORD` and the
password file (matched per host), as in libpq. **List Tables** (`info.databaseTables`) shows the
tables and views with a geometry or geography column, and every one of them becomes a layer unless
one is chosen (`table`, `schema.table`, or `table:column` for one of several geometry columns).
The connection is read only.

A table of more than 100,000 rows (or any, with `"stream": true`) is read in place a view at a
time, like a large GeoParquet: the view's box is matched against the column's spatial index, and
when more rows match than a view draws, an evenly spread sample of them is numbered on the server,
so only those cross the network. Smaller tables are loaded whole, so they can be edited. The
server converts geometry to longitude/latitude (`ST_Transform`, so every coordinate system in its
`spatial_ref_sys` works) and curves to straight segments. A notice counts features whose arcs became
straight segments (`approximated.curve`). Give `"crs"` (such as `EPSG:2263`) for a column whose
geometry doesn't say its coordinate system. A column of mixed geometry types becomes a layer per
type, points on top, and empty tables (such as the TIGER geocoder's) are left out. Adding all the
tables says how many tables and views were left out for having no geometry column. Features keep
their ids between views: the table's integer primary key, else the row's place in the table (the
rows of a view or a partitioned table without a key are numbered as read, so theirs can change
between views).

A definition query ([expression](expressions.md)) on a layer read a view at a time is sent to the server with
each view, for the part of it that means exactly the same there: comparisons of whole-number,
decimal and text fields with a value, `AND`, `OR`, `NOT`, `IN`, `BETWEEN`, `IS NULL` and `LIKE`
(text compared ignoring case, as the expression does, for values in ASCII). Only the rows
matching what the server takes cross the network, and a sample of a crowded view is a sample of
those. When it takes all of the query, they are the matches; the layer still checks a `LIKE`
again, as the expression can answer a very long one differently. The rest of a query (functions,
arithmetic, dates, `<` and `>` on text, text outside ASCII) is applied to the rows each view reads.
A crowded view can leave matches out either way, and `layer.definitionQuery` says so.

**Zoom To Layer**, **Full Extent** and a layout's **Zoom Frame** on a filtered table ask the server
for the extent of the rows the query keeps (`ST_Extent`), within the same 10-second limit as the
table's other probes. A query the server applies only in part, or a server that doesn't answer in
time, zooms to the whole table and says why.

`date` columns are read as dates, and `timestamp` and `timestamptz` columns as date-times:
a `timestamp` stays the wall-clock time it holds, and a `timestamptz` is the instant, shown in UTC
whatever the server's or database's time zone. Values a date field can't hold (`infinity`, a
year BC or after 9999) are read as empty, and the layer counts them by field. `time` and
`interval` columns stay text.

Passwords are never written to the project. By default, an entered password lasts until
RustGIS closes. For a named desktop connection, **Remember on this computer** is an unchecked
opt-in to the operating system's password store; see [Named connections](#named-connections)
for reconnect, selection and forgetting rules. Opening a project can use a remembered password
only for a unique, exact saved-address match, or an explicit session selection. Otherwise a
waiting layer offers **Log In…**, or a chooser when several remembered connections match.
Without a matching connection, connect again with **Home › Add › Add Data › Database…**.
`PGPASSWORD` or libpq's password file (`~/.pgpass`, or
`%APPDATA%\postgresql\pgpass.conf`) can serve when you explicitly add a table without a password;
opening a project never newly authorizes these ambient credentials. A small table's features
are kept in the project as they were when added.

`layer.addSql` takes a connection as its `"database"` too, through DuckDB's `postgres` extension
(installed the first time, like DuckDB Spatial), so a query names its tables plainly; the password
reaches DuckDB in its environment (`PGPASSWORD`), never on its command line:

```sh
rustgis-cli run --cmd 'layer.addSql={"sql":"SELECT name, geom FROM roads WHERE lanes > 2","database":"postgres:host=localhost dbname=gis user=postgres","password":"…"}'
```

RustGIS doesn't link to DuckDB: it runs `duckdb`, which writes the result as GeoParquet in the
cache folder (`~/.cache/rustgis/duckdb` on Linux, `~/Library/Caches/RustGIS/duckdb` on macOS,
`%LOCALAPPDATA%\RustGIS\cache\duckdb` on Windows, or `RUSTGIS_DUCKDB_CACHE`), sorted along a
Hilbert curve with a bounding-box covering, so large results stream like any large GeoParquet
(below). The file says its coordinate system both in its `geo` metadata and on its geometry
column's Parquet type, so other programs reading the cached file find it either way. DuckDB Spatial is installed the first time (a download from DuckDB's extension
repository). A database table is converted once and reused until the file changes; a query runs
afresh each time. Projects convert a table again if the cached result is gone, but never run a
query when they open: run it again. A database is read on its own, shut out of other files and web
addresses, so a view in it that reaches elsewhere fails rather than reading them.

A query can read any file the app can and fetch any web address, and a database is a file or a
server, so the [AI Assistant](assistant.md) asks before it runs a query or reads a database, and
plugins need both the files and network permissions.

### Editing PostGIS tables

On the desktop, a PostgreSQL table with PostGIS can be loaded to be edited and its edits saved
back to it. In **Home › Add › Add Data › Database…**, give a PostgreSQL connection, choose a table
(**List Tables**) and tick **Load for editing**.

- The connection (`pg.connect`) lasts until RustGIS closes, or until **Disconnect** in the same
  form (`pg.disconnect`). It isn't saved with the project, and neither is the password. Without a
  password, `PGPASSWORD` or libpq's password file serve.
- The table (`pg.addLayer`; `pg.tables` lists those with a geometry or geography column) loads
  whole, up to 100,000 rows a layer, in the order of its key.
  A table whose geometries are of several types loads each type as its own layer (points on top), each up to that many.
  A **condition** (an SQL expression on its columns, such as `population > 10000`) loads only the
  rows it keeps. The layer is an ordinary layer in memory, so every editing tool works on it.
  It keeps the table's own coordinates when RustGIS knows its SRID, and edits are written back
  in that SRID; a row whose geometry isn't edited keeps it as the table holds it.

- **Edit › Manage Edits › Save to PostGIS…** (`pg.saveEdits`), there while a layer is loaded for
  editing, shows how many of the layer's rows are new, changed and deleted, and writes them to its
  table in one transaction. RustGIS reads back the rows it inserts or updates before committing, and
  again after it the rows that a deferred constraint trigger changed at commit. If
  the database changes a value, for example when a trigger rounds a coordinate, the layer shows the
  stored value and a message counts the affected features. If a written row can no longer be read
  back before the commit, the transaction is refused. A row the database changed or deleted at
  commit that can't be read back is counted in a message, and editing it again gives a conflict
  until Discard PostGIS Edits loads it. The same goes for every row written when the check after
  the commit can't be made, for example because the connection dropped. **Discard PostGIS Edits…** (`pg.discardEdits`)
  loads the rows again as they are in the database, dropping the edits (Undo brings them back).

A table needs a single-column integer primary key to be added this way. The key becomes each
feature's id, and the layer keeps each row's version (PostgreSQL's `xmin`) and what it held as it
was read. Saving locks the rows you changed or deleted and checks them first: when one was changed
or deleted in the database since you loaded it, or a new row's key is already taken, **nothing is
saved**, and the message lists those rows. Discard PostGIS Edits then loads them as they are now. A row
someone else changed that you didn't edit is no conflict, and stays as they left it.

Undo doesn't reach into the database: undoing a save brings back the layer as it was before, but
the rows stay saved. Saving that layer again is refused, since it would write the same edits
twice (its new rows as more new rows); Redo, or Discard PostGIS Edits, brings the layer back in step.

Only what you changed is written: the columns whose values differ, and the geometry when it moved
(converted back to the table's coordinate system and single or multi type) or its heights or
measures (Z or M) changed. A column with a place for only one of the two, or for neither, gets
what it has a place for, and the save says how many features had some left out. A feature whose heights
and measures were taken away, but not moved, keeps those the table has, and the save counts it. Where the column needs them, or the row's own geometry has them, an
edited or new geometry without any would lose them or be given made-up ones: the
save is refused and nothing is written. So is an edited geometry of a row loaded with only some of
its parts, such as a collection of a point and a polygon, which the save would reduce to the parts
loaded. A shape edit that would replace a stored curve type also stops the whole save, even
when all its segments are straight. You can still edit the row's attributes. Undo the shape edits to
save the rest, or export the layer to a new table (`pg.exportLayer`) or file. A new row
takes the value of its key field, else the table's default key (`serial`, identity), else its
feature id, and its feature takes the key it was saved with. A new row's empty fields take their
column's default, NULL when it has none. Fields the table has no column for
aren't saved, and the message names them. A date-time with an offset (`+02:00`) saved to a
`timestamptz` column keeps its moment, held in UTC; saved to a `timestamp` column, it keeps the
clock time it shows. Either way its offset isn't kept. A date-time without a zone saved to a
`timestamptz` column is taken in its field's [time zone](analysis.md#time-zones), or as UTC when
none is set; **Set Time Zone…** on that notice opens the setting, for the values you enter next.
Either way the layer then shows the moment saved, in UTC. The message counts each of these
by field. The layer says
when the database's user can't insert, update or delete the table's rows; saving is then refused.

```sh
rustgis-cli run --cmd 'pg.connect={"host":"localhost","database":"gis","user":"postgres"}' \
  --cmd 'pg.addLayer={"table":"public.roads","where":"lanes > 2","name":"Roads"}' \
  --cmd 'edit.enable={"on":true}' \
  --cmd 'edit.setValue={"layer":"Roads","row":0,"field":"name","value":"Main St"}' \
  --cmd 'pg.saveEdits={"layer":"Roads"}'
```

Connecting and adding a layer read the database, so the [AI Assistant](assistant.md) asks
before it connects or adds a table, and asks every time before it saves edits. Plugins can't
connect or save at all.

### Exporting a layer to a new PostGIS table

On the desktop, choose **PostGIS** as the format in **Export Features**, then under **Into** either
**A new table in PostGIS** or **A table replaced in PostGIS**, and give the schema and the table's
name. With no database connected, the dialog also asks for the connection (a saved one, or typed as
in Add From Database) and its password, and connects as it exports. The database stays connected, as
one with a table loaded for editing does; **Disconnect** in the dialog leaves it for another.

As a command, with a connection (`pg.connect`), `pg.exportLayer` does the same. It takes the layer,
the new `table`, a `schema` (default `public`), `replace` and `selectedOnly` (only the selected
features, as **Selected Features Only** does):

```sh
rustgis-cli run --data permits.geojson \
  --cmd 'pg.connect={"host":"localhost","database":"gis","user":"postgres"}' \
  --cmd 'pg.exportLayer={"layer":"permits","table":"permits_2026","schema":"public"}'
```

- One transaction creates the table (an integer primary key `id`, generated by default as
  identity; the layer's fields as `bigint`, `double precision`, `text`, `boolean`, `date` and
  `timestamptz` columns; a geometry column `geom` of the layer's type (lines and polygons as `MultiLineString` and `MultiPolygon`) and SRID;
  a layer of mixed geometry types gets a generic `geometry` column), writes the rows
  and builds a GiST index on `geom`. A failure or Cancel before commit leaves nothing behind; if
  the connection drops during commit, the export may have committed, so check the table. It runs
  with progress and Cancel; building the index is one step that doesn't look at Cancel, followed
  by a check before commit.
- The layer's coordinates are written as the layer holds them, so its system needs an EPSG code
  (it is refused otherwise: reproject the layer first). Heights and measures are
  written too: the column is declared with them (`MultiLineStringZ`) when every shape has them, and is
  a generic `geometry` column when only some do. A vertex without a height is NaN there, never 0;
  PostGIS can't convert such a shape to another system until it has one. The layer's definition query applies,
  and the notice says how many features it left out. A layer read in place is read whole first,
  and refused when that wouldn't fit the memory planned for it: filter or clip it first.
- A table name already taken is refused. With `"replace": true`, a table of that name that holds
  a geometry (or geography) column is dropped and made again; a table without one, a view, a partitioned or
  foreign table (each said for what it is), or a table that a view uses (the drop never cascades),
  is left alone, and the export stops. The database needs the PostGIS extension, or the export
  says so and stops. A layer can't replace the table it reads.
- A field name PostgreSQL can't take as it is, a name with capitals or spaces, a reserved word
  such as `Order`, one past 63 bytes, or one that is `id`, `geom` or a system column of the table
  (`xmin`, `xmax`, `cmin`, `cmax`, `ctid`, `tableoid`), is changed (`order_`,
  `pop_max`, `id_`), and one notice lists each change. A date-time with an offset keeps its
  moment (a `timestamptz` holds it in UTC) and loses the offset, which the notice counts. A
  date-time without a zone that, taken in its field's [time zone](analysis.md#time-zones), falls
  outside the years 1 to 9999 in UTC is refused, and nothing is exported.
- `pg.addLayer` loads the new table. Undo doesn't reach the database: the table stays until you
  drop it.

The [AI Assistant](assistant.md) asks every time before it exports to a database, and plugins
can't. The browser doesn't connect to databases, so there is no export there.

### Editing GeoPackage tables

On the desktop, **Home › Add › Add Data › Edit GeoPackage Table…** (`gpkg.addLayer`) loads one
feature table of an existing local `.gpkg` for editing. Choose its table with **List Tables**
when the file has several. The table needs one `INTEGER PRIMARY KEY`. At most 100,000 rows
are loaded; **Most rows** can lower that limit, which helps when a table is refused because its
curves take too much memory. Whole numbers may use comma-grouped thousands
(for example, `1,000`); fractional values are rejected. The layer keeps the table's own
coordinates (its `srs_id`), and edits are written back in them. RustGIS does not
directly edit rows outside that load, including rows with unreadable geometry. File-owned
triggers can change other rows.

**Edit › Manage Edits › Save to GeoPackage…** (`gpkg.saveEdits`) writes pending inserts, updates
and deletes to that table in one SQLite transaction. If any row you changed or deleted has
changed or disappeared in the file since it was loaded, nothing is saved. A constraint or
trigger failure also rolls everything back; pending edits remain in the layer. New features
get source-assigned keys that cannot alias loaded rows, and unrelated columns and tables remain
intact. The saved rows are read back within the transaction, so the layer keeps values assigned
by defaults and triggers before it starts tracking its next edits. Dates are saved as a
GeoPackage export writes them: a date-time with another offset than UTC's is saved in UTC, and one
with digits past the millisecond (a GeoPackage DATETIME holds milliseconds, `YYYY-MM-DDTHH:MM:SS.SSSZ`)
is rounded to the nearest millisecond, and a notice says each. A stored date that isn't one loads as empty, with a notice, and is left as it is
unless that value is edited. If a DELETE trigger recreates
a target row, that stored row reappears in the layer and is not counted as deleted. If triggers
change or remove other rows already loaded in the layer, those rows are refreshed or removed
before the next edits; rows outside the load are not added. The layer takes the geometry a trigger
gave a row with the heights and measures it has in the table, and a notice counts the features that
lost some to a trigger ([`dropped.zm`](loss-codes.md#dropped.zm)).

New-feature saves also check the table's persisted `last_change` revision. If it changed since
the layer was loaded, the save is refused rather than risking duplicate inserts from an older
project or an undone save reopened in another session. Pending edits remain available to export;
Discard Edits reloads the source and drops those pending edits. Identical feature values are not
used to guess whether a new row was saved before.

Spatial indexes use the final stored geometry after table triggers run. Bounds are refreshed
from the whole table's readable native extents after inserts, geometry edits or deletes; they
can shrink, and become NULL when no readable nonempty geometry remains. While a row's extent
can't be read, they only grow, unknown ones stay NULL, and a notice says so. Attribute-only saves
keep known bounds unless a trigger writes feature rows. Such trigger writes require a whole-table
spatial rebuild in the transaction; unreadable nonempty geometry, including a body hidden behind
a valid header envelope, makes that rebuild refuse the entire save rather than guess its index
coverage. Metadata or index-repair triggers that would change features after the final snapshot
are also refused, with the transaction rolled back. A geometry type, Z/M declaration or SRS that
changed since the layer was loaded also refuses the save until Discard Edits reloads it.

**Discard GeoPackage Edits…** (`gpkg.discardEdits`) reloads the scoped rows as they are in the
file now, including renamed columns and its current geometry type and coordinate system; Undo
restores the discarded layer edits. A changed geometry family resets its renderer to a compatible
default. Saving refuses a changed source SRS until the layer is reloaded.
Undoing a save does not undo file writes: Redo or Discard Edits is needed before saving again.
Saving the project keeps pending edits in the project only; exporting writes a new file rather
than changing this table.
Save and Discard dialogs remain bound to the project, map and specific layer instance where they
opened. Switching maps or projects, or undoing and re-adding a layer, requires reopening or
choosing again; a reused layer ID cannot retarget another file.
Feature-less project templates retain the layer's schema and styling, but no source-edit binding:
opening a template cannot turn its absent features into source-row deletions. The same holds for
the simplified layers a publication layout's globe locator map keeps: they can't be saved back.

Geometry is converted back to the table's coordinate system and must match its declared family.
Single-part columns reject multipart features; collection, curve and surface columns cannot
receive geometry writes. Geometry writes that would lose existing Z/M dimensions, or insert
geometry into a table requiring them, are refused, as are those to a row loaded with only some of
its geometry's parts (a collection of a point and a polygon loads with the parts of its first type,
with a notice) or stored as a curve type, even one that holds only straight lines, since it loads as
straight segments; attribute-only edits and deletes can still be saved. Merge, Split, Explode, Cut
Polygon and Cut refuse such a feature too, since a later save could delete the only copy of those
parts or curves. In a project saved without the list of these features, they refuse every loaded row
until **Discard Edits** loads the table again.
Read-only files cannot be saved. These editing commands are desktop-only; normal GeoPackage
reading remains available in the browser.

```sh
rustgis-cli run --cmd 'gpkg.addLayer={"path":"/data/roads.gpkg","table":"roads","name":"Roads"}' \
  --cmd 'edit.enable={"on":true}' \
  --cmd 'edit.setValue={"layer":"Roads","row":0,"field":"name","value":"Main St"}' \
  --cmd 'gpkg.saveEdits={"layer":"Roads"}'
```

The AI Assistant asks before reading the file and every time before saving edits. Plugins
need file permission to load or discard rows and cannot save edits back to the table.


## MySQL and MariaDB

**Home › Add › Add Data › Database…** (`layer.addDatabase`) also connects to a MySQL (8 or later) or
MariaDB (10.2 or later) database and reads its spatial columns live, as it does PostGIS tables:
RustGIS talks to the server itself, with nothing else to install. The connection is an address,
`mysql://user@host:3306/database` (or `mariadb://…`); what it leaves out is, as with the
`mysql` client, `localhost`, port 3306 and your login name. **List Tables**
(`info.databaseTables`) shows the database's tables and views with a geometry column, and every
one becomes a layer unless one is chosen (`table`, or `table:column` for one of several geometry
columns). Adding them all says how many tables and views have no geometry column and were left out. An address without a database lists the tables of every database but the server's own,
as `database.table`. The session is read only, and a server asking for a local file (`LOAD DATA
LOCAL INFILE`) is sent none.

`DATE` columns are read as dates and `DATETIME` columns as date-times without a zone. `TIMESTAMP`
columns, which MySQL holds as instants, are read in UTC whatever the server's time zone. Zero
and partial dates (`0000-00-00`, `2026-03-00`) are read as empty, and the layer counts them by
field. `TIME` and `YEAR` columns stay as they were: text and numbers.

`ssl-mode` in the address's query sets the encryption, as the `mysql` client names it:
`PREFERRED` (the default) encrypts, connecting unencrypted only when the server offers no
encryption (the layer then says so), and `REQUIRED` always encrypts; neither checks the server's
certificate, so neither protects the password from a server in the middle. On networks you
don't trust, use `VERIFY_IDENTITY`, which checks the certificate and the host name (against
`ssl-ca`, a private authority's PEM file, or the web's roots); `VERIFY_CA` checks the
certificate only. `DISABLED` turns encryption off:

```sh
rustgis-cli run --cmd 'layer.addDatabase={"database":"mysql://gis@db.example:3306/city?ssl-mode=VERIFY_IDENTITY","password":"…"}' \
  --cmd 'share.exportMap={"path":"city.png"}'
```

Large tables are read a view at a time through the column's spatial index (`MBRIntersects`), and
a capped view is an evenly spread sample numbered on the server; smaller ones are loaded whole.
RustGIS converts the geometry to longitude/latitude itself (MariaDB has no `ST_Transform`), from
the column's SRID (MySQL's per-column SRID, MariaDB's `REF_SYSTEM_ID`) or else its rows'; give
`"crs"` (such as `EPSG:2263`) for a column whose SRID is 0. A `GEOMETRY` column of mixed types
becomes a layer per type, points on top. Features keep their ids between views from the table's
integer primary key; a table without one has its rows numbered as read, so theirs can change
between views.

Reading a whole table (to load it, export it or run a tool on it) opens a connection of its own,
read only and closed after the read, so other reads of the server go on meanwhile. When the server
refuses another connection, the read uses the shared one, and other reads wait for it.

A definition query on a layer read a view at a time is sent to the server as it is for
[PostgreSQL](#postgresql-and-postgis), for the same part of it, except a `LIKE` with a backslash.
Decimals are compared as the numbers RustGIS reads; a condition on a `FLOAT`, `DOUBLE`,
`BIGINT UNSIGNED`, `YEAR`, `BIT`, `DATE`, `DATETIME` or `TIMESTAMP` column, or a `TINYINT(1)` flag, stays with the layer.

Passwords are never written to the project and last for the session unless you opt in with
**Remember on this computer** for a named desktop connection. The same exact-address reconnect,
chooser and Forget rules in [Named connections](#named-connections) apply. `MYSQL_PWD` can serve when you explicitly
add a table without a password, but opening a project never newly authorizes it.
SQL queries (`layer.addSql`, the SQL pane) don't run on MySQL or MariaDB databases.

## SQL Server and Azure SQL

**Home › Add › Add Data › Database…** (`layer.addDatabase`) reads the `geometry` and `geography`
columns of SQL Server 2012 or later and Azure SQL tables and views directly, on the desktop.
Use `mssql://user@host:1433/database`; an empty host means `localhost`, and omitting the database
uses the login's default database. **List Tables** (`info.databaseTables`) lists spatial columns.
Choose a table as `table`, `schema.table` or `table:column`, or leave the choice empty to add all,
which says how many tables and views have no spatial column and were left out.
For a named instance, use `?instance=SQLEXPRESS` without a port so SQL Browser can discover it.

The connection is encrypted and its certificate checked against the platform's trust store by
default (`encrypt=mandatory`, also `required`, `true` or `yes`). `encrypt=strict` selects TDS 8.0
strict encryption on servers that support it. A private authority can be supplied as
`?ca=/path/to/ca.pem`, and `hostname-in-certificate` overrides the expected certificate name.
For a self-signed server, `?trust-server-certificate=true` disables certificate checking; the
layer reports that it is unchecked. `?encrypt=false` (also `optional` or `no`) requests encryption
for login only, not subsequent traffic; certificate validation still applies during login unless
explicitly disabled with `trust-server-certificate=true`. `connect-timeout` sets a positive
connection deadline in seconds (default: 10, maximum: 300).

```sh
rustgis-cli run --cmd 'layer.addDatabase={"database":"mssql://gis@db.example:1433/city","password":"…"}' \
  --cmd 'share.exportMap={"path":"city.png"}'
```

SQL Server logins work on every desktop platform. On Windows, `DOMAIN%5Cuser` with a password
uses a Windows login: `%5C` is the URL encoding of `\`, and a literal `DOMAIN\user` is also accepted
in the address (escape it as `DOMAIN\\user` inside JSON). Leaving the user out signs in as the
current Windows user. These Windows logins are not supported on macOS or Linux: give a SQL Server
login instead. Passwords can be supplied in user-info or the `password`, `pass`, `pwd`, or `passwd`
query parameters; the separate password field overrides an address's password.

Large tables read a view at a time using their spatial index, with a server-numbered sample when
more rows match than a view draws; small tables are loaded whole. Curves are linearized and
coordinates converted to longitude/latitude. Only rows with the first non-null geometry's SRID
are read; give `"crs"` for SRID 0. Mixed geometry families become separate layers. An integer
primary key provides stable feature ids; without one (including views), ids are numbered as read.

Reading a whole table (to load it, export it or run a tool on it) opens a connection of its own,
read only and closed after the read, so other reads of the server go on meanwhile. When the server
refuses another connection, the read uses the shared one, and other reads wait for it.

A definition query on a layer read a view at a time is sent to the server as it is for
[PostgreSQL](#postgresql-and-postgis), for the same part of it, except a `LIKE`, a list of more than 10 texts, a float too small to be normal, more than 2,000 values, and a `BIT`, `DATE`, `DATETIME`, `DATETIME2`, `SMALLDATETIME` or `DATETIMEOFFSET` column, which the layer applies.

`date` columns are read as dates, and `datetime`, `datetime2` and `smalldatetime` columns as
date-times without a zone. A `datetimeoffset` keeps its offset. RustGIS keeps times to the
microsecond, so a seventh digit of a second (100 ns) is left out. Looking at up to 100,000 rows,
the layer names the columns where those rows hold one, and says a larger table's may when they
hold none (or all of them may, when they couldn't be looked at). `time` columns stay text.

At database compatibility level 100 or lower, streamed `geography` layers filter their whole-table
read or sample locally instead of sending a viewport polygon to the server. A small view can
therefore miss features in a large sampled table. `geometry` layers and higher compatibility
levels retain server-side viewport filtering.

The provider only reads data; edits are not written back to SQL Server. Passwords are never
written to the project and last for the session unless **Remember on this computer** is
checked for a named desktop connection. The [named-connection rules](#named-connections) govern
remembered reconnects and explicit selection. Secret-named query values such as `pwd` and
`access_token` are removed from saved connection addresses. `SQLCMDPASSWORD` serves only when
explicitly adding a database, not when opening a project. Windows integrated sign-in still
requires that same address to have been added this session: opening a project does not
authorize Windows identity. Reconnect with **Home › Add › Add Data › Database…** when needed. SQL queries
(`layer.addSql`, the SQL pane) do not run on SQL Server connections.

### Enterprise geodatabases (SDE)

A SQL Server database that holds an Esri enterprise geodatabase is read through the same SQL
Server connection, and browsed the way ArcGIS Pro's Catalog shows it. There is no separate kind
of connection: RustGIS looks for the geodatabase's catalog tables when the connection is browsed
or a table is opened. A database without them browses and reads exactly as described above. Only
SQL Server geodatabases are read; PostgreSQL and Oracle ones are not, yet. Geodatabase layers and
tables are read-only, versioned or not: nothing is edited or written back.

**New Connection ▾ › Enterprise Geodatabase…** in the [Data Sources](#data-sources) pane (or
**Home › Add › Add Data › New Connection › Enterprise Geodatabase…**) opens the connection dialog
as a form with what ArcGIS Pro's own dialog asks for:

- **Platform**: SQL Server.
- **Server**: `gis-db`, `gis-db\utility` for a named instance, or `gis-db,1433` for a port.
- **Sign in**: **Database user** (with **User** and **Password**) or **Windows**.
- **Remember on this computer** keeps the password in the operating system's password store, as
  for any [named connection](#named-connections).
- **Database**.
- **Trust the server's certificate**: tick it when connecting fails with "the server's certificate
  isn't from an authority this computer trusts". SQL Server's own self-signed certificate does
  that; Pro and SQL Server Management Studio connect to it with their **Trust server certificate**
  option, and this is the same choice (`trust-server-certificate=true` in the address). Tick it
  only for your organisation's server.
- **Name** (`Geodatabase on <server>` when left blank) and **Group**.

**Enter an address instead** swaps the form for the `mssql://…` address box, and **Use the form
instead** swaps back, with the address taken apart into the form: a saved SQL Server connection
opens in the address box, and **Use the form instead** shows it in the form. The address's other
options (`encrypt=strict`, `ca=…`) stay in it and show in the form's **Options** row, which
takes no password (type it in **Password**), instance (type it in **Server**) or certificate
choice (tick the box). An address with a password or key in it stays in the address box, which
says why, and so does one that isn't `mssql://`. **Database user** with no user can't be saved:
no user is Windows sign-in.

**From .sde file…** fills the form from a connection file saved by ArcGIS Pro, through
`connection.readSde` below, and names the connection after the file unless a name was typed.
Nothing is saved until **Save**, and the file's password is never read: type it in the form. A
`.sde` file dropped on the window, or added with **Add Data**, opens the same form filled from
it. A file for another platform leaves the form as it was and says why.

`connection.readSde` reads a connection file saved by ArcGIS Pro and answers with its server,
database, user, sign-in method and version, and the `mssql://` address they make, which
`connection.new` takes. The server comes with its instance or port when the file gives them.
**The password is never read from the file**, and nothing is saved by reading it. A file for
another platform is refused with its platform named.

```sh
rustgis-cli run --cmd 'connection.readSde={"path":"utility.sde"}'
```

A saved connection's **Test** result names the geodatabase's release ("Enterprise geodatabase
11.3.0, 40 tables with geometry"). When the account can't read the geodatabase's catalog, the
result says why, and the database browses as plain SQL Server, with a note.

The connection's tree shows what ArcGIS Pro shows, and none of the geodatabase's machinery:

- **Feature datasets**, each with its feature classes.
- **Feature classes** that aren't in a dataset, at the top.
- **Tables**: the registered tables without geometry.
- **Other spatial tables**: spatial tables and views the geodatabase doesn't register, left out
  when there are none.

A class is listed by its alias (else its name, without owner or database) and added as a layer
of that name; field aliases come through as the layer's field aliases. A versioned class says
"feature class · traditional" or "feature class · branch". The geodatabase's own tables (`GDB_*`
and `SDE_*`, the delta tables, `_evw` views and archive tables) are hidden. A geodatabase with
more than 10,000 items lists the first 10,000 and says so.

`layer.addDatabase` takes a class as its name (`Mains`), `schema.table` or the name Pro writes,
`db.schema.table`, and a registered table by its name:

```sh
rustgis-cli run --cmd 'layer.addDatabase={"database":"mssql://gis@gis-db/utility","password":"…","layer":"Mains"}'
```

Without `layer`, every feature class and other spatial table is added, and a notice counts the
registered tables left for you to add by name. A class stored in a format RustGIS doesn't read
(SDEBINARY: its table has no geometry or geography column) is left out. A class whose registered
shape column isn't such a column, but whose table has another, is added and read from that
column. One notice for each kind counts the classes and names the first few; when nothing can
be added, the error says the same. A table with several spatial columns is named with its
column (`Mains:SHAPE`).

`info.databaseTables` lists a geodatabase's tables as `items`: each has `item` (`featureClass`,
`table` or `other`), `dataset`, `alias`, `versioning` (`none`, `traditional` or `branch`) and
`display`, the name the tree shows, and a feature class's `geometry` (`points`, `lines` or
`polygons`, from its definition, else `null`); an `other` table, which the geodatabase doesn't
register, has `dataset`, `alias` and `versioning` as `null` and its name with its schema as
`display`. A database with 10,000 spatial columns or more has only the first 10,000 read, and the
listing says so. `connection.browse` lists the tree level by level.

**Versions.** A feature class shows the current rows of the **Default** version. When a `.sde`
file names any other version, `connection.readSde` says so in a notice naming it: the layers
show Default. A traditionally versioned class is read through its versioned view, so edits not
yet compressed into the base table are included; if the view is missing, the class is refused
with "ask the geodatabase administrator to enable SQL access for it", rather than showing the
base table's stale rows. A branch-versioned class is read at the default branch: the latest row
of each feature there, without the deleted ones (a class whose ObjectID column isn't registered
is refused). A class that isn't versioned is read from its table, or through its versioned view
when it has one. A class whose geodatabase definition can't be read is refused ("how it is
versioned is unknown") rather than guessed at.

**Tables** without geometry add as standalone tables: the whole table is loaded, up to 100,000
rows (fewer when memory is short), with a notice when there may be more. A versioned table is read through its versioned
view. A standalone table's rows are saved with the project, so it reopens as it was added; it
isn't read from the database again, so add it again for the rows as they are now.

**What isn't read.** Named versions other than Default; feature classes in Esri's older SDEBINARY
storage (refused, naming the storage); subtype and domain descriptions (the codes are read as
stored); relationship classes, topologies and attachments; PostgreSQL and Oracle geodatabases.

## Web Data

**Home › Add › Web Data** gathers public web services and catalogs: STAC imagery catalogs, Overture
Maps, OpenStreetMap, NASA Earthdata, open-data portals, satellite embeddings and more. They have a
page of their own: [Web Data](web-data.md).

## Geocoding addresses

**Home › Add › Add Data › Geocode Addresses…** (`layer.geocode`) turns a standalone table's or a
layer's addresses into points: a CSV of addresses without coordinates is added as a standalone table, then each row's address
fields (`"address"`: a field, or several such as street, city and country, joined with commas)
are looked up, each distinct address once. The result is a new point layer holding every field
plus `geocoded`, what the geocoder called the place, and a text field `match_status`:

- `matched`: the geocoder returned a usable point for the row's address.
- `unmatched`: the geocoder returned no place, or the row's address is empty.
- `failed`: the lookup failed (a timeout, a refusal, or no place with a usable position), or the address
  was not sent: it is too long, or the run stopped after repeated errors.

Rows without a point stay in its table. One notice counts the `unmatched` rows, another the distinct
addresses that failed; filter
`match_status = 'unmatched'` or `match_status = 'failed'` to review them. A field of the same name in the input is kept, and
the generated field gets underscores appended until its name is unique (`match_status_`,
`match_status__`, and so on); filter the generated field. `matched` means the geocoder returned a point, not that
it is the exact address: it may be placed along the street or at a broader place. The geocoders
don't give a match score, so there is none in the output.

The geocoder is OpenStreetMap's public [Nominatim](https://nominatim.org) by default, or
[Photon](https://photon.komoot.io) (`"provider": "photon"`). Their usage policies allow light
use, so RustGIS sends them at most one request a second and 100 addresses a run; give `"url"` of
a Nominatim or Photon server of your own for more (up to 10,000, with no wait between requests).

For addresses in the Netherlands, `"provider": "locatieserver"` (**Locatieserver (the
Netherlands)** in the dialog) uses PDOK's
[Locatieserver](https://www.pdok.nl/introductie/-/article/pdok-locatieserver-1), the free
geocoder built on the Dutch government's address and place registers (BAG and others): it finds
addresses, postcodes, streets, towns, municipalities and provinces. Its answers are open data from
those registers; Find Place credits PDOK Locatieserver (Kadaster) under the results. PDOK
publishes no request limit for it, so RustGIS sends it four requests a second and up to 10,000
addresses a run. An address is matched to the house before its street (`Damrak 1, Amsterdam` is
the building, not the middle of Damrak). Its places have a point but no extent, so Find Place
zooms in close around them.

For U.S. street addresses, `"provider": "census"` (**U.S. Census (addresses)**) uses the
[Census Bureau geocoder](https://geocoding.geo.census.gov/geocoder/Geocoding_Services_API.html),
with the `Public_AR_Current` benchmark. Give a house number and street plus city/state or ZIP;
it does not search general place names. Coordinates are calculated along address ranges, rather
than surveyed building positions. RustGIS sends one single-record request at a time, at most one
a second, including through a proxy, with up to 10,000 distinct addresses a run; this pacing is a
RustGIS precaution, not a published Census rate limit. This uses the single-line endpoint, not
Census's file-upload service. Puerto Rico addresses requiring Urbanization or Municipio are not
supported by that endpoint. No Census geography attributes are added. Find Place credits the
U.S. Census Bureau and zooms around the returned point. Direct access works in the desktop app
and CLI; Census does not support CORS, so the web app requires a CORS-enabled proxy in **Server**
(`"url"`), exposing the same `/locations/onelineaddress` endpoint.

Find Place shows up to eight candidates; `map.findPlace` honours its `limit` (1–20). When
the server returns additional candidates, a notice counts those not shown, including candidates
not inspected past the parser's 20-result safety cap. Supplied `places` answers need no network
access and can be applied without a proxy in the browser.

An answer's places without a usable position (no coordinate, or one that can't be read) are left
out, and a notice says how many; an answer with places but none usable counts as a failed
request, not as "not found". An address longer than the geocoder takes (400 characters for the
Locatieserver, 500 for the others) isn't sent cut short: its request fails. In the app the requests go out in the background, one at a time, and the layer is added when the
last answer lands. The status bar shows progress and **Cancel**; cancelling discards the run
without adding a layer, even if its current request later finishes. `layer.geocode` on the command
line waits for the answers.

```sh
rustgis-cli run --cmd 'layer.addData={"path":"stores.csv"}' --cmd 'layer.geocode={"table":"stores","address":["street","city","country"]}'
```

The addresses are sent to the geocoder's server, so the [AI Assistant](assistant.md) asks before
it geocodes, and plugins need the network permission.

## Read an area from a web file

In **Home › Add › Add Data › From URL…**, enter the address of an indexed FlatGeobuf or a
GeoParquet with a bbox covering or row-group statistics that give each group's box (GeoParquet 2.0). To load an ordinary vector layer for analysis or editing,
fill in **Area** with four comma-separated coordinates in the file's coordinate system.
RustGIS fetches byte ranges from the server and keeps whole features whose bounds touch the box.
Use a smaller box if the read exceeds its feature or memory limit. If the server cannot serve
byte ranges or the file lacks a spatial index or covering, RustGIS tries a bounded whole
download and then reads the box. The notice tells you when it downloaded the whole file.

The CLI, Python and command tools take the same coordinates in `layer.addUrl` as
`"bbox": [minX, minY, maxX, maxY]`. With a vector box, `"where": "kind = 2"` uses the
same expression language as Definition Query and filters rows before the feature limit.
Leave out the box to open the file for drawing by view. In the desktop app, a task, notebook or script
step can't wait for an area read: add the area on its own first, then run the steps.

## S3 buckets

An `s3://bucket/key` address works wherever data is added by its address: **Home › Add › Add Data ›
From URL…** and `layer.addUrl` (a cloud-optimised GeoTIFF is read in place by range, other files are
downloaded), PMTiles archives, `?data=` links, and STAC assets whose address is an `s3://` one.
A public bucket needs nothing more: it is read anonymously from AWS.

**Home › Add › Add Data › S3…** (`s3.connect`) connects to a private bucket, or to an S3-compatible
service (MinIO, Cloudflare R2, Wasabi, source.coop…) by its endpoint, and browses a bucket a
folder at a time (`s3.list`), adding an object with **Add**. A connection names its endpoint (AWS
when empty), its region and the buckets it serves: the ones it is given (`"buckets"`) and the ones
browsed through it this session. An `s3://` address of one of them is read through that
connection, signed (AWS Signature Version 4) with its keys; an address of any other bucket (a
project's, a link's) is read anonymously from AWS, never with your keys or from your endpoint.
Keys are typed, or, on the desktop and only when chosen, read from an AWS profile
(`"profile"`: `~/.aws/credentials` and `~/.aws/config`) or from the environment
(`"environment": true`: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`,
`AWS_REGION`); without any, the connection is anonymous. **AWS, anonymous** in the dialog browses
with no keys at all.

```sh
rustgis-cli run --cmd 's3.connect={"name":"minio","endpoint":"https://minio.example.org","buckets":["my-bucket"],"accessKeyId":"…","secretAccessKey":"…"}' \
  --cmd 's3.list={"url":"s3://my-bucket/rasters/"}' --cmd 'layer.addUrl={"url":"s3://my-bucket/rasters/dem.tif"}'
```

Keys are kept until RustGIS closes unless you ask otherwise: never in a project (which keeps the
address), a command's result, a notice or the log. After **Connect**, **Save as Connection** keeps
its name, endpoint, region and credential source under **Data Sources › Connections**, never its
keys. Use **Saved connection** to pick it again.

On the desktop, a saved connection that uses typed keys can also keep them in your computer's
credential store (the macOS Keychain, the Windows Credential Manager, or the Secret Service):
tick **Remember on this computer** in the S3 dialog or the connection's form when you log in
(it is off every time; `connection.login` takes `"remember": true`). Both keys go to the store,
with the endpoint they are for, and the connection only gets a **Saved keys** mark; the
connection's definition, the preferences and projects never contain a key. Displaying that mark
does not read the store or guarantee it is available. In the next session, choosing, browsing,
testing or logging in to the connection can read its keys from the store with nothing typed
(the system may ask you to unlock it). Typed keys win over saved ones for that login.
Temporary credentials (with a session token) are never kept: they work for the session,
and keys saved earlier stay as they were. If the store is missing or refuses, the login still
works for this session and says the keys weren't remembered; without keys typed, a connection
with nothing available says so, and is not logged in. The web app has no system keychain; the
command line and Python use it only with `--use-saved-secrets` / `use_saved_secrets=True`.
**Forget Saved Keys** (`connection.forgetSavedKeys`; the connection's right-click menu or its
form) deletes them from the store and keeps the session's login. Removing a connection deletes
its saved keys first, and changing its endpoint or switching away from typed keys does too.
With a credential store available, these actions check it even when the **Saved keys** indication
is absent: the indication may be stale. If the store refuses deletion, the forget, removal or
edit doesn't happen. Without a store, a connection marked as holding saved keys cannot be
removed or have its endpoint changed. Renaming, grouping, buckets and region keep the keys,
and a copy of a connection has none. A profile, the environment or anonymous access never
read saved keys.

A saved connection's login reads only what is added through it: its listings, and the objects
**Add** takes from them, are kept as addresses that name that connection (and its endpoint), so a
project reads a bucket through the connection it was added with, never with another connection's
keys because the endpoint or bucket is the same. Opening a project (or importing a map or layer)
finds each bucket its S3 sources read. A single matching connection whose bucket list explicitly
includes that bucket logs in and opens the sources when its credentials are available.
Connections with an empty bucket list require an explicit choice, even when only one matches.
When only one such connection matches, the notice names it and asks you to confirm it in
**Choose S3 connection…**; it is not automatically authorized to read an unlisted bucket.
Missing or unavailable keys leave the sources blocked until you log in.
If several connections fit, **Choose S3 connection…** (`connection.resolveS3`) asks which one,
with no connection selected initially; nothing is read until you choose, and **Cancel** leaves
the sources blocked. If none fits, sources carrying saved-connection provenance stay unread
(an older project's bare `s3://` address is read as before). Addresses of plain `s3.connect`
sessions keep reading as they did.
A saved login belonging to another open session is not reused merely because its name matches:
each session logs in through its selected saved connection.
Resolving a bucket retries only that bucket's deferred sources, keeping layer styles and ordering.
An older source with an unknown endpoint stays separate from an explicitly AWS-backed source,
even when both name the same bucket and object. Saving and reopening while a choice is pending
preserves that distinction; choosing a connection for one resource does not choose for the other.
Raster reloads use the same authorized address and load their pixels in the background.
Keys go only to the endpoint they're for: a signed request that is redirected isn't followed, and
keys from a profile or the environment are used only with AWS or the profile's own
`endpoint_url`. In the web app, the bucket's CORS rules must allow the page's origin (and, for a
private bucket, the `Authorization` and `x-amz-*` headers). The [AI Assistant](assistant.md) asks
before it connects or lists; plugins can't connect, and need the network permission to list.
A read the Assistant, an agent, a plugin or an imported item starts is never signed with your
connections that serve a bucket or an endpoint by themselves (the ones with no saved login), unless
that command was approved for connections and accounts: it goes out without your connection's
signature, as a read of a public bucket does. A bare `s3://` address is then read from AWS, even for
a bucket you connected at another endpoint (a MinIO bucket): use the endpoint's web address to read
that one. This stops S3 signing only: a service sign-in (Earthdata Login, Copernicus Data Space or
ArcGIS) still sends its token to its own hosts, and an address bound to a saved connection is still
read through that connection.

## Data Sources

The **Data Sources** pane (**View › Windows › Data Sources**, `ui.pane.sources`; **Home › Add ›
Data Sources** also opens it) gathers the places data comes from:

- **Favourites**: any source, right-clicked and added.
- **Recent**: the last 20 sources added (files, web addresses, tile layers, services, database
  tables, Zarr variables, STAC assets, sample data), newest first. A dataset added from a
  connection in the tree is listed under that connection's name rather than one made from its
  address. Only the name changes: the entry keeps the kind, address and options of the dataset
  as it was added, and the layer keeps its own name. Clicking it opens it as any Recent entry
  of that kind opens (a service entry reopens the service's layer list). A source is one entry
  per kind and address, so every dataset added through one service shares an entry, as do two
  connections with one address. The name is the connection's when the dataset was added:
  renaming a connection changes it only when something is added from it again. An add that
  fails, or is cancelled before it lands, isn't listed.
- **Folders**: the folders connected to the Browser (**Add Folder…**; desktop).
- **Connections**: named services, databases, STAC APIs and S3 endpoints, organised by optional
  groups. **New Connection ▾** opens a kind-specific form. Click a connection to open it: its
  datasets are listed under it, a level at a time as you open its folders, with **Refresh**
  (a connection's or a folder's right-click menu; **⟳** refreshes every connection) and an error
  with **Retry** (and **Log In…** for databases and keyed S3) when it can't be read. Click a
  dataset to select it (click again to clear it); double-click, or right-click › **Add**, adds
  one, and right-click › **Add Selected (N)** adds them all (**Clear Selection** empties the
  selection). Each dataset is added by one command, so each is one undo step. On a table, a
  service layer or a STAC collection, **Add With Options…** opens the database, service or STAC
  add dialog on it; on a connection, it opens the kind's add dialog. Right-click a connection to
  edit, test, duplicate, copy its address or remove it.
- **Library**: well-known public sources: OpenStreetMap tiles, EOX Sentinel-2 cloudless
  mosaics (2016 as ready tiles under CC BY 4.0; the latest year for non-commercial use only,
  and the WMTS service), NASA GIBS (WMTS), USGS imagery, topographic and hydrography maps
  (ArcGIS), GEBCO bathymetry (WMS), swisstopo's maps and imagery (geo.admin.ch) as WMTS tiles
  and as a WMS (most of its layers answer Identify), Earth Search and Planetary Computer (STAC),
  and the Natural Earth sample layers.

A click on a file, a web address, a tile layer or a sample adds it at once. The lists are kept
with the app's preferences, never in a project. They hold no secrets: a web address loses its
password and any key, token or signature in its query (`token=`, `sig=`, `X-Amz-*`…), and a
database is kept without its password. The commands `sources.list`, `sources.save`,
`sources.favourite` and `sources.remove` read and change the lists, for the command line and the
[AI Assistant](assistant.md). On the command line they last for the run.

### Network downloads

On desktop and the command line, web tiles, service documents and file downloads through
**From URL…** connect directly, including `layer.addUrl`. These requests do not use
`HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY`: a proxy could resolve a destination beyond the
app's IP checks. There is no proxy override for these requests. If your network requires a
proxy, download a file with a trusted external tool and open the local copy in RustGIS.
Live tile and service access requires direct connectivity. The web app uses the browser's
network settings. Browser GET and HEAD requests refuse redirects, including HTTP-to-HTTPS upgrades
and CDN hops, because the app cannot inspect their destinations. This includes **From URL…**
file downloads, fonts, service documents, tiles and sprites, and PMTiles/COG archive range
reads. Supply the final address; for a redirecting file download, download it with a trusted
external tool and open the local copy. The browser also controls DNS and local-network access;
see [tile request limits](maps.md#basemaps).

### HTTPS certificates

On desktop and the command line, RustGIS's HTTPS clients use platform certificate verification:
OGC services (WMS, WMTS, WFS and WCS), web tiles and downloads, ArcGIS portal sign-in's token
requests, the AI Assistant's model requests, the plugin registry, the uv download that makes
Python environments, and the GeoLibre runner installer. A private or enterprise CA (or a TLS
inspection proxy's) must be trusted by the operating system for the account running RustGIS:

- **Windows:** install the CA in the appropriate Windows Trusted Root Certification
  Authorities store. Windows evaluates the certificate chain and its trust/distrust policies.
- **macOS:** install and trust the CA for SSL in Keychain Access.
- **Linux and the BSDs:** install the CA in the system CA bundle, or set `SSL_CERT_FILE` to a PEM
  CA bundle and/or `SSL_CERT_DIR` to CA certificate directories before starting RustGIS. These
  variables select the trust sources instead of the default system locations (an empty
  `SSL_CERT_DIR` counts as unset).
  If no default system roots are found and neither variable is set, this client falls back to
  its bundled Mozilla roots, so public HTTPS still works in minimal containers, and says so
  once a session (in the status bar and the troubleshooting history). It does not
  add Mozilla roots to an existing CA store (even one it can't read) or an explicitly configured one.

`SSL_CERT_FILE` and `SSL_CERT_DIR` do **not** override Windows or macOS trust for this client.
Restart RustGIS after changing certificate trust. The service must still send a valid chain,
use a certificate matching its hostname, and have unexpired certificates; there is no option
to skip verification. Database connections (PostgreSQL/PostGIS, MySQL, SQL Server) have their
own TLS settings; PostGIS with verification on and no root certificate given still trusts only
the bundled roots.

Two steps use other trust:

- **ArcGIS sign-in** opens the portal's page in your browser, which checks the portal's
  certificate with its own trust (some browsers keep their own certificate store). If it doesn't
  trust the CA, sign-in stops before RustGIS gets a token.
- **uv**, making a plugin's Python environment, downloads Python and packages with its bundled
  Mozilla roots. To have it use the operating system's trust, set `UV_SYSTEM_CERTS=true` in the
  environment (or `system-certs = true` in a `uv.toml`) before starting RustGIS. A non-empty
  `SSL_CERT_FILE` or `SSL_CERT_DIR` replaces uv's roots on every platform.

The web app continues to use the browser's certificate verification and fetch behavior; its
server must also allow browser requests (CORS).

### Named connections

In the pane, **New Connection ▾** and **Edit…** let you set the name, group and address;
**Home › Add › Add Data › New Connection** opens the same form for a chosen kind. Leave a new
connection's name blank to derive it from the address (the host for an XYZ template). **Test**
checks the form without saving it. Web-service, catalogue, STAC and S3 requests run in the
background on both desktop and web; database tests run synchronously on desktop. The web app
doesn't offer database kinds for new connections; saved database rows remain visible but cannot
be opened or tested there. Earth Search and Planetary Computer remain available under **Library**.

Many OGC API servers show their landing page to anyone, so **Test** also asks for the list of
collections that page links to, with the same login. A server that answers 401 or 403 there has
refused the login, and the test says so. Any other failure is told beside the service's name, as is
an answer that isn't such a list, for example a sign-in page. The login isn't sent to a list at
another origin. A list over 8 MiB is said to be too long to check. For the request of that list, the
desktop app waits at most 60 seconds and stops reading when you edit or close the form; in the
browser there is no overall time limit, and the answer is dropped without stopping the request. If
the address you typed redirects and the page's links work only from where it leads, the test names
that address: use it for the connection.

Enter a web-service connection's Basic password, header/query API key or token to test it before
saving. The test then uses only the entered login, not a saved service login or an S3 session login
at the same address. With nothing entered, a saved connection is tested with the login it has.
Testing a typed password, key or pasted token never changes a saved connection's login.
For an `http://` address, tick the confirmation before sending the login unencrypted. After a test
starts, RustGIS clears the password, key or token and the confirmation from the form, and leaves
**Remember on this computer** as you set it. For a new connection the empty box says so, and **Save**
asks you to type the login again instead of saving the connection without it.
For a saved connection, **Save** right after a test that passed uses the login you tested, for this
session only. If the test failed, the answer came from another origin (which never gets the login),
you changed the form since, the connection was logged in or out since (by a script, for example), or
**Remember on this computer** is ticked, **Save** asks for the new login again and leaves the
connection's own as it was.
The test itself does not save the connection.
Test status masks echoed login credentials, and the command log keeps response sizes rather than
response bodies.
For an existing service connection, save changes to its address or login definition before testing.

**From Service…** (including **Catalogue search (CSW)**), **Database…**, **STAC Search…** and
**S3…** can use saved connections directly. Service, database and S3 dialogs offer a **Saved
connection** picker; STAC includes saved connections in its existing API/catalog list.
Picking one keeps its identity, not just its address: two connections can point to the same
server with different names or users.

To keep an endpoint entered by hand, click **Save as Connection** after it connects: after
**List Tables** for a database, **Collections** or **Browse** for STAC, a catalogue search with
results, or **Connect** for a service or S3. Nothing is saved automatically. The new connection
is selected and the button disappears. An endpoint typed by hand can be saved even when another
connection has the same address; its default name is made unique. S3 uses the session name, so
choose a different name and connect again if that name is already saved. DuckDB files aren't
saved database connections. Within an ArcGIS directory, the button keeps the root directory.

Changing a form field clears pending or completed Test feedback; a late response from the
previous inputs is ignored. PostgreSQL accepts a bare `host=… dbname=… user=…` connection
string, but a blank address cannot be saved or tested.

The `connection.*` commands keep named, reusable endpoints independently of the project.
Each has a stable id (`c1`, `c2`, …), a case-insensitively unique name and an optional group.
Different names may use the same address. `connection.new`, `connection.edit`,
`connection.duplicate` and `connection.remove` manage them; commands that take `id` accept
either the id or the name. `connection.list` can filter by `kind` or `group`, and reports
availability, session login state and the commands to use to add data.
Names cannot match a stored id or the reserved `c` + digits id pattern (case-insensitive).
Loaded names that conflict get a numeric suffix; ids and endpoints stay unchanged. Clearing
a name with `connection.edit` chooses a unique default from the address.

```sh
rustgis-cli run \
  --cmd 'connection.new={"kind":"wms","address":"https://ows.terrestris.de/osm/service","name":"OSM WMS","group":"Public"}' \
  --cmd 'connection.test={"id":"OSM WMS"}' \
  --cmd 'connection.list={"group":"public"}'
```

Kinds are `postgres`, `mysql` (including MariaDB), `sqlserver`, `service` (detected on
connect), `wms`, `wmts`, `wfs`, `wcs`, `ogcapi`, `arcgis`, `csw`, `stac` and `s3`.
Database connections are used on the desktop only. S3 options are `region`, `buckets`
(comma-separated), `credentials` (`keys`, `profile`, `environment` or `none`) and `profile`.
`connection.test` lists the endpoint's tables, layers, records, collections or buckets.
It also accepts an unsaved definition (`kind`, `address`, `name`, `group`, `options`) instead
of `id`. With `probe: true`, it returns the secret-free address to fetch (`fetch: null` for
databases). For text responses, including S3 listing XML, pass the response as `answer` with the
same definition to parse it without a network request. Do not pass `answer` for an XYZ tile;
database kinds ignore it and test through their driver. An anonymous S3 test needs at least
one named bucket.

**Test** recognises XYZ coordinates (`{z}/{x}/{y}`, also `{zoom}` and `{-y}`) and quadkeys
(`{q}` or `{quadkey}`) in the address. It fills in the URL (including `{s}` when present) and
fetches one tile instead of requesting capabilities: `0/0/0`, or `1/0/0` for a quadkey because
the root tile has an empty key. A missing tile (HTTP 404 or an empty response) is not a pass:
check the URL and the layer's zoom range. A direct `connection.test` returns
`result: {kind: "xyz", tile: [z,x,y], status: "received"|"missing"}`; a probe returns `fetch`
and the sample's `tile: {zoom, vector}`. **Test** does not add a layer.

An **XYZ tiles** connection (kind `xyz`) keeps a tile template and its login. A
**Web service (detected)** address that is a tile template is saved as one, and its address must
be a template the test recognises. Click it in **Connections** to add its tiles to the map over
your layers, read with its login (log in first when it has one); it lists one entry, its tiles,
which double-click or right-click › **Add** adds too. `connection.browse` lists that entry without
reading anything, with `map.addTiles {url, name, overlay, connection}` as its `add`. A connection
of another web kind whose address is a tile template, such as one saved before this kind existed,
browses the same way. **Home › Add › Basemap › Add Tile Layer…** (`map.addTiles`) still adds a
template without saving it.
An API key embedded in a `;key=…` path component is saved as typed, not in the credential
store. If the provider supports a query or header login, keep the key out of the address and
use the connection's login instead.

`connection.browse` lists what a connection offers, a level at a time: database roots list the
schemas returned by their provider; opening a schema lists its spatial tables. Services list their
layers, catalogues their records with the services and files they link to, STAC APIs their
collections, items and assets (for a static STAC catalog, its catalogs, collections and items,
each item opened for its assets), and S3 connections their buckets, folders and files. Each child
has a `key`, a `name` and what it is (`what`); a child with a `node` is browsed by asking again with
that `node`; one with `add` names the command and parameters that add it (`service.add`,
`layer.addDatabase`, `stac.addAsset`, `layer.addUrl`). Database browsing adds no table-count cap
of its own. MySQL/MariaDB and SQL Server providers list at most 10,000 spatial-column rows per
catalog read, so larger catalogs can omit later tables or schemas; PostGIS has no such provider
limit.
Other levels list at most 500 children and say `truncated` when they leave some out. Like
`connection.test`, it reads the address itself on the desktop and the command line; with
`probe: true` it returns the address to fetch, and the app passes what it fetched back as `answer`
(and further `documents` when a service asks for them, as `next`).
Browsing never changes the project. When a saved database password turns out to be missing, or
to have been saved for another address, the connection loses its **Saved password** marker; the
stored entry itself is left for **Forget Saved Password**, an address edit or a removal to delete.

Addresses are saved without passwords or tokens. Database passwords entered through
`connection.login` are kept separately by connection ID for this session.
On desktop, **Remember on this computer** in the new, edit and login forms is always unchecked
initially. Checking it opts that submitted password into the operating system's password store;
**Test** never saves it. The command equivalent is
`connection.login {"id":"c1","password":"…","remember":true}`; `remember` defaults to false.
If the store is missing, unavailable or denies access, the login remains usable for the
session and a visible warning says it was not remembered (`passwordSaved:false` in the result).
The browser has no OS-store hook and remains session-only. The command line and Python also
remain session-only unless run with `--use-saved-secrets` (Python: `use_saved_secrets=True`).

The stored database password envelope is bound to the connection's ID, kind and cleaned address,
including its username. Renaming or regrouping preserves it. Changing the address or username,
or removing the connection, deletes the old stored password before committing the change; if
deletion fails, the definition remains unchanged. Invalid edits do not delete a password.
Duplicating a connection copies neither its stored password nor its session login.
**Saved password** marks a remembered database connection without reading the store just to
display it; it is separate from an S3 connection's **Saved keys** marker.
**Forget Saved Password** (`connection.forgetPassword {"id":"c1"}`) deletes the stored value,
but leaves an explicitly entered session password and already-open layers alone. Forgetting an
inactive connection never selects it or replaces another connection's active password.

Database layer origins remain address-only: projects contain neither database passwords nor saved
database connection IDs. On opening a project, one exact matching remembered database connection
may reconnect automatically.
Matching strips passwords and outer wrappers/whitespace, but does not infer that URI and
libpq forms, reordered parameters, host aliases or different usernames mean the same server.
Several eligible remembered matches open a chooser with no default; cancel leaves the layers
unavailable. Choose a connection explicitly, or use `connection.login {"id":"c2"}` to select
its existing session, environment or remembered password without exposing it. Selection lasts
for this session, not in the project. `connection.list` reports secret-free `loginRequests` with
the reason, database label, candidate IDs and affected-layer count; ambiguous layers are not
attributed to the first saved row. `loggedIn` means this ID has a session password, an
environment password selected for it, or an already-loaded remembered password available; it
does not certify successful server authentication.

Explicit command, address and session passwords take precedence over saved credentials. On the
command line and in Python with `--use-saved-secrets` / `use_saved_secrets=True`, an eligible
remembered connection's `PGPASSWORD`, `MYSQL_PWD` or `SQLCMDPASSWORD` (according to the database
kind) wins over the keychain password without reading the store; the desktop app always uses the
saved password. Project opening may use it only through the same exact-address
remembered-connection selection; it never newly authorizes an unrelated address, password-file
credentials or Windows identity. A positively refused saved or environment password is not
retried automatically for the rest of the session, and no other saved password is tried
automatically. Its old OS-store value is retained.
The fresh login form has an empty password and Remember unchecked: an unchecked replacement is
session-only and does not overwrite or delete the old value; checking Remember and successfully
saving replaces it. A password the server refuses is not kept as this session's, and is not sent
to the database's other layers. A refused typed login restores the previous active password,
selection and activation; with no previous password, the attempted value is removed.
If a password reused from this ID's session cache is refused, that cached value, its owned
driver entry and activation are cleared, and a password is requested. An identical saved value
is also suppressed for this session; a different saved value is not marked refused by this
attempt. The OS-store entry is retained in either case.
A transport error or missing table is not a wrong-password prompt. Use Forget to delete a
previously saved password.

A database login reopens waiting layers at the same password-free address;
`connection.list` reports them as `waiting`, and `connection.login` returns `reopened` and
`failed` counts. Adding, editing or removing a saved connection, or adding a layer, resolves
only the databases that change: an unrelated database that is down is not connected to again.
`connection.test` never persists a password. For a named connection, if the
server positively refuses a password typed for that Test, the previous per-ID session credential,
selection and active address password are restored (or the attempted credential is removed if
none existed).
A failure after authentication, such as a table-listing error, keeps the new session login.
S3 `accessKeyId` and `secretAccessKey` likewise stay session-only unless a typed-key login opts
into remembering them; a nonblank `sessionToken` always keeps the complete temporary credential
set session-only, leaving previously saved keys unchanged (see [S3 buckets](#s3-buckets)).
With login parameters, an S3 `connection.test` logs in first, never remembers keys, and a failed
listing does not undo that session login.
S3 profiles and environment credentials remain subject to the existing endpoint restrictions;
editing an S3 name, endpoint or options disconnects its session login. S3 shares the name-based
session registry used by the S3 dialog and `s3.connect`, so editing or removing a saved
connection also affects a session entry of the same name created there.
Renaming clears runtime entries under both the old and new names, so the renamed
connection cannot inherit an unrelated login at its destination name.
Plugins may list connections but cannot manage, log in to, log out of, forget passwords, logins
or S3 keys for, choose an S3 connection for, test or browse them. The in-app
assistant asks for fresh approval each time for those operations, including Forget, S3 source
selection and scripted calls; external assistants using MCP cannot run them. Even `probe: true`
needs approval: connection operations cannot be approved for the whole conversation.

Desktop and web apps save connections with their preferences (`connections` in desktop
`prefs.json`, `rustgis.connections` in web localStorage). The first load imports saved services,
databases other than DuckDB files, STAC APIs and remembered S3 connections once, without
changing the old lists. Legacy saved endpoint lists are no longer shown in the pane or the
S3 dialog; use the imported named connections instead. Testing S3 can register or replace the
session endpoint and credentials under the form's connection name, including a same-name
session created in the S3 dialog. Cancel does not disconnect that login or restore the
previous one. CLI and Python connections last only for the run.

#### Web-service logins

A WMS, WMTS, WFS, WCS, OGC API, ArcGIS REST, CSW or STAC connection can log in: its form's
**Login** picks **None**, **Basic authentication** (a user name and a password), **API key in a
header** (the header's name, such as `X-API-Key`, and the key) or **API key in the query** (the
parameter's name, such as `api_key`, and the key). The connection keeps only the method, the user
name and the header or parameter name, never the password or key.
The password or key goes to `connection.login {"id":"c1","password":"…"}` (basic) or
`{"id":"c1","apiKey":"…"}` and lasts only for this session by default.
On desktop, **Remember on this computer** is unchecked initially. Checking it
(`"remember": true` in `connection.login`) saves the Basic password, header key or query key in
the operating system's credential store: macOS Keychain, Windows Credential Manager or Secret
Service. **Test** never remembers a login. If the store is absent, unavailable or refuses access,
the entered login still works for this session and a warning says it was not remembered.
An unchecked replacement stays session-only and leaves any previously saved login unchanged.
The web app has no OS-store hook and remains session-only.

A remembered login is read only when needed, for the same connection ID, exact origin (scheme,
host and port), method, user and header or query parameter name. It is never borrowed by another
connection. A missing or unavailable saved login leaves the connection waiting for an entered
login; it does not prevent session-only sign-in. The credential envelope is versioned; unknown
versions are refused without rewriting the saved value. A failed store read is not retried merely
by opening the source again: choose **Log In** or run `connection.login` explicitly to retry.
Deleting or replacing a saved login, by **Remember**, **Forget Saved Login**, or an edit or
removal, first checks whose it is. Connection IDs are numbered per computer, so another
connection, or a newer RustGIS, can have saved a login under the same ID. A login saved for this
connection's origin, method, user and header or parameter name is replaced or deleted, and so is
a damaged value that no version can read. A login saved for another connection or by a newer
RustGIS is left unchanged: **Remember** then keeps the entered login for the session only, with a
warning, and **Forget Saved Login** says the entry was left.
Editing the origin, method, user or header or
parameter name ends the login and deletes the saved one (a connection's kind doesn't change:
make a new one); renaming or changing its path at the same origin keeps it. Removing a connection
also deletes its saved login; duplicating it copies neither its session nor its saved login.
If the store refuses the deletion for a connection marked remembered, the edit or removal does
not happen. A connection that isn't marked can still have a login saved by another session, so a
store is checked for it too; if that fails, the change goes on with a warning that a saved login
may remain. This check can ask to unlock the credential store even for a connection that isn't
marked.

**Forget Saved Login** (`connection.forgetLogin {"id":"c1"}`) deletes only the stored login,
leaving the session's login usable. **Log Out** (`connection.logout`) ends the session login,
but keeps the stored one. Logout prevents automatic reuse for the rest of that session until
an explicit login, including `connection.login {"id":"c1"}` to use the saved login again.

An API key in the query suits services such as Planet's basemaps, whose address is
`https://api.planet.com/basemaps/v1/mosaics/wmts?api_key=…`: save the connection as
`connection.new {"kind":"wmts","address":"https://api.planet.com/basemaps/v1/mosaics/wmts","auth":"query","keyName":"api_key"}`,
then log in with the key. The parameter, percent-encoded, is added to each request to the
connection's origin (capabilities, tiles, feature pages and refreshes), replacing a parameter of
the same name (whatever its case or escaping) that an address already holds, so it is sent once.
The key is in no address that is saved, shown or recorded: a key typed into the address is left
out of the saved connection. When the connection does not already use a query login, the result
of `connection.new` or `connection.edit` offers up to four plain parameter names as
`strippedParameters`, never their values; the notice explains how to use them for a query login.
A parameter that a query login names is also
left out of any other address that carries it, saved or recorded, for as long as RustGIS runs.
A run holds up to 256 different parameter names; a connection or login with yet another one is
refused (restart RustGIS, or reuse a name) rather than sent without that protection.

**Moving a token out of an address.** Paste a layer address into **Add Data From URL**,
**Add Tile Layer** or the **Connect** form of **Add From Service** (not the catalogue
search, which looks up records rather than adding a layer). If it has one reusable key (such as `api_key`,
`access_token` or `token`) and a saved web connection at the same scheme, host and port has
**Login** set to **None**, you can tick **Move token to a saved connection**. Choose the
connection, even if there's only one. For plain HTTP, confirm sending the login unencrypted.
**Remember on this computer** is a separate choice, off by default and unavailable in the browser.
On Android a moved token lasts only for this session, even if you ask to remember it: the phone's
store can't reserve an empty account for the move.

**Move and Add** or **Move and Connect** sets the connection's query login, or its ArcGIS
token login for `token` on an ArcGIS connection, before requesting the layer. The connection
now supplies that login for other requests at its origin too. Existing layers there without a
chosen connection can start using it, even in place of a token with the same name in their
address. Layers set to anonymous or assigned to another connection keep that choice.
A failed login leaves the address alone. A failed download doesn't undo a successful login.
If a download fails, **Add Data From URL** reopens with the token removed and your connection
selected, unless you've opened another dialog, changed connections or left that map.
If the store is busy, can't reserve an empty account or already has a secret for that ID, the
new login lasts only for this session and RustGIS says so. To stop using it, log out; to remove
the method too, edit the connection and choose **None**.

Leave the box off to add as before, or cancel without changing the connection. RustGIS doesn't
create a connection from a token, replace a configured login, or offer to move a signature,
an address marked with an expiry or several credentials together. In commands, give
`connection.login` the saved connection's `id` and the address as `moveToken` instead of other
credentials. Then add the layer with the token removed and that ID as `connection`.

Creating a login requires secure random numbers: the operating system's generator on desktop,
or the browser's `crypto.getRandomValues` in the web app. If that source is missing or fails,
RustGIS refuses the login rather than using a predictable fallback. A failed replacement leaves
the previous active login usable.

**ArcGIS token** (`"auth": "arcgis"`, on any web-service kind: an ArcGIS-hosted WMS or WMTS needs it
too) logs in to ArcGIS Server or ArcGIS Enterprise with a token, sent as each request's one `token`
parameter (a parameter of that name in an address is replaced, whatever its case or escaping, and
an explicit connection token outranks a portal sign-in's, which is then neither sent nor renewed for
that request). The connection keeps the method and an optional user; the token is given in one of
two ways.

- **Paste token**: `connection.login {"id":"c1","token":"…","expiresAt":1893456000000}`. The token is
  ASCII letters, digits and `- _ . ~ + / =`, at most 4096 bytes. `expiresAt` is optional, in Unix
  milliseconds and in the future; without it the token is used until the server refuses it, and
  nothing is renewed or guessed. **Test** with a pasted token uses a temporary login that ends with
  the test: the saved connection, its session login and its saved login are not used or replaced.
- **Username and password**: `connection.generateToken {"id":"c1","tokenEndpoint":"https://host/arcgis/tokens/generateToken","password":"…"}`
  asks the server's `generateToken` for a token for the connection's user (`client=requestip`, 60
  minutes) and answers `{"id","pending":true}`. The endpoint must be an `https://` address at the
  connection's own origin, with no user information, query or fragment, and is never taken from a
  service's answer; a federated portal's sign-in uses the portal sign-in instead. The request runs
  in the background on the desktop and in the web app (30 seconds at most, answers up to 1 MiB, no
  redirects, cookies or other login). `connection.tokenStatus {"id":"c1"}` answers
  `{"pending":true}` until it lands, then `connection.login`'s result with `"pending":false`;
  `connection.cancelToken {"id":"c1"}` stops it, leaving any earlier login. Only the caller that
  started it can ask or cancel, and a replaced project, a changed login (user, method or origin), a
  logout, a removal, a pasted token, a closed form, or logging in or out of another connection ends
  it. Failures say a fixed sentence, never the
  server's text. The password is in that one request and is kept nowhere: not in the form once sent,
  the connection, the session, the saved login, History, recordings or notices.
  **Test** requires a saved connection, generates through the same commands with Remember off, and
  leaves the resulting session-only token logged in before testing the service. Cancelling a native
  request never waits for the worker; one blocking network operation can finish at its 30-second
  deadline before the worker notices cancellation.

With **Remember on this computer** (`"remember": true`, on `connection.login` or
`connection.generateToken`) the token and its expiry, never a password, go to the credential store as
the same versioned login described above. A saved or session token that has expired is not used: the
login is revoked, cached authenticated responses are not read, nothing falls back to anonymous
access or a portal sign-in, and the connection asks to log in again (`connection.login` with a new
token, or `connection.generateToken`). An expired saved token is neither deleted nor rewritten until
it is forgotten or replaced, and is not read again that session. A token is never renewed
automatically, since that would need the password. From the command line and Python, poll
`connection.tokenStatus` until `pending` is false.

A login is sent only to the connection's origin: the same scheme, host and port, for its
capabilities, listings, tiles, feature pages and refreshes. On the desktop a redirect within that
origin keeps the login, and a redirect to another origin is followed without it, never getting
another connection's login either. In the web app a request carrying a login isn't redirected at
all, since the browser can't take the login off on the way: a service that redirects (to
`https://` or to another path) fails there, so save the connection with the address it ends at.
Service documents cannot supply a login binding. While resolving their links, RustGIS inherits
only the login used to read the document, and only at that same origin. A runtime wrapper in a
document link contributes its ordinary URL, never its login.
Relative links, including parent paths, resolve against the document's address without rewriting
template placeholders or query values, including proxy parameters containing `https://` URLs.
KVP requests replace capabilities operation parameters, keeping unrelated parameters such as
MapServer's `map=`.
A same-origin link whose path or query holds a space, backslash or control character keeps the
login: tabs, line breaks and trailing spaces are dropped, a backslash in the path becomes `/` and
other spaces, control characters and backslashes are percent-encoded (a space as `%20`).
If a service supplies a same-origin link too long to carry its login, the request is refused
instead of being fetched anonymously. Addresses that cannot be rebound to a login are left
unchanged and reported.
A plain `http://` address sends the login unencrypted, so the form asks for confirmation
and the command needs `"allowInsecure": true`. Error messages, notices, the preferences,
projects, History and what the [AI Assistant](assistant.md) sees never hold the password or key.
On the desktop, a failed HEAD request that carried a web-service login records the HTTP status
without response headers, including after logout or a redirect to another origin: a server could
echo credentials in those headers. HEAD requests that never carried a login keep their selected
diagnostic headers on refusal.
Runtime login bindings are also removed from recorded command parameters, including addresses
embedded in text, when saving, recovering or exporting them. The live session keeps its originals.

A project's layers use the connection they record; layers recording none use an explicit session
choice or the only saved connection for their origin. Different connections and sessions can use
different logins at the same origin without sharing credentials or authenticated cached responses.
When several saved connections match the address, RustGIS asks which one to use (**Choose
Connection…**, `connection.login {id}` for the one chosen) and never picks one itself.
When an origin has exactly one saved connection and it has a login method, an address at that
origin is read through that connection, so it needs that login: log in, or save a public
connection for the address too.
A layer that has no login yet asks for one, and a layer whose recorded connection isn't on this computer offers
to make one for its address. `connection.list` reports these as `loginRequests` with the `origin`.
Logging in retries waiting remote rasters without changing their style. A dated layer also asks
for the login covering dates at its recorded connection's origin, even when it reopens on a date
hosted elsewhere. Those foreign-origin dates stay anonymous.
CLI and Python remain session-only unless `--use-saved-secrets` / `use_saved_secrets=True`
opts into remembered logins, as for database passwords and S3 keys. An active login still ends
with its session; only an explicitly remembered one can be loaded again.
Earthdata Login and ArcGIS OAuth sign-in and tokens keep their own
[sign-in rules](web-data.md); these web-service login controls do not change them.
Unbound fetches never adopt another session's service login.
Layers added by plugins stay anonymous, including after saving and reopening a project or adding
a saved connection later. To use a connection's login, add the layer yourself through that connection.
A plugin cannot set a same-origin legend on a layer tied to a saved connection, even when that
connection is currently public. If it changes the legends of an unconnected tile layer, that
layer stays anonymous too.
Refreshing a plugin-added service group also stays anonymous: its capabilities, linked documents,
feature downloads and newly discovered collections do not borrow a saved login. The group keeps
that provenance after saving and reopening, even if a refresh temporarily leaves it empty.

## Large files

GeoPackage, GeoParquet, FlatGeobuf and (on the desktop) Shapefile files with more than 100,000
features are read in place rather than loaded whole, avoiding an in-memory copy of the entire
dataset. The layer reads features in view in the background as the map moves, using spatial
indexes: the GeoPackage R-tree, the FlatGeobuf packed R-tree, GeoParquet row-group bounding
boxes, or a cached Shapefile R-tree built from the shapes' bounding boxes. When a
local file's view holds more than 250,000 features (100,000 in the web app), the layer draws an
evenly spread sample of them and its tooltip in Layers says so: zoom in to see them all. On a map
in the file's own coordinate system (a UTM file on a UTM map), the view is read in map units: each
feature's own bounding box is compared with it as the file holds it, with no coordinate
converted, and a feature reaching past where longitude/latitude goes is read too (except from a
GeoJSON file, which leaves such a feature out when it opens, and says so). On any other
map, each feature is placed in longitude/latitude to be compared. Remote files have lower limits (see
[Data formats](data-formats.md)). Smaller files load
whole; `layer.addData` with `"stream": true` or `false` overrides the choice.

On the desktop, adding a GeoPackage, GeoParquet, FlatGeobuf, Shapefile or `.geojson` file (with
**Add Data**, by dropping it on the window or from the Browser pane) asks which: **Copy into the
project** or **Link to the file**. The size rule above picks the answer already selected, so
**Add** (or Enter) takes the file as before; a `.geojson` file is taken as the answer shows (one
past 32 MiB starts at Link, and stays linked even when it holds few features). A linked layer is read in place, and the project keeps
the file's path (relative to the project's folder when it can, so a folder moved whole keeps it),
not its features: to edit it or define its projection, choose **Load All Features** first. A
Shapefile or GeoJSON FeatureCollection past the size read into memory whole (`fileBytes` in
[Environments](analysis.md)) can still be copied: it is read from its file within the whole-read
budget. A GeoPackage of several tables asks once, at the foot
of **Choose Layers**, starting at **Link to the file** if any table would be linked. While that
answer is untouched, a note says each table follows its own size (a large one is linked, a small
one copied); clicking either answer sends it for every table. A GeoPackage table's size is the
feature count GDAL keeps in `gpkg_ogr_contents`, when the file has one along with the triggers GDAL
keeps it up to date by, so a large table isn't scanned to count it; otherwise its rows are counted. A
linked layer shows "(linked)" after its name in Layers, and Package Project
names the layers it leaves linked to files outside the package. LiDAR is always linked, and a `.json`
file (which may be a city model) isn't asked about: it is linked or copied by the size rule above,
as before. Files read whole are copied.

On the desktop, **Load All Features** from the layer's menu in Layers reads its features in the
background, with **Cancel** in the status bar; the layer stays streamed until they are all read. It
stays one layer: features that [mix geometry
types](data-formats.md#features-that-mix-geometry-types) aren't split as in a copied file.

On the desktop, opening a large Shapefile for the first time scans its record headers to build
a disposable SQLite index outside the dataset directory. Reopening an unchanged file reuses
that index; its canonical path, size and modification time identify the cached generation.
The record directory and R-tree stay on disk, with an 8 MiB SQLite page-cache target per open
index and memory mapping disabled. Query results retain file order and the same sampling
rules. Attributes and the `.prj` are still read from the source files.

The indexes are kept in the `shp-index` folder of the RustGIS cache directory:
`~/Library/Caches/RustGIS/shp-index` on macOS, `~/.cache/rustgis/shp-index` on Linux
(`$XDG_CACHE_HOME`), `%LOCALAPPDATA%\RustGIS\cache\shp-index` on Windows, or under
`RUSTGIS_CACHE_DIR` when it is set. Set
`RUSTGIS_SHP_CACHE` to choose another directory, `RUSTGIS_SHP_CACHE_MIB` to choose the
retained index budget (2048 MiB by default, clamped to 64–65536 MiB), and
`RUSTGIS_SHP_CACHE_DAYS` to choose how long an unused index is kept (30 days by default,
clamped to 1–3650). The cache is disposable: each index is rebuilt the next time its Shapefile
is opened. **Empty Index Cache** (`cache.emptyIndexes`, from command search, a script or the
CLI) removes every index not in use, in the cache folder and its fallback, and reports how many
indexes and bytes it freed. A notice names what it kept: the indexes of open layers, here or in
another RustGIS window, and files it couldn't remove, without a readable lease or refused by the
system; and a folder it couldn't empty, without stopping at it. With RustGIS closed, the folder
can also be deleted by hand.

On the desktop, a zip past 8 MiB holding a Shapefile that would be read in place unzipped and
unpacks to 32 MiB or more is unpacked once into a private folder, `zip-shp` in the index folder,
and read there in place, with the zip's size and checksum checks; Add Data's `"stream": false`
reads it whole instead. With `"layer"` given, only the Shapefile it picks is unpacked. Cancel
also stops the wait for the folder and the clearing of old copies; the next unpack clears the
rest. Its saved path, inputs and reload stay the zip's. The copy goes when the
layer and its Undo steps do, and one an ended RustGIS left behind goes at the next start; it is
never reused, so a changed zip is unpacked again. Without room on the disk, past 8 GiB of
unpacked copies or more of them than it counts, with the index folder in the system's temporary
folder, or for a local engineering drawing, RustGIS tries to read the layer whole instead, as
before, and a notice says why; a layer too large for the whole-read memory limit is then skipped,
with a message. A saved layer of such a zip that can't be unpacked when its
project opens or it is reloaded stays in the project with its link and settings, says why and
where, and is saved again unchanged; make room, or add the zip again with `"stream": false`. A
cache folder you choose yourself should be one only you can read, since unpacked copies go there.

Idle indexes are evicted in least-recently-used order. Open readers and builders hold
operating-system leases, so another instance cannot evict their indexes; active files can
temporarily exceed the budget. An index larger than the budget is session-only. Building an
index, even one that fails, reclaims abandoned builds and temporary indexes, evicts idle ones
past the budget, and drops idle indexes unused for longer than the limit (of a file deleted or
moved, for example). A build that is kept also drops the idle indexes of the same Shapefile
from before it changed. Reopening a cached index leaves the cache as it is, and releasing one
removes only its own temporary index. Otherwise a release sweeps the folder only while indexes
in use keep the cache over budget and releasing them can bring it back within budget. A
corrupt cache is rebuilt, and an unavailable cache
directory falls back to the system temporary directory (a per-user directory on Unix).
New Unix cache directories are created with mode `0700`. Existing roots must belong to
the effective user, forbid group/other writes, and have trusted parents; symlink roots
are rejected. These checks also apply to configured locations. Unsafe locations fall
back rather than changing their permissions. If neither location works, the
Shapefile remains readable by scanning record headers without retaining a full in-memory
index. Deleting idle cache files does not modify the dataset.

On the desktop, a GeoJSON FeatureCollection larger than 32 MB is read the same way, with no size
limit: opening reads the file once, keeping each feature's place in it and its bounding box (a
file over 256 MB through a buffer, so it is never held whole), and each view parses just the
features it shows. A single feature, a bare geometry, TopoJSON or CityJSON is loaded whole.

A streamed layer works like any other for symbology, labels, pop-ups, selection and the
attribute table (which lists the features read for the view). On the desktop, **Export Features**
(`share.exportLayer`) of a GeoPackage, FlatGeobuf, GeoParquet or Shapefile read in place to
GeoJSON, CSV, FlatGeobuf, GeoPackage or GeoParquet reads the source a chunk at a time, putting
each chunk in the output's coordinate system and writing it before reading the next: the layer
is never held whole. What stays in memory is a chunk and what the source and the output keep: a
GeoParquet source one row group at a time (memory grows with its largest row group), a FlatGeobuf
output a small index entry for each feature. A source read by its web address is exported whole,
as below.
Geoprocessing tools, other exports and
**Load All Features** read the whole source. A GeoPackage, FlatGeobuf or GeoParquet file, or a
Shapefile read in place, is read a chunk at a time, with no limit on its feature count, up to
a budget for the features in memory. On the desktop, **Automatic** plans for up to a quarter of
the computer's memory, between 256 MiB and 4 GiB, taking into account what RustGIS already holds
and how much memory is free. If total memory is unknown, Automatic uses 4 GiB on the desktop and
1 GiB in the web app.

Use **Settings › Performance › Whole-Read Memory** to set a custom cap in MiB for subsequent
reads. On the desktop a custom cap can go past Automatic's quarter: it is given up to
three-quarters of the computer's memory, less what RustGIS already holds, and no more than is
free less a margin, so the last quarter stays for drawing and the window. A cap of 256 MiB or
less is always given in full, and a larger one never gets less than 256 MiB. When the cap is
more than RustGIS can give, it says so when you set it, and a read it refuses names the smaller
budget. A read refused for the budget also says what reading it whole needs: at least what its
feature count takes, when that alone is too much, or about what the part it read took, scaled to
the whole file. When it can't determine total memory, the cap is given up to 4 GiB. The web app allows
caps up to 1,024 MiB to leave space for the rest of the app. The preference is kept with the
app's settings.
Several tables of a database (PostGIS, MySQL, MariaDB, SQL Server or a DuckDB file) or of a
GeoPackage added at once also share one allowance for the rows loaded into memory: three-quarters of the computer's memory
less what RustGIS already holds, and no more than is free less a margin, but at least 256 MiB; 4 GiB
when total memory is unknown; or the custom cap when that is less. A table that doesn't fit beside
those loaded before it is left out whole. A notice
([`dropped.table-limit`](loss-codes.md#dropped.table-limit)) counts these tables and names the first
few, and the command's result lists them in `skipped`: add one by name with `"layer"`, when it may use the
whole budget, or read them in place with `"stream": true` (not a GeoPackage's attribute tables or
local engineering drawings, which are always copied). A GeoPackage's feature tables are read before its attribute tables.

For a command-line invocation, use `--read-budget-mib N`. In Python use
`rustgis.Session(read_budget_mib=N)`, or `s.run("gp.readBudget", mib=N)` for an existing session.
The Python setting applies to the whole process. Use `mib=None` to restore Automatic, or
`s.run("gp.readBudget")` to see the current setting and budget.

Other sources (a large GeoJSON read in place, LAS/LAZ, databases, a file by its web address)
are read at once, up to 2 million features (500,000 in the web app; a source that doesn't report its feature count must have fewer than
that, since a read that reaches the limit is refused). A source past its limit, memory or
count, is refused rather than processed as a sample, and these limits also apply to a file added
without streaming (`layer.addData` with `"stream": false`) or given to a geoprocessing tool as a
file path. A Shapefile, added with `"stream": false` or given to a tool, goes through the
whole-file Shapefile reader up to its file-size limit, `fileBytes`. One whose `.shp` or `.dbf` is
past that limit is read through its in-place reader instead, a part at a time within the budget and
without the feature count limit, so a file that fits the budget needn't be split; a `.shx` alone
past the limit still gets the file-size error. An
incomplete read is an error, not a successful sample. In the web app, a GeoParquet or FlatGeobuf
file read in place by its web address isn't read whole: download it to load it. A tool given a
streamed layer with a selection uses the selected features read for the view.

Edits are refused, since the features are read again as the view moves: right-click the
layer in Layers and choose **Load All Features** (`layer.loadAll`) to load it into memory and
edit it. Projects save the layer's file path, not its features, and read the file again when they
open; a browser upload is kept in the project.

LiDAR (LAS/LAZ, including COPC) keeps at most 2 million points on the desktop or 500,000 in the
browser as a display sample, evenly spread across the points read. LAZ (including COPC) reads
only the first 400 million points on the desktop or 40 million in the browser; later points
are not read. The layer retains the file's original point count; zooming does not recover
points omitted from the sample. Whole-layer tools, exports and **Load All Features** refuse
clouds over 2 million points on the desktop or 500,000 in the browser. Use a smaller extract
to process all its points.

| File | Features | A view read |
| --- | --- | --- |
| GeoParquet, 0.1° grid (50 MB) | 1.6 million polygons | 183,000 in 0.15 s |
| FlatGeobuf, the same grid (335 MB) | 1.6 million polygons | 183,000 in 0.11 s |
| GeoPackage, the same grid (344 MB) | 1.6 million polygons | 183,000 in 0.18 s |
| GeoParquet, global grid (190 MB) | 6.5 million polygons | a sample of 136,000 in 0.27 s |

### Streamed view memory

Interaction windows share a retained-memory budget across all source layers in a map,
including hidden layers: 128 MiB on the desktop and 48 MiB in the browser. The budget
counts allocated row capacity, attribute strings, nested geometry buffers, projected
geometry, extent arrays and optional display geometry. Complex records can therefore
reduce the interaction sample even below the existing feature-count limit. Source ids,
attributes and file order are retained; the sample is marked as incomplete. An individual
feature that cannot fit produces a layer error instead of silently disappearing.

Projection is prepared with the window on the source worker. Optional thinned geometry
uses the remaining budget, up to 64 MiB per layer; when it cannot fit, drawing uses the
original projected geometry. Explicitly loaded layers retain their full source data and
limit only their optional display caches.

This is a budget for installed interaction caches, not a process-RSS or GPU-memory cap.
Provider decoding scratch, in-flight reads, shared snapshots and explicit full reads are
outside it. GeoPackage, FlatGeobuf and ArcGIS layers count each feature they keep against the
budget as they read, a curve by its segments. A window from another provider is trimmed after it
is read, which does not bound the provider's transient decoding allocations. Blocking map
exports retain their original row limits and reread instead of reusing a budget-reduced
interaction window. Full-source loading, analysis, editing, data exports and project
serialization continue to use the original source data and existing read limits.

## Rasters

<figure markdown="span">
  ![A shaded-relief elevation raster of the Sierra Nevada with the Style tab open](https://assets.rustgis.app/images/raster.webp)
  <figcaption>An elevation raster of the Sierra Nevada with shaded-relief symbology.</figcaption>
</figure>

Add a GeoTIFF or an ASCII grid with **Add Data**, by dropping it on the window, or in the web app
by picking it. Local ASCII grids can be up to 1 GiB; ASCII-grid uploads are limited to 256 MiB in the web app.
A TIFF or PNG without coordinates opens as a scan to place with **Georeference**; see
[Supported Data Formats](data-formats.md). An ASCII grid takes its coordinate system from a `.prj`
file next to it (as a Shapefile does), or from the `crs` parameter of `layer.addData`,
`layer.addDataBytes` or `layer.addUrl`. An explicit `crs` takes precedence over a `.prj` and is
kept when the project reopens. Without either, coordinates must fit longitude/latitude degrees
and are read as WGS 84 with a notice; coordinates outside those degrees are refused. ASCII-grid URLs can
omit a file extension: the header identifies the format. For example:

```bash
rustgis-cli run --cmd 'layer.addUrl={"url":"https://example.org/coverage","crs":"EPSG:2180"}'
```

Desktop file, upload and download reads use the background read queue and can be cancelled.
On the desktop, a GDAL `.aux.xml` file next to a raster (`dem.tif.aux.xml`
or `dem.aux.xml`) names its bands from their descriptions, gives the no-data value when the file
has none, and supplies the band statistics when only an overview of the raster is read. Its
category names (GDAL's `SetCategoryNames`, one per value) label the classes in the legend of a
Colormap or Unique Values layer; a value without a name shows the value itself. Without category
names, the name column of a raster attribute table in the sidecar labels them the same way (a table
of value ranges isn't read, and is said). The band
descriptions GDAL and rasterio write inside a GeoTIFF (its `GDAL_METADATA` tag) name its bands
too, a sidecar's taking precedence; a table's names don't replace class names the GeoTIFF itself
gives, or the sidecar's category names, and a table left unread that way is said.
A band's scale and offset (GDAL's `scale` and `offset` items in the GeoTIFF's metadata, or
`<Scale>` and `<Offset>` in its sidecar, which takes precedence) are applied as the raster is read:
each value becomes `stored × scale + offset`, in the units the file says it means (WaPOR's
evapotranspiration, stored in tenths of a millimetre, reads as millimetres), and the raster is
`Float32`. Cells holding the no-data value keep it, and a value scaling takes onto it, or past the
range of 32-bit floats, has no value and is said. A band whose values are classes or a colour
table's indexes, every band of a raster with an alpha band, and a scale of 0 or one that isn't a
number keep their stored values, and that is said. `"scaled": false` on Add Data and
`layer.addUrl` keeps the stored values. A raster read in place (a cloud-optimised GeoTIFF by its
address, a large tiled GeoTIFF on this computer) is scaled too: its overview, the map, identify,
spectral profiles and the tools that read its file all give the values in physical units, and a
window of one (`"bbox"`) is scaled as well. A raster from a web service (Add Service Layer: a
GeoTIFF answer or a WCS coverage) and a raster a geoprocessing tool, a GeoLibre tool or a plugin
makes are scaled in the same way; `"scaled": false` on `service.add` keeps a service's stored values.
On a raster layer already added, **Show Stored Values** and **Show Physical Units** (its menu, the
Source tab of its properties, or the `raster.scaled` command) read it again the other way, and Undo
switches back. The style's ranges, classes, mask and Z factor are not converted. Switching is refused
when the source, read again, gives no scale or offset or, for a file kept in the project, a different
one: an upload or zip member whose scale came from its sidecar, or a scaled window of a cloud-optimised GeoTIFF added with a `"bbox"`,
which the project keeps already scaled. It is refused too when the file no longer has the bands the
style draws, or the map can no longer show it (a local engineering drawing and a place on the globe
never share a map), and in the web app for a raster read from its address as the map draws (a tiled
file read in place, or one behind a sign-in or on S3), which can't be checked before it is replaced.
A GeoPackage coverage's scale and offset are always applied.
Since a sidecar overrides what the raster itself says, `raster.georeference`, `raster.project`,
`raster.rasterize` and `raster.mosaic` refuse a `path` with an old one beside it, even one holding
only statistics: move the `.aux.xml` file away or choose another name.
A dated series and a data cube's file, drawn as tile layers, keep their stored values and say so,
unless `"scaled": true` on Add Data or `layer.addUrl` asks for physical units: the map then draws
their values scaled, and their stretch and a `range` given with it are in those units. Tile layers
have no identify. The `map.setTiles` command switches one with `"scaled"`, putting its
fixed range in the new units. Without a `range` given, that is refused, saying why, when its bands
shown are scaled differently, its scale is negative, its dates are files of their own (each may
have its own scale) or its file's header isn't read yet; a `range` given with `"scaled"` is taken
as is. A layer on the stretch read from its file switches always. A project saved with one drawn
in physical units requires `raster-scaled`. Embeddings keep their stored values, since they are
dequantised from them. A raster in a project saved before RustGIS
applied scales (to a raster read in place, before it applied them to those) opens as it was, with
its stored values. A Zarr store's CF
`scale_factor` and `add_offset` are applied as it is read, as before, whatever `"scaled"` says.
On the desktop, Export Raster of a GeoTIFF on this computer that holds only an overview reads the
file again and writes its full raster. One too large to hold at once is read a block at a time into a
tiled GeoTIFF with overviews, in the file's own pixel type where that is 8- or 16-bit whole numbers
(else 32-bit floats). Where such a file has pixels with no value and no NoData value or alpha can
mark them, it is written as 32-bit floats, and the export says so. Reading a block at a time refuses
`"cog"`, any `"noData"`, a `"dataType"` other than the one it writes, and a file with a world file
beside it. Whatever the raster's size, Export Raster of such a GeoTIFF is refused when run on the
window's thread (a script step, the Assistant, an attached agent or the phone's Export). Exporting any other raster opened from an overview (a web
address's, another format's) writes that overview, with an
[`approximated.overview`](loss-codes.md#approximated.overview) notice. The results of adding and of
such an export (`layer.addData`, `share.exportRaster`) give the full size as `overviewOf`, so scripts
and the MCP server see it too. A GeoTIFF read in place that is added before its overview is in
(the desktop app, the browser) answers `"reading": true`, sized by its header when that is in, and
with `null` for its size and bands until then.
`raster.info` (Data › Raster Information) also says what is drawn and how the file is stored,
beside its earlier keys: `stretchSettings` (the stretch's parameters, such as a percent clip's `low`
and `high`, a standard deviation's `n` or a custom stretch's `min` and `max`, and `dra`);
`drawnBounds` (the `min` and `max` each drawn band is stretched between, as `"from": "layer"`; for
a histogram equalization, the range its lookup spans, the values between drawn by their rank rather
than evenly; with
DRA on they follow the pixels in view, known only as the map draws, so it says `"from": "view"` with
`"bands": null`, unless the stretch's bounds are fixed; a layer drawn by classes, a colour table or
relief has no bands); `extentInCrs` (the extent in the raster's own system, with its `unit`),
`cellSizeUnit` and `cellSizeText` (the cell size to 12 significant digits, such as `0.2 × 0.2 m`);
and `file` (`format`, `GeoTIFF` for a TIFF holding GeoTIFF keys and `TIFF` for one placed by a
world file; `compression`; and `overviews` with the number held `internal`, the images marked as
reduced-resolution, and an `external` `.ovr` beside the file, named with its levels when its header
reads and `"read": false`, as its pixels aren't used; a `note` says when a count may be off, as
past 64 images or at one that couldn't be read, or when the GeoTIFF keys couldn't be read). A GeoTIFF's compression and overviews are read from the header of a file on
this computer, and only for the app's own commands: for the Assistant, MCP and plugins, as for a web
address (its query left out) or a layer read in place, `file` gives the format alone with a `note`
saying why, as it does when the header can't be read. A computed layer's `file` is `null` until the
project is saved and opened again; after that it is held in the project as a GeoTIFF and reported
as one.
`share.exportRaster` writes an untiled GeoTIFF, in strips of rows, with an 8-bit grey band (a
hillshade, say) as bytes and another single band as 32-bit floats (so is an RGBA raster with a NaN
colour that isn't see-through); with `"cog": true` it writes a cloud-optimised one: 512-pixel
tiles, overviews (each half the size of the last, down to one tile), and every directory ahead of
the tiles, so a reader fetches the header once and then only the tiles it needs. A cloud-optimised
file makes that RGBA raster's NaN cell see-through instead. An integer raster's alpha written as
floats is scaled to 0–1 (1 is opaque), so each pixel keeps how see-through it was. In a GeoTIFF a
cell with no value stays without one; if a scaled alpha would equal the no-data value (a no-data
value of 1, say), the no-data cells are written as NaN and the tag is `nan`. A cloud-optimised file
writes the raster's own no-data value as its tag when the samples can hold it (a palette raster uses
an unused index; NaN for a float raster without one that has cells with no value), and with an alpha
band no tag, making those cells see-through. Both compress with Deflate after a predictor: the
floating-point one for decimal values, differences along the row for whole numbers, none for
classes. Overviews are averaged, except for a single band of classes (a palette raster's, a band
with class names, or a band written as 8- or 16-bit whole numbers with a few distinct values), whose
overviews take a pixel so that no class is invented; colour and grey-with-alpha files are always
averaged. A palette keeps its colour table, though not the table's transparency, which a TIFF colour
table can't hold (GDAL drops it too). Either file is classic TIFF when it would fit in 4 GiB even
uncompressed and BigTIFF when it might not.
Exported to a file, a cloud-optimised one is written tile by tile, never held whole in memory (the
browser builds it in memory to download it).
Which band a plain GeoTIFF holds is the command's `band` (the first by default); `"all"` writes
every band of a multiband raster that isn't a colour one (a browser download of it is held to the download room):

```
rustgis-cli run --data Reflectance.tif --cmd 'share.exportRaster={"layer":"Reflectance","path":"reflectance_all.tif","band":"all"}'
```

GeoTIFFs may be regular or cloud-optimised: grey, RGB(A), palette (coloured by the file's colour
table, as land cover such as the NLCD is) or multiband, of any pixel type, tiled or striped, and
compressed with Deflate, LZW, PackBits, JPEG, WebP, Zstandard or LERC (alone, or wrapped in Deflate or
Zstandard, as GDAL writes it; samples LERC marks invalid are no-data, and an alpha GDAL kept as
LERC's mask is put back). JPEG-compressed YCbCr images are shown
as RGB; other YCbCr and CMYK images aren't read. A rotated or skewed image is resampled (nearest pixel)
to a north-up grid as it is read, and a notice gives the grid's size and cell, and says when the cell had
to be coarser than the file's original full-resolution cells to stay within the sample limit,
including when an overview or every few pixels of the image were read. A GeoTIFF with no coordinate system whose
coordinates fit in degrees is read as WGS 84 with a notice, as is one whose own projection can't be read
(the notice says why); metres of a system that can't be read are refused. A GeoTIFF with a georeference but no
coordinate system, or only a local one in a unit other than metres (`LOCAL_CS`), is refused with what is wrong
and the two ways out (a local one in metres, or naming no unit, as an old scan georeferenced in a site grid
has, is read as a local engineering drawing in a map of its own: see
[Coordinate systems](coordinates.md#local-engineering-drawings)): give `"crs"` to `layer.addData` (or `layer.addDataBytes`), such as
`"crs": "EPSG:31255"`, and it is read in that system, with a notice, and kept with the layer when the project
reopens (a RustGIS older than this refuses such a project by name); or open it with `"as": "scan"` and place it
with **Georeference**. A `"crs"` given for a GeoTIFF that names its own usable system is set aside for the
file's, and a notice says which was used. The coordinate system is an EPSG code,
or the file's own projection described in its GeoKeys (Albers, Lambert conformal conic, transverse
Mercator, Mercator, Lambert azimuthal, stereographic, equirectangular, sinusoidal and others), which an
exported GeoTIFF keeps. A raster too large to hold in memory (more than 120 million samples, or
more on a computer with more memory, see Environments in the analysis guide; 32 million in the
web app) opens from its largest overview that fits; one without overviews opens as
an overview made as it is read, a strip or tile at a time (every second, fourth… pixel each way),
so reading it takes as long as decoding the whole file once. A cloud-optimised GeoTIFF added by its
web address is read in place instead, a tile at a time (see [Files on the
web](data-formats.md#files-on-the-web)).

For a remote GeoTIFF read in place (HTTP or S3), RustGIS keeps the strong ETag from the GET
response that reads the TIFF header, or Last-Modified when there is no strong ETag, and compares
it with later range responses.
If that validator changes or disappears, the read fails. Add the raster's web address again
with **Add Data**, then run the query again. If it was added through a saved S3 connection,
browse that same connection and add the object again. Cached headers share one revalidation at
most every five seconds, so repeated draws do not each make a request. Ordinary network failures
during a probe leave the cached snapshot available; a refused login does not. Data ranges still
check their own responses.
Decoded tiles belong to the header that read them, so a new header cannot reuse an old version's
tiles. Last-Modified can detect changes only at the server's timestamp resolution.
When neither validator is supplied, reading continues without a version consistency check.
In the browser, ETag is visible only if the server exposes it with
`Access-Control-Expose-Headers`; a hidden header is treated as absent. Use a versioned or
immutable object address when the server cannot expose a validator.

On the desktop, a large tiled GeoTIFF with usable overviews opens in place. The map draws tiles
from the part in view while the overview loads in the background. Cancel in the status bar stops
the overview read. The map can still draw source tiles within its cache budget. A raster turned
meanwhile (`raster.rotation`) isn't drawn from its tiles on a flat map: the map leaves it out, says
so, and draws it turned once the overview is ready (after Cancel, use **Reload Data**).

In the desktop and phone apps, `layer.addData` can return before the overview is ready, with
`"pending": true` and null `width` and `height`. This applies to every caller in those apps: the
Add Data dialog, the Assistant, MCP clients attached to the app and plugins. The command line,
Python and standalone MCP wait and return the completed size. Identify reports a pending
overview when it can locate the point in the raster. Run Identify again once the overview is
ready to get the full-resolution values. After Cancel or an overview read failure, use
**Reload Data** on a linked local raster—or add the remote address again for a remote COG—before
running Identify or a spectral query on that layer. Reloading a linked local raster waits for its
overview to finish before drawing the layer again.

Commands that make a raster from a GeoTIFF read in place require the layer's overview to be ready
before they reread the file as they run: wait for a pending overview to finish, or after Cancel or
an overview read failure reload a linked local raster (or add a remote COG address again) first.
**Clip** by an extent or by polygons reads only the part under them, at the file's full resolution
when that part fits, or writes it in full-resolution blocks to a tiled GeoTIFF in the results
folder when it doesn't. **Zonal Statistics** reads the full-resolution blocks under each zone.
For either command, a striped TIFF held at an overview uses that overview and reports its
resolution. **Indices**, **Raster Functions** (band math,
NDVI, remap, threshold, slope, aspect and hillshade, those over a cell's neighbours reading each
block with the cells around it), the **Function Editor** with those steps, and **Classification
Tools** (each class's mean summed from the rows of the file under the training polygons, as
from the whole raster) work a block of tiles at a time at the file's full resolution, as does
**Process**'s resample. Standalone **Band Math** can read several rasters this way and resamples
each additional layer onto the primary layer's full grid as needed. With cubic resampling, it
first scans the full bands of each tiled input it resamples to find their value ranges. Any
input held at an overview must be a linked local tiled TIFF for multi-raster Band Math. Band Math
also writes a linked result when its in-memory result exceeds the memory budget and file writes
are allowed. A result of up to 120 million pixels is normally held, as any other (a resample's,
120 million values of all its bands). Larger results are written to a tiled GeoTIFF in
the project's results folder beside it (`Survey.rgis.data` for `Survey.rgis`), or in RustGIS's
own folder for a project not saved yet, and the new layer reads it in place; a notice says where
it is. A resample's file holds its means as 32-bit floats, every band. A chain that remaps or
thresholds after a step over neighbours, or has a slope in percent before its last step, a
resample the computer can't give the memory for, one of more than 32 bands too large to hold,
and the other commands read the finest level of the file they can hold, and say which.

The web app opens a picked or dropped file of up to 256 MB whole. A larger GeoTIFF is read a part
at a time instead: its header, then only the tiles of the overview it opens from. A
cloud-optimised file opens however large it is, as long as those parts fit in 256 MB (a 436 MB
EnMAP hyperspectral scene reads about 20 MB, the 1.6 GB NLCD land cover about 14 MB).
The parts read are what a saved project keeps. A file that isn't cloud-optimised (in strips, or
without overviews) needs most of itself, and past 256 MB the web app says to open it in the
desktop app.

With a raster layer selected in Layers, the **Style** and **Data** tabs show its groups:

| Tab › Group | Controls |
| --- | --- |
| Style › Visibility Range, Effects | Scale range, transparency |
| Style › Rendering | **Symbology**: Stretch, RGB, Classify, Unique Values, Colormap, Shaded Relief; **Stretch Type**: None, Minimum Maximum, Custom Min/Max (your own bounds, one pair per colour channel on an RGB layer), Percent Clip, Standard Deviation, Histogram Equalize; **DRA** (stretch the pixels in view); **Resampling** (nearest or bilinear); **Band Combination** (natural colour, colour infrared, or any bands) |
| Style › Enhancement | Brightness, contrast, gamma; a tone **Curve** (in the Symbology pane) |
| Data | Raster information (size, bands, statistics, coordinate system) and Export Raster (GeoTIFF) |

Percent Clip takes 0 to 49 % at each end, Standard Deviation 0.1 to 10, brightness and contrast
−100 to 100, and gamma 0.1 to 10. A project, map, layer file or offline map holding one past its
range, as one edited by hand can, opens with it at the nearest end of the range. A notice for each
of these settings gives the layers, the value in the file and the one drawn (`changed.repaired`).
Past five layers it names the first five and counts the rest.

**Classify** draws one band in classes, worked out by the same methods as Graduated Colors, or
typed by hand with **Manual** (`raster.symbology` with `"method": "manual", "breaks": [5, 10, 15]`):
each number is a class's upper bound, the band's largest value closes the last class, and at most
32 classes are made. Fixed bounds keep the classes the same on two rasters, or on a raster and the
points it was interpolated from. The first manual class's legend row reads "≤ 5", as the band's
smallest value may lie on either side of its bound. Manual with no `breaks` keeps the layer's
current Classify breaks on the same band, and changing the mask keeps manual breaks as they are.
Moving a manual bound keeps the class labels and colours set by hand while there are as many
classes; with more or fewer, they are dropped and RustGIS says how many. Another colour scheme
replaces the colours set by hand, and that is said too.

Stretch and the elevation colours in Shaded Relief sample a colour ramp at each value's
position on the stretch without rounding that position to a 256-step grid. Continuous ramps
interpolate between their stops, so closely spaced stops remain distinct even over wide custom bounds.
Qualitative ramps still choose a single swatch without blending, but Stretch and Shaded Relief
may choose a different swatch near a boundary than older versions that rounded the position.
Classify keeps its explicit class breaks and swatch assignments.
The output colour channels are still 8-bit; brightness, contrast, gamma and the tone curve apply
after the ramp.

**Colours at fixed values** (`raster.symbology` `"stops": [[0, "#4E7A52"], [756, "#C9C7A0"], [2700, "#FAF8F2"]]`),
on a Stretch or a Shaded Relief, colour each cell by its own value, in the band's units, so 756 m
is the same colour on every elevation model and at every stretch. Give 2 to 64 stops as
`[value, "#RRGGBB"]`, the values ascending. Between two stops the colours mix; `"stepped": true`
holds each stop's colour up to the next one instead, as in a layer-tinted map. Below the first stop
and above the last, their own colours are drawn. The colour ramp, its inversion and the stretch stay
under the stops without colouring anything, and `"stops": null` goes back to them. Left out, the
layer's stops are kept, also from a Stretch to a Shaded Relief of the same band. A `"ramp"` given
without `"stops"`, `layer.ramp`, another band, tones, a grey relief and any other Symbology type
take them off, and that is said (`dropped.color-stops`). The Layers pane lists the stops' values,
and a layout's colorbar runs from the first to the last, each labelled with its value (stepped, a
box for each colour). The Symbology pane keeps a layer's stops and says it has them; they are set
by the command only. A relief preset saved with stops replaces the layer's, and that is said too. A
project with stops needs `raster-color-stops`: an older RustGIS refuses it rather than draw the ramp.

**Curve** (`raster.curve`) gives a raster layer a tone curve: points that map the tones it draws
(0 to 255) to new ones, so you can lift the darkest shadows without greying the lit slopes, or
steepen only the mid-tones. It acts on the layer's final colours, after its symbology (Shaded
Relief included) and brightness, contrast and gamma. The Symbology pane's **Curve** section shows
it over a histogram of the tones the layer draws before it (a Shaded Relief's histogram is worked
out from its sun alone, so it is close to the drawn one, not equal; with dynamic range adjustment
the map stretches the pixels in view, while the histogram reads the whole raster): drag a point to move it,
double-click to add one, right-click a point to remove it. **Channel** picks the composite (**All**,
every colour channel) or **Red**, **Green** or **Blue** alone; each channel's own curve applies
first, then the composite. **All** plots each colour's brightness (its luma), while **Red**,
**Green** and **Blue** plot the values their own curves take: a pure red shows at 76 under **All**,
though the composite curve takes its red at 255 and its green and blue at 0. **Reset** puts the channel back to a straight line, **Reset All** every
channel.

The points are joined by a monotone cubic (Fritsch and Carlson, 1980), so between two points the
curve never overshoots or turns a tone back; before the first point and past the last it keeps
their tones. A curve has 2 to 19 points, each input once: 19 is the most a Photoshop curves file holds for a
curve, so every curve saves.

```json
{"layer": "relief", "points": [[0, 30], [64, 70], [192, 200], [255, 255]], "channel": "all"}
```

**Open…** (`"path": "*.acv"`, or the file's contents as base64 `"data"` in the browser) reads a
Photoshop curves file: its composite, red, green and blue curves replace the layer's. The file
doesn't record the image's colour mode, so curves listed in order are read as composite, red, green
and blue whatever they were made for: a CMYK file's cyan, magenta and yellow curves are applied to
red, green and blue. A version 1 file whose header is a bitmap of channels sends each curve to the
channel its bit names. A `Crv ` extension after the curves names each curve's channel: each channel
it names takes its curve, and one it doesn't name keeps the curve before it. A file with other
bytes after its curves is refused. Curves with no channel here (past the fourth, or a slot past
blue) that change tones, and a curve the extension replaces with another for its channel, are
counted and said (`dropped.curve`). Save curves from an RGB image to
bring them here. On the desktop, a curves file dropped on the window, added with Add Data or given
on the command line opens the same way, as the selected raster layer's tone curve.
**Save…** (`raster.saveCurve`, `"path": "*.acv"`) writes the layer's curves as one, a channel
without a curve as the straight line, so the curve moves between RustGIS and an image editor.
Photoshop joins the points with its own spline, so between points the two can differ by a few
tones. A project that holds a curve needs a RustGIS that draws one: an older one refuses it.
A legend's class swatches (Classify, Unique Values, a colour table) show the colours the map draws,
after brightness, contrast, gamma and the curve; the Layers pane's ramp bar shows the ramp itself,
while a layout's colour bar shows the colours the map draws.

**See-through cells** of an image with an alpha band (RGBA, or grey and alpha) are left out of
its colour bands' statistics. These are the cells the map draws fully see-through: an alpha of no
value, or one under half a 256th of opaque. That is alpha 0 in an 8-bit image, 128 or less of
65535 in a 16-bit one, and under about 0.002 of 1 in a Float32 one. Leaving them out changes
Raster information's counts and ranges, and the stretches taken from them: Minimum Maximum,
Percent Clip, Standard Deviation, Histogram Equalize, a style mask's, and a cloud-optimised
GeoTIFF's own. So a value those cells hold, such as −3.4e38 in a Float32 image, doesn't set the
stretch, and an opaque black cell still counts. The alpha band's own statistics count every
alpha with a value, see-through ones included.
**Change Detection** gives no-data where either image is see-through.

When **Shaded Relief** is applied, or moved to another band, it posts a notice if the band's lowest
or highest value lies outside −500 to 9,000. The notice gives those two extremes, not each such
value. They come from the band's statistics, which leave out a no-data the file declares, so only
the values it doesn't declare are named. On a layer held as an overview of its file, such as a
large cloud-optimised GeoTIFF, they are the overview's unless the file stores its own, so a lone
cell of such a value may not show in them; Check DEM runs on the same cells and says when they are
an overview's. The values named may be real depths, as in a bathymetry such as GEBCO, which are
drawn as they are, or a no-data the file doesn't declare, such as −32768, which the relief draws as
cliffs. Check DEM (`checkDem`, see [Checking an elevation
model](analysis.md#checking-an-elevation-model)) finds where they are, and `raster.mask` hides
those that aren't terrain. A change of the relief's light, such as its azimuth or shadow, posts no
notice again. A Shaded Relief that arrives with a project, an imported map, a layer file or an
offline area's map posts the same notice, and one whose model is downloaded whole after it opens
(an S3 or login-protected address) posts it when the cells land. Several such layers that arrive
together, or whose cells land at the same moment, share one notice, which counts them and names the
first five with their values; downloads that finish at different moments each post their own.

In the Symbology pane each of a Shaded Relief's numeric lighting settings is a slider with its value
beside it, so you can see where the value sits between its ends: drag the slider, or type a value in
the box. The map redraws, and one Undo step is made, when you let go of the slider or leave the box.
Z factor and Generalise run on a logarithmic scale, so the small values take as much of the track as
the large ones. Balanced light and Coloured light are check boxes, and the Rock on steep slopes
limits keep their number boxes.

**Cast shadows**, on a Shaded Relief layer (`raster.symbology` `"shadow"`, 0 to 1), darkens the
slopes the terrain hides from the sun as well as those facing away from it: a valley behind a ridge
is in shadow, with a soft edge. Only the direct light is darkened: a slope in full shadow keeps the
relief's ambient light. 0, the default, draws the relief as before. The shadows are worked out once
for the layer's sun, band and Z factor, off the map's frame on the desktop: the map and the Layout
view draw without them for the moment that takes (under a second for a few million cells on a
multi-core computer, several seconds on one thread; a sun under about 5° traces much farther, some
seconds on a multi-core computer and twenty or so on one thread), then with them. An export
waits for them; what the window draws at once (Copy Map or Copy Layout to the clipboard, printing,
the presentation and report previews, an agent's snapshot) doesn't, and says the layers it drew
without them.
The strength is drawn, not worked out, so changing it is immediate. The browser works them out for
rasters of at most 500,000 cells, and a cloud-optimised GeoTIFF read in place has none unless its
whole image is held: either way the layer is drawn without them, and a notice says so. Terrain
outside the raster casts nothing on it, and a grid spanning 0 to 360° casts nothing across its
seam.

**Shadow softness**, on a Shaded Relief layer (`raster.symbology` `"shadowSoftness"`, 0.5 to 15
degrees), is how soft the edges of its cast shadows are: half the apparent size of the sun they are
traced with. A shadow's edge is the share of the sun's disc the terrain hides, so a wider disc
keeps a shadow sharp near what casts it and fades it farther away, as real shadows do; it isn't a
blur. 5, the default, draws the shadows as before; a small value gives a crisp shadow line, for a
large-scale map of a cliff, and a large one fades the shadows of a mountain range at a small scale.
Changing it works the shadows out again, as moving the sun does, and going back to a softness used
before draws at once. A value outside 0.5 to 15 is refused; `"shadowSoftness": null` goes back to
the default. It changes nothing while Cast shadows is 0.

**Sky visibility**, on a Shaded Relief layer (`raster.symbology` `"sky"`, 0 to 1), dims the
relief's ambient light where the terrain around a cell hides part of the sky: valley floors, pits
and the foot of a cliff get less of it than a plain or a ridge, whatever the sun. Each cell's sky is
the share of the half sphere above its horizon, looked for in 16 directions up to 100 cells away
(past 32 cells, in steps of a sixteenth of the distance, so a peak narrower than that far away can
be missed); 1 scales the ambient light by it, 0, the default, draws the relief as before, and the
direct light (and its cast shadows) is left as it is. It is worked out once for the layer's band,
Z factor and mask, not for the sun, so moving the sun doesn't work it out again: off the map's
frame on the desktop, about a second for two million cells on a multi-core computer, nine or so on
one thread. It is drawn, waited for by
exports, and said when it can't be drawn (in the browser over 500,000 cells, or a cloud-optimised
GeoTIFF read in place) as cast shadows are. Terrain outside the raster, or farther than 100 cells,
hides none of its sky.

**Fill light**, on a Shaded Relief layer (`raster.symbology` `"fill"`, 0 to 1), opens the slopes
turned away from the sun without lifting the rest of the map: a second, weaker light from the
opposite side (the sun's azimuth plus 180°), 55° up, adds `fill × max(0, L − sin 55°)` of the
colour to each cell, where `L` is how squarely the cell faces that light (the same slopes as the
hillshade). Flat ground gets exactly `sin 55°` of it and so gains nothing, nor does a slope turned
to the sun; the more a slope turns toward the fill, the more it gains, up to 0.18 of its colour
with a fill of 1. Nothing shadows it, and it is drawn at once (nothing to work out). 0, the
default, draws the relief as before, and it is saved with the project only when it isn't 0.

**Rock on steep slopes**, on a Shaded Relief layer (`raster.symbology`
`"rock": {"from": 25, "to": 40, "color": "#B2ACA4"}`), tints steep ground toward a rock colour,
so cliffs and scarps stand out from the gentle slopes of the same height. Below **From** degrees
of slope the ramp's colour is kept, above **To** the rock colour is used, and between them the two
are blended on a smooth step. The lights (hillshade, cast shadows, sky visibility and fill light)
then shade that colour as they shade the ramp. The slope is the ground's own, worked out from the
same 3 × 3 window as the hillshade but without the Z factor, so 35° means 35° whatever the
exaggeration (metres at the cell's latitude for a geographic raster). A 30 m DEM averages a cliff
with its foot, so its walls come out gentler than they are: 25° to 40° suits it, and a finer DEM
can start higher. Missing keys keep the current rock's (or those defaults), and `"rock": false`
removes it; it is off by default and saved with the project only when set.

**Rock hachures**, on a Shaded Relief layer (`raster.symbology`
`"rockHachures": {"from": 35, "spacing": 1.2, "length": 3, "width": 0.25, "color": "#4A4440"}`),
draw short strokes running downhill on rock and cliffs. Seeds sit on a jittered grid `spacing`
millimetres apart on the page (default 1.2), so their density stays the same at any scale, and each
stroke is followed down the gradient until it is `length` millimetres long (default 3) or the slope
falls below `from` degrees (the ground's own, without the Z factor; left out or `null`: the rock
colour's **To**, or else 40). `width` is in points (default 0.25) and `color` the strokes' colour.
Allowed: `from` 0 to 89, `spacing` 0.5 to 50, `length` 0.2 to 50, `width` 0.05 to 10. Missing keys
keep the current hachures' (or the defaults), and `false` removes them. The strokes are the same on
lit and shaded faces. They are drawn over the relief and under the layers above, as vectors in a PDF
or SVG (part of the layer's picture when it has a mask or a tone curve), and follow the smoothed
heights of a generalised relief. A raster read in place draws none, and web tiles refuse a layer
that has them. A layer tries at most 250,000 seeds in a drawing: past that the spacing is widened
by a whole factor, and said.

**Ambient** and **Balanced light**, on a Shaded Relief layer (`raster.symbology` `"ambient"`, 0 to
1, and `"balanced"`, true or false), set how the sun's light shades the colour. Each cell is drawn
at `ambient × sky + (1 − ambient) × h × direct` of its colour, where `h` is how squarely it faces
the sun (0 to 1), `sky` the share of the sky it sees (1 without sky visibility) and `direct` what
cast shadows leave of the sun (1 without them); the fill light is added to that. So `ambient` is the
share a slope turned fully from the sun keeps: lower draws deeper shadows. With the balanced light,
`h` is divided by its value on flat ground (`sin altitude`), and the sum is held to at most 1.3
before the fill light is added: flat ground that sees the whole sky is drawn in the ramp's own colour, the colour the legend
shows (with no coloured light; a coloured sun or shadow tints it), slopes turned to the sun brighten (each channel clamped to 255) and slopes turned away fall
toward `ambient`. A sun within about 0.1° of the horizon lights no flat ground, so there the
balanced light is drawn as the plain one, with its own ambient; below about 1° the picture changes
sharply with small changes of altitude, so keep the sun higher with the balanced light. A layout's colour bar shows the
colour of flat open ground, so with the balanced light it is the ramp itself; where sky visibility
hides part of the sky, the ground is drawn darker than the bar. Left unset, `ambient` is
0.25, as the relief was always drawn, or 0.5 with the balanced light, which keeps about the same
contrast; `"ambient": null` goes back to that default. A Z factor of 1.5 to 2 suits the balanced
light on 30 m data. Both are saved with the project only when set.

**Aerial perspective**, on a Shaded Relief layer (`raster.symbology` `"aerial"`, 0 to 1), draws
low ground with less contrast and hazed toward a light grey, as if seen through more air, so the
high ground stands out from the hills, as relief artists draw it. The haze lightens dark colours
and softens very light ones (above `#ECECEC`) slightly toward it. What is low follows the layer's
stretch, as the colour ramp does: with `t` a cell's height on the stretch (0 at its low end, 1 at
its high end) and
`k = aerial × (1 − t)^1.5`, the cell's light is pulled `0.7 k` of the way toward flat ground's,
and its colour, the fill light included, is mixed `0.45 k` of the way toward a light haze
(`#ECECEC`). So the plains get most of it, the middle heights keep most of their relief and the
summits none. 0, the default, draws the relief as before; 0.5 to 0.7 is a good start, and 1 washes
the plains out. Set the stretch to the map's own heights, or the low end may be a sea floor or a
pit. A layout's colour bar shows the haze but not the lowered contrast, which is the shading's. A
value outside 0 to 1 is refused; `"aerial": null` or 0 removes it. It is saved with the project
only when set.

**Terrain type**, on a Shaded Relief layer (`raster.symbology` `"terrain"`, -1 to 1), changes how
the sun lights gentle and steep slopes, so one setting suits a plain or a mountain range. Above 0,
gentle slopes are lit as if steeper and slopes steeper than 30° as if gentler: low hills and
shallow valleys show, while the mountains keep their tones. Below 0, steep ground is stressed and
gentle ground calmed. Slopes of 30° are lit the same at any setting, and the direction a slope
faces never changes. With `g` a cell's gradient (the tangent of its own slope, before the Z
factor) and `g₀ = tan 30°`, the sun lights it as if its gradient were `g₀ × (g / g₀)^p`, with
`p = 1 − 0.5 × terrain`; a slope is made at most 8 times steeper. Only the sun's light uses it:
cast shadows, sky visibility, the fill light and the rock tint keep the ground's own slope, and a
layout's colour bar, which shows flat ground, is the same at any setting. 0, the default, draws
the relief as before; about 0.6 is a good start for a plateau or a plain with low hills. A value
outside -1 to 1 is refused; `"terrain": null` or 0 removes it. It is saved with the project only
when set.

**Flat-area detail**, on a Shaded Relief layer (`raster.symbology` `"flats"`, an amount from 0 to
1), brings out the landforms of flat ground, which the light draws as one even tone: levees,
terraces, abandoned channels and shallow valleys on a plain or a plateau. Each cell is compared
with the mean height of the cells within **Flat-area size** cells around it (6 by default, 1 to
32): a cell standing above it is lit brighter, one sunk below it darker, by 40 levels of 255 for
each unit of height (a metre in a DEM in metres), at most 80, times the amount. Only ground
flatter than 4° changes, fading out as its own slope nears 4°, so hills and mountains keep their
light. A wider size picks out wider landforms: about 3 for small ones, 6 for a 90 m DEM's
plateau. It is best on a terrain model: on a surface model (Copernicus, SRTM), forest edges,
fields, roads and embankments are heights too and show up as relief. In a script, `"flats":
{"amount": 0.8, "size": 6}` sets it, an object's missing keys keep the current values (or 1
and 6), and `false`, `null` or an amount of 0 removes it; an amount outside 0 to 1 or a size that
isn't a whole number from 1 to 32 is refused. It is saved with the project only when set.

**Generalise**, on a Shaded Relief layer (`raster.symbology` `"generalize"`, in metres, 0 to
10 000), generalises the relief for a smaller scale without a filtered copy of the DEM: the light,
the fill light, rock, cast shadows and the sky are worked out from the heights smoothed with a
Gaussian of that size, so gullies fade and the valleys and ranges stay. The colour ramp keeps each
cell's own height, so hypsometric tints don't move. About two to four cells' worth suits a map at
1:100,000 of a 30 m DEM (60 to 120 m); 0, the default, lights every landform as before. The size is
on the ground, so it means the same at any cell size and zoom. A GeoTIFF read in place reads past
the view as far as the smoothing reaches; when that is more than can be read at the resolution the
view needs (a fine DEM at a large size), the view's edges are smoothed from fewer cells and that is
said, and an export refuses it: a smaller size or view draws it whole. A value outside 0 to 10 000
in a file written by hand is set to the nearest and said as it opens. In a script,
`"generalize": 90` sets it, and `null` or 0 removes it.

**Coloured light**, on a Shaded Relief layer (`raster.symbology` `"sunColor"` and `"shadowColor"`,
colours `#RRGGBB`), tints the light as the sun and the sky do: the sun's direct light by the sun
colour, and the ambient and fill light, which come from the sky, by the shadow colour. Hand-shaded relief
maps have long drawn lit slopes warm and shaded ones cool; the difference of temperature can make
the volume read more strongly than brightness alone.

Each colour is scaled to unit luminance (Rec. 709 weights on the sRGB values) before it is used, so
on a grey relief (no ramp or a grey ramp colour, and no rock or a grey rock colour; the default
rock, `#B2ACA4`, isn't grey) it changes the light's hue, not its brightness, before brightness,
contrast, gamma and a tone curve adjust the colour after the light. Any grey light colour, including
`#FFFFFF`, is white light and draws as none does, but is saved, so the project needs a RustGIS that
draws coloured light. The other settings (ambient, balanced light, aerial perspective) keep setting
how bright the relief is.

A saturated colour's factor for its own channel is well above 1 (blue's for `#0000FF` is about 14):
where a channel would be lit past white, the colour is brought back toward the grey of its own
luminance, not clipped alone, so it keeps its brightness. Where the light is brightest, a strongly
coloured sun washes out to white for the same reason: brightness is kept before hue. On a coloured
ramp each channel is lit by its own factor, so a light colour far from the ramp's (a blue sun on a
red ramp) does change its brightness. Before that pull toward grey, each channel is the ramp's
colour times *ambient × shadow + direct × sun + fill × shadow*.

The **Coloured light** check box in the Symbology pane turns it on with a sun of `#FFFBF3` and a
shadow of `#95A7BB`, the tones of a hand-finished relief map, and shows a colour for each. The
aerial haze and the rock setting are unchanged, but rock is blended into the colour before the
light, so the rock drawn is lit, and tinted, like the ground around it. A layout's colour bar draws
its colours through the same light, so it shows them tinted too: under the balanced light it is the
colour of flat ground, and under the plain light it is drawn in full light, so with a coloured sun
it can be brighter, and of a different hue, than flat ground on the map.

A colour left out of a `raster.symbology` call keeps its current value; `null` clears it to white,
which is also what a relief that never set one draws: today's pixels. `#FFFFFF` draws exactly as
`null` does. Black, which has no hue to scale, is refused (a colour with only some channels at 0,
such as `#000001`, is taken as given). A black or see-through colour a project file holds is drawn
and kept as white or opaque, said as it opens (`changed.repaired`). A project that sets one needs a
RustGIS that draws it.

**Relief presets**, at the top of a Shaded Relief layer's settings in the Symbology pane, light it
in one click with a saved set of its light: the sun's azimuth and altitude, Z factor, cast shadows
and their softness, sky visibility, fill light, ambient, balanced light, aerial perspective,
terrain type, flat-area detail, generalisation, texture shading, light adapted to the landforms,
coloured light (the sun and shadow colours), rock and rock hachures. A setting a preset
leaves out goes to its default, as does one set to `null` (an object's keys too). The colour ramp, band, stretch and
resampling of a Shaded Relief stay: they belong to the data and the map, the light to the terrain.
Colours at fixed values (`stops`) are saved with a preset when its relief has them, and applied with
it; a preset without them leaves the layer's own.
A layer drawn otherwise becomes a Shaded Relief with its colour ramp, or grey when it has none (an
RGB image, a colour table) or a qualitative one (Unique Values), and takes the stretch a new Shaded
Relief has (a stretch of none on more than bytes becomes the default one). **Apply…** offers the built-in presets and those you saved:

| Preset | For |
| --- | --- |
| Classic (`classic`) | Today's defaults: sun 315° / 45°, Z factor 1 |
| Alpine (`alpine`) | High ranges: a low sun, strong cast shadows, sky visibility, rock on steep slopes |
| Plain (`plain`) | Flat ground: Z factor 4, balanced light, terrain type 0.5, flat-area detail |
| Soft for print (`softPrint`) | Light, soft shadows and a high ambient |
| Rolling hills (humid tropics) (`rollingHills`) | Seas of convex hills between narrow valleys, as in south-eastern Brazil: a low sun (309° / 22°) with balanced light, Z factor 2, generalised over 60 m, sky, aerial perspective, flat-area detail |
| Coastal plain and escarpment (`coastalEscarpment`) | A flat coastal plain under a steep range, as the Serra do Mar: the same low sun, Z factor 1.3, a strong flat-area detail for the plain, fill light for the faces turned to the sea, rock on the walls |

The Rolling hills and Coastal plain and escarpment values come from tests on 30 m terrain models
of south-eastern Brazil, discussed on the proposal (#3150); the others are first choices, not yet
tuned on real DEMs. Your own may suit your DEMs better. Type a name and click **Save Preset** to keep the layer's light under it
(`raster.saveReliefPreset` `{"save": "My relief"}`); **Remove Preset** removes one (`{"remove": …}`).
Saved presets are kept with the app's preferences, not the project, so they serve every map; a
project keeps only the values applied, and a recorded task step keeps the preset's settings and
the layer's name, so it replays the same on another computer. A preset saved by a newer RustGIS,
with a setting this one doesn't know (nested in `flats` or `rock` too), is applied without it and
that is said; the preset keeps it. Its name is kept too: saving another under it is refused, and so
is a save past the 50 kept with those this version passes over, so none is lost. In a script,
`raster.reliefPreset` `{"preset": "alpine"}` applies one.

**Texture**, on a Shaded Relief layer (`raster.symbology` `"texture"`, 0 to 1), lights the relief
with its texture as one more light: the drainage network and the ridges between the valleys, at
every scale at once and with no light direction, as [Texture Shading](analysis.md#texture-shading) draws
them. The layer's texture is the tool's with its defaults (an exponent of 0.5, stretched between
the 0.5 and 99.5 percentiles of its cells). Its value `t` at each cell is 0 in the deepest valleys
and 1 on the highest ridges, and the sun's direct light is multiplied by `1 − texture × (1 − t)`,
as it is by the light its cast shadows leave: the ridges keep the sun, the valleys lose up to the strength of it, and the
ambient light is left as it is. It is of the cells' own heights, so the mask, the Z factor and
Generalise don't change it, and neither does the sun: moving the sun or changing the strength draws
at once. It is worked out once for the layer's band, off the map's frame on the desktop, and the
map and the Layout view draw without it for the moment that takes; an export waits for it, as for
cast shadows. While it is worked out it holds two working grids of 16 bytes for each cell of the
model and its margins (64 cells mirrored out on each side), then 9 bytes a cell; a model that
doesn't fit in the memory this computer can spare is drawn without it, and the map says so: clip
it to a smaller area first. It is drawn without it, said, in the browser for a raster of more than
500,000 cells, and for a cloud-optimised GeoTIFF read in place, whose overview alone is held.

A cell with no value has no texture of its own: the texture around it takes it at the model's mean
height, as level ground, so the texture beside a hole is that of level ground, and the hole gets
none. When the texture is turned on, moved to another band, or opened with a project, an imported
map, a layer file or an offline area's map, a notice says how many cells of the band have no value,
naming the layer (one notice for several layers, with the first five and their counts); a model
downloaded whole after it opens, from an S3 or login-protected address, says it as its cells
arrive. A value outside 0 to 1 is refused; in a file written by hand it is set to the nearest (past 1, 1;
below 0 or not a number, none) and said as it opens. In a script, `"texture": 0.6` sets it, and
`null` or 0 removes it; a saved step that sets it needs a RustGIS that draws it
(`shaded-relief-texture`). It is saved with the project only when set.

**Adapt light to landforms**, on a Shaded Relief layer (`raster.symbology` `"adapt"`, 0 to 45
degrees), turns the light locally so the major landforms are lit across, as manual relief artists of
the Swiss school do. A ridge or scarp running along the light is lit equally on both sides and
vanishes; with this setting the light turns toward its face, or its back, whichever is nearer the
sun's azimuth, by at most that many degrees, so one flank comes out lit and the other shaded. The
landforms are read from the heights generalised with a Gaussian of 8 cells, so small gullies barely
turn the light (a gully tens of cells wide still can). Each cell's landform axis is weighted by its generalised slope (fully from 10°, not at
all on flat ground) and the axes are smoothed with that weight, so gentle ground follows the slopes
around it; the turn is worked out from them, at most the setting where a landform runs along the
light, and smoothed over 4 cells, so the light changes gradually. On
a ridge exactly along the light either turn serves, and the light may turn either way. The method
follows Marston and Jenny (2015, *Improving the representation of major landforms in analytical
relief shading*). The fill light turns with the sun; cast shadows keep the sun's own azimuth. Up to
about 30° is a sensible limit (a rule of thumb, not measured): a large turn brings the light round
toward the south in places, which can make the relief harder to read. 0, the default, lights everything from one azimuth;
below about a third of a degree (the turn is held in steps of 45/127°), no cell turns. The turns are
worked out once for the layer's band, mask, azimuth and setting, off the map's frame on the desktop
(like cast shadows: drawn without them for the moment that takes, then with them; an export run
in the background waits, while one drawn on the interface's thread, such as a script's, is written
with one light and a warning that the turns were still to come: export it again once they have
landed); they hold about 6 times the band's memory while worked out (more for a raster a row or a
column wide) and a byte a cell after, and a DEM past the memory planned for them is drawn with one
light, which is said; a raster archive export refuses it then, as it does when cast shadows can't
be worked out, rather than write the archive without them. In the browser they are worked out for rasters of at most 500,000 cells. A
value outside 0 to 45 in a file written by hand is set to the nearest and said as it opens
(`changed.repaired`). In a script, `"adapt": 30` sets it, and `null` or 0 removes it.

**Z scaling**, on a Shaded Relief layer (`raster.symbology` `"zScaling": "adjusted"`), makes the sun's
and the fill light use a Z factor that grows as the map zooms out, so the relief doesn't flatten: the
Z factor plus the ground a drawn pixel covers, in metres, to the power `"zPower"` (0 to 2, default
0.664) times `"zPixelFactor"` (0 to 1000, default 0.024), as ArcGIS Pro's Hillshade "Adjusted" scaling
works. A pixel is never taken as less than one cell of the DEM. For a 30 m DEM that adds about 0.23 at
full resolution, 2.4 at 1 km a pixel and 11 at 10 km. The cast shadows and the sky keep the Z factor
as set, as their grids are worked out once over the whole raster. `"none"` or `null`, the default,
lights with the Z factor at every scale; `zPower` and `zPixelFactor` are refused without `"adjusted"`,
and a left-out number keeps the layer's. A relief preset keeps the setting, and a project that
sets it needs `shaded-relief-z-scaling`. In the Shaded Relief panel, **Adjust Z factor to the scale**
turns it on with the default power and pixel factor and off again, with the Z factor of the current
view beside it. The command sets other numbers, which turning it off forgets.

**Tones**, on a grey Shaded Relief layer (`raster.symbology` `"tones": {"shadow", "flat", "highlight"}`),
choose the three greys of the relief as colors: the **flat** tone is flat ground (default white), the
**shadow** tone is a slope turned from the sun (default the flat tone at a quarter of its light) and the
**highlight** tone is the sun's brightest light (default white). In the open, flat ground draws the flat tone at any
sun altitude, as the light on it is taken from the full sky; flat ground in a cast shadow, under a
texture or with flat-area detail (`flats`) is drawn off it, as those move its light. The tones are mixed in linear light and
given back as sRGB, so a black shadow and a white flat tone meet in the middle at the grey a camera would
record. Rock is blended into the toned color by its share, after the light, so a slope that is fully rock is the rock color whatever its shading (on a ramp, rock is tinted before the light), and haze and the layer's brightness, contrast
and gamma apply after, as they do to a grey relief. Tones make the relief grey, so they are refused beside
a `"ramp"`, a `"sunColor"` or a `"shadowColor"`, which color it too, naming the one to clear: give
`"tones": null` (or `false`) to go back to a ramp. A ramp or a light color given alone leaves the tones in place and
is refused as well, so give `"tones": null` with it for it to take over; `layer.ramp`, a color scheme, takes the tones off
itself, and so does another Symbology type. To put tones back on a relief with a light color, set `"sunColor": null` and
`"shadowColor": null` in the same request. A color is an opaque `#RRGGBB`, black included; a
color left out or `null` is its default, and a new object replaces the whole. Left out, the layer's tones
are kept. A relief preset keeps them, and applied to a layer with a color ramp, which a preset leaves as
it is, the tones are left out and that is said (`dropped.relief-color`). A file that sets tones beside a ramp or a light color is
repaired as it opens (the tones are taken off, said as `changed.repaired`). A color ramp or a light color given with `"tones": null` to a toned relief takes the tones off, `layer.ramp` and another Symbology type do so without it, and tones given to a relief with a ramp or colored light take them off; each is said as `dropped.relief-color`. A project that sets tones needs
`shaded-relief-tones`. In the Shaded Relief panel, **Tones** turns them on, with a color for the shadow, the flat ground and the highlight, and takes a color ramp or a colored light off when it does; unchecked, it takes the tones off.

With **Resampling** set to bilinear, a Shaded Relief layer's light (its hillshade, cast shadows,
sky visibility and fill light) and its rock tint are blended between the cells' centres, as its
values are, so a cell drawn over many pixels shades smoothly instead of in squares; nearest keeps
one light per cell, as before. A cell with no data, or masked, is left out of the blend, so it
doesn't darken the relief next to it.

**Masking**, at the foot of the Symbology pane (`raster.mask`), hides pixel values from view without
changing the data: values to draw as no data (a background of 0 or −9999 the file doesn't flag, QA
flags, land cover classes such as `0, 254, 255`), and values outside, or inside, a range. The
stretch, class breaks and legend then use only the values shown. **Clear mask** shows every value
again; the mask is saved with the project.

A single-band raster of continuous values (an elevation model, a temperature grid, an index such
as NDVI) is first drawn as a grey stretch, black to white (matplotlib's `gray`), clipping 0.5 % at each end. To draw such rasters
your own way, style one with the Stretch symbology, then click **Save as Default** under
**Resampling**: rasters added from then on, opened files and analysis results (a slope, an NDVI)
alike, take its color scheme, inversion, stretch type and
resampling (a Custom Min/Max stretch is in one raster's own units, so it can't be saved). **Reset
Default** goes back to the grey stretch. The app keeps the setting with its preferences, for every
project. New file layers that use default RGB take the stretch and resampling settings. With the
built-in stretch preference, an RGB-photometric UInt8 raster using bands 1, 2 and 3 displays its
stored values without percent clipping.
Palette and classified layers keep their default styles. Scripts use `raster.setDefaultStyle`, e.g.
`{"ramp": "Viridis", "invert": false, "stretch": "standardDeviation", "n": 2, "resampling": "bilinear"}`,
`{"fromLayer": true}` or `{"reset": true}`; with no parameters it returns the current setting.

Tiles of one dataset drawn as separate layers each stretch over their own values, which shows as
steps where they meet. `raster.stretch` with `{"like": "<layer>"}` gives a layer the value range
of another layer's stretch as fixed bounds, so the tiles match; `{"type": "custom", "min": …,
"max": …}` sets the bounds yourself.

Clicking a raster with the Explore tool shows its pixel values. On a raster of two bands or more,
the pop-up's **Spectral Profile** button charts every band at that pixel and opens the profile, where
more points are compared (see [Spectral Analysis](analysis.md)). A band's wavelength is read from the
GeoTIFF's GDAL metadata or its `.aux.xml` sidecar: GDAL's `CENTRAL_WAVELENGTH_UM` (its `IMAGERY`
domain), or a `wavelength` or `central_wavelength` item (as rasterio, STAC exports and ENVI files
through GDAL write them) in the unit a `wavelength_units` item gives. With no unit, a value under 100
is read as micrometres and any other as nanometres: imaging sensors see from about 0.3 to 15 µm, so
the two never meet. One that isn't a length from 1 nm to 1 m, or another length for a band that has
one, is said and left out. A GeoTIFF export writes the wavelengths of the bands it writes (one
band, or a raster's RGB) back as `CENTRAL_WAVELENGTH_UM`. Projects remember a raster's file
path relative to the project and reopen it; rasters added in the browser are stored inside the project.

### Zarr stores

**Home › Add › Add Data › Zarr…** (`layer.addZarr`) adds a variable of a [Zarr](https://zarr.dev) store
(format 2 or 3), the multidimensional arrays climate and Earth-observation data are kept in: give
the store's web address, or (on the desktop) its folder, and **Connect** lists its variables
(`raster.zarrInfo`). A variable's map is its latitude/longitude (or y/x) dimensions; its other
dimensions, such as time or pressure level, are picked a step at a time with a slider, labelled by
their coordinates (CF time units as dates, the `noleap` and `360_day` model calendars included).
A coordinate of whole years from 1000 to 9999 with no CF units (integers named `time` or `year`,
or marked `axis: "T"` or `standard_name: "time"`, with no units or units of years, as the
AlphaEarth mosaic's `2017…2025`) is a time axis too, each year on its 1 January, for the time
slider and a series at a point. Step counts in that range stored the same way (no units, named
`time`) would be read as years too: give such a coordinate CF units.
**Add to Map** adds that step as a raster layer named after the variable and step (`tas
2014-07-15`), and the dialog stays open to add others. Only the chunks the step needs are fetched,
a few at a time, in the background.

Stores are read in pure Rust, in the web app as well as on the desktop: Zarr 2 with consolidated
metadata (`.zmetadata`, as xarray writes) and Zarr 3 (`zarr.json`, sharded arrays too), chunks
compressed with blosc (LZ4, zlib or zstd, byte- or bit-shuffled), zlib, gzip, zstd or LZ4, of
integer or float values, in C or Fortran order. Zarr 2's numcodecs `shuffle` and
`fixedscaleoffset` filters are undone (the latter as numcodecs does, `stored / scale + offset`,
its stored type turned back into the array's float type, as NASA POWER's MERRA-2 stores use it;
whole-number arrays, whose fractions numcodecs cuts off, aren't read). Values are rounded to the
array's float type, the precision it states; one that would overflow it, or become 0, is an
error naming the array. Other filters
aren't read, and say so, naming the array. A sharded array's shards are fetched whole, except in a window (below) and in a series at a point (`zarr.series`), which reads each shard's index and then only the chunk holding the cell, by range.
`_FillValue`, `missing_value` and a Zarr 2 array's fill value are no data; a Zarr 3 array's fill
value isn't: chunks never written are left empty, but chunks missing from inside a shard show the
fill value. `scale_factor` and `add_offset` are applied. The coordinates must be evenly spaced (a curvilinear grid isn't read);
longitude/latitude grids of 0–360° are turned to -180–180°, and projected ones take their
coordinate system from the variable's grid mapping (`crs_wkt`, `spatial_ref`, an EPSG code) or
`"crs"`. A grid placed by the zarr-conventions `spatial:transform` (an affine transform with no
rotation, pixel- or node-registered) reads no coordinates, and the transform wins over coordinates
the store also holds. It is the variable's own, or that of the nearest group above it (up to 64
levels up) that gives one, taken with that group's `spatial:shape`, which must be the variable's map's. Its map
dimensions are those `spatial:dimensions` names. `proj:code`, `proj:wkt2` or `proj:epsg` give
the coordinate system. The first of these that gives one is used: the variable's own attributes
(its own `proj:` keys among them), then its grid mapping's, then the `proj:wkt2`, `proj:code` or
`proj:epsg` of the nearest group above it that sets any of them (only when the variable sets none:
a value that can't be read, on the variable or a group, isn't passed over for one further up), then a `spatial_ref` or `crs` array beside it. A variable opened by its own address doesn't see its
groups' attributes: open the store's address with `"variable"` instead.
A web store whose root lists no arrays (a Zarr 3 root `zarr.json` with no consolidated metadata,
or a Zarr 2 `.zgroup` with no `.zmetadata`) needs `"variable"`: its array, the groups above it,
the root's `spatial:dimensions` and the coordinates its dimensions name are then found by name
(`raster.zarrInfo` without one says so). The Add Data › Zarr dialog can't name a variable before
it connects yet: give it the address of one array.
Blosclz-compressed and transposed chunks and shards inside shards aren't read yet, and say so. A
blosc or LZ4 chunk whose header claims more bytes than its data can make, or whose blocks lie
outside it, is refused, naming the array. A store by web address must allow the browser to fetch it
(CORS) for the web app; Google Cloud's CMIP6 bucket does, ARCO-ERA5's doesn't (the desktop reads both).

```sh
rustgis-cli run --cmd 'layer.addZarr={"url":"https://storage.googleapis.com/gcp-public-data-arco-era5/ar/1959-2022-full_37-1h-0p25deg-chunk-1.zarr-v2","variable":"2m_temperature","index":{"time":539100}}'
```

**A window** of the map (`layer.addZarr` with `"cells": [first column, first row, end column, end
row]`, the ends not included, or `"bbox": [west, south, east, north]` in the grid's coordinates,
degrees for a longitude/latitude grid) reads only the chunks it touches, and only its part of the
coordinates (by byte range when they are stored uncompressed). In a sharded array it reads each
shard's index by range, then only the shard's chunks the window needs, one range each; a window
over more than 4,096 of the shards' chunks reads its shards whole instead. A box is placed by the variable's
coordinates, read whole, so it takes grids of up to 4,000,000 cells a side; a longer one takes
`"cells"`. A grid placed by its `spatial:transform` places a box by arithmetic, whatever its
size. A box reaching past the grid is read within it, and says so; one over a longitude grid's
edge (0°/360°, or ±180°) is refused: give a box on each side (one round the whole globe is the
whole grid); `raster.zarrInfo` with
`"bbox"` gives the cells a box covers (`window.cells`). A window is at least 2 × 2 cells (a box within one cell is widened to two, and says so). A window
is kept in the project as a GeoTIFF, as a web store's slice is, also from a folder; with
`"time": true` it follows the time slider instead, each step reading only the window, and the
project keeps the window's cells with the store. A grid whose axes aren't named or measured as
longitude, but whose store gives a geographic system, takes a box or a point written either way
round the globe too, as it is drawn.

**Follow the time slider** (desktop; `layer.addZarr` with `"time": true`) adds the variable as one
layer whose step is the time slider's. The slider turns on over the variable's dates when it is
off, and the layer shows the last of its steps in the slider's window, or nothing when none falls
in it. Moving or playing the slider reads that step's slice (only its chunks), keeping the last
eight read. A web store's next two steps are read ahead in the background. In the desktop app the
slider doesn't wait for a step not read yet: the layer shows the step before until the new one is
read, and a step that can't be read empties the layer and says why. Playing waits for each step to
be read before it moves on, so every step shows. Scripts, models, notebooks, AI agents, the command
line and **Export** wait for each step. The stretch is fixed at the first slice's range, so a
colour means the same value at every step, and **Export** writes an animation of it. An axis longer
than the slider's 20,000 steps (hourly ERA5) takes a period with `"start"` and `"end"`; given
neither (as the dialog adds it), the layer takes 20,000 steps from the one picked. In the desktop
app, Add Zarr reads the first step (or a folder's slice) on a thread of its own, with **Cancel**.
The project keeps such a layer by its store (a folder or a web address) and selection, not as a
slice, and reads the slider's step again when it opens.

```sh
rustgis-cli run --cmd 'layer.addZarr={"path":"air.zarr","variable":"t","time":true}' --cmd 'time.export={"path":"t.gif"}'
```

**View › Time Series** (desktop; `zarr.series`) reads a Zarr variable's values through time at a
point. Pick a Zarr layer, then **Pick a Point** on the map. A layer that follows the time slider
gives its period, a slice the whole axis, and `"start"`/`"end"` any other. Only the chunks holding
that point's cell are read. A store chunked one step at a time, such as ARCO-ERA5's map-oriented
copy, reads a chunk per step: about 4,000 steps at most, so a long axis needs a shorter period.
A sharded variable counts the chunks inside its shards the same way, since each one is its own
request; each shard read also takes one request for its index, which the cap doesn't count, so a
series with one step per shard makes about twice as many requests as it has steps.
The chart draws up to six points as lines and marks the time slider's step, and a click on it
takes the slider to that date. **Export CSV…** writes the date and value of each point.

```sh
rustgis-cli run --cmd 'zarr.series={"path":"air.zarr","variable":"t","lon":-55.7,"lat":-12.5}'
```

**Summarise over time** (in the Time Series pane; `zarr.reduce`) makes a raster of one statistic of
a Zarr variable's steps: **mean**, **min**, **max**, **sum**, **std** (the population standard
deviation), **count** of values, or **countAbove** a threshold (days above 30 °C, say). It reads a
layer's period by default, else the `"start"`/`"end"` given, and `"months"` keeps one season across
years (`[12, 1, 2]`). Slices are read one at a time and folded into running totals (12 to 20 bytes a
cell, for grids of up to 32 million cells), so memory depends on the grid, not on the period: at most
20,000 steps, with progress and **Cancel** in the app. A cell keeps no value when it had fewer values
than `"minValid"` (a share, 0 by default) of the steps read; with the default, **count** and
**countAbove** give 0 where a cell never had a value (land in an ocean variable, say), and a
`"minValid"` above 0 leaves such cells empty. The layer is named after what it holds (`tas mean 1991-01-01–2020-12-31`) and kept in the
project as a GeoTIFF.

```sh
rustgis-cli run --cmd 'zarr.reduce={"path":"air.zarr","variable":"t","stat":"mean","months":[12,1,2]}'
```

A single step (a layer that doesn't follow the slider) from a store in a folder is saved in the
project by its folder and slice (`2m_temperature[time=539100]`) and read again when the project
opens, as Add Data on the folder does (its first variable); a single step from a store by web
address is kept in the project as the slice read. `?zarr=<address>` in a web app link
opens the dialog on a store.

## Project items

RustGIS saves pieces of a project as files you can share and reuse:

| Item | Extension | Made with | Opened with |
| --- | --- | --- | --- |
| Map file (a map with its data) | `.rgismap` | Publish › Save As › Map File | Command Search (`map.import`), or drop it on the window |
| Layer file (a layer with its symbology) | `.rgislyr` | Publish › Save As › Layer File | Add Data |
| Layer file of a group (the group, its subgroups and their layers) | `.rgislyr` | Save Group File… in the group's menu in the Layers pane | Add Data, Add Layer File, or drop it on the window |
| Styles (saved symbology) | `.rgisstyle` | Style › Styles › New Style, then Publish › Save As › Style Items | Style › Styles › Add Style File |
| [Color ramps](cartography.md#custom-color-ramps) | `.rgisramp` (also reads QGIS `.xml`/`.qml`, GDAL color `.txt` and GMT `.cpt`) | Publish › Save As › Color Ramps, or by hand | Style › Styles › Add Color Ramp File |
| Project template (the setup without features) | `.rgistemplate` | Publish › Save As, or Command Search (`project.saveTemplate`) | Command Search (`project.fromTemplate`) |
| Project package (the project, with linked raster files embedded while they fit) | `.rgispkg` | Publish › Package › Project | Project › Open, or drop it on the window |
| Map package / mobile map package | `.rgismpk` | Publish › Package › Map or Mobile Map | Open the package as a project, or drop it on the window |
| Results package (geoprocessing history and outputs) | `.rgisgpk` | Publish › Package › Results | any zip tool |
| Task (guided command steps) | `.rgistask` | Analyze › Task, Publish › Save As › Task Item | Analyze › Task › Import Task |
| Bookmarks (as longitude, latitude and scale) | `.rgisbookmarks` | Home › Navigate › Bookmarks › Export Bookmarks | Home › Navigate › Bookmarks › Import Bookmarks |
| Layout | `.rgislayout` | Publish › Save Layout File | Home › New Layout › Import Layout |

A style file whose styles use something an older RustGIS would apply them without (picture or
SVG markers, classes kept in order or switched off, fill levels, label settings such as guide
lines, weights or stacking) says so in the file: an older release refuses it instead of applying
the styles without what they use. Other style files are written as before.

Packages are zip files. Project and map packages can newly embed a combined 512 MiB of linked
raster files on the desktop (128 MiB in the web app); a raster that doesn't fit stays linked.
Already embedded uploads are retained. Local streamed vector files, databases and web layers
stay linked to their sources. A mobile map package keeps visible layers and the hidden layers
that terrain, block diagrams, labels and masks depend on. Those layers stay hidden, but their
data may be included in the package. Where a block needs a unique layer name, the package keeps matching
layers together so a duplicate name stays ambiguous.
[Map themes](maps.md#map-themes) are left out of a mobile map package, with a notice.

For phones and tablets the package simplifies geometry. The vertices it keeps keep their heights and
measures. It reports what simplifying changes
or leaves alone (a latitude past a pole taken as the pole, a one-vertex line part left out,
a feature left as it was or too intricate to
simplify whole), as Simplify does. Styles can also be imported from the layers of a
layer file, map file or project. Data › Layer Templates adds empty layers with ready-made schemas
(places, routes, areas, observations…) to draw into. Add Folder connects a folder to the Browser,
which also lists the project's layouts, styles and tasks. A task's steps each run a command; New Task
From History turns the geoprocessing history into a task you can replay.

A layer file of a group is for a base shared by many maps (towns, roads, rivers, boundaries):
the layers are saved as a layer file saves one, features inside and local rasters embedded within
one budget for the whole file (a package's), and the layers left linked to files outside it are
named. Added, the groups come in nested as saved, with their visibility, transparency,
visibility ranges and folding, at the top of the map in one undo step; a name the map has gets
" copy", as when pasting. They are copies: later changes to the file don't reach the project.
Scripts use `layer.save` with `"group"` and `layer.addLayerFile` (`"group"` or `"to"` place it
elsewhere).

Saved projects, templates, map and layer files, and packages remove recognized credentials from
supported addresses and recognized executable parameters. The open project keeps its credentials. Removal
notices describe what a shared workflow or video will need again; an unchecked-content notice
means opaque content was kept and needs your review. Unrecognized credentials can remain in
addresses without a notice, so review addresses and preserved content before sharing.

RustGIS remembers up to 32 distinct saved snapshots for explicit project reopening, with at most
1 MiB of restoration data per snapshot and 8 MiB in total. A snapshot must match, and only its
recorded, unchanged fields can regain credentials. Larger restoration records are not remembered;
a notice says so. Imports, packages and peer exchanges do not use this memory. After eviction or
closing RustGIS, sign in again or add the protected sources with their credentials. Feature data
and user text remain data, so review them before sharing.

A layer added from a saved web-service connection records the connection's id (`"connection"`
in the `.rgis` file; never its login), including when you move a pasted token to that
connection as you add the layer. See
[Web-service logins](#web-service-logins) for what happens when it opens where that connection or
its login is missing.

### Complete streamed Shapefile rendering

The CPU renderer traverses a streamed Shapefile in source order instead of painting only
its interaction sample. Shapes and attributes arrive in chunks targeting 8 MiB of owned
feature storage; projection and display geometry are temporary copies of one chunk.
Whole-file imports, loading for editing and other providers retain their existing read APIs.
An indivisible row exceeding the chunk target is emitted alone, preserving its full geometry.
A zero budget reports an error.

Styles, definition queries, display filters and label classes use the same painter as an
in-memory layer. The renderer chooses geometry simplification from statistics over the whole
layer, accumulates point bins across chunks, applies transparency and blend once per layer,
and draws selection highlights after the whole layer. Labels share the existing global
priority, stable tie ordering, collision rules and 20,000-candidate placement limit.
Screen rendering and PNG/layout exports share this traversal. Live redraws of a streamed
Shapefile therefore also read the complete source; line/polygon layers currently make an
additional statistics pass. Interaction windows remain byte-budgeted, but they are not a
shortcut for this complete painter, so redraws can be I/O intensive on large files.

Native flat extrusions use a private disposable SQLite ordering workspace (2 MiB page-cache
target, memory mapping disabled, 4 GiB database ceiling), with a global shadow pass followed
by globally sorted solids. It is removed when rendering finishes. Failure or incomplete
traversal does not publish a partial successful frame. This workspace is not a reusable index.

This is not a fixed bound on total renderer memory: raster targets, label candidates and the
existing combined polygon-mask path have separate costs. Upright perspective point markers
and polygon extrusions retain the complete upstream depth renderer through an isolated
full-source snapshot. Upright points require a known source total of at most 50,000 rows;
larger or unknown totals use complete ground-marker traversal, independent of the current
interaction-window size. Plain fills, lines and mask sources continue complete chunk traversal
per band, including terrain bands; they do not consume that snapshot's feature budget.
Retained complete-source feature storage across the snapshot has a separate budget (512 MiB natively, 192 MiB in the browser).
Exceeding it fails the whole frame with a source diagnostic, without sampling or truncating
features; raster targets, derived geometry caches and decoding scratch are outside that budget. Flat line/polygon rendering
makes a statistics pass before painting and currently reads the entire source, so it trades
additional I/O for complete rendering and predictable chunk storage. Geometry preprocessing
and GPU preparation are separate optimizations.
