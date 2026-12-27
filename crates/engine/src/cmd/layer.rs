//! Home › Add (Add Data), Layers pane actions, and the Feature Layer / Labeling / Data tabs.

use std::path::Path;

use rustgis_data::{Dataset, GeometryType, photo};
use rustgis_geom::Extent;
use rustgis_map::symbology::{ClassRef, ClassStyle, LABEL_SIZE, MAX_LABEL, MAX_MARKER_SIZE, MAX_STROKES, MIN_MARKER_SIZE};
use rustgis_map::{
    ClassMethod, Glyph, HiddenFills, LineCap, LineJoin, LineMark, LineMarkers, LineStroke, Marker, NoFill, Picture, Placements, Ramp,
    Renderer, Rgba,
};
use serde_json::{Value, json};

use super::{b, f, field_param, need_feature_layer, need_feature_layer_or_table, need_layer, ps, uint};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

/// The most characters a layer's name has (`layer.rename`, once trimmed): a longer one is refused,
/// not cut. The Layer Properties pane's name box takes no more.
pub const MAX_LAYER_NAME: usize = 200;

fn prepare_load_all(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let layer = s.map().layer(s.layer_id(p)?).ok_or("no such layer")?;
    Ok(super::reads::Preparation { work: load_all_ahead(s, p), source: layer.source.clone(), ..Default::default() })
}

/// Registers layer commands shared by the UI, CLI and command search.
pub fn commands() -> Vec<C> {
    vec![
        C::new("layer.addData", "Add Data", "Home › Add", add_data).inputs(add_data_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .read_ahead("Add Data", false, add_data_prepare)
            .params(r#"{"path": "string; an Arc/Info binary grid (a folder holding hdr.adf, or that hdr.adf; integer cells, no CCITT blocks, read as WGS 84 longitude/latitude) is a raster layer; a File Geodatabase (a .gdb folder; not in the browser) added whole puts the layers of each feature dataset in a group of its name, and leaves out its network datasets' internal tables; an ArcGIS package (.ppkx, .mpkx, .lpkx, .mpk, .lpk; not in the browser) is unpacked to the packages folder (RustGIS/Packages among the documents, or RUSTGIS_PACKAGES_DIR), or the folder an earlier open unpacked it to is reused, and the data in its commondata/ and its newest version folder (p30, v107) is added, what isn't data said; in the desktop and phone apps a large tiled GeoTIFF on this computer can answer before its overview is read, with \"pending\": true and null width and height, while the map draws its tiles (the command line and Python wait for it)", "name"?: "string; for a PDF opened as its layers, or a CityJSON or CityGML model added by itself that gives several layers, the group's (its layers keep their names; in a zip it goes to the first layer)", "layer"?: "GeoPackage, GDAL, DuckDB or DXF layer, or a PDF's page number (the first when left out or blank); for a GeoParquet of several geometry columns, one of them, as info.fileLayers lists them (the main one when left out), read as a layer named after the file and the column, its other geometry columns left out as for the main one; for an ArcGIS package, a dataset by its path inside it (p30/chile.gdb) or one of its layers (p30/chile.gdb/roads), as info.fileLayers lists them (every dataset when left out); for a zip, a name ending in .tif or .tiff is a GeoTIFF member of it, by its path (read whole, its .aux.xml applied)", "layers"?: "[strings]: several layers by those names (as \"layer\" takes them), added in one request, so one Undo step takes them all away; one that isn't found or fails is said and the others are added; not together with \"layer\". Not in the browser, which takes one \"layer\" at a time. For a GeoPackage, File Geodatabase, DuckDB database, GeoParquet of several geometry columns or file GDAL reads, and for datasets or layers of an ArcGIS package, which is looked through once, the datasets named sized together (each file once, as every dataset of a package is; one dataset named by itself isn't)", "pdfLayers"?: "bool: a PDF page with layers (optional content groups) as a group of them, one raster each, true by default; false opens the page as one picture", "paperSpace"?: "bool: a DXF's layout entities too", "blocks"?: "bool: a DXF's block (图块) contents, true by default", "stream"?: "bool: true links the file instead of copying it (read in place, a view at a time; the project keeps its path, not its features), false copies it into the project; left out, decided by its size or feature count", "as"?: "scan" (a TIFF, PNG, JPEG or PDF page, even a photo with a GPS position, a GeoTIFF (whatever its GeoTIFF tags say, one whose system can't be placed too) or a GeoPDF, as a picture with no coordinates; a JPEG with no GPS position and no world file opens as a scan with no coordinates), "crs"?: "EPSG:… (or WKT, or ENGINEERING for a local engineering drawing in metres, which goes in a map of its own) for Shapefile coordinates (overrides .prj), an ESRI ASCII grid (.asc: overrides its .prj, said when that names another system; kept when the project reopens), LAS or LAZ coordinates (overrides the file's CRS; for a virtual point cloud (.vpc) of LAS or LAZ tiles, every tile's), a CSV, a DXF (which never says), a CityJSON or CityGML model (it replaces the system a model file names; in a zip, it is used for a model naming none RustGIS knows), a GeoTIFF (.tif, also uploaded) that names no coordinate system or only a local one (LOCAL_CS) that can't be placed (read in it, said; a file naming its own usable system keeps it, and the one given is said set aside; kept when the project reopens; not with \"as\": \"scan\"), a GeoParquet (its coordinates read in it whatever the file declares, a system the file declares that differs said set aside; kept when the project reopens), or a GDAL or DuckDB file that doesn't say (GDAL takes an authority code such as EPSG:2263 or the exact names WGS84, WGS72, NAD27, NAD83, not WKT or a file)", "encoding"?: "dBASE text code page name or number (such as Shift_JIS or 932), overriding .cpg and the DBF language driver, for Shapefiles and .dbf tables, including in ZIP", "x"?: "CSV or workbook x/longitude column (in a zip, for each CSV and workbook member that has it)", "y"?: "CSV or workbook y/latitude column (as x)", "wkt"?: "CSV or workbook WKT geometry column (as x)", "delimiter"?: ","|";"|"\\t"|"|", "fields"?: "[column names]: of a Parquet file with no geometry column (a standalone table), read only these, in this order (the others are never decoded)", "columns"?: "[paths]: of a GeoParquet, nested columns read as fields too, kept with the layer: a struct's field by its dotted path (names.primary), and a list, map or struct by its path (address_levels) as one Text field holding the value's JSON text; a path the file hasn't, or a column that can't be read, is said", "qgisStyle"?: "bool: a QGIS style (.qml) of the file's base name beside it (roads.qml beside roads.shp) is applied to the layers it adds, as QGIS applies it, true by default; false leaves it unapplied; in the browser, where a picked file has no folder to look in, a .qml picked with the file is given to layer.addDataBytes or addDataText as qgisStyleText", "scaled"?: "bool: a raster's bands with a scale and offset (in its GDAL metadata or a .aux.xml sidecar) have them applied, so its values are in the units the file says they mean (Float32), true by default; false keeps the values as stored. A raster read in place is scaled too (its overview, the map, identify and tools). A dated series and a data cube's file (tile layers) keep their stored values unless given true (their range then in physical units, map.setTiles switching them), and say so; embeddings keep theirs", "undef"?: "bool: a GrADS descriptor's (.ctl) cells equal to its UNDEF are no data, true by default; false keeps them as values, the grid then having no no-data value, and the notice counting them says they are kept. The layer keeps the choice when any cell was UNDEF, so a saved project reads them so again. Said ignored for any other file", "ctl"?: "a GrADS descriptor's text (what a .ctl file holds, at most 1 MiB) for a data file published without one (.bin, .dat, .grd…): the file is read with it whole at its first variable, level and time, its DSET line and OPTIONS template set aside (said), \"undef\" applying as to a .ctl, and kept in the project as a GeoTIFF (the file and the text aren't kept); null is the same as left out; refused for a .ctl, a file of another format RustGIS reads (GDAL's rasters too; .dat and .grd are read with it), or with any of \"as\", \"bbox\", \"bytes\", \"cog\", \"cube\", \"dates\", \"service\", \"allPages\", \"coverage\", \"layers\" or \"stream\" given (and not false); \"x\", \"y\", \"wkt\", \"delimiter\", \"where\", \"cellSize\", \"paperSpace\", \"blocks\", \"pdfLayers\", \"start\", \"end\", \"unit\", \"interval\", \"format\", \"bounds\" and \"coverageCrs\" given are said ignored, as are \"layer\", \"crs\" and \"scaled\""}"#),
        C::new("layer.addPhotos", "Add Photos", "Home › Add", add_photos).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .read_ahead("Add Photos", true, prepare_add_photos)
            .params(
            r#"{"paths"?: [JPEG photo files], "folder"?: "a folder of photos (every JPEG in it)", "name"?: "the layer (default Photos; photos join it when it exists)"}"#,
        ),
        C::new("info.fileLayers", "List Layers in File", "Home › Add › Add Data", file_layers).inputs(file_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .scoped_read(crate::ScopedRead::Package)
            .read_ahead("List Layers in File", true, file_layers_prepare)
            .view()
            .params(r#"{"path": "string; for a File Geodatabase (not in the browser), the answer's items lists its feature datasets, classes, tables, network datasets and topologies as its item definitions have them, each {name, kind, dataset, path} (a feature dataset, a network dataset and a topology aren't layers to add); an ArcGIS package is unpacked (as layer.addData) and its datasets listed by their paths inside it, a file holding several layers by each of them (p30/chile.gdb/roads), with the folder it was unpacked to; for a GeoParquet (not in the browser), the answer's columns lists the nested columns it doesn't read unless asked, each {path, kind}: lists, maps and structs, and a struct's own columns (kind list, map, struct or value), which layer.addData's columns takes", "crs"?: "EPSG:… (or ENGINEERING for a model in local metres) for a CityJSON model (.city.json, a .json, or in a zip) or a CityGML model (.gml, .xml, or in a zip): it replaces the system a model file names; in a zip, it is used for a model naming none RustGIS knows (as layer.addData)", "link"?: "bool: for a file Add Data can link instead of copying (GeoPackage, GeoParquet, FlatGeobuf, Shapefile, .geojson; desktop), also say how it would take it, as link: linked (what it does without stream; for a .geojson, by its size alone, so Add Data sends the answer, as layer.addData unasked also looks at its count) and copy (whether it can be read whole); it opens the tables, up to the first read in place, so only when asked"}"#),
        C::new("info.fileColumns", "List Columns in File", "Home › Add › Add Data › Delimited Text", file_columns).inputs(file_columns_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view().params(
            r#"{"path": "a delimited text file (CSV, TSV, TXT, DAT, or gzip-compressed text) or a spreadsheet", "delimiter"?: ","|";"|"\\t"|"|", "layer"?: "a spreadsheet's sheet (the first by default)", "crs"?: "EPSG:… (or WKT), as layer.addData: a projected system keeps the columns found by name"}"#,
        ),
        C::new("layer.addSql", "Add Data From SQL", "Home › Add", add_sql)
            .roles(&[
                crate::roles::ParamRole { key: "sql", role: crate::roles::Role::Sql },
                crate::roles::ParamRole { key: "query", role: crate::roles::Role::Sql },
            ])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files).with(crate::policy::Effect::Network))
            .on_a_copy(OnACopy::Yes)
            .read_ahead("Add Data From SQL", false, prepare_add_sql)
            .params(
                r#"{"sql": "one DuckDB SELECT; DuckDB Spatial's ST_ functions, read_parquet('…'), web addresses", "name"?: string, "database"?: "a .duckdb file or a PostgreSQL connection (postgres:host=… dbname=…) whose tables the query names", "password"?: "the connection's, kept for this session only", "crs"?: "EPSG:… of a geometry that doesn't say", "stream"?: bool, "ran"?: "a result the app ran (the SQL pane)"}"#,
            ),
        C::new("layer.addDatabase", "Add Data From Database", "Home › Add › Add Data", add_database).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .read_ahead("Add Data From Database", true, add_database_ahead)
            .params(
            r#"{"database": "postgres:host=… dbname=… user=… (or a postgresql:// address; PostGIS tables are read live), a mysql://user@host:port/database address (MySQL or MariaDB, read live; mariadb:// too), an mssql://user@host:1433/database address (SQL Server or Azure SQL, read live; ?encrypt=strict|false, ?trust-server-certificate=true for a self-signed certificate, ?instance=NAME; on Windows DOMAIN\\user or no user signs in with Windows), or a .duckdb file", "password"?: "kept for this session only, never saved", "layer"?: "a table, as table or schema.table (table:column for one of several geometry columns; default: every table with a geometry column). On a SQL Server enterprise geodatabase, a feature class by name, alias-less short name, schema.table or Pro's db.schema.table, and a registered non-spatial table becomes a standalone table; without layer every class is added and registered tables are not", "crs"?: "EPSG:… of a geometry that doesn't say", "name"?: string, "stream"?: bool}"#,
        ),
        C::new("info.databaseTables", "List Database Tables", "Home › Add › Add Data › Database", database_tables).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"database": "as layer.addDatabase", "password"?: string} → {count, layers: [labels of the tables with a geometry column], and for an Esri enterprise geodatabase on SQL Server: tables: [labels of its registered tables without one], items: [{label, item: "featureClass"|"table"|"other", schema, name, column?, kind?, dataset, alias, versioning: "none"|"traditional"|"branch", display, geometry?: "points"|"lines"|"polygons"|null (a featureClass's; other items have none)}], geodatabase: {owner, release, note? (when its catalog or its list of spatial columns was cut short)}}"#),
        C::new("layer.defineProjection", "Define Projection", "Layers", define_projection).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?: name|id, "crs": "EPSG:… or WKT, or ENGINEERING for a local engineering drawing in metres; reinterpret native coordinates, without rewriting the source file"}"#),
        C::new("layer.loadAll", "Load All Features", "Layers", load_all).inputs(super::whole::read_inputs).roles(&[]).effects(crate::policy::Effects::NONE).when(need_streamed)
            .read_ahead("Load All Features", false, prepare_load_all)
            .params(r#"{"layer"?: name|id}"#),
        C::new("layer.addUrl", "Add Data From URL", "Home › Add › Add Data", add_url).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network)).params(
            r#"{"url": "https://…/data.geojson|.csv|.parquet|.fgb|.gpkg|.las|.laz|.zip|.dbf|.shp (its .dbf fetched beside it, and its .shx, .prj and .cpg when there)|.kml|.kmz|.gpx|.tif|.asc (ESRI ASCII grid: crs supplies its coordinate system)|.grb|.grib|.grb2|.grib2 (GRIB)|.ctl (GrADS descriptor: the data file its DSET ^name names fetched beside it, whole, or with \"bbox\" in degrees only its rows that hold the box, by range; the first variable, level and time are read)|.jp2 (JPEG 2000: desktop, through GDAL) (the format from the address, else the contents) | a .pmtiles archive", "bytes"?: "[first, last]: only these octets of a GRIB file (counted from 0, both included, as HTTP's Range and curl -r write them; at most 64 MiB), read as the file (desktop and command line): a record found in its wgrib inventory; with bbox (desktop and command line), only the headers (a bitmap with them) and the rows of the box are downloaded from a record of simple packing, and any other record is downloaded whole and cut to the box, with a notice", "format"?: "grib: with bytes, the address is a GRIB file whatever its name says", "name"?: text, "layer"?: "one layer of a zip, KML or GPX; for a zip, a name ending in .tif or .tiff is a GeoTIFF member of it, by its path (the member read whole, its .aux.xml applied; with \"bbox\", a window of one stored uncompressed, its tiles read by range); of a zip whose server answers byte ranges, only the members the layer comes from are fetched, and in other cases (among them a server without ranges) the archive is downloaded whole", "zoom"?: "bool: true frames everything added; false keeps the view, even on an empty map; omitted, the first content on an empty map is framed (a GeoParquet, FlatGeobuf or cloud-optimised GeoTIFF read in place likewise; a PMTiles or MBTiles archive ignores zoom and is framed on its bounds unless it covers the whole world)", "x"?, "y"?, "wkt"?, "crs"?, "encoding"?, "delimiter"?, "paperSpace"?, "blocks"?, "stream"?, "as"?: "scan" (a TIFF, PNG, JPEG or PDF as a picture with no coordinates; without it a JPEG address with a GPS position is read as a photo), "pdfLayers"?, "fields"? (as layer.addData), "columns"? (as layer.addData: a GeoParquet, read in place or whole; with bbox on a GeoParquet, read as fields of the features in the box), "whole"?: "bool: download a cloud-optimised GeoTIFF whole (as a raster layer) instead of reading it in place, and a zip whole instead of only the members its layer comes from (an address without a file name is read in place when its first bytes are a cloud-optimised GeoTIFF)", "cog"?: "bool: the address is a cloud-optimised GeoTIFF whatever its name says (the app's probe found it so)", "bbox"?: "[min x, min y, max x, max y] for a FlatGeobuf or GeoParquet address, in the file's coordinate system (for a GeoParquet given \"crs\", in that one, whatever the file declares): an ordinary vector layer with whole features whose bounds meet the box, read by range through the file's spatial index or bbox covering, else downloaded whole within a size cap and cut to the box; otherwise [west, south, east, north] in degrees | 'view': a cloud-optimised GeoTIFF's window as a raster layer (or of a GeoTIFF stored uncompressed in a zip, named by \"layer\") (in the web app read off the page's frame and answered pending, as a download), read by range at full resolution, in the file's coordinate system, with its colour table and class names; at most 64 million values (all bands); with bytes, the cells of a GRIB record the box touches, also across the antimeridian (west greater than east)", "where"?: sql (with a vector bbox: definition query applied before the feature limit), "cellSize"?: "with bbox: the coarsest overview whose cells are at most this size is read (the file's units; metres for longitude/latitude, a degree taken as 111.32 km); a GeoTIFF in strips, its overviews in strips too when it has some, then takes one strip and column in as many as that size holds on that level", "cube"?: "bool: a data cube's file: a tile layer that follows the time slider (stac.addCube adds them), kept one when the project opens again", "start"?, "end"?, "unit"?, "interval"?, "dates"?: "a GeoTIFF address with date placeholders ({date:YYYY}, {YYYY}{MM}{DD}), one file per date: the dates it spans and steps through (as time.set), turning the time slider on", "connection"?: "the id of the saved web-service connection it comes from (as service.add)", "allPages"?: "bool: a web service's features (an ArcGIS query, WFS GetFeature, OGC API Features items): read every page, up to the limit, as service.add reads them, known by the address as its layers are, and an ArcGIS layer drawn as its description says; without it the first answer only is added, and a cut one is said", "service"?: "bool: the older name of allPages", "bounds"?: "with service: [west, south, east, north], the layer's longitude/latitude bounds its axes are checked against", "from"?: "the web document address that named url (internal: enforces public-address reach)", "fromDocument"?: bool, "anonymous"?: bool (internal: a plugin-origin download must never adopt a saved login), "coverage"?: bool (a WCS coverage's GetCoverage address, service.coverage's: a GeoTIFF, else the service's error; one that doesn't say its system is read in the one the address asks for), "coverageCrs"?: "EPSG:<code> (with coverage: the system it was asked in, service.coverage's coverageCrs, when the address doesn't say it)", "request"?: "number (internal: the download a plugin command left to the app, #1202)", "scaled"?: "bool (as layer.addData; with bbox, the window's values)", "undef"?: "bool (as layer.addData; with false, the GeoTIFF the project keeps of a .ctl's grid with UNDEF cells has no no-data value)", "ctl"?: "a GrADS descriptor's text (as layer.addData) for a data file's address (.bin…), downloaded whole and read with it; refused for a .ctl address or another format's, and with the same parameters as there (\"as\", \"bbox\", \"bytes\", \"cog\", \"cube\", \"dates\", \"service\", \"allPages\", \"coverage\", \"layers\", \"stream\")"}"#,
        ),
        C::new("layer.addDownload", "Add Downloaded Data", "Home › Add", add_download).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files))
            .params(r#"{"id": a download the app finished (Home › Add › Add Data › From URL), "url": its address, "name"?: text, "layer"?: "as layer.addUrl", "zoom"?: bool, "x"?, "y"?, "wkt"?, "crs"?, "encoding"?, "delimiter"?, "paperSpace"?, "blocks"?, "stream"?, "as"?, "pdfLayers"?, "fields"? (as layer.addData), "columns"? (as layer.addData; kept for a vector area the app has read), "service"?: bool (a service's features: their axes (when they came as GeoJSON) and paging are checked, and the address is kept as the layer's source), "bounds"?: [west, south, east, north] (with service: the layer's longitude/latitude bounds from its capabilities, which its axes are checked against; without bounds they are left as they come; ignored without service), "coverage"?: bool (a WCS coverage: a GeoTIFF, else the service's error, and its request kept as the layer's source), "coverageCrs"?: "EPSG:<code>" (internal, with coverage: the system service.coverage's request asks it in (its coverageCrs), for an answer that doesn't say its own, when the address doesn't say it), "drawingInfo"?: object (internal, with service: an ArcGIS layer's drawingInfo from its description, which the layer is drawn with), "geolibreProject"?: bool (internal: downloaded project JSON), "geolibreLayer"?: {"token", "record"} (internal: reserved imported layer and its saved style), "geolibreZarr"?: bool (internal: an imported Zarr slice as GeoTIFF), "connection"?: "as layer.addUrl", "anonymous"?: bool (internal: preserves a plugin-origin download's anonymous reads), "request"?: number (internal: the download a plugin command left to the app, #1202), "bbox"?: "[min x, min y, max x, max y] (internal: requires a vector area the app has already read; use layer.addUrl to start the read)", "where"?: sql (internal: the filter applied to that finished vector area), "window"?: {"bbox", "cellSize"?, "cog"?} (internal: what a cloud-optimised GeoTIFF's window the app read off the frame asked for, for a task to read it again, #1330), "scaled"?: bool (as layer.addData), "undef"?: "bool (as layer.addUrl)", "ctl"?: "text (as layer.addUrl)", "cellSize"?, "start"?, "end"?, "unit"?, "interval"?, "format"? (internal, with ctl: forwarded from ui.addUrl so the GrADS notice names them)}"#),
        C::new("layer.addEncodedPolyline", "Add Encoded Polyline", "Home › Add", add_encoded_polyline).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"polyline": "encoded polyline text" | [texts] (one line each), "precision"?: 5 (Google) | 6 (OSRM, Valhalla), "name"?: text}"#,
        ),
        C::new("layer.addDataText", "Add Data (from text)", "Home › Add", |s, p| super::qgis::with_style_text(s, p, add_data_text)).roles(&[]).effects(crate::policy::Effects::NONE)
            .read_ahead("Add Data", true, |_, p, _| Ok(super::raster::add_text_ahead(p).into()))
            .params(r#"{"fileName": "name.geojson|.csv|.tsv|.city.json|.gml|.topojson|.dxf|.kml|.gpx|.rss|.atom|.georss|.landxml|.xml (LandXML or GeoRSS)|.asc (ESRI ASCII grid); a file of several layers (a city model, KML, GPX and the like) gives all its layers", "text": string, "name"?: text, "x"?, "y"?, "wkt"?, "crs"?, "delimiter"? (as layer.addData, for delimited text; crs also for a CityJSON or CityGML model, a DXF and an ESRI ASCII grid), "layer"?, "paperSpace"?, "blocks"? (as layer.addData, for a DXF), "qgisStyleText"?, "qgisStyleFile"? (as layer.addDataBytes)}"#),
        C::new("layer.addSample", "Add Sample Data", "Home › Add › Add Data", add_sample).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"name": "countries"|"cities"|"rivers"|"lakes"}"#),
        C::new("layer.remove", "Remove", "Layers", remove).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .key("Delete")
            .when(need_layer)
            .params(r#"{"layer"?: name|id | [name|id] (default: the layer selection)}"#),
        C::new("layer.select", "Select Layer", "Layers", select).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(r#"{"layer"?: name|id | [name|id] (default: the active layer; the last of a list becomes the active layer), "mode"?: "replace" (only these; the default) | "toggle" (each in or out of the layer selection; the last one out leaves no active layer) | "extend" (added to it)}"#)
            .view(),
        C::new("layer.rename", "Rename", "Layers", |s, p| {
            let n = s_req(p, "name")?.trim().to_string();
            if n.is_empty() {
                return Err(rustgis_data::error::ErrorCode::MissingParameter.message("name is required"));
            }
            // Refused rather than cut, so the name a script or the Rename… dialog gives is never
            // changed without a word (#1817).
            let chars = n.chars().count();
            if chars > MAX_LAYER_NAME {
                return Err(format!("name is {chars} characters: a layer's name takes at most {MAX_LAYER_NAME}"));
            }
            let id = s.layer_id(p)?;
            let old = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
            // The terrain keeps its DEM by name: did it name this layer, and was the name its own?
            let on_old = terrain_dem(s).is_some_and(|d| d.eq_ignore_ascii_case(&old));
            let old_was_shared = named_layers(s, &old) > 1;
            let r = with(s, p, |l| {
                l.name = n.clone();
                l.dataset.name = n.clone();
            })?;
            // A rename to the same name (case aside) changes nothing the terrain reads.
            if let Some(dem) = terrain_dem(s).filter(|_| !n.eq_ignore_ascii_case(&old)) {
                if on_old && old_was_shared {
                    // Two layers had the DEM's name: which one the terrain was on can't be told.
                    s.map_mut().view.terrain = None;
                    s.notify(format!("Terrain turned off: its name '{dem}' was shared by two layers, so which one gave the heights can't be told; turn Terrain on again from the layer you want"), false);
                } else if on_old && named_layers(s, &n) == 1 {
                    // The DEM itself, renamed to a name of its own: the terrain follows it.
                    set_terrain_dem(s, n.clone());
                } else if on_old || n.eq_ignore_ascii_case(&dem) {
                    // The DEM renamed onto another layer's name, or another layer given the DEM's:
                    // the first layer of that name would give the heights.
                    let shared = if on_old { n.clone() } else { dem };
                    let said = if named_layers(s, &shared) > 1 {
                        format!("Terrain turned off: two layers are now called '{shared}'; rename one and turn Terrain on again")
                    } else {
                        // The DEM was gone (removed), and this layer took its name.
                        format!("Terrain turned off: its DEM '{shared}' was missing, and a layer now has that name; turn Terrain on again to use it")
                    };
                    s.map_mut().view.terrain = None;
                    s.notify(said, false);
                }
            }
            // So do legends that leave it out.
            legends_follow_layer(s, &old, Some(&n));
            references_follow_layer(s, &old, &n);
            Ok(r)
        }).roles(&[]).effects(crate::policy::Effects::NONE).on_a_copy(OnACopy::UnlessItTouchesFiles).params(r#"{"layer"?, "name": string (at most 200 characters once trimmed; a longer one is refused)}"#)
        .when(need_layer),
        C::new("layer.visibility", "Visibility", "Layers", |s, p| {
            let ids = layer_ids(s, p)?;
            // Toggled together: every layer takes the opposite of the active layer's state (or the
            // first one's), not each its own, which would swap shown and hidden ones.
            let on = b(p, "visible").unwrap_or_else(|| {
                let lead = s.active_layer.filter(|a| ids.contains(a)).or(ids.first().copied());
                !lead.and_then(|id| s.map().layer(id)).is_some_and(|l| l.visible)
            });
            for id in ids {
                if let Some(l) = s.map_mut().layer_mut(id) {
                    l.visible = on;
                }
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id | [name|id] (default: the layer selection), "visible"?: bool (toggles when omitted: all take the opposite of the active layer's state)}"#)
        .when(need_layer),
        C::new("layer.moveUp", "Move Up", "Layers", |s, p| move_layer(s, p, -1)).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer)}"#).when(need_layer),
        C::new("layer.moveDown", "Move Down", "Layers", |s, p| move_layer(s, p, 1)).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer)}"#).when(need_layer),
        C::new("layer.move", "Move", "Layers", move_to).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_layer)
            .params(r#"{"layer"?: name|id | [name|id] (default: the layer selection), "to": position (0 = top; past the end, the bottom). Several keep their order, the topmost landing at "to" as one layer would, and go only to the top or the bottom (one in a group, to its group's): with 4 layers and 2 of them, 2 or more is the bottom, 1 is refused}"#),
        C::new("layer.zoomTo", "Zoom To Layer", "Layers", |s, p| {
            let ids = layer_ids(s, p)?;
            // A raster read whole after its project showed has no extent until it lands (#4383):
            // refused before zooming, so a selection with a loaded layer beside it isn't framed on
            // that layer alone as though it were all of them. One read in place whose extent is
            // known (its preview drawn as its overview loads) is zoomed to as before.
            let unplaced = ids
                .iter()
                .filter_map(|id| s.map().layer(*id))
                .any(|l| l.raster.as_ref().is_some_and(|r| r.is_reading() && r.drawing_grid().is_none()));
            if unplaced {
                return Err(if ids.len() > 1 {
                    "a raster is still being read: zoom to the layers once it has loaded"
                } else {
                    "the raster is still being read: zoom to it once it has loaded"
                }
                .into());
            }
            super::shown::measure(s, "layer.zoomTo", p)?;
            if s.zoom_to_layers_at_point_scale(&ids, rustgis_map::ExtentOf::Shown).is_none() {
                return Err(if ids.len() > 1 { "the layers have no features" } else { "the layer has no features" }.into());
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id | [name|id] (default: the layer selection; zooms to all of them, refused while a raster among them is still being read)}"#)
        .view()
        // A layer read in place measures the features its definition query shows.
        .read_ahead("Zoom To Layer", true, |s, p, _| Ok(super::shown::ahead(s, "layer.zoomTo", p).into()))
        .when(need_layer),
        C::new("layer.symbology", "Symbology", "Style › Drawing", symbology).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?, "type": "single"|"unique"|"graduated"|"proportional", "field"?, "expression"?: expression|null (unique: class by this expression's values instead of a field; blank or null: by a field; with neither key, Unique Values keep the layer's expression), "classes"?: 1..12 (graduated automatic methods, or manual with no bounds to keep: a whole number; outside, refused; default 5; manual bounds set their own count), "maxClasses"?: 1..1000 (unique: how many values become classes, the rest drawn as <all other values>; default 64, or when applied again by the layer's own expression as many as its classes, from 64 to 1000), "method"?: "naturalBreaks"|"equalInterval"|"quantile"|"geometricInterval"|"standardDeviation"|"arithmeticProgression"|"headTailBreaks"|"manual", "breaks"?: [numbers] (manual: the classes' upper bounds, closed by the field's largest value; on a layer read in place, closed by the whole file's smallest and largest values when it states them (GeoParquet column statistics; a definition query doesn't narrow them), else the first class takes every value up to its bound and one more class every value past the last; other methods and unique values on a layer read in place class the features of the view read so far, and say so), "ramp"?: string, "min"?: number (proportional: the value drawn smallest; default the layer's on the same field, else the field's smallest), "max"?: number (proportional: the value drawn largest, above min; default the layer's on the same field, else the field's largest), "minSize"?: points (1/96 inch; proportional: the smallest marker; default the layer's on the same field, else 4), "maxSize"?: points (1/96 inch; proportional: the largest marker, above minSize; default the layer's on the same field, else 28; at most 400)} (proportional: a marker's area grows with its value; values past min or max take the end's size; layer.sizeBy changes them later)"#),
        C::new("layer.ramp", "Color Scheme", "Style › Drawing", |s, p| {
            let r = s.ramp(s_req(p, "ramp")?)?;
            let mut dropped = None;
            // A Classify's colours set by hand, which another ramp replaces; its own ramp keeps them.
            let mut class_colors = 0;
            let mut name = String::new();
            let mut tones_off = None;
            let out = with(s, p, |l| match &mut l.raster {
                Some(rl) => match &rl.style.renderer {
                    // A relief's tones (#3997) colour it as a ramp does: the ramp takes over.
                    rustgis_map::RasterRenderer::ShadedRelief { tones: Some(_), .. } => {
                        tones_off = Some(l.name.clone());
                        rl.style.set_ramp(r);
                    }
                    rustgis_map::RasterRenderer::Classify { ramp: cur, .. } if *cur == r => {}
                    rustgis_map::RasterRenderer::Classify { class_colors: c, .. } => {
                        class_colors = c.len();
                        name.clone_from(&l.name);
                        rl.style.set_ramp(r);
                    }
                    _ => rl.style.set_ramp(r),
                },
                None => {
                    let g = l.geometry_type();
                    l.renderer.apply_ramp(r, g);
                    // New colours after No Fill are drawn (#1301).
                    dropped = dropped_by_no_fill(l);
                    if take_no_fill(l) == Some(NoFill::Symbols) {
                        l.renderer.map_symbols(show_fill);
                    }
                }
            })?;
            notify_dropped(s, dropped);
            super::raster::say_dropped_class_style(s, &name, class_colors);
            if let Some(layer) = tones_off {
                s.notify_loss(
                    rustgis_data::loss::LossCode::DroppedReliefColor,
                    format!("{layer}: its Shaded Relief's tones were removed, as the color scheme colors the relief").into(),
                );
            }
            Ok(out)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?, "ramp": colour ramp name}"#)
        .when(need_layer),
        C::new("layer.invertRamp", "Invert Color Ramp", "Style › Drawing", |s, p| {
            use rustgis_map::symbology::RampReversal;
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if l.graphics && l.raster.is_none() {
                return Err("a graphics layer draws each feature in its own style, so it has no color scheme to invert".into());
            }
            let raster = l.raster.is_some();
            let by_expression = !raster && (l.symbol_by.fill.is_some() || l.symbol_by.stroke.is_some());
            let (done, layer_stack) = match &mut l.raster {
                Some(rl) => (rl.style.invert_ramp().then_some(RampReversal { reversed: 0, kept: 0, on_layer_stack: 0 }), None),
                None => {
                    let g = l.geometry_type();
                    let stack = layer_stack_hiding_symbol(l, g);
                    (l.renderer.reverse_ramp(g), stack)
                }
            };
            let Some(done) = done else {
                return Err("the layer has no color scheme to invert: use Graduated or Unique Values (or a Stretch raster)".into());
            };
            // A raster's Invert is a switch, so it has no classes to count. Classes with fewer than two
            // to change places, and none left for their own stacks (which say so below), change nothing.
            if !raster && done.reversed == 0 && done.kept == 0 {
                return Err("the layer has fewer than two classes showing the color scheme, so there is nothing to invert".into());
            }
            if done.kept > 0 {
                // Their own stacks are drawn instead of the symbol, so the reversal can't reach them.
                let kept = done.kept;
                s.notify(
                    format!(
                        "{kept} class(es) drawn with fills or strokes of their own were left as they are: \
                         edit those with their fill and stroke editors"
                    ),
                    false,
                );
            }
            if let Some(what) = layer_stack.filter(|_| done.on_layer_stack > 0) {
                // The classes without a stack of their own are drawn from the layer's, in colors of its own.
                s.notify(
                    format!(
                        "The layer's stacked {what} set their own colors, so the classes show those and little of the color \
                         scheme: the colors were reversed, but change the {what} to see them"
                    ),
                    false,
                );
            }
            if by_expression && done.reversed > 0 {
                // Drawn over the class colors, wherever the expression gives a color.
                s.notify(
                    "The layer's Symbol by Expression sets some features' colors, so the reversed colors show only where it gives none",
                    false,
                );
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?}"#)
        .when(need_layer),
        C::new("layer.classStyle", "Class Style", "Style › Drawing", class_style).roles(&[]).effects(crate::policy::Effects::NONE).atomic()
            .when(need_layer)
            .params(
                r##"{"layer"?, "value"?: text|number (a Unique Values or raster Colormap class), "create"?: bool (feature layers, with field: append a missing value with an automatic colour, preserving existing classes; at most 64), "field"?: text (feature layers, with create: a loaded field; Single Symbol becomes Unique Values, other renderers must already class this field), "index"?: number (a Graduated Colors or raster Classify class, 0 = the lowest), "other"?: true (feature Unique Values' <all other values>), "color"?: "#RRGGBB" (preserves polygon translucency, minimum alpha 150; opaque on rasters)|"#RRGGBBAA" (sets alpha exactly), "outline"?: "#RRGGBB"|"#RRGGBBAA" (feature layers), "label"?: text (the legend label; "" goes back to the source class name, value or range)}"##,
            ),
        C::new("layer.groupClasses", "Group Classes", "Style › Drawing", group_classes).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(
                r##"{"layer"?, "values": [text|number, …] (two or more Unique Values classes; they take the symbol, strokes and fills of the first of them in the class list's order, and one label, so a legend lists them as one entry), "label"?: text (default, or when empty: the values joined with ", "; cut to 200 characters)}"##,
            ),
        C::new("layer.orderClasses", "Order Classes", "Style › Drawing", order_classes).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(
                r##"{"layer"?, "values"?: [text|number, …] (Unique Values classes, listed first in this order and kept so; the others follow in their order), "by"?: "name" (back to the sort by name, or by number when the values are numbers)}"##,
            ),
        C::new("layer.color", "Symbol Color", "Style › Drawing", |s, p| {
            let hex = s_req(p, "color")?;
            let c = Rgba::from_hex(hex).ok_or("color must be #RRGGBB or #RRGGBBAA")?;
            // `#RRGGBBAA` sets the fill's alpha exactly; `#RRGGBB` keeps the layer's translucency.
            let explicit_alpha = hex.trim().trim_start_matches('#').len() == 8;
            let mut dropped = None;
            let out = with(s, p, |l| {
                let g = l.geometry_type();
                let fill = |sym: &rustgis_map::Symbol| {
                    let mut out = sym.with_fill(c, g);
                    if g == GeometryType::Polygon {
                        // The outline is its own setting (`layer.outline`); only the fill changes.
                        out.stroke = sym.stroke;
                        if explicit_alpha {
                            out.fill = c;
                        }
                    }
                    out
                };
                match &mut l.renderer {
                    Renderer::Single(sym) => *sym = fill(sym),
                    Renderer::Proportional { base, .. } => *base = fill(base),
                    other => *other = Renderer::Single(fill(&other.base_symbol())),
                }
                // A fill colour after No Fill is drawn, unless it is transparent itself (#1301).
                dropped = dropped_by_no_fill(l);
                take_no_fill(l);
            })?;
            notify_dropped(s, dropped);
            Ok(out)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r##"{"layer"?, "color": "#RRGGBB"|"#RRGGBBAA" (the fill; a polygon's outline is left as it is, set it with layer.outline)}"##),
        C::new("layer.noFill", "No Fill", "Style › Drawing", |s, p| {
            // On again: what was shown since (a class's fills, a symbol's fill) is hidden too, by
            // the mode it hides by already. With nothing shown since, nothing changes, so it is no
            // step to undo (and leaves redo and the saved state alone).
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if l.no_fill.is_some() {
                match hide_again(l) {
                    None => s.request_only = true,
                    Some(0) => {}
                    Some(n) => {
                        let text = format!(
                            "{}: No Fill kept {n} fill stack(s) shown since in place of the ones it hid before, which Restore Fill can't put back now",
                            l.name
                        );
                        s.notify(text, false);
                    }
                }
                return Ok(Value::Null);
            }
            with(s, p, |l| {
                // What it hides is kept for Restore Fill.
                let mut hidden = HiddenFills::default();
                if l.source.is_some() || l.has_geometry(GeometryType::Point) || l.has_geometry(GeometryType::Polyline) {
                    // Symbols are shared by geometry families. A polygon-only fill override
                    // leaves point markers and line strokes (including their markers) intact.
                    // A streamed layer may have other families outside the loaded window.
                    l.no_fill = Some(NoFill::Override);
                    hidden.fills = std::mem::replace(&mut l.fill_layers, vec![no_fill_override()]);
                    hidden.class_fills = take_class_fills(&mut l.renderer);
                } else {
                    // Fill layers in a colour of their own draw whatever the symbol's opacity, so
                    // the layer's and the classes' stacks are taken off here too.
                    hidden.fills = std::mem::take(&mut l.fill_layers);
                    hidden.class_fills = take_class_fills(&mut l.renderer);
                    l.renderer.map_symbols(|sym| {
                        hidden.alphas.push(sym.fill.a());
                        sym.fill = sym.fill.with_alpha(0);
                    });
                    l.no_fill = Some(NoFill::Symbols);
                }
                l.hidden_fills = Some(hidden);
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_polygon_features)
        .params(r#"{"layer"?: name|id (default: the active layer containing polygons; hides polygon fills, keeping outlines and point/line symbols)}"#),
        C::new("layer.restoreFill", "Restore Fill", "Style › Drawing", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            // `need_no_fill` already refuses a named or active layer without No Fill; this only
            // guards a layer `layer_id` resolves differently: nothing changes, no step to undo.
            if l.no_fill.is_none() {
                s.request_only = true;
                return Ok(Value::Null);
            }
            for lost in restore_fill(l)? {
                s.notify(lost, false);
            }
            Ok(Value::Null)
        })
        .roles(&[])
        .effects(crate::policy::Effects::NONE)
        .when(need_no_fill)
        .params(r#"{"layer"?: name|id (default: the active layer containing polygons; puts back the fills layer.noFill hid, with their colours and opacities, the layer's own fills and each class's, except what was changed since)}"#),
        C::new("layer.outline", "Outline", "Style › Drawing", |s, p| {
            let c = s.get_color(p, "color")?;
            let w = f(p, "width").map(|w| w.clamp(0.0, 20.0) as f32);
            with(s, p, |l| {
                l.renderer.map_symbols(|sym| {
                    if let Some(c) = c {
                        sym.stroke = c;
                    }
                    if let Some(w) = w {
                        sym.stroke_width = w;
                    }
                })
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r##"{"layer"?, "color"?: "#RRGGBB"|"#RRGGBBAA", "width"?: points (1/96 inch)}"##),
        C::new("layer.lineStrokes", "Line Strokes", "Style › Drawing", line_strokes).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_lines_or_points)
            .params(
                r##"{"layer"?, "strokes": [{"color"?: "#RRGGBB"|"#RRGGBBAA"|null (null: the renderer's line colour), "width"?: points|null (1/96 inch; null: the renderer's width), "offset"?: points (1/96 inch; positive: right of the line's direction, negative: left; a curved arrow's: away from its circle's centre, whichever way it turns), "cap"?: "round"|"flat"|"square", "join"?: "round"|"miter"|"bevel", "level"?: 0..255|null (with layer.strokeLevels: the level it draws at; null: its place in the stack), "dash"?: [points (1/96 inch), …]|null (dash, gap, … in turn, at most 8; null: solid), "markers"?: {"mark"?: "circle"|"square"|"triangle"|"diamond"|"star"|"character"|"image"|"hash" (a mark across the line), "char"?: text (a character of a font as the marker instead of a shape), "font"?: text (the installed family it is drawn from; none: the label font), "image"?: text (a PNG, JPEG or SVG image as base64 of at most 2 MiB and 2048 × 2048 pixels (an SVG: as much to draw, with no filters, text, images, animation or links to other files), as the marker instead of a shape: as wide as its size, as tall as its proportions make it; the stroke's colour and the outline don't show), "size"?: points (1/96 inch; a marker's size, a hash mark's length; default 4), "at"?: "interval"|"vertices"|"innerVertices"|"first"|"last"|"middle"|"segmentMiddles" or a list of them (default "interval"), "interval"?: points (1/96 inch; default 12), "offsetAlong"?: points (1/96 inch; from the start, back from the end, on from the middle), "rotate"?: bool (turned with the line; default true), "averageAngle"?: points (1/96 inch; the stretch of line a marker at an interval turns with; 0: its segment), "angle"?: degrees clockwise (a hash mark at 0 crosses the line square), "outline"?: "#RRGGBB"|"#RRGGBBAA" (the markers' outline, as wide as the stroke)}|null (markers or hash marks along the line in the stroke's colour, instead of a line; cap, join and dash don't apply), "arrow"?: {"startWidth"?: points (1/96 inch; the body's width at its tail; default 3.78, 1 mm), "endWidth"?: points (1/96 inch; where it meets the head; default 3.78), "headLength"?: points (1/96 inch; default 5.67, 1.5 mm), "headThickness"?: points (1/96 inch; how far the head reaches from the line on each side; default 5.67), "heads"?: "end"|"start"|"both" (default "end"), "half"?: "whole"|"left"|"right" (the half left or right of the line's direction; default "whole"), "curved"?: bool (along the circle through the first, middle and last vertex, or per segment through each two segments; default true), "perSegment"?: bool (one per segment; false: one per part, from its first vertex to its last, curved or straight as "curved" says; default true), "outline"?: "#RRGGBB"|"#RRGGBBAA"|null (as wide as the stroke; null: none)}|null (lengths 0 to 100; an arrow along the line filled in the stroke's colour, instead of a line, shifted by "offset" (a curved one away from its circle's centre when positive); with markers too, both drawn, the arrow under them; on a point layer kept but not drawn, which is said; a key it doesn't read is said; cap, join and dash don't apply, said when given other than the stroke had)}] (drawn bottom first; [] goes back to the single stroke, or for a class to the layer's strokes; on a point layer they are its marks: each stroke's markers drawn at the point in place of the symbol's, "offsetAlong" shifting a mark right and "offset" down, both turned with its "angle", and "rotate" turning it by layer.markerRotation's field), "value"?: text|number (a Unique Values class's own strokes), "index"?: number (a Graduated Colors class's, 0 = the lowest), "other"?: true (Unique Values' <all other values>)}"##,
            ),
        C::new("layer.fillLayers", "Fill Layers", "Style › Drawing", fill_layers).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_polygon_features)
            .params(
                r##"{"layer"?, "value"?|"index"?|"other"?: a class of Unique Values (its value, or other: true) or Graduated Colors (its index) to set its own fills (none: the layer's), "fills": [{"color"?: "#RRGGBB"|"#RRGGBBAA"|null (null: the feature's fill colour, so the fills follow the classes), "level"?: 0..255|null (with layer.strokeLevels: the level it draws at; null: its place in the stack), "pattern"?: "solid" (default)|"hatch" (parallel lines)|"dots" (markers on a grid)|"gradient" (from color to color2 across the feature)|"shapeburst" (from color at the edge to color2 inside), "angle"?: degrees anticlockwise from east (hatch), "spacing"?: points (1/96 inch) between lines (hatch, 1 to 500; default 8) or points across and down between markers, a number or [across, down] (dots), "width"?: a hatch line's width in points of 1/96 inch (0 to 50; default 1), "offset"?: points (1/96 inch) across the lines (hatch) or [across, down] (dots), "marker"?: "circle"|"square"|"triangle"|"diamond"|"star"|"image" (dots), "char"?: text (dots: a character of a font as the marker instead of a shape), "font"?: text (the installed family it is drawn from; none: the label font), "image"?: text (dots: a PNG, JPEG or SVG image as base64 of at most 2 MiB and 2048 × 2048 pixels (an SVG: as much to draw, with no filters, text, images, animation or links to other files), as the marker instead of a shape: as wide as its size, as tall as its proportions make it; the colour and the outline don't show), "size"?: a marker's size in points of 1/96 inch (default 3), "outline"?: a marker's outline colour or null, "outlineWidth"?: points (1/96 inch), "displacement"?: [across, down] points (1/96 inch) every other row and column are shifted by (dots), "color2"?: "#RRGGBB"|"#RRGGBBAA" (gradient, shapeburst: the second colour; default white), "stops"?: [[0..1, "#RRGGBB"|"#RRGGBBAA"], …] (gradient, shapeburst: colours between the two, at most 16), "discrete"?: bool (each colour held until the next stop), "shape"?: "linear" (default)|"radial"|"conical" (gradient), "from"?: [across, down]|"centroid" (gradient: where color is, 0..1 in the feature's box; default [0.5, 0], the top middle), "to"?: [across, down]|"centroid" (where color2 is; default [0.5, 1]), "spread"?: "pad" (default)|"reflect"|"repeat" (gradient: past its points), "angle"?: degrees anticlockwise (gradient: turned round its box's middle), "inView"?: bool (gradient: from and to in the map view's box, not the feature's), "distance"?: points|null (1/96 inch; shapeburst: how deep it shades; null or none: to the point deepest inside), "blur"?: 0..17 (shapeburst: pixels), "ignoreRings"?: bool (shapeburst: holes' edges left out)}] (bottom first, at most 8; [] for the symbol's single fill; the outline is drawn over them)}"##,
            ),
        C::new("layer.markerRotation", "Marker Rotation", "Style › Drawing", |s, p| {
            let field = match p.get("field") {
                None | Some(Value::Null) => None,
                Some(Value::String(f)) if f.is_empty() => None,
                Some(Value::String(f)) => Some(f.clone()),
                Some(_) => return Err("field is a field's name, or null for none".into()),
            };
            let counterclockwise = match p.get("counterclockwise") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return Err("counterclockwise is true or false".into()),
            };
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if l.geometry_type() != GeometryType::Point || l.graphics {
                return Err("this works on point layers".into());
            }
            if let Some(f) = &field {
                // The field it turns by already, as stored, or one named anew (a case twin's
                // name refused, as it would read the first twin; #1955).
                let own = l.marker_rotation.as_ref().is_some_and(|r| r.field == *f);
                let fi = if own { l.dataset.field_index(f) } else { super::edit::kept_field(&l.dataset, f, "marker rotation")? }
                    .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{f}'")))?;
                if !l.dataset.fields.get(fi).is_some_and(|fd| fd.ty.is_numeric()) {
                    return Err(format!("'{f}' is not a numeric field"));
                }
            }
            l.marker_rotation = field.map(|field| rustgis_map::MarkerRotation { field, counterclockwise });
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_points)
        .params(r#"{"layer"?, "field": numeric field name|null (each point's marker turned by the angle in it, in degrees; null: not turned), "counterclockwise"?: bool (the angles run counterclockwise, as in mathematics; default clockwise, as on a compass)}"#),
        C::new("layer.sizeBy", "Size by Field", "Style › Drawing", size_by).roles(&[]).effects(crate::policy::Effects::NONE)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Size by Field", true, |s, p, _| Ok(size_by_ahead(s, p).into()))
        .when(need_lines_or_points)
        .params(r#"{"layer"?, "field"?: numeric field name|null (point layers: each marker sized by its value, keeping its Unique Values or Graduated Colors class's colours; Proportional Symbols: their own field only, left out or as it is, to change their sizes and values; line layers: each line's width by its value, under a single symbol or those classes, as a stream network by its Strahler order; null: the classes' own sizes or widths; left out: the mapping's field, to change its other settings), "min"?: number (the value drawn smallest; default the field's smallest, or the mapping's), "max"?: number (the value drawn largest, above min; default the field's largest, or the mapping's), "minSize"?: points (1/96 inch; the smallest marker size or line width; default 4 for points, 0.5 for lines, or the mapping's; Proportional Symbols: their own), "maxSize"?: points (1/96 inch; the largest; default 24 for points, 6 for lines, or the mapping's; Proportional Symbols: their own; at most 400), "scaling"?: "area"|"radius" (area: the marker's area grows with the value, as Proportional Symbols; radius: its size or a line's width grows in a straight line, as MapLibre's; default area for points, radius for lines, or the mapping's)} (values past min or max take the end's size; a null or non-numeric value keeps its class's size or width)"#),
        C::new("layer.symbolBy", "Symbol by Expression", "Style › Drawing", symbol_by).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_feature_layer)
            .params(r#"{"layer"?, "size"?: expression|null (a point's marker size in points of 1/96 inch), "fill"?: expression|null (the fill colour: '#RRGGBB', a CSS colour name or 'r,g,b[,a]' as color_rgb gives it), "stroke"?: expression|null (the outline colour, a line's colour), "strokeWidth"?: expression|null (the outline's width in points of 1/96 inch, a line's width), "angle"?: expression|null (point layers: each marker turned by it, in degrees clockwise, in place of layer.markerRotation's field)} (each expression in the language of queries, per feature, @map_scale the map's scale, @page_feature_id, @page_name and @page_number the map series page (null off a series page); a key left out keeps its expression, null or "" removes it; where an expression gives null the symbol's own value is drawn)"#),
        C::new("layer.strokeLevels", "Stroke Levels", "Style › Drawing", |s, p| {
            let on = b(p, "on");
            // The outline level: a level, or null for none; left out keeps it.
            let outline = match p.get("outlineLevel") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(Some(v.as_u64().and_then(|l| u8::try_from(l).ok()).ok_or("outlineLevel is a whole number from 0 to 255, or null")?)),
            };
            if on.is_none() && outline.is_none() {
                return Err("give on (true or false) or outlineLevel".into());
            }
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            let polygons = l.geometry_type() == GeometryType::Polygon;
            if !(polygons || matches!(l.geometry_type(), GeometryType::Polyline | GeometryType::Point)) || l.graphics || l.is_raster() {
                return Err("this works on line, point and polygon layers".into());
            }
            // A layer of points or lines may hold polygons too. One read in place holds the view's
            // features alone, and its source doesn't say whether there are polygons elsewhere: a
            // level is taken, and said. One is cleared whatever the layer holds.
            let unseen = matches!(outline, Some(Some(_))) && !l.has_geometry(GeometryType::Polygon);
            if unseen && !l.is_streamed() {
                return Err("outlineLevel works on layers containing polygons".into());
            }
            if let Some(on) = on {
                l.stroke_levels = on;
            }
            if let Some(level) = outline {
                l.fill_outline_level = level;
            }
            let answer = json!({"on": l.stroke_levels, "outlineLevel": l.fill_outline_level});
            if unseen {
                let text =
                    format!("{}: no polygons among the features loaded for this view; the outline level shows only if the source has some", l.name);
                s.notify(text, false);
            }
            Ok(answer)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "on"?: bool (draw every feature's stacked strokes (a point layer's marks, a polygon layer's fills) of one level before the next, so casings join under the cores; a point with no marks draws its marker at level 0, a polygon with no stacked fills its fill; a layer read in place from its file draws its levels a batch of features at a time, and displaced points their marks a point at a time, both said), "outlineLevel"?: 0..255|null (for a layer with polygons: the level its outlines draw at, over that level's fills, so they lie over every neighbour's fill; null: each with its own top fill)} (one of on and outlineLevel at least; the answer gives both)"#),
        C::new("layer.invertPolygons", "Fill Outside Polygons", "Style › Drawing", |s, p| {
            let on = b(p, "on").ok_or("give on (true or false)")?;
            let id = s.layer_id(p)?;
            let globe = s.map().projection.is_globe();
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if l.geometry_type() != GeometryType::Polygon || l.graphics || l.is_raster() {
                return Err("this works on polygon layers".into());
            }
            let same = l.inverted == on;
            l.inverted = on;
            // Where it is kept but not drawn: features of one class that look different.
            let why = l.inverted_apart_on(globe, l.source.is_some());
            let answer = json!({"on": l.inverted, "drawn": l.inverted && why.is_none(), "why": why});
            // Set as it was already: nothing changed, so no step to undo.
            if same {
                s.request_only = true;
            }
            Ok(answer)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "on": bool (fill the map outside the layer's polygons with each class's symbol, for a mask around a study area: each class's polygons are cut out of the view and the rest filled, their outlines drawn along each feature, or along the merged edges where the layer also merges its features (layer.mergeFeatures); where a class's polygons overlap, or one has a hole, it is filled again; a class is drawn while one of its polygons is in view, a layer of a single symbol always; selection, identify, labels and editing keep the features themselves; kept but not drawn while symbols by expression, sizes by field or Proportional Symbols style each feature, the layer is extruded or read in place from its file, or the map is the globe, which the answer's drawn and why say, and the drawing's notice)}"#),
        C::new("layer.mergeFeatures", "Merge Features", "Style › Drawing", |s, p| {
            let on = b(p, "on").ok_or("give on (true or false)")?;
            let id = s.layer_id(p)?;
            let globe = s.map().projection.is_globe();
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if !matches!(l.geometry_type(), GeometryType::Polygon | GeometryType::Polyline) || l.graphics || l.is_raster() {
                return Err("this works on line and polygon layers".into());
            }
            let same = l.merged == on;
            l.merged = on;
            // Off: its kept merge goes now, not with the layer's next memory release.
            if !on {
                l.release_merged();
            }
            // Where it is kept but not drawn: features of one class that look different.
            let why = l.merged_apart_on(globe);
            let answer = json!({"on": l.merged, "drawn": l.merged && why.is_none(), "why": why});
            // Set as it was already: nothing changed, so no step to undo.
            if same {
                s.request_only = true;
            }
            Ok(answer)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "on": bool (merge the features of each class before drawing them: a polygon layer's into one shape without the outlines between neighbours, a line layer's lines joined end to end where two meet, so dashes and markers run on; selection, identify, labels and editing keep the features themselves; kept but not drawn while symbols by expression, sizes by field or Proportional Symbols style each feature, the layer is extruded or read in place from its file, or the map is the globe, which the answer's drawn and why say, and the drawing's notice)}"#),
        C::new("layer.marker", "Marker", "Style › Drawing", |s, p| {
            let shape = ps(p, "shape").map(|n| Marker::ALL.into_iter().find(|m| m.label().eq_ignore_ascii_case(n)).ok_or("unknown marker shape")).transpose()?;
            let asked = f(p, "size");
            let fitted = asked.map(|v| v.clamp(f64::from(MIN_MARKER_SIZE), f64::from(MAX_MARKER_SIZE)));
            let size = fitted.map(|v| v as f32);
            let (ch, font) = (character(p)?, ps(p, "font"));
            // Refused before the image is kept: a call that changes nothing keeps nothing.
            not_empty(p.get("image"))?;
            if shape.is_some() && ch.is_some() {
                return Err("give a shape or a char, not both".into());
            }
            if p.get("image").is_some_and(|v| !v.is_null()) && (shape.is_some() || ch.is_some()) {
                return Err("give a shape, a char or an image, only one".into());
            }
            let id = s.layer_id(p)?;
            s.map().layer(id).ok_or("no such layer")?;
            // Decoded here, on the UI thread, as any command runs: at most 2 MiB of base64, whose
            // declared pixels are checked before the decoder runs (`render::MARKER_PIXELS` each,
            // some 80 ms; `render::RUN_MARKER_PIXELS` in all until RustGIS restarts, some 5 s, the
            // most any number of calls can take). A call refused after the check sets none of its
            // images on the layer, but their decoding stays charged, and the decoded copies kept:
            // it took the time it stands for.
            let mut new = Vec::new();
            let mut image = picture(p, Some(&mut new))?;
            keep_pictures(image.iter_mut(), new)?;
            let done = with(s, p, |l| {
                l.renderer.map_symbols(|sym| {
                    if let Some(m) = shape {
                        sym.marker = m;
                    }
                    if let Some(img) = image {
                        sym.marker = Marker::Picture(img);
                    }
                    let was = match sym.marker {
                        Marker::Char(g) => Some(g),
                        _ => None,
                    };
                    // A new character keeps the family of the one before; a family alone changes a character's.
                    match (ch, was, font) {
                        (Some(c), _, _) => sym.marker = Marker::Char(Glyph::new(c, font.unwrap_or(was.map_or("", |g| g.font.as_str())))),
                        (None, Some(g), Some(fam)) => sym.marker = Marker::Char(Glyph::new(g.ch, fam)),
                        _ => {}
                    }
                    if let Some(sz) = size {
                        sym.size = sz;
                    }
                })
            })?;
            // Said, not only drawn: a script or the assistant asking for more would get less and
            // not know it (#4207).
            if let (Some(asked), Some(fit)) = (asked, fitted)
                && asked != fit
            {
                // The symbol's size, not a drawn one: a layer sized by a field or an expression
                // draws each row at its own size.
                s.notify_text(
                    crate::notice_text::NoticeText::format(
                        "Marker size {asked} is outside {min} to {max} points: the symbol's size is set to {fit}",
                        [
                            ("asked", asked.to_string().into()),
                            ("min", MIN_MARKER_SIZE.to_string().into()),
                            ("max", MAX_MARKER_SIZE.to_string().into()),
                            ("fit", fit.to_string().into()),
                        ],
                    ),
                    false,
                );
            }
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "shape"?: "circle"|"square"|"triangle"|"diamond"|"star", "char"?: text (a character of a font as the marker, its first; sized by the font's em), "font"?: text (the installed family the character is drawn from; "" or one not installed: the label font), "image"?: text (a PNG, JPEG or SVG image as base64 of at most 2 MiB and 2048 × 2048 pixels (an SVG: as much to draw, with no filters, text, images, animation or links to other files), as the marker: as wide as the size, as tall as its proportions make it; its fill and outline don't show), "size"?: points (1/96 inch; the symbol's size, 1 to 80: a size outside is set to the nearer end, with a notice)}"#),
        C::new("layer.transparency", "Transparency", "Style › Effects", |s, p| {
            let t = f(p, "value").ok_or("value (0–100) is required")?.clamp(0.0, 100.0) as f32;
            with(s, p, |l| l.transparency = t)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "value": 0..100}"#),
        C::new("layer.credit", "Credit", "Layer Properties › Source", |s, p| {
            let credit = match p.get("credit") {
                None => return Err("credit is required: text, \"\" for none, or null for what the file says".into()),
                Some(Value::Null) => None,
                Some(Value::String(t)) => {
                    let t = t.trim();
                    let n = t.chars().count();
                    if n > rustgis_map::MAX_CREDIT {
                        return Err(format!("credit is {n} characters; a layer's credit is at most {}", rustgis_map::MAX_CREDIT));
                    }
                    Some(t.to_string())
                }
                Some(_) => return Err("credit is text, \"\" for none, or null for what the file says".into()),
            };
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            l.credit = credit;
            Ok(json!({"credit": l.credit_shown()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "credit": text (at most 500 characters: who the data is from, shown in the map's credit line, map exports and layout map frames) | "" (none) | null (what the file says, such as a GeoTIFF's copyright)} → the credit the layer now shows"#),
        C::new("layer.scaleRange", "Visibility Range", "Style › Visibility Range", |s, p| {
            let min = f(p, "min").filter(|v| *v > 0.0);
            let max = f(p, "max").filter(|v| *v > 0.0);
            with(s, p, |l| {
                l.min_scale = min;
                l.max_scale = max;
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_layer)
        .params(r#"{"layer"?, "min"?: scale (out beyond), "max"?: scale (in beyond)}"#),
        C::new("layer.referenceScale", "Reference Scale", "Style › Drawing", |s, p| {
            let (lo, hi) = rustgis_map::REFERENCE_SCALES;
            let scale = match p.get("scale") {
                None | Some(Value::Null) => None,
                Some(Value::String(t)) if t.eq_ignore_ascii_case("current") => {
                    let now = s.map().scale().round();
                    if !now.is_finite() {
                        return Err("the map has no scale here".into());
                    }
                    Some(now.clamp(lo, hi))
                }
                Some(_) => Some(f(p, "scale").filter(|v| (lo..=hi).contains(v)).ok_or("scale is a number from 1 to 1000000000, \"current\" or null")?),
            };
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            if l.is_raster() || l.graphics {
                return Err("this works on feature layers".into());
            }
            l.reference_scale = scale;
            Ok(json!({"scale": scale}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "scale": 1:N the symbols' and labels' sizes are set for (drawn at another scale they grow and shrink with the map)|"current" (the map's scale)|null (sizes stay as set on screen)}"#),
        C::new("layer.selectable", "Selectable", "Layers", |s, p| {
            let ids = layer_ids(s, p)?;
            let on = b(p, "on").unwrap_or_else(|| {
                let lead = s.active_layer.filter(|a| ids.contains(a)).or(ids.first().copied());
                !lead.and_then(|id| s.map().layer(id)).is_some_and(|l| l.selectable)
            });
            for id in ids {
                if let Some(l) = s.map_mut().layer_mut(id).filter(|l| !l.is_raster()) {
                    l.selectable = on;
                }
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id | [name|id] (default: the layer selection), "on"?: bool (toggles when omitted: all take the opposite of the active layer's state)}"#)
        .when(need_feature_layer),
        C::new("layer.expand", "Expand Legend", "Layers", |s, p| {
            let on = b(p, "on");
            with(s, p, |l| l.expanded = on.unwrap_or(!l.expanded))
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?, "on"?: bool (toggles when omitted)}"#)
        .view()
        .when(need_layer),
        C::new("labels.enable", "Label", "Labeling › Labels", |s, p| {
            let on = b(p, "on");
            let id = s.layer_id(p)?;
            let mut was_on = false;
            let done = with(s, p, |l| {
                was_on = l.labels.enabled;
                l.labels.enabled = on.unwrap_or(!l.labels.enabled);
            })?;
            say_unread_label_fields(s, id, was_on);
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "on"?: bool}"#),
        C::new("labels.field", "Label Field", "Labeling › Label Class", |s, p| {
            let name = s_req(p, "field")?.to_string();
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no such layer")?;
            // The field the class labels with already, as stored, or one named anew (a case twin's
            // name refused, as it would read the first twin; #1955). Only the class given: another
            // class's stored name is a name given anew to this one.
            let mut probe = l.labels.clone();
            let own = super::labels::class_in(&mut probe, p)?.field == name;
            // Its own, with a case twin, stays as stored (a field of the layer still), not respelled
            // as the first twin; without one, it is spelled as the field is.
            let spelled = |i: usize| l.dataset.fields.get(i).map(|f| f.name.clone());
            let fname = if own && l.dataset.has_case_twin(&name) {
                l.dataset.field_index(&name).map(|_| name.clone())
            } else if own {
                l.dataset.field_index(&name).and_then(spelled)
            } else {
                super::edit::kept_field(&l.dataset, &name, "a label class")?.and_then(|i| l.dataset.fields.get(i)).map(|f| f.name.clone())
            };
            let fname = fname.ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{name}'")))?;
            let mut was_on = false;
            let done = super::labels::with_labels(s, p, |labels| {
                was_on = labels.enabled;
                super::labels::class_in(labels, p)?.field = fname;
                labels.enabled = true;
                Ok(())
            })?;
            say_unread_label_fields(s, id, was_on);
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "field": name}"#)
        .when(need_feature_layer),
        C::new("labels.style", "Text Symbol", "Labeling › Text Symbol", |s, p| {
            let size = f(p, "size").map(|v| v.clamp(*LABEL_SIZE.start(), *LABEL_SIZE.end()) as f32);
            let color = s.get_color(p, "color")?;
            let (halo, bold, italic) = (b(p, "halo"), b(p, "bold"), b(p, "italic"));
            // A family by name, whether or not this machine has it: the project may be drawn on
            // one that does. Blank goes back to the label font.
            let font = ps(p, "font").map(rustgis_map::symbology::font_name);
            // A halo's own colour ("" or null: one standing out from the text), its width in points
            // (null: the thin halo), and the letter spacing.
            let halo_color = match p.get("haloColor") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(c)) if c.trim().is_empty() => Some(None),
                Some(_) => Some(Some(s.get_color(p, "haloColor")?.ok_or("haloColor must be #RRGGBB or #RRGGBBAA")?)),
            };
            let hw = rustgis_map::symbology::HALO_WIDTH;
            let sp = (rustgis_map::layout::MIN_LETTER_SPACING, rustgis_map::layout::MAX_LETTER_SPACING);
            let halo_width = match p.get("haloWidth") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(_) => {
                    let w = f(p, "haloWidth").ok_or("haloWidth must be a number of points, or null")?;
                    Some(Some(w.clamp(*hw.start(), *hw.end()) as f32))
                }
            };
            let spacing = match p.get("spacing") {
                None => None,
                Some(_) => Some(f(p, "spacing").ok_or("spacing must be a number of points")?.clamp(sp.0, sp.1) as f32),
            };
            // How much of a line's room a fitted label is spread over (#2265; null: the default).
            let stretch = match p.get("stretch") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(_) => {
                    let st = rustgis_map::symbology::LABEL_STRETCH;
                    let v = f(p, "stretch").filter(|v| v.is_finite()).ok_or("stretch must be a share of the line, 0.1 to 1, or null")?;
                    Some(Some((v as f32).clamp(*st.start(), *st.end())))
                }
            };
            let background = match p.get("background") {
                None => None,
                Some(v) => Some(super::labels::background_change(v)?),
            };
            // Wrapping: a character to break lines at ("" or null: none), a longest line in
            // characters (0: none), and how the lines line up.
            let wrap_char = match p.get("wrapChar") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(c)) => Some(rustgis_map::symbology::wrap_char(c)),
                Some(_) => return Err("wrapChar must be text (\"\" for none)".into()),
            };
            let wrap_length = match p.get("wrapLength") {
                None => None,
                Some(Value::Null) => Some(0),
                Some(_) => {
                    let n = f(p, "wrapLength").filter(|n| *n >= 0.0).ok_or("wrapLength must be a number of characters (0 for none)")?;
                    Some(n.min(f64::from(rustgis_map::symbology::MAX_WRAP_LENGTH)) as u32)
                }
            };
            let line_align = match ps(p, "lineAlign") {
                None if p.get("lineAlign").is_some() => return Err("lineAlign must be left, center or right".into()),
                None => None,
                Some(a) => Some(
                    rustgis_map::layout::TextAlign::ALL
                        .into_iter()
                        .find(|t| t.code().eq_ignore_ascii_case(a.trim()))
                        .ok_or_else(|| format!("unknown lineAlign '{a}' (left, center or right)"))?,
                ),
            };
            super::labels::with_class(s, p, |c| {
                if let Some(change) = &background {
                    c.background = change(c.background.clone());
                }
                if let Some(v) = wrap_char.clone() {
                    c.wrap_char = v;
                }
                if let Some(v) = wrap_length {
                    c.wrap_length = v;
                }
                if let Some(v) = line_align {
                    c.line_align = v;
                }
                if let Some(v) = halo_color {
                    c.halo_color = v;
                }
                if let Some(v) = halo_width {
                    c.halo_width = v;
                }
                if let Some(v) = spacing {
                    c.spacing = v;
                }
                if let Some(v) = stretch {
                    c.stretch = v;
                }
                if let Some(name) = font.clone() {
                    c.font = name;
                }
                if let Some(v) = size {
                    c.size = v;
                }
                if let Some(col) = color {
                    c.color = col;
                }
                if let Some(h) = halo {
                    c.halo = h;
                }
                if let Some(bb) = bold {
                    c.bold = bb;
                }
                if let Some(it) = italic {
                    c.italic = it;
                }
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r##"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "size"?: number, "color"?: "#RRGGBB"|"#RRGGBBAA", "halo"?: bool, "haloColor"?: "#RRGGBB"|"#RRGGBBAA"|"" (""/null: white or dark, whichever stands out from the text), "haloWidth"?: points 0-10|null (null: the thin halo), "spacing"?: points between letters (-5 to 50), "stretch"?: share of a line's room, 0.1 to 1: a label placed curved with "fit": "auto" spreads its letters over it when the line has room to spare (null: 0.6); any other curved label (along a line, a polygon's centre line or a guide line) is letter-spaced to cover it, within spacing's range (null: its spacing), "bold"?: bool, "italic"?: bool, "font"?: installed family name (labels.fonts lists them; "" is the label font), "background"?: false|null (none) | true (white, a thin dark outline) | {"fill"?: "#RRGGBB"|"#RRGGBBAA"|"" ("": none), "stroke"?: colour|"" (the outline; "": none), "strokeWidth"?: points 0-10, "padding"?: [across, up and down] points 0-50, "radius"?: corner radius in points 0-50} (a rectangle behind the text; what isn't given is kept, or the default's), "wrapChar"?: text (a line break wherever it occurs, left out; a space puts each word on its own line; "" for none), "wrapLength"?: characters (a longest line, broken between words; 0 for none; at most 500), "lineAlign"?: "left"|"center"|"right" (how a label's lines line up)}"##),
        C::new("layer.definitionQuery", "Definition Query", "Data › Definition Query", |s, p| {
            let q = ps(p, "where").map(str::trim).unwrap_or("").to_string();
            let query = (!q.is_empty()).then_some(q.clone());
            if let Some(table_idx) = table_for_definition_query(s, p)? {
                if !q.is_empty()
                    && let Some(t) = s.project.tables.get(table_idx)
                {
                    rustgis_data::query::parse_with_diagnostics(&q, &t.dataset)?;
                }
                let t = s.project.tables.get_mut(table_idx).ok_or("no such table")?;
                t.definition_query = query;
                return Ok(Value::Null);
            }
            let id = s.layer_id(p)?;
            if !q.is_empty()
                && let Some(l) = s.map().layer(id)
            {
                rustgis_data::query::parse_with_diagnostics(&q, &l.dataset)?;
            }
            // A crowded view of a source that isn't walked with the query can leave matches out:
            // a sample of every row filtered, of the rows matching the part a database applies,
            // or of the matches when it applies every term (checked again with a LIKE).
            let sampled = match s.map().layer(id) {
                Some(l) if !q.is_empty() => {
                    l.source.as_ref().and_then(|src| src.query_sample(&q, &l.dataset.fields)).map(|n| (l.name.clone(), n))
                }
                _ => None,
            };
            if let Some((name, (count, most, applies))) = sampled {
                let read = match count {
                    Some(count) => format!("at most {most} of the layer's {count} features"),
                    None => format!("at most {most} features; the layer doesn't say how many it holds"),
                };
                use rustgis_data::source::Applied;
                let notice = match applies {
                    // The view is a sample of the matches.
                    Some(Applied::Exactly) => format!(
                        "{name}: the database applies the query, and each view reads its matches ({read}), a sample where a view holds more, so some matches may not show (Load All Features reads every one)"
                    ),
                    // Every term sent, with a LIKE the layer may answer otherwise: it checks again.
                    Some(Applied::Rechecked) => format!(
                        "{name}: the database applies the query (the layer checks its LIKE again), and each view reads its matches ({read}), a sample where a view holds more, so some matches may not show (Load All Features reads every one)"
                    ),
                    // A database applies the part it can; the rest filters what it sends.
                    Some(Applied::Part) => format!(
                        "{name}: the database applies part of the query, and the rest filters the features each view reads ({read}), a sample where a view holds more, so some matches may not show (Load All Features filters every one)"
                    ),
                    None => format!(
                        "{name}: the query filters the features each view reads ({read}), a sample where a view holds more, so some matches may not show (Load All Features filters every one)"
                    ),
                };
                s.notify(notice, false);
            }
            with(s, p, |l| l.definition_query = query.clone())
        }).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .when(need_feature_layer_or_table)
        .params(r#"{"layer"?: name|id (a layer, else a standalone table of that name), "table"?: name|id (a standalone table, instead of a layer), "where": sql (empty to clear)}"#),
        C::new("table.open", "Attribute Table", "Data › Table", |s, p| {
            s.table_layer = Some(s.layer_id(p)?);
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer)}"#)
        .view()
        .key("Ctrl+T")
        .when(need_feature_layer),
        C::new("table.statistics", "Column Statistics", "Data › Table", super::table_stats::run)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Column Statistics", false, |s, p, _| Ok(super::table_stats::stats_ahead(s, p).into()))
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"layer"?: name|id (default: the active layer), "field": name (the first of that name, not told apart by case) | "index": the field's position in dataset order, from 0 (not the displayed order after Move Left/Right) (tells apart columns of the same name; wins over "field"), "selected"?: bool (only the layer's selected features; default: all)} → only the features the layer's definition query keeps, as the tools take a layer (but "selected" with nothing selected counts none, a query that hides every feature gives 0 rows rather than an error, and a query that doesn't read isn't applied, said in a notice); a numeric field: {layer, field, kind: "number", selected, rows (features considered), definitionQuery (whether a definition query was applied), hiddenByQuery (features it left out, said in a notice), count (numbers used), nulls (null or empty), skipped (not finite numbers: NaN, infinity, or text that isn't a number; said in a notice), sum, mean, min, max (whole numbers are added up exactly: past 2^53 a sum, min or max is a whole number or its digits as text, never rounded), stdDev (the population one, divided by n, as Summary Statistics' STD)}; a sum or other number too large for a decimal is null, said in a notice; a text, date or other field: {…, kind: "text"|"date", count, nulls, distinct (bounded by 100,000 entries and 8 MiB of distinct text: then distinctCapped is true and a notice gives the lower bound), min, max (text by character code, dates by date)}"#),
        C::new("table.close", "Close Table", "Data › Table", |s, _| {
            s.table_layer = None;
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        C::new("table.remove", "Remove Table", "Data › Table", |s, p| {
            // The position this command took before tables had ids: refused, rather than
            // removing the first table of the name where another was meant.
            if p.get("at").is_some_and(|at| !at.is_null()) {
                return Err("\"at\" is no longer read: give the table's id as \"table\" (info.project lists the ids)".into());
            }
            let i = s.table_index(p)?;
            s.project.tables.remove(i);
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"table": name|id (a standalone table; of tables sharing a name, the name is the first)} (the old position, "at", is refused)"#),
        C::new("layer.fields", "Fields", "Data › Data Design", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no layer")?;
            Ok(json!(l.dataset.fields.iter().map(|f| json!({"name": f.name, "type": f.ty.label(), "alias": f.alias})).collect::<Vec<_>>()))
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer)}"#)
        .view()
        .when(need_feature_layer),
    ]
}

impl Session {
    fn get_color(&self, p: &Value, k: &str) -> Result<Option<Rgba>, String> {
        match ps(p, k) {
            Some(c) => Rgba::from_hex(c).map(Some).ok_or_else(|| format!("{k} must be #RRGGBB or #RRGGBBAA")),
            None => Ok(None),
        }
    }
}

/// The standalone table `layer.definitionQuery` acts on, as its position among `s.project.tables`:
/// `"table"` (name or id), or a `"layer"` string that names no layer of the map but names a table
/// (layers take precedence). Refuses when both `"layer"` and `"table"` are given.
fn table_for_definition_query(s: &Session, p: &Value) -> Result<Option<usize>, String> {
    if p.get("table").is_some_and(|t| !t.is_null()) {
        if p.get("layer").is_some_and(|l| !l.is_null()) {
            return Err("give a layer or a standalone table (\"table\"), not both".into());
        }
        return s.table_index(p).map(Some);
    }
    Ok(super::table_given_as_layer(s, p))
}

/// Polygon styling also applies to the polygon features of a mixed layer.
fn need_polygon_features(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if !l.is_raster() && l.has_geometry(GeometryType::Polygon) && !l.graphics => None,
        Some(_) => Some("this works on layers containing polygons"),
        None => Some(super::NO_ACTIVE_POLYGONS),
    }
}

/// A layer whose polygon fills No Fill hides is active.
fn need_no_fill(s: &Session) -> Option<&'static str> {
    need_polygon_features(s).or_else(|| {
        s.active_layer.and_then(|id| s.map().layer(id)).filter(|l| l.no_fill.is_none()).map(|_| "No Fill isn't on for this layer")
    })
}

/// A line or point layer is active.
fn need_lines_or_points(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if matches!(l.geometry_type(), GeometryType::Polyline | GeometryType::Point) && !l.graphics => None,
        Some(_) => Some("this works on line and point layers"),
        None => Some(super::NO_ACTIVE_LAYER),
    }
}

fn need_points(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if l.geometry_type() == GeometryType::Point && !l.graphics => None,
        Some(_) => Some("this works on point layers"),
        None => Some(super::NO_ACTIVE_LAYER),
    }
}

/// `layer.sizeBy`: sets (or removes) a classified point layer's marker size, or a line layer's
/// widths, from a numeric field ([`rustgis_map::Layer::size_by`]). What isn't given keeps the
/// mapping's, else the field's range, 4 to 24 points and area scaling for points, 0.5 to 6 points
/// growing in a straight line for lines. Desktop range scans use the background read
/// queue with progress and Cancel; synchronous adapters must dispatch off their window thread.
fn size_by(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_map::symbol_by::{MAX_SIZE, SizeBy, SizeScaling};
    // Left out, the mapping's own field (to change its other settings); null or "" removes it.
    let field = match p.get("field") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(f)) if f.is_empty() => Some(None),
        Some(Value::String(f)) => Some(Some(f.clone())),
        Some(_) => return Err("field is a field's name, or null for none".into()),
    };
    let num = |k: &str| match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => f(p, k).map(Some).ok_or_else(|| format!("{k} is a number")),
    };
    let (min, max, min_size, max_size) = (num("min")?, num("max")?, num("minSize")?, num("maxSize")?);
    let scaling = match p.get("scaling") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) => Some(SizeScaling::from_code(t).ok_or("scaling is \"area\" or \"radius\"")?),
        Some(_) => return Err("scaling is \"area\" or \"radius\"".into()),
    };
    let id = s.layer_id(p)?;
    let ahead = super::reads::take::<SizeRangeAhead>(s, &format!("layer.sizeBy:{id}"));
    #[cfg(not(target_arch = "wasm32"))]
    let on_window = s.statistics_window_thread == Some(std::thread::current().id());
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if !matches!(l.geometry_type(), GeometryType::Point | GeometryType::Polyline) || l.graphics {
        return Err("this works on line and point layers".into());
    }
    // A line layer's mapping sets its lines' widths (#3684).
    let lines = l.geometry_type() == GeometryType::Polyline;
    // Proportional Symbols already size their markers by their field: the mapping sets their
    // sizes and the values they stand for (#3387).
    if let (false, rustgis_map::Renderer::Proportional { field: own, .. }) = (lines, &l.renderer) {
        if !matches!(&field, Some(Some(f)) if l.dataset.field_index(f).is_some() && l.dataset.field_index(f) == l.dataset.field_index(own))
        {
            match field {
                None => {}
                Some(None) => {
                    return Err(
                        "Proportional Symbols are always sized by their field: layer.symbology with another type draws one size".into()
                    );
                }
                Some(Some(f)) => {
                    return Err(format!(
                        "this layer's Proportional Symbols are sized by '{own}': layer.symbology with type proportional and field '{f}' sizes them by another"
                    ));
                }
            }
        }
        if scaling.is_some_and(|sc| sc != SizeScaling::Area) {
            return Err("Proportional Symbols' areas grow with their values: their scaling is \"area\"".into());
        }
        let sizes = ProportionalSizes { min, max, min_size, max_size };
        let mut r = l.renderer.clone();
        set_proportional(&mut r, &sizes, None)?;
        let out = match &r {
            rustgis_map::Renderer::Proportional { field, min, max, min_size, max_size, .. } => json!({
                "field": field, "min": min, "max": max, "minSize": min_size, "maxSize": max_size, "scaling": SizeScaling::Area.code()
            }),
            _ => Value::Null,
        };
        l.renderer = r;
        return Ok(out);
    }
    // A field given other than the mapping's own name, spelled as it is stored (which the
    // Symbology pane sends back); else the mapping's own, which keeps the field it reads. Another
    // spelling is a name given: with a case twin it is refused, as it would read the first twin.
    let given = matches!(&field, Some(Some(f)) if l.size_by.as_ref().is_none_or(|b| b.field != *f));
    let field = match field {
        Some(field) => field,
        None => Some(l.size_by.as_ref().map(|b| b.field.clone()).ok_or("give a field: the layer has no size mapping to change")?),
    };
    let Some(field) = field else {
        l.size_by = None;
        return Ok(Value::Null);
    };
    if lines && !rustgis_map::symbol_by::SizeBy::applies_to(l) {
        return Err("width by field goes with a single symbol, Unique Values or Graduated Colors".into());
    }
    if !lines && !matches!(l.renderer, rustgis_map::Renderer::Unique { .. } | rustgis_map::Renderer::Graduated { .. }) {
        return Err(
            "size by field goes with Unique Values or Graduated Colors; a single symbol sized by a field is Proportional Symbols".into()
        );
    }
    // A name given with a case twin is refused; the mapping's own, already there, goes on reading
    // the field it reads (#1955).
    let fi = if given { super::edit::kept_field(&l.dataset, &field, "a size by field")? } else { l.dataset.field_index(&field) }
        .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{field}'")))?;
    if !l.dataset.fields.get(fi).is_some_and(|fd| fd.ty.is_numeric()) {
        return Err(format!("'{field}' is not a numeric field"));
    }
    let field = l.dataset.fields.get(fi).map(|fd| fd.name.clone()).unwrap_or(field);
    // The mapping's own where it is of the same field, else the field's range.
    let had = l.size_by.as_ref().filter(|h| l.dataset.field_index(&h.field) == Some(fi));
    let (min, max) = (min.or(had.map(|h| h.min)), max.or(had.map(|h| h.max)));
    // Both bounds from the field's own range: a field with one value has no spread to scale over.
    let both_from_range = min.is_none() && max.is_none();
    let range = if min.is_none() || max.is_none() {
        // A streamed layer holds the view's features only, so their range would be the view's.
        if l.is_streamed() {
            return Err("a size range needs all of a streamed layer: layer.loadAll first, or give min and max".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ahead.is_none() && on_window {
            return Err(
                "size range detection needs the desktop background read queue; give min and max or run layer.sizeBy in the background"
                    .into(),
            );
        }
        match ahead {
            Some(a) if a.field == fi && a.dataset.fields == l.dataset.fields && a.dataset.features.shares(&l.dataset.features) => a.range?,
            Some(a) if a.field != fi => return Err("the range read was for another field: ask again".into()),
            Some(_) => return Err("the layer changed while its size range was read: ask again".into()),
            None => size_range(&l.dataset, fi)?,
        }
    } else {
        None
    };
    let min = min.or(range.map(|r| r.0)).ok_or_else(|| format!("'{field}' has no numeric values: give min and max"))?;
    let max = max.or(range.map(|r| r.1)).ok_or_else(|| format!("'{field}' has no numeric values: give min and max"))?;
    if max <= min && both_from_range {
        return Err(format!("'{field}' has the same value ({min}) in every row, so give min and max"));
    }
    if max <= min {
        return Err(format!("max ({max}) must be above min ({min})"));
    }
    if !(max - min).is_finite() {
        return Err(format!("the range from {min} to {max} is too wide to scale sizes over"));
    }
    // A line's width takes the ends a marker's size does, as the reader does: nothing it draws is cut.
    let most = MAX_SIZE;
    let size = |v: Option<f64>, had: Option<f32>, default: f32, k: &str| -> Result<f32, String> {
        match v {
            Some(v) if (0.0..=f64::from(most)).contains(&v) => Ok(v as f32),
            Some(_) => Err(format!("{k} is from 0 to {most} points")),
            None => Ok(had.unwrap_or(default).min(most)),
        }
    };
    let prev = l.size_by.as_ref();
    let (small, large) = if lines { (0.5, 6.0) } else { (4.0, 24.0) };
    let min_size = size(min_size, prev.map(|h| h.min_size), small, "minSize")?;
    let max_size = size(max_size, prev.map(|h| h.max_size), large, "maxSize")?;
    // A line's width grows in a straight line with its value unless asked otherwise.
    let scaling = scaling.or(prev.map(|h| h.scaling)).unwrap_or(if lines { SizeScaling::Radius } else { SizeScaling::Area });
    let by = SizeBy { field, min, max, min_size, max_size, scaling };
    let out = json!({"field": by.field, "min": by.min, "max": by.max, "minSize": by.min_size, "maxSize": by.max_size, "scaling": by.scaling.code()});
    l.size_by = Some(by);
    size_hidden_notice(s, id);
    Ok(out)
}

/// The keys that set Proportional Symbols' sizes, in `layer.symbology` and `layer.sizeBy` alike.
const SIZE_KEYS: [&str; 4] = ["min", "max", "minSize", "maxSize"];

/// The sizes of Proportional Symbols and the values they stand for, as given (#3387).
struct ProportionalSizes {
    min: Option<f64>,
    max: Option<f64>,
    min_size: Option<f64>,
    max_size: Option<f64>,
}

impl ProportionalSizes {
    /// The four keys of `p`, each a number or left out (null counts as left out).
    fn read(p: &Value) -> Result<Self, String> {
        let num = |k: &str| match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => f(p, k).map(Some).ok_or_else(|| format!("{k} is a number")),
        };
        Ok(Self { min: num("min")?, max: num("max")?, min_size: num("minSize")?, max_size: num("maxSize")? })
    }
}

/// Sets the sizes and values of the Proportional Symbols `r` from `given`, as `layer.sizeBy` reads
/// them: a size left out is `kept`'s, else `r`'s own; a value left out is `r`'s own (the field's
/// range when `r` was just built). Refuses sizes outside 0 to [`MAX_SIZE`] points and, when a size
/// (a value) is given, a largest size (value) not above the smallest, leaving `r` as it was: a pair
/// out of order that a style file gave (the GeoLibre reader keeps it) doesn't stop other edits.
/// Anything but Proportional Symbols is left as it is.
///
/// [`MAX_SIZE`]: rustgis_map::symbol_by::MAX_SIZE
fn set_proportional(r: &mut Renderer, given: &ProportionalSizes, kept: Option<(f32, f32)>) -> Result<(), String> {
    use rustgis_map::symbol_by::MAX_SIZE;
    let Renderer::Proportional { min, max, min_size, max_size, .. } = r else { return Ok(()) };
    let size = |v: Option<f64>, had: f32, k: &str| -> Result<f32, String> {
        match v {
            Some(v) if (0.0..=f64::from(MAX_SIZE)).contains(&v) => Ok(v as f32),
            Some(_) => Err(format!("{k} is from 0 to {MAX_SIZE} points")),
            None => Ok(had.clamp(0.0, MAX_SIZE)),
        }
    };
    let small = size(given.min_size, kept.map_or(*min_size, |k| k.0), "minSize")?;
    let large = size(given.max_size, kept.map_or(*max_size, |k| k.1), "maxSize")?;
    if (given.min_size.is_some() || given.max_size.is_some()) && large <= small {
        return Err(format!("maxSize ({large}) must be above minSize ({small})"));
    }
    let (lo, hi) = (given.min.unwrap_or(*min), given.max.unwrap_or(*max));
    // A field with one value has no spread, which only values given can't leave.
    if (given.min.is_some() || given.max.is_some()) && hi <= lo {
        return Err(format!("max ({hi}) must be above min ({lo})"));
    }
    if !(hi - lo).is_finite() {
        return Err(format!("the range from {lo} to {hi} is too wide to scale sizes over"));
    }
    (*min, *max, *min_size, *max_size) = (lo, hi, small, large);
    Ok(())
}

/// Says when a layer's size mapping doesn't show because its points are aggregated into bins or
/// drawn as a heat map, which is drawn instead of them. Called by `layer.sizeBy` and
/// `layer.aggregation`, whichever comes second, as for a diagram
/// ([`super::diagram::hidden_notice`]).
pub(crate) fn size_hidden_notice(s: &mut Session, id: u32) {
    let text = s
        .map()
        .layer(id)
        .filter(|l| {
            // Only points are binned: a line layer kept under an aggregation setting draws its
            // widths, and clusters draw the sizes of the points alone.
            l.bins_points() && rustgis_map::symbol_by::SizeBy::applies_to(l)
        })
        .and_then(|l| {
            let by = l.size_by.as_ref()?;
            Some(format!(
                "Layer '{}': its sizes by {} don't show while its points are {}; turn Aggregation off to see them",
                crate::project::short_name(&l.name),
                by.field,
                super::diagram::aggregated_as(l)
            ))
        });
    if let Some(text) = text {
        s.notify(text, false);
    }
}

/// A size range prepared on shared rows; landing refuses edits to those rows or their fields.
struct SizeRangeAhead {
    dataset: Dataset,
    field: usize,
    range: Result<Option<(f64, f64)>, String>,
    /// Keeps the rows scanned in Undo's memory budget while the read holds them (#4191).
    _retained: crate::undo_memory::ReadRows,
}

/// Scans one numeric field once, checking Cancel and advancing progress every 1024 rows.
fn size_range(dataset: &Dataset, field: usize) -> Result<Option<(f64, f64)>, String> {
    let count = dataset.features.len();
    rustgis_data::progress::begin(count);
    let mut range: Option<(f64, f64)> = None;
    for (row, feature) in dataset.features.rows().enumerate() {
        if row % 1024 == 0 {
            rustgis_data::progress::step((count - row).min(1024)).map_err(|e| e.to_string())?;
        }
        if let Some(value) = feature.value(field).as_f64().filter(|v| v.is_finite()) {
            range = Some(range.map_or((value, value), |(lo, hi)| (lo.min(value), hi.max(value))));
        }
    }
    Ok(range)
}

/// Prepares range detection off the desktop frame only when the mapping needs bounds. Invalid
/// requests are left to the command to explain without scanning their data.
pub(crate) fn size_by_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    let layer = s.map().layer(id)?;
    let name = ps(p, "field")?;
    // A name with a case twin, which layer.sizeBy refuses unless it is the mapping's own as
    // stored, isn't read ahead.
    if layer.dataset.has_case_twin(name) && layer.size_by.as_ref().is_none_or(|b| b.field != name) {
        return None;
    }
    let field = layer.dataset.field_index(name)?;
    if !rustgis_map::symbol_by::SizeBy::applies_to(layer) || layer.is_streamed() || !layer.dataset.fields.get(field)?.ty.is_numeric() {
        return None;
    }
    if (f(p, "min").is_some() && f(p, "max").is_some())
        || layer.size_by.as_ref().is_some_and(|by| layer.dataset.field_index(&by.field) == Some(field))
    {
        return None;
    }
    let dataset = layer.dataset.clone();
    let retained = s.undo_memory.readers().retain(dataset.features.pieces().collect());
    Some(super::reads::ahead("Size by Field", format!("layer.sizeBy:{id}"), move || {
        let range = size_range(&dataset, field);
        SizeRangeAhead { dataset, field, range, _retained: retained }
    }))
}

/// `layer.symbolBy`: sets (or removes) the expressions a layer's symbol takes per feature, each
/// checked against its fields first.
fn symbol_by(s: &mut Session, p: &Value) -> CmdResult {
    const KEYS: [&str; 5] = ["size", "fill", "stroke", "strokeWidth", "angle"];
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if l.is_raster() || l.graphics {
        return Err("this works on feature layers".into());
    }
    let mut by = l.symbol_by.clone();
    for key in KEYS {
        let text = match p.get(key) {
            None => continue,
            Some(Value::Null) => None,
            Some(Value::String(t)) if t.trim().is_empty() => None,
            Some(Value::String(t)) => Some(t.clone()),
            Some(_) => return Err(format!("{key} is an expression's text, or null for none")),
        };
        if let Some(t) = &text {
            if matches!(key, "size" | "angle") && l.geometry_type() != GeometryType::Point {
                return Err(format!("{key} works on point layers"));
            }
            rustgis_data::query::parse_with_diagnostics(t, &l.dataset)
                .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, key))?;
        }
        let slot = match key {
            "size" => &mut by.size,
            "fill" => &mut by.fill,
            "stroke" => &mut by.stroke,
            "strokeWidth" => &mut by.stroke_width,
            _ => &mut by.angle,
        };
        *slot = text;
    }
    l.symbol_by = by;
    let b = &l.symbol_by;
    Ok(json!({"size": b.size, "fill": b.fill, "stroke": b.stroke, "strokeWidth": b.stroke_width, "angle": b.angle}))
}

/// `layer.lineStrokes`: sets a line layer's stacked strokes, or one class's own.
fn line_strokes(s: &mut Session, p: &Value) -> CmdResult {
    let mut adjusted = 0usize;
    let class = class_ref(p)?;
    let list = p.get("strokes").and_then(Value::as_array).ok_or("strokes is a list of strokes ([] for the single stroke)")?;
    if list.len() > MAX_STROKES {
        return Err(format!("at most {MAX_STROKES} strokes"));
    }
    // Refused before the strokes are read: a call on the wrong layer or class keeps none of their
    // images.
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let points = l.geometry_type() == GeometryType::Point;
    if !(points || l.geometry_type() == GeometryType::Polyline) || l.graphics {
        return Err("this works on line and point layers".into());
    }
    // The strokes as they are, to tell what a call changes.
    let before: Vec<LineStroke> = match &class {
        Some(c) => l.renderer.class_strokes(c)?.to_vec(),
        None => l.line_strokes.clone(),
    };
    let (mut strokes, mut new) = (Vec::with_capacity(list.len()), Vec::new());
    // Strokes drawn as markers or an arrow that now hold a cap, join or dash other than they had
    // (given, or the default for one left out), which they keep but don't draw with.
    let mut undrawn_line_keys = 0;
    // Each stroke's markers, read once every stroke's other fields are: a call refused for any of
    // them checks no new image, so it spends none of the run's image budget.
    let mut marks: Vec<Option<&Value>> = Vec::with_capacity(list.len());
    let mut ignored: Vec<&str> = Vec::new();
    // The keys in `ignored`, to keep each once however many a call gives.
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut unseen_arrows = 0;
    for (i, v) in list.iter().enumerate() {
        let o = v.as_object().ok_or_else(|| format!("stroke {} is not an object", i + 1))?;
        let color = match o.get("color") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) => {
                Some(Rgba::from_hex(c).ok_or_else(|| format!("stroke {}: color must be #RRGGBB or #RRGGBBAA", i + 1))?)
            }
            Some(_) => return Err(format!("stroke {}: color must be #RRGGBB or #RRGGBBAA", i + 1)),
        };
        let num = |k: &str| -> Result<Option<f32>, String> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(None),
                // Brought into range before narrowing, so 1e300 is the largest width, not infinity.
                Some(v) => v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .map(|x| Some(x.clamp(-1e6, 1e6) as f32))
                    .ok_or_else(|| format!("stroke {}: {k} is a number", i + 1)),
            }
        };
        let cap = match o.get("cap") {
            None | Some(Value::Null) => LineCap::default(),
            Some(Value::String(c)) => LineCap::from_code(c).ok_or_else(|| format!("stroke {}: unknown cap '{c}'", i + 1))?,
            Some(_) => return Err(format!("stroke {}: cap is \"round\", \"flat\" or \"square\"", i + 1)),
        };
        let join = match o.get("join") {
            None | Some(Value::Null) => LineJoin::default(),
            Some(Value::String(j)) => LineJoin::from_code(j).ok_or_else(|| format!("stroke {}: unknown join '{j}'", i + 1))?,
            Some(_) => return Err(format!("stroke {}: join is \"round\", \"miter\" or \"bevel\"", i + 1)),
        };
        let level = match o.get("level") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_u64()
                    .and_then(|l| u8::try_from(l).ok())
                    .ok_or_else(|| format!("stroke {}: level is a whole number from 0 to 255", i + 1))?,
            ),
        };
        let bad_dash = || {
            format!(
                "stroke {}: dash is a list of 1 to {} lengths in points (dash, gap, …), each 0 to {}, not all 0",
                i + 1,
                rustgis_map::symbology::MAX_DASH_STEPS,
                rustgis_map::symbology::MAX_DASH_STEP
            )
        };
        // A pattern out of range is an error here, so a script learns of it; a project file's is
        // repaired with a loss notice (`de_stroke_dash`), so a hand-edited file still opens.
        let dash = match o.get("dash") {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => {
                let steps: Vec<f32> =
                    a.iter().map(|v| v.as_f64().map(|x| x.clamp(-1e6, 1e6) as f32)).collect::<Option<_>>().ok_or_else(bad_dash)?;
                Some(rustgis_map::symbology::Dash::new(&steps).ok_or_else(bad_dash)?)
            }
            Some(_) => return Err(bad_dash()),
        };
        // A point draws marks only: a line stroke would draw nothing there.
        if points && o.get("markers").is_none_or(Value::is_null) {
            return Err(format!("stroke {}: a point layer's strokes are markers", i + 1));
        }
        marks.push(o.get("markers").filter(|m| !m.is_null()));
        let arrow = match o.get("arrow") {
            None | Some(Value::Null) => None,
            Some(a) => {
                let (arrow, unknown) = line_arrow(a).map_err(|e| format!("stroke {}: arrow: {e}", i + 1))?;
                ignored.extend(unknown.into_iter().filter(|k| seen.insert(*k)));
                unseen_arrows += usize::from(points);
                Some(arrow)
            }
        };
        let (width, offset) = (num("width")?, num("offset")?.unwrap_or(0.0));
        let was = before.get(i).copied().unwrap_or_default();
        let drawn_as_marks = arrow.is_some() || marks.last().is_some_and(Option::is_some);
        undrawn_line_keys += usize::from(drawn_as_marks && (cap != was.cap || join != was.join || dash != was.dash));
        strokes.push(LineStroke { color, width, offset, cap, join, level, dash, markers: None, arrow });
    }
    // Every stroke's markers read without their images first, then those checked: a call refused
    // for a later stroke's markers checks no new image either (one kept already and refused is
    // found refused when its stroke's turn comes).
    for (i, m) in marks.iter().enumerate() {
        if let Some(m) = m {
            line_markers(m, None).map_err(|e| format!("stroke {}: markers: {e}", i + 1))?;
        }
    }
    for (i, (st, m)) in strokes.iter_mut().zip(marks.iter().copied()).enumerate() {
        if let Some(m) = m {
            st.markers = Some(line_markers(m, Some(&mut new)).map_err(|e| format!("stroke {}: markers: {e}", i + 1))?);
        }
        let (kept, changed) = st.clamped_counted();
        *st = kept;
        adjusted = adjusted.saturating_add(changed);
    }
    // Every stroke checked: their new images are kept.
    let slots = strokes.iter_mut().filter_map(|st: &mut LineStroke| match st.markers.as_mut().map(|m| &mut m.mark) {
        Some(LineMark::Marker(Marker::Picture(p))) => Some(p),
        _ => None,
    });
    keep_pictures(slots, new)?;
    for (st, m) in strokes.iter_mut().zip(marks) {
        if let (Some(LineMarkers { mark: LineMark::Marker(marker), .. }), Some(m)) = (st.markers.as_mut(), m) {
            keep_font(marker, m);
        }
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let n = strokes.len();
    match class {
        Some(c) => l.renderer.set_class_strokes(&c, strokes)?,
        None => l.line_strokes = strokes,
    }
    let name = l.name.clone();
    if adjusted > 0 {
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedRepaired,
            crate::notice_text::NoticeText::format(
                "{layer}: {n} line stroke setting(s) brought into range",
                [("layer", name.into()), ("n", adjusted.to_string().into())],
            ),
        );
    }
    if let Some(said) = crate::ignored_keys("layer.lineStrokes arrow", ignored, ARROW_KEYS) {
        s.notify(said, false);
    }
    if undrawn_line_keys > 0 {
        s.notify(
            format!("{undrawn_line_keys} stroke(s) drawn as markers or an arrow now hold a cap, join or dash other than before, which the strokes aren't drawn with: they apply to a line"),
            false,
        );
    }
    if unseen_arrows > 0 {
        s.notify(format!("{unseen_arrows} arrow(s) kept on a point layer's strokes but not drawn: a point draws its markers only"), false);
    }
    Ok(json!({"strokes": n}))
}

/// The keys a stroke's `arrow` reads ([`line_arrow`]).
pub(crate) const ARROW_KEYS: &[&str] =
    &["startWidth", "endWidth", "headLength", "headThickness", "heads", "half", "curved", "perSegment", "outline"];

/// The alpha a polygon fill gets back when No Fill is turned off: a new polygon symbol's.
fn shown_fill_alpha() -> u8 {
    rustgis_map::Symbol::default_for(GeometryType::Polygon, 0).fill.a()
}

/// The one transparent fill No Fill lays over a layer's symbols.
fn no_fill_override() -> rustgis_map::fills::FillLayer {
    rustgis_map::fills::FillLayer { color: Some(Rgba::rgb(0, 0, 0).with_alpha(0)), ..Default::default() }
}

/// Takes the classes' own fill stacks off the renderer, for No Fill to keep.
fn take_class_fills(r: &mut Renderer) -> Vec<(ClassRef, Vec<rustgis_map::fills::FillLayer>)> {
    match r {
        Renderer::Unique { class_fills, other_fills, .. } => std::mem::take(class_fills)
            .into_iter()
            .map(|(v, f)| (ClassRef::Value(v), f))
            .chain([(ClassRef::Other, std::mem::take(other_fills))])
            .filter(|(_, f)| !f.is_empty())
            .collect(),
        Renderer::Graduated { class_fills, .. } => std::mem::take(class_fills).into_iter().map(|(i, f)| (ClassRef::Index(i), f)).collect(),
        _ => Vec::new(),
    }
}

/// No Fill on again: hides what was shown since it was turned on, keeping it for Restore Fill in
/// place of what was kept for the same class or symbol. `None` when nothing was shown, else how
/// many kept fill stacks (the layer's, a class's) the newer ones replaced, for a notice. Nothing
/// shown leaves the saved state as it was, so a project saved by an earlier RustGIS keeps saying
/// that nothing was kept.
fn hide_again(l: &mut rustgis_map::Layer) -> Option<usize> {
    // A class's own fills, set since: hidden on either path (they draw over the symbol's fill).
    let shown = take_class_fills(&mut l.renderer);
    // On the symbols path the layer's own fill layers are drawn, so those shown since are hidden
    // too (the override path keeps its own, which No Fill replaces).
    let symbols = l.no_fill == Some(NoFill::Symbols);
    let mut symbol_shown = false;
    if symbols {
        l.renderer.map_symbols(|sym| symbol_shown |= sym.fill.a() > 0);
    }
    let stack_shown = symbols && !l.fill_layers.is_empty();
    if shown.is_empty() && !symbol_shown && !stack_shown {
        return None;
    }
    // Started over none (a project saved with No Fill on by a RustGIS that kept nothing), the
    // record holds only what this hides, so Restore Fill still says the rest wasn't kept.
    let hidden = l.hidden_fills.get_or_insert_with(|| HiddenFills { partial: true, ..HiddenFills::default() });
    let mut replaced = 0;
    for (class, f) in shown {
        match hidden.class_fills.iter_mut().find(|(c, _)| *c == class) {
            Some(kept) => {
                replaced += usize::from(!kept.1.is_empty());
                kept.1 = f;
            }
            None => hidden.class_fills.push((class, f)),
        }
    }
    if symbols {
        if stack_shown {
            replaced += usize::from(!hidden.fills.is_empty());
            hidden.fills = std::mem::take(&mut l.fill_layers);
        }
        // A symbol's fill shown since: hidden again, at the opacity it was shown at.
        let mut now = 0;
        l.renderer.map_symbols(|_| now += 1);
        let matched = hidden.alphas.len() == now;
        let mut i = 0;
        l.renderer.map_symbols(|sym| {
            if sym.fill.a() > 0 {
                if let Some(a) = hidden.alphas.get_mut(i).filter(|_| matched) {
                    *a = sym.fill.a();
                }
                sym.fill = sym.fill.with_alpha(0);
            }
            i += 1;
        });
    }
    Some(replaced)
}

/// What turning No Fill off drops, for a notice: the fills and opacities it hid, which Restore
/// Fill would put back. `None` when it hid none.
fn dropped_by_no_fill(l: &rustgis_map::Layer) -> Option<String> {
    let n = hidden_fill_count(l);
    (n > 0).then(|| format!("{}: turning No Fill off drops {n} hidden fill(s) that Restore Fill can't put back", l.name))
}

/// How many fills No Fill hid on `l` that Restore Fill would put back.
pub(crate) fn hidden_fill_count(l: &rustgis_map::Layer) -> usize {
    let Some(hidden) = l.hidden_fills.as_ref() else { return 0 };
    let shown_opacities = hidden.alphas.iter().filter(|a| **a > 0).count();
    hidden.class_fills.len() + usize::from(!hidden.fills.is_empty()) + shown_opacities
}

/// Says what [`dropped_by_no_fill`] found, if anything.
fn notify_dropped(s: &mut Session, dropped: Option<String>) {
    if let Some(text) = dropped {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedHiddenFill, text.into());
    }
}

/// Says the notice [`end_no_fill_for_new_renderer`] gave, a loss, if it gave one.
pub(crate) fn notify_no_fill_dropped(s: &mut Session, dropped: Option<String>) {
    notify_dropped(s, dropped);
}

/// Turns No Fill off for a command that gives the layer a new renderer, whose own fills are drawn:
/// what it hid no longer matches, so it is dropped. The notice for that, if anything was hidden.
pub(crate) fn end_no_fill_for_new_renderer(l: &mut rustgis_map::Layer) -> Option<String> {
    let dropped = dropped_by_no_fill(l);
    take_no_fill(l);
    dropped
}

/// Turns No Fill off, dropping its override if it laid one, and says how it was on. The caller
/// shows the symbols' fills on the other path, where only it knows which.
fn take_no_fill(l: &mut rustgis_map::Layer) -> Option<NoFill> {
    l.hidden_fills = None;
    let hidden = l.no_fill.take();
    if hidden == Some(NoFill::Override) && is_no_fill_override(&l.fill_layers) {
        l.fill_layers.clear();
    }
    hidden
}

/// Whether the fills are No Fill's own, rather than a transparent fill chosen with `layer.fillLayers`.
fn is_no_fill_override(fills: &[rustgis_map::fills::FillLayer]) -> bool {
    let o = no_fill_override();
    matches!(fills, [f] if matches!(f.pattern, rustgis_map::fills::FillPattern::Solid) && f.color == o.color)
}

/// The symbol of one class, for its own fills.
fn class_symbol<'a>(r: &'a mut Renderer, class: &ClassRef) -> Option<&'a mut rustgis_map::Symbol> {
    match (r, class) {
        (Renderer::Unique { classes, .. }, ClassRef::Value(v)) => classes.iter_mut().find(|(k, _)| k == v).map(|(_, s)| s),
        (Renderer::Unique { other, .. }, ClassRef::Other) => Some(other),
        (Renderer::Graduated { symbols, .. }, ClassRef::Index(i)) => symbols.get_mut(*i),
        _ => None,
    }
}

/// A symbol's fill No Fill made transparent, shown again in its own colour.
pub(super) fn show_fill(sym: &mut rustgis_map::Symbol) {
    if sym.fill.a() == 0 {
        sym.fill = sym.fill.with_alpha(shown_fill_alpha());
    }
}

/// Restore Fill: what No Fill hid comes back from what it kept, except what was set since: the
/// layer's own fills and each class's where it has none now, or, on the symbols path, each fill
/// still transparent at the opacity it had. Says what it couldn't put back, as when No Fill was
/// turned on by a RustGIS that kept nothing.
fn restore_fill(l: &mut rustgis_map::Layer) -> Result<Vec<String>, String> {
    let hidden = l.hidden_fills.take();
    let kept = hidden.as_ref().is_some_and(|h| !h.partial);
    let HiddenFills { alphas, fills, class_fills, .. } = hidden.unwrap_or_default();
    let mut notes = Vec::new();
    let mode = take_no_fill(l);
    if mode.is_some() {
        let mut kept_own = 0;
        for (class, f) in class_fills {
            // A class gone since, or given fills of its own, stays as it is.
            if l.renderer.class_fills(&class).is_ok_and(<[_]>::is_empty) {
                l.renderer.set_class_fills(&class, f)?;
            } else {
                kept_own += 1;
            }
        }
        if kept_own > 0 {
            notes.push(format!(
                "{}: Restore Fill didn't put back the fills No Fill hid for {kept_own} class(es), as each has fills of its own now or is gone",
                l.name
            ));
        }
    }
    match mode {
        Some(NoFill::Override) => {
            put_back_layer_fills(l, fills, &mut notes);
            if !kept {
                // Whether there were any isn't known either.
                notes.push(format!(
                    "{}: Restore Fill couldn't put back fill layers the layer or its classes may have had before No Fill, as the project didn't keep them; add any again with Fill Layers",
                    l.name
                ));
            }
        }
        Some(NoFill::Symbols) => {
            // The layer's own fill layers, hidden by a No Fill on again, come back where none are set.
            put_back_layer_fills(l, fills, &mut notes);
            let mut now = 0;
            l.renderer.map_symbols(|_| now += 1);
            // Kept for other symbols (classes changed since), or none: a new polygon symbol's.
            let changed_since = kept && alphas.len() != now;
            let mut was = if alphas.len() == now { alphas } else { Vec::new() }.into_iter();
            let mut guessed = 0;
            l.renderer.map_symbols(|s| {
                let a = was.next();
                if s.fill.a() == 0 {
                    guessed += usize::from(a.is_none());
                    s.fill = s.fill.with_alpha(a.unwrap_or_else(shown_fill_alpha));
                }
            });
            if guessed > 0 {
                let why = if changed_since {
                    "the layer's classes changed since No Fill, so the opacities it kept don't match them"
                } else {
                    // Kept by none of the No Fills: from before the first (an earlier RustGIS's),
                    // or shown and hidden again since.
                    "the opacity they had before No Fill hid them wasn't kept"
                };
                notes.push(format!(
                    "{}: Restore Fill shows {guessed} fill(s) at the default opacity ({}), as {why}",
                    l.name,
                    shown_fill_alpha()
                ));
            }
        }
        None => {}
    }
    Ok(notes)
}

/// The layer's renderer with what No Fill hid put back, as Restore Fill would: a style saved from
/// the layer keeps its fills (No Fill is a way of drawing the layer, not part of its symbology).
/// Also how many it couldn't put back: class stacks (the class has fills of its own now, or is
/// gone) and symbols' opacities (not kept, or kept for other classes), for a notice.
pub(crate) fn renderer_with_fills(l: &rustgis_map::Layer) -> (Renderer, usize) {
    let mut r = l.renderer.clone();
    if l.no_fill.is_none() {
        return (r, 0);
    }
    let mut left_out = 0;
    let (class_fills, alphas) = match &l.hidden_fills {
        Some(h) => (h.class_fills.as_slice(), h.alphas.as_slice()),
        None => (&[][..], &[][..]),
    };
    for (class, f) in class_fills {
        let placed = r.class_fills(class).is_ok_and(<[_]>::is_empty) && r.set_class_fills(class, f.clone()).is_ok();
        left_out += usize::from(!placed);
    }
    if l.no_fill == Some(NoFill::Symbols) {
        let mut now = 0;
        r.map_symbols(|_| now += 1);
        let mut was = alphas.iter().filter(|_| alphas.len() == now);
        r.map_symbols(|s| {
            let a = was.next();
            if s.fill.a() == 0 {
                match a {
                    Some(a) => s.fill = s.fill.with_alpha(*a),
                    None => left_out += 1,
                }
            }
        });
    }
    (r, left_out)
}

/// The opacity a colour swatch shows for a fill No Fill made transparent: the one Restore Fill
/// gives it back (the default when that wasn't kept), so that a colour picked from the swatch is
/// drawn as Restore Fill would draw it, not kept at No Fill's 0 (#2308). The layer's base symbol,
/// or `class`'s. `None` for a fill No Fill doesn't hide that way, which the swatch shows as it is.
/// It reads in place, without a copy of the renderer: the swatches ask for it every frame.
pub fn hidden_fill_opacity(l: &rustgis_map::Layer, class: Option<&ClassRef>) -> Option<u8> {
    if l.no_fill != Some(NoFill::Symbols) {
        return None;
    }
    let (at, count, now) = symbol_slot(&l.renderer, class)?;
    // A fill shown since (given a colour of its own while No Fill was on) is drawn as it is.
    if now > 0 {
        return None;
    }
    // Kept only while they still match the symbols, as Restore Fill needs.
    let kept = l.hidden_fills.as_ref().filter(|h| h.alphas.len() == count).and_then(|h| h.alphas.get(at).copied());
    Some(kept.unwrap_or_else(shown_fill_alpha))
}

/// Where the layer's base symbol (as [`Renderer::base_symbol`] picks it), or `class`'s, comes
/// among [`Renderer::map_symbols`]', which is the order No Fill keeps their opacities in; how many
/// symbols that walks; and the symbol's fill opacity now.
fn symbol_slot(r: &Renderer, class: Option<&ClassRef>) -> Option<(usize, usize, u8)> {
    let at = match (r, class) {
        (_, Some(c)) => symbol_position(r, c)?,
        (Renderer::Graduated { symbols, .. }, None) => symbols.len().checked_sub(1)?,
        (_, None) => 0,
    };
    let (symbol, count) = match r {
        Renderer::Single(s) | Renderer::Proportional { base: s, .. } => ((at == 0).then_some(s), 1),
        Renderer::Unique { classes, other, .. } => {
            (if at == classes.len() { Some(other) } else { classes.get(at).map(|(_, s)| s) }, classes.len() + 1)
        }
        Renderer::Graduated { symbols, .. } => (symbols.get(at), symbols.len()),
    };
    Some((at, count, symbol?.fill.a()))
}

/// The layer's own fill layers No Fill hid come back unless it has fill layers of its own now;
/// those stay, and a note says the hidden ones weren't put back.
fn put_back_layer_fills(l: &mut rustgis_map::Layer, fills: Vec<rustgis_map::fills::FillLayer>, notes: &mut Vec<String>) {
    if l.fill_layers.is_empty() {
        l.fill_layers = fills;
    } else if !fills.is_empty() {
        notes.push(format!(
            "{}: Restore Fill didn't put back the layer's {} fill layer(s) No Fill hid, as the layer has fill layers of its own now",
            l.name,
            fills.len()
        ));
    }
}

/// Where a class's symbol comes among [`Renderer::map_symbols`]' (as [`class_symbol`] finds it).
fn symbol_position(r: &Renderer, class: &ClassRef) -> Option<usize> {
    match (r, class) {
        (Renderer::Unique { classes, .. }, ClassRef::Value(v)) => classes.iter().position(|(k, _)| k == v),
        (Renderer::Unique { classes, .. }, ClassRef::Other) => Some(classes.len()),
        (Renderer::Graduated { symbols, .. }, ClassRef::Index(i)) => (*i < symbols.len()).then_some(*i),
        _ => None,
    }
}

/// "fills" or "strokes" when the layer's own stack (`fill_layers` of a polygon layer, `line_strokes` of a
/// line or point layer), which the classes without a stack of their own are drawn from, hides the
/// symbol's colors, which a color scheme sets ([`rustgis_map::symbology::stack_hides_symbol`]).
fn layer_stack_hiding_symbol(l: &rustgis_map::Layer, g: GeometryType) -> Option<&'static str> {
    rustgis_map::symbology::stack_hides_symbol(g, &l.fill_layers, &l.line_strokes).then_some(if g == GeometryType::Polygon {
        "fills"
    } else {
        "strokes"
    })
}

/// `layer.fillLayers`: a polygon layer's stacked fills (or a class's own, with `value`, `index`
/// or `other`), bottom first; `[]` goes back to the symbol's single fill.
fn fill_layers(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_map::fills::{FillLayer, FillPattern, GradientPoint, GradientShape, MAX_FILLS, Spread, Stop, Stops};
    let class = class_ref(p)?;
    let list = p.get("fills").and_then(Value::as_array).ok_or("fills is a list of fills ([] for the symbol's single fill)")?;
    if list.len() > MAX_FILLS {
        return Err(format!("at most {MAX_FILLS} fills"));
    }
    // Refused before the fills are read: a call on the wrong layer or class keeps none of their
    // images.
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if !l.has_geometry(GeometryType::Polygon) || l.graphics || l.is_raster() {
        return Err("this works on layers containing polygons".into());
    }
    if let Some(c) = &class {
        l.renderer.class_fills(c)?;
    }
    let (mut fills, mut new) = (Vec::with_capacity(list.len()), Vec::new());
    // The fills with an image, checked once every fill is read: a call refused for any field
    // checks no new image, so it spends none of the run's image budget.
    let mut images: Vec<(usize, &Value)> = Vec::new();
    for (i, v) in list.iter().enumerate() {
        let n = i + 1;
        let o = v.as_object().ok_or_else(|| format!("fill {n} is not an object"))?;
        let hex = |k: &str| -> Result<Option<Rgba>, String> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(c)) => Rgba::from_hex(c).map(Some).ok_or_else(|| format!("fill {n}: {k} must be #RRGGBB or #RRGGBBAA")),
                Some(_) => Err(format!("fill {n}: {k} must be #RRGGBB or #RRGGBBAA")),
            }
        };
        // Brought into range before narrowing, so 1e300 is the largest, not infinity.
        let number = |v: &Value| v.as_f64().filter(|x| x.is_finite()).map(|x| x.clamp(-1e6, 1e6) as f32);
        let num = |k: &str, default: f32| -> Result<f32, String> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(default),
                Some(v) => number(v).ok_or_else(|| format!("fill {n}: {k} is a number")),
            }
        };
        // A number for both ways, or [across, down].
        let pair = |k: &str, default: [f32; 2]| -> Result<[f32; 2], String> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(default),
                Some(Value::Array(a)) => match a.as_slice() {
                    [x, y] => match (number(x), number(y)) {
                        (Some(x), Some(y)) => Ok([x, y]),
                        _ => Err(format!("fill {n}: {k} is a number or [across, down]")),
                    },
                    _ => Err(format!("fill {n}: {k} is a number or [across, down]")),
                },
                Some(v) => number(v).map(|x| [x, x]).ok_or_else(|| format!("fill {n}: {k} is a number or [across, down]")),
            }
        };
        not_empty(o.get("image")).map_err(|e| format!("fill {n}: {e}"))?;
        // An image is a dots fill's marker: another pattern would drop it.
        if o.get("image").is_some_and(|v| !v.is_null()) && o.get("pattern").and_then(Value::as_str) != Some("dots") {
            return Err(format!("fill {n}: an image is a dots fill's marker"));
        }
        let pattern = match o.get("pattern").filter(|v| !v.is_null()).map(|v| v.as_str()) {
            None | Some(Some("solid")) => FillPattern::Solid,
            Some(Some("hatch")) => FillPattern::Hatch {
                angle: num("angle", 0.0)?,
                spacing: num("spacing", 8.0)?,
                width: num("width", 1.0)?,
                offset: num("offset", 0.0)?,
            },
            Some(Some("dots")) => {
                let image = o.get("image").is_some_and(|v| !v.is_null());
                let marker = match o.get("marker") {
                    None | Some(Value::Null) => Marker::Circle,
                    // Its `image` says which.
                    Some(Value::String(m)) if m.trim().eq_ignore_ascii_case("image") => {
                        if !image {
                            return Err(format!("fill {n}: an image marker needs its image"));
                        }
                        Marker::Circle
                    }
                    Some(Value::String(m)) => Marker::ALL
                        .into_iter()
                        .find(|s| s.label().eq_ignore_ascii_case(m.trim()))
                        .ok_or_else(|| format!("fill {n}: unknown marker '{m}'"))?,
                    Some(_) => {
                        return Err(format!(
                            "fill {n}: marker is \"circle\", \"square\", \"triangle\", \"diamond\", \"star\" or \"image\""
                        ));
                    }
                };
                image_alone(o, "marker").map_err(|e| format!("fill {n}: {e}"))?;
                // A character of a font instead of a shape, as `layer.marker` takes it.
                let marker = match character(v).map_err(|e| format!("fill {n}: {e}"))? {
                    Some(_) if o.get("marker").is_some_and(|m| !m.is_null()) => {
                        return Err(format!("fill {n}: give a marker or a char, not both"));
                    }
                    // In the label font until the call's images are kept ([`keep_font`]).
                    Some(c) => Marker::Char(Glyph::new(c, "")),
                    None => match picture(v, None).map_err(|e| format!("fill {n}: {e}"))? {
                        Some(img) => {
                            images.push((i, v));
                            Marker::Picture(img)
                        }
                        None => marker,
                    },
                };
                FillPattern::Dots {
                    marker,
                    size: num("size", 3.0)?,
                    outline: hex("outline")?,
                    outline_width: num("outlineWidth", 0.0)?,
                    spacing: pair("spacing", [8.0, 8.0])?,
                    displacement: pair("displacement", [0.0, 0.0])?,
                    offset: pair("offset", [0.0, 0.0])?,
                }
            }
            Some(Some(kind @ ("gradient" | "shapeburst"))) => {
                let color2 = hex("color2")?.unwrap_or(Rgba::rgb(255, 255, 255));
                let stops = match o.get("stops") {
                    None | Some(Value::Null) => Stops::default(),
                    Some(Value::Array(a)) if a.len() <= rustgis_map::fills::MAX_STOPS => {
                        let mut list = Vec::with_capacity(a.len());
                        for st in a {
                            let bad = || format!("fill {n}: each stop is [0..1, \"#RRGGBB\" or \"#RRGGBBAA\"]");
                            let [at, c] = st.as_array().map(Vec::as_slice).unwrap_or_default() else { return Err(bad()) };
                            let at = number(at).ok_or_else(bad)?;
                            let color = c.as_str().and_then(Rgba::from_hex).ok_or_else(bad)?;
                            list.push(Stop { at, color });
                        }
                        Stops::new(list)
                    }
                    Some(_) => {
                        return Err(format!("fill {n}: stops is a list of at most {} [0..1, \"#RRGGBB\"]", rustgis_map::fills::MAX_STOPS));
                    }
                };
                let flag = |k: &str| -> Result<bool, String> {
                    match o.get(k) {
                        None | Some(Value::Null) => Ok(false),
                        Some(Value::Bool(b)) => Ok(*b),
                        Some(_) => Err(format!("fill {n}: {k} is true or false")),
                    }
                };
                let discrete = flag("discrete")?;
                if kind == "shapeburst" {
                    let blur = num("blur", 0.0)?;
                    if !(0.0..=f32::from(rustgis_map::fills::MAX_BURST_BLUR)).contains(&blur) {
                        return Err(format!("fill {n}: blur is 0 to {}", rustgis_map::fills::MAX_BURST_BLUR));
                    }
                    let distance = match o.get("distance") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(
                            number(v).filter(|d| *d >= 0.0).ok_or_else(|| format!("fill {n}: distance is points (0 or more) or null"))?,
                        ),
                    };
                    FillPattern::Shapeburst {
                        color2,
                        stops,
                        discrete,
                        distance,
                        blur: blur.round() as u8,
                        ignore_rings: flag("ignoreRings")?,
                    }
                } else {
                    let point = |k: &str, default: [f32; 2]| -> Result<GradientPoint, String> {
                        match o.get(k) {
                            None | Some(Value::Null) => Ok(GradientPoint::At(default)),
                            Some(Value::String(c)) if c.eq_ignore_ascii_case("centroid") => Ok(GradientPoint::CENTROID),
                            Some(_) => pair(k, default)
                                .map(GradientPoint::At)
                                .map_err(|_| format!("fill {n}: {k} is [across, down] (0..1 in the box) or \"centroid\"")),
                        }
                    };
                    let word = |k: &str, words: &[&str]| -> Result<usize, String> {
                        match o.get(k) {
                            None | Some(Value::Null) => Ok(0),
                            Some(Value::String(w)) => words.iter().position(|x| x.eq_ignore_ascii_case(w.trim())).ok_or_else(|| {
                                format!("fill {n}: {k} is {}", words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(", "))
                            }),
                            Some(_) => {
                                Err(format!("fill {n}: {k} is {}", words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join(", ")))
                            }
                        }
                    };
                    let shape = [GradientShape::Linear, GradientShape::Radial, GradientShape::Conical]
                        .get(word("shape", &["linear", "radial", "conical"])?)
                        .copied()
                        .unwrap_or_default();
                    let spread = [Spread::Pad, Spread::Reflect, Spread::Repeat]
                        .get(word("spread", &["pad", "reflect", "repeat"])?)
                        .copied()
                        .unwrap_or_default();
                    FillPattern::Gradient {
                        shape,
                        color2,
                        stops,
                        discrete,
                        from: point("from", [0.5, 0.0])?,
                        to: point("to", [0.5, 1.0])?,
                        spread,
                        angle: num("angle", 0.0)?,
                        in_view: flag("inView")?,
                    }
                }
            }
            Some(_) => return Err(format!("fill {n}: pattern is \"solid\", \"hatch\", \"dots\", \"gradient\" or \"shapeburst\"")),
        };
        let level = match o.get("level") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_u64().and_then(|l| u8::try_from(l).ok()).ok_or_else(|| format!("fill {n}: level is a whole number from 0 to 255"))?,
            ),
        };
        fills.push(FillLayer { level, color: hex("color")?, pattern }.clamped());
    }
    for (i, v) in images {
        let img = picture(v, Some(&mut new)).map_err(|e| format!("fill {}: {e}", i + 1))?;
        if let (Some(img), Some(FillPattern::Dots { marker, .. })) = (img, fills.get_mut(i).map(|f: &mut FillLayer| &mut f.pattern)) {
            *marker = Marker::Picture(img);
        }
    }
    // Every fill checked: their new images are kept.
    let slots = fills.iter_mut().filter_map(|f: &mut FillLayer| match &mut f.pattern {
        FillPattern::Dots { marker: Marker::Picture(p), .. } => Some(p),
        _ => None,
    });
    keep_pictures(slots, new)?;
    for (f, v) in fills.iter_mut().zip(list) {
        if let FillPattern::Dots { marker, .. } = &mut f.pattern {
            keep_font(marker, v);
        }
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // A fill in the symbol's colour, or the symbol's own fill ([]), asked for after No Fill: the
    // symbols' fills are shown again, or they would draw nothing (#1301). A class's fills show
    // that class's alone.
    let in_symbol_colour = fills.is_empty() || fills.iter().any(|f| f.color.is_none());
    let hidden = l.no_fill;
    let count = fills.len();
    let mut dropped = None;
    match class {
        Some(c) => {
            // Without fills of its own the class takes the layer's, which No Fill's override
            // hides: a solid fill in the symbol's colour instead.
            let fills =
                if fills.is_empty() && hidden == Some(NoFill::Override) { vec![rustgis_map::fills::FillLayer::default()] } else { fills };
            l.renderer.set_class_fills(&c, fills)?;
            if in_symbol_colour && hidden == Some(NoFill::Symbols) {
                class_symbol(&mut l.renderer, &c).into_iter().for_each(show_fill);
            }
        }
        None => {
            if in_symbol_colour && hidden == Some(NoFill::Symbols) {
                l.renderer.map_symbols(show_fill);
                dropped = dropped_by_no_fill(l);
                take_no_fill(l);
            }
            // Fills set here replace No Fill's own, even transparent ones.
            if hidden == Some(NoFill::Override) {
                dropped = dropped_by_no_fill(l);
                take_no_fill(l);
            }
            l.fill_layers = fills;
        }
    }
    notify_dropped(s, dropped);
    Ok(json!({"fills": count}))
}

/// A character marker's `char` (its first character), if given.
fn character(p: &Value) -> Result<Option<char>, String> {
    match p.get("char") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(c)) => c.chars().next().map(Some).ok_or_else(|| "char is a character".into()),
        Some(_) => Err("char is a character".into()),
    }
}

/// A line marker's or a dot fill's `image` named with a shape, a character or a hash mark under
/// `key` (`"mark"`, `"marker"`), or with a `char`: refused before the image is kept.
fn image_alone(o: &serde_json::Map<String, Value>, key: &str) -> Result<(), String> {
    not_empty(o.get("image"))?;
    let other = o.get("char").is_some_and(|c| !c.is_null())
        || o.get(key).and_then(Value::as_str).is_some_and(|m| !m.trim().eq_ignore_ascii_case("image"));
    if o.get("image").is_some_and(|v| !v.is_null()) && other {
        return Err(format!("give a {key}, a char or an image, only one"));
    }
    Ok(())
}

/// An `image` given as `""` (or blanks): refused as empty, before anything else it's named with
/// is weighed against it.
fn not_empty(image: Option<&Value>) -> Result<(), String> {
    if image.and_then(Value::as_str).is_some_and(|b64| b64.trim().is_empty()) {
        return Err("image is empty: give a PNG, JPEG or SVG image as base64, or leave it out".into());
    }
    Ok(())
}

/// An `image` (`layer.marker`'s, a line marker's, a dot fill's): a PNG, JPEG or SVG image as
/// base64, which must decode. One kept already is returned where it draws; a new one is only
/// checked, its base64 put in `new` and an empty picture returned in its place, for
/// [`keep_pictures`] to keep once the whole call is checked: a call refused for a later stroke or
/// fill keeps none of its images.
/// `new: None` reads it without checking a new image (nor keeping one): a call reads every field
/// so before it checks any image, as checking one spends the run's image budget.
fn picture<'a>(p: &'a Value, new: Option<&mut Vec<&'a str>>) -> Result<Option<Picture>, String> {
    const WHAT: &str = "image is a PNG, JPEG or SVG image as base64, of at most 2048 × 2048 pixels or as much to draw";
    let b64 = match p.get("image") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(b64)) => b64.trim(),
        Some(_) => return Err(WHAT.into()),
    };
    if b64.len() > rustgis_map::symbology::MAX_PICTURE_BYTES {
        return Err(format!("image is at most {} MiB of base64", rustgis_map::symbology::MAX_PICTURE_BYTES >> 20));
    }
    // Checking decodes an image once for the run: one given again (the editor sends a stroke's or
    // a fill's image with every change, a slider every frame) is found decoded. One met earlier in
    // the call was checked then.
    // Only read to see it's right: not decoded, so the run's budget isn't spent on it.
    let Some(new) = new else { return Ok(Some(Picture::default())) };
    let refused = |why: rustgis_render::MarkerRefusal| format!("{WHAT}: this one {}", why.what());
    if let Some(kept) = Picture::kept(b64) {
        // One refused only for what the run has spent is kept as it is, drawn as a circle until a
        // restart, so an edit that sends it again (a script's) isn't refused for it.
        return match rustgis_render::picture_marker_kept_refusal(kept) {
            Some(why) => Err(refused(why)),
            None => Ok(Some(kept)),
        };
    }
    if !new.contains(&b64) {
        rustgis_render::picture_marker_check(b64).map_err(refused)?;
    }
    new.push(b64);
    Ok(Some(Picture::default()))
}

/// Keeps the images [`picture`] checked (`new`, in the order it met them) in the empty pictures it
/// left in their places (`slots`, in the same order): all of them, or none when the session can't
/// keep them all.
fn keep_pictures<'a>(slots: impl Iterator<Item = &'a mut Picture>, new: Vec<&str>) -> Result<(), String> {
    if new.is_empty() {
        return Ok(());
    }
    let kept = Picture::new_all(&new).ok_or("no more images can be kept this session: restart RustGIS to use another")?;
    for (slot, p) in slots.filter(|p| p.is_default()).zip(kept) {
        *slot = p;
    }
    Ok(())
}

/// Gives a character marker read in the label font the font `v` names, kept for the run: once
/// the call can't be refused any more, so a refused one keeps no font name.
fn keep_font(m: &mut Marker, v: &Value) {
    if let Marker::Char(g) = m {
        *g = Glyph::new(g.ch, v.get("font").and_then(Value::as_str).unwrap_or_default());
    }
}

/// A stroke's `arrow` (`layer.lineStrokes`): lengths in points, each from 0 to
/// [`rustgis_map::symbology::MAX_ARROW_SIZE`] (one outside is refused, so a script learns of it);
/// what it leaves out takes QGIS's new arrow's. Also gives the keys it doesn't read, to be said.
fn line_arrow(v: &Value) -> Result<(rustgis_map::LineArrow, Vec<&str>), String> {
    use rustgis_map::{ArrowHalf, ArrowHeads, symbology::MAX_ARROW_SIZE};
    let o = v.as_object().ok_or("an object, such as {\"endWidth\": 4, \"heads\": \"both\"}")?;
    let d = rustgis_map::LineArrow::default();
    let len = |k: &str, or: f32| -> Result<f32, String> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(or),
            Some(v) => v
                .as_f64()
                .filter(|x| (0.0..=f64::from(MAX_ARROW_SIZE)).contains(x))
                .map(|x| x as f32)
                .ok_or_else(|| format!("{k} is a length in points from 0 to {MAX_ARROW_SIZE}")),
        }
    };
    let yes_no = |k: &str, or: bool| -> Result<bool, String> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(or),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("{k} is true or false")),
        }
    };
    let heads = match o.get("heads") {
        None | Some(Value::Null) => d.heads,
        Some(Value::String(h)) => ArrowHeads::from_code(h).ok_or_else(|| format!("unknown heads '{h}': \"end\", \"start\" or \"both\""))?,
        Some(_) => return Err("heads is \"end\", \"start\" or \"both\"".into()),
    };
    let half = match o.get("half") {
        None | Some(Value::Null) => d.half,
        Some(Value::String(h)) => ArrowHalf::from_code(h).ok_or_else(|| format!("unknown half '{h}': \"whole\", \"left\" or \"right\""))?,
        Some(_) => return Err("half is \"whole\", \"left\" or \"right\"".into()),
    };
    let outline = match o.get("outline") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) => Some(Rgba::from_hex(c).ok_or("outline must be #RRGGBB or #RRGGBBAA")?),
        Some(_) => return Err("outline must be #RRGGBB or #RRGGBBAA".into()),
    };
    let unknown = o.keys().map(String::as_str).filter(|k| !ARROW_KEYS.contains(k)).collect();
    let arrow = rustgis_map::LineArrow {
        start_width: len("startWidth", d.start_width)?,
        end_width: len("endWidth", d.end_width)?,
        head_length: len("headLength", d.head_length)?,
        head_thickness: len("headThickness", d.head_thickness)?,
        heads,
        half,
        curved: yes_no("curved", d.curved)?,
        per_segment: yes_no("perSegment", d.per_segment)?,
        outline,
    };
    Ok((arrow, unknown))
}

/// A stroke's `markers`: what it draws along the line instead of a line, and where.
fn line_markers<'a>(v: &'a Value, new: Option<&mut Vec<&'a str>>) -> Result<LineMarkers, String> {
    let o = v.as_object().ok_or("an object, such as {\"mark\": \"circle\", \"interval\": 12}")?;
    let num = |k: &str| -> Result<Option<f32>, String> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => {
                v.as_f64().filter(|x| x.is_finite()).map(|x| Some(x.clamp(-1e6, 1e6) as f32)).ok_or_else(|| format!("{k} is a number"))
            }
        }
    };
    let d = LineMarkers::default();
    let image = o.get("image").is_some_and(|v| !v.is_null());
    let mark = match o.get("mark") {
        None | Some(Value::Null) => d.mark,
        Some(Value::String(m)) if m.trim().eq_ignore_ascii_case("hash") => LineMark::Hash,
        // Its `image` says which.
        Some(Value::String(m)) if m.trim().eq_ignore_ascii_case("image") => {
            if !image {
                return Err("an image mark needs its image".into());
            }
            d.mark
        }
        // Its `char` says which.
        Some(Value::String(m)) if m.trim().eq_ignore_ascii_case("character") => {
            if character(v)?.is_none() {
                return Err("a character mark needs its char".into());
            }
            d.mark
        }
        Some(Value::String(m)) => LineMark::Marker(
            Marker::ALL.into_iter().find(|s| s.label().eq_ignore_ascii_case(m.trim())).ok_or_else(|| format!("unknown mark '{m}'"))?,
        ),
        Some(_) => {
            return Err("mark is \"circle\", \"square\", \"triangle\", \"diamond\", \"star\", \"character\", \"image\" or \"hash\"".into());
        }
    };
    image_alone(o, "mark")?;
    // A character of a font instead of a shape.
    let mark = match (character(v)?, o.get("font")) {
        (Some(_), _) if mark == LineMark::Hash => return Err("hash marks take no char".into()),
        // As `layer.marker`: a shape named with a char is a mistake, not the char.
        (Some(_), _) if o.get("mark").and_then(Value::as_str).is_some_and(|m| !m.trim().eq_ignore_ascii_case("character")) => {
            return Err("give a shape or a char, not both".into());
        }
        // In the label font until the call's images are kept ([`keep_font`]).
        (Some(c), _) => LineMark::Marker(Marker::Char(Glyph::new(c, ""))),
        (None, _) => picture(v, new)?.map_or(mark, |img| LineMark::Marker(Marker::Picture(img))),
    };
    let bad_at = || format!("at is a placement or a list of them: {}", Placements::all_codes());
    let at = match o.get("at") {
        None | Some(Value::Null) => d.at,
        Some(Value::String(c)) => Placements::from_code(c).ok_or_else(bad_at)?,
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= 16 => a
            .iter()
            .map(|c| c.as_str().and_then(Placements::from_code).ok_or_else(bad_at))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .fold(Placements::NONE, Placements::with),
        Some(_) => return Err(bad_at()),
    };
    let rotate = match o.get("rotate") {
        None | Some(Value::Null) => d.rotate,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("rotate is true or false".into()),
    };
    let outline = match o.get("outline") {
        None | Some(Value::Null) => None,
        Some(Value::String(c)) => Some(Rgba::from_hex(c).ok_or("outline must be #RRGGBB or #RRGGBBAA")?),
        Some(_) => return Err("outline must be #RRGGBB or #RRGGBBAA".into()),
    };
    Ok(LineMarkers {
        mark,
        size: num("size")?.unwrap_or(d.size),
        at,
        interval: num("interval")?.unwrap_or(d.interval),
        offset_along: num("offsetAlong")?.unwrap_or(d.offset_along),
        rotate,
        average_angle: num("averageAngle")?.unwrap_or(d.average_angle),
        angle: num("angle")?.unwrap_or(d.angle),
        outline,
    })
}

pub(crate) fn s_req<'a>(p: &'a Value, k: &str) -> Result<&'a str, String> {
    ps(p, k).ok_or_else(|| {
        let detail = if p.get(k).is_none() { format!("{k} is required") } else { format!("{k} must be a string") };
        super::required_parameter(p, k, &detail)
    })
}

/// Applies `f` to the layer named by `p` (default: active layer).
pub(crate) fn with(s: &mut Session, p: &Value, f: impl FnOnce(&mut rustgis_map::Layer)) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    f(l);
    Ok(Value::Null)
}

/// Says it when labels that were off are on now and a class's callout line fields can't be read,
/// so they draw without a line (#4558, #4737), or its priority can't, so they are placed as
/// without one (#4826). A layer whose fields haven't come yet is left to the
/// source route that gives them (`Layer::sync_source`), which says it once they are known.
pub(crate) fn say_unread_label_fields(s: &mut Session, id: u32, was_on: bool) {
    let n = s
        .map()
        .layer(id)
        .filter(|l| !was_on && l.labels.enabled && !l.fields_come_later())
        .map_or(0, |l| l.labels.priorities_unread(&l.dataset));
    if n > 0 {
        let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
        let text = crate::notice_text::NoticeText::format(
            "{layer}: the priority of {n} label class(es) doesn't read on the layer's fields, or gives dates, so labels it gives no number come after any it gives one",
            [("layer", name.into()), ("n", n.to_string().into())],
        );
        s.notify_loss(rustgis_data::loss::LossCode::DroppedLabelPriority, text);
    }
    let text = s.map().layer(id).filter(|l| !was_on && l.labels.enabled && !l.fields_come_later()).and_then(|l| {
        let n = l.labels.callout_lines_unread(&l.dataset).len();
        (n > 0).then(|| {
            crate::notice_text::NoticeText::format(
                "{layer}: {n} label class(es) have callout lines that start at fields the layer doesn't give as numbers, so their labels are drawn without a line until the fields return",
                [("layer", l.name.clone().into()), ("n", n.to_string().into())],
            )
        })
    });
    if let Some(text) = text {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedCalloutLine, text);
    }
}

/// Adds a dataset to the active map, selects it and returns its id.
pub fn add_dataset(s: &mut Session, mut ds: rustgis_data::Dataset) -> u32 {
    // A local engineering drawing and a layer with a place on the globe never share a map (#1971).
    let has_geometry = ds.geometry_type != rustgis_data::GeometryType::None || ds.features.rows().any(|f| f.has_geometry());
    let moved = has_geometry && super::navigate::map_for_system(s, ds.coord_crs(), &ds.name);
    // Unique layer names keep name-based parameters unambiguous.
    let base = ds.name.clone();
    let mut i = 1;
    while s.map().layer_by_name(&ds.name).is_some() {
        i += 1;
        ds.name = format!("{base} ({i})");
    }
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    if moved && let Some(e) = s.map().layer(id).map(rustgis_map::Layer::extent) {
        s.zoom_to(&e);
    }
    id
}

/// The photo layer single photos join (added by Add Data, dropped or uploaded one at a time).
pub(crate) const PHOTOS: &str = "Photos";

/// A JPEG with no GPS position and no world file beside it: a picture to place, not a photo to map. One with a world
/// file keeps the route it had, which reads the world file or names the photo left out.
/// The decision for a path: a photo name, no world file, and [`rustgis_data::photo::file_lacks_position`].
fn jpeg_without_position(path: &str) -> bool {
    rustgis_data::photo::is_photo_name(path)
        // The EXIF first: a few KB, and a photo with a position never lists its folder for a world file here.
        && rustgis_data::photo::file_lacks_position(path)
        && rustgis_data::raster::world::beside(Path::new(path)).is_none()
}

/// Whether the read prepared ahead for `path` is a scan's: the decision made then stands, whatever the file is by now
/// (it can have gone), and its GPS position is not read a second time.
fn prepared_as_scan(s: &Session, p: &Value, path: &str) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if let (Ok(page), Ok(crs)) = (super::raster::pdf_page(path, p), super::raster::given_crs_of_path(p, path, true)) {
        return super::reads::placed_for(s, &super::raster::read_key(path, page.as_deref(), true, scaled(p), !s.in_place_wait, crs));
    }
    let _ = (s, p, path);
    false
}

/// Adds photos as points: to the photo layer named `name` when there is one, else to a new one.
/// `feed` hands the reader one photo at a time, so only one file's bytes are held at once; the
/// reader stops taking photos when the layer is full. Photos without a GPS position are left out
/// and named in a notice. The map zooms to the photos added when it was empty, or when `zoom` is
/// `Some(true)`; `Some(false)` keeps the view.
pub(crate) fn add_photos_to(s: &mut Session, name: &str, zoom: Option<bool>, feed: impl FnOnce(&mut photo::Reader)) -> CmdResult {
    let existing = s.map().layers.iter().find(|l| l.name == name && photo::is_photo_layer(&l.dataset)).map(|l| l.id);
    let held = existing.and_then(|id| s.map().layer(id)).map_or(0, |l| l.dataset.features.len());
    let room = photo::MAX_PHOTOS.saturating_sub(held);
    let mut reader = photo::Reader::new(name, room);
    feed(&mut reader);
    let (ds, report) = reader.finish();
    install_photos(s, name, zoom, ds, report)
}

/// Installs already-read photo features and notices into a new or existing photo layer.
fn install_photos(
    s: &mut Session,
    name: &str,
    zoom: Option<bool>,
    ds: rustgis_data::Dataset,
    report: rustgis_data::ReadReport,
) -> CmdResult {
    let empty_before = super::map_is_empty(s);
    let existing = s.map().layers.iter().find(|l| l.name == name && photo::is_photo_layer(&l.dataset)).map(|l| l.id);
    let held = existing.and_then(|id| s.map().layer(id)).map_or(0, |l| l.dataset.features.len());
    let room = photo::MAX_PHOTOS.saturating_sub(held);
    for m in &report.messages {
        s.say(m.clone());
    }
    if ds.features.is_empty() {
        return Err(report.messages.first().map(|m| m.text.clone()).unwrap_or_else(|| "no photo with a GPS position".into()));
    }
    // The prepared read took up to MAX_PHOTOS; apply the layer's live room at landing and report
    // every photo that no longer fits with a counted loss notice.
    let added = ds.features.len().min(room);
    let dropped_over = ds.features.len().saturating_sub(added);
    if dropped_over > 0 {
        s.notify_counted(
            Some(rustgis_data::loss::LossCode::DroppedOverLimit),
            "photo layer is full; {n} photo(s) were left out",
            u32::try_from(dropped_over).unwrap_or(u32::MAX),
        );
        if added == 0 {
            return Err(format!("a photo layer holds up to {} photos; none could be added", photo::MAX_PHOTOS));
        }
    }
    let own = ds.features.rows().take(added).filter(|f| f.has_geometry()).fold(rustgis_geom::Extent::EMPTY, |e, f| e.union(&f.extent()));
    let extent = ds.extent_to_lonlat(&own);
    let id = match existing {
        Some(id) => {
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            // Read in longitude/latitude, held in the layer's system: through WGS 84, as a photo's
            // position is data, not a place on the map.
            let mut photos = Vec::new();
            // A local engineering drawing has no place for a photo's GPS position (#1971).
            if let Some(e) = rustgis_data::raster::Crs::LonLat.engineering_mismatch(l.dataset.coord_crs()) {
                return Err(format!("{}: {e}", l.name));
            }
            let to = rustgis_data::raster::Crs::LonLat.to(l.dataset.coord_crs()).map_err(|e| format!("{}: {e}", l.name))?;
            let none = rustgis_data::HeldPlaces::default();
            for f in ds.features.into_iter().take(added) {
                let (_, geometry, attrs) = f.into_parts();
                let g = geometry
                    .map(|g| rustgis_data::Dataset::edit_from_lonlat_by(&to, g, &none))
                    .transpose()
                    .map_err(|e| format!("{}: {e}", l.name))?;
                photos.push((g, attrs));
            }
            for (g, attrs) in photos {
                l.dataset.push(g, attrs);
            }
            l.touch_geometry();
            s.active_layer = Some(id);
            id
        }
        None => add_dataset(s, ds),
    };
    let mut out = json!({"layer": id, "photos": added, "skipped": report.skipped + dropped_over});
    // Framed on the photos this added, `zoomed` says whether the view moved to them.
    if zoom.unwrap_or(empty_before) {
        out["zoomed"] = json!(s.zoom_to(&extent));
    }
    Ok(out)
}

/// The most folder entries `layer.addPhotos` lists (it keeps the first photos by name).
#[cfg(not(target_arch = "wasm32"))]
const MAX_LISTED: usize = 100_000;

/// Key storing pre-read photos prepared off the desktop UI thread for `layer.addPhotos`.
#[cfg(not(target_arch = "wasm32"))]
const PHOTOS_KEY: &str = "layer.addPhotos";

/// Background result of [`read_photos_work`], installed by [`add_photos`] on landing.
#[cfg(not(target_arch = "wasm32"))]
struct PhotosAhead {
    ds: rustgis_data::Dataset,
    report: rustgis_data::ReadReport,
}

/// Reads one regular photo file up to [`photo::MAX_BYTES`], rejecting non-regular paths before
/// opening them (so a FIFO cannot block Cancel) and bounding the read itself against growing files.
#[cfg(not(target_arch = "wasm32"))]
fn read_photo_bytes(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let m = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() {
        return Err("not a regular file".into());
    }
    if m.len() > photo::MAX_BYTES as u64 {
        return Err(format!("larger than {} MB", photo::MAX_BYTES >> 20));
    }
    let file = rustgis_data::provenance::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("not a regular file".into());
    }
    let mut bytes = Vec::new();
    let limit = (photo::MAX_BYTES as u64).saturating_add(1);
    (&file).take(limit).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > photo::MAX_BYTES {
        return Err(format!("larger than {} MB", photo::MAX_BYTES >> 20));
    }
    rustgis_data::provenance::buffer(path, &file, &bytes);
    Ok(bytes)
}

/// Collects up to `max_listed` matching photo files from directory `entries`, counting unreadable
/// entries and noting when more matching photos exist past the cap.
#[cfg(not(target_arch = "wasm32"))]
fn collect_folder_photos(
    entries: impl Iterator<Item = std::io::Result<std::path::PathBuf>>,
    max_listed: usize,
) -> Result<(Vec<std::path::PathBuf>, usize, bool), String> {
    let mut found: Vec<std::path::PathBuf> = Vec::new();
    let mut unreadable = 0usize;
    let mut truncated = false;
    for entry in entries {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match entry {
            Ok(p) => {
                if photo::is_photo_name(&p.to_string_lossy()) && p.is_file() {
                    if found.len() >= max_listed {
                        truncated = true;
                        break;
                    }
                    found.push(p);
                }
            }
            Err(_) => unreadable = unreadable.saturating_add(1),
        }
    }
    // Sorted by name within the listed cap so results are ordered predictably without holding
    // unbounded directory entries in memory.
    found.sort();
    Ok((found, unreadable, truncated))
}

/// Lists any folder entries and reads, parses and thumbnails each photo file, reporting progress
/// and honouring Cancel between folder entries and between every photo.
#[cfg(not(target_arch = "wasm32"))]
fn read_photos_work(name: &str, paths: Vec<std::path::PathBuf>, folder: Option<String>, room: usize) -> Result<PhotosAhead, String> {
    read_photos_work_with(name, paths, folder, room, MAX_LISTED)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_photos_work_with(
    name: &str,
    mut paths: Vec<std::path::PathBuf>,
    folder: Option<String>,
    room: usize,
    max_listed: usize,
) -> Result<PhotosAhead, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let mut folder_note: Option<(String, usize, bool)> = None;
    if let Some(folder) = folder {
        let entries = std::fs::read_dir(&folder).map_err(|e| format!("{folder}: {e}"))?;
        let (found, unreadable, truncated) = collect_folder_photos(entries.map(|e| e.map(|de| de.path())), max_listed)?;
        paths.extend(found);
        if unreadable > 0 || truncated {
            folder_note = Some((folder, unreadable, truncated));
        }
    }
    let unreadable = folder_note.as_ref().map_or(0, |(_, u, _)| *u);
    if paths.is_empty() && unreadable == 0 {
        return Err("give \"paths\" (photo files) or a \"folder\" of photos".into());
    }
    rustgis_data::progress::begin(paths.len());
    let mut reader = photo::Reader::new(name, room);
    for (i, path) in paths.iter().enumerate() {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if reader.is_full() {
            reader.left_over(paths.len() - i);
            break;
        }
        let shown = path.display().to_string();
        // Read, parsed and thumbnailed, then the bytes are dropped before the next.
        match read_photo_bytes(path) {
            Ok(bytes) => reader.add(&shown, &bytes),
            Err(e) => reader.leave_out(format!("{shown}: {e}")),
        }
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
    }
    let (ds, mut report) = reader.finish();
    if let Some((folder, unreadable, truncated)) = folder_note {
        append_folder_listing_notices(&mut report, &folder, unreadable, truncated, max_listed);
    }
    Ok(PhotosAhead { ds, report })
}

#[cfg(not(target_arch = "wasm32"))]
fn append_folder_listing_notices(
    report: &mut rustgis_data::ReadReport,
    folder: &str,
    unreadable: usize,
    truncated: bool,
    max_listed: usize,
) {
    if unreadable > 0 {
        report.skipped = report.skipped.saturating_add(unreadable);
        let what = if unreadable == 1 { "1 folder entry".to_string() } else { format!("{unreadable} folder entries") };
        report.messages.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("{folder}: {what} couldn't be read"),
        ));
    }
    if truncated {
        report.messages.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedOverLimit,
            format!("{folder}: listing stopped at {max_listed} photos"),
        ));
    }
}

/// Extracts `layer.addPhotos` inputs from `p`: target layer name, explicit paths, and optional folder.
#[cfg(not(target_arch = "wasm32"))]
fn photo_inputs(p: &Value) -> (String, Vec<std::path::PathBuf>, Option<String>) {
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(PHOTOS).to_string();
    let paths: Vec<std::path::PathBuf> =
        p.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(std::path::PathBuf::from).collect();
    let folder = ps(p, "folder").map(str::trim).filter(|f| !f.is_empty()).map(str::to_string);
    (name, paths, folder)
}

/// Prepares `layer.addPhotos` to list folder entries, hash/read photo bytes and decode EXIF/thumbnails
/// off the desktop UI thread with progress and Cancel. Reads up to `MAX_PHOTOS` off-thread so
/// `install_photos` applies the target layer's live room at landing without under-adding if the
/// layer is shrunk or removed before landing.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_add_photos(_s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let (name, paths, folder) = photo_inputs(p);
    if paths.is_empty() && folder.is_none() {
        return Err("give \"paths\" (photo files) or a \"folder\" of photos".into());
    }
    Ok(Some(super::reads::ahead("Add Photos", PHOTOS_KEY.into(), move || read_photos_work(&name, paths, folder, photo::MAX_PHOTOS))).into())
}

#[cfg(target_arch = "wasm32")]
fn prepare_add_photos(_: &mut Session, _: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    Ok(None.into())
}

/// `layer.addPhotos`: photo files (or every JPEG in a folder) as points.
fn add_photos(s: &mut Session, p: &Value) -> CmdResult {
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(PHOTOS).to_string();
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, name);
        Err("in the web app, add photos by uploading them (Add Data)".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let prepared = super::reads::take::<Result<PhotosAhead, String>>(s, PHOTOS_KEY);
        let ahead = match prepared {
            Some(res) => res?,
            None => {
                let (name, paths, folder) = photo_inputs(p);
                let existing = s.map().layers.iter().find(|l| l.name == name && photo::is_photo_layer(&l.dataset)).map(|l| l.id);
                let held = existing.and_then(|id| s.map().layer(id)).map_or(0, |l| l.dataset.features.len());
                let room = photo::MAX_PHOTOS.saturating_sub(held);
                read_photos_work(&name, paths, folder, room)?
            }
        };
        install_photos(s, &name, None, ahead.ds, ahead.report)
    }
}

/// A file picked inside a File Geodatabase stands for the geodatabase (file dialogs pick files,
/// not the folder): `layer.addData` adds it and `info.fileLayers` lists its layers.
pub(super) fn gdb_path(path: &str) -> std::borrow::Cow<'_, str> {
    match rustgis_data::source::gdb_of(Path::new(path)) {
        Some(d) => d.display().to_string().into(),
        None => path.into(),
    }
}

/// Notice and error text for a File Geodatabase's raster datasets when GDAL 3.7+ isn't available
/// (or its probe failed): one for them all, naming the first 12, or None when there are none.
#[cfg(not(target_arch = "wasm32"))]
fn gdb_raster_notice_with_reason(path: &str, names: &[String], reason: &str) -> Option<String> {
    // Names as notices show them: a dataset's name is the file's, and may hold control characters.
    let first = rustgis_data::loss::shown(names.first()?);
    let more = names.len().saturating_sub(12);
    let what = match names.len() {
        1 => format!("{first} is a raster dataset"),
        n => {
            let listed = names.iter().take(12).map(|n| rustgis_data::loss::shown(n)).collect::<Vec<_>>().join(", ");
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            format!("{n} raster datasets ({listed}{more}) weren't read")
        }
    };
    Some(format!("{path}: {what}; {reason}"))
}

/// Notice and error text for a File Geodatabase's raster datasets when GDAL 3.7+ isn't available:
/// one for them all, naming the first 12, or None when there are none or GDAL is ready.
#[cfg(not(target_arch = "wasm32"))]
fn gdb_raster_notice(path: &str, names: &[String], status: &rustgis_data::raster::gdal::FileGdbStatus) -> Option<String> {
    let reason = rustgis_data::raster::gdal::filegdb_unavailable_reason(status, names.len() != 1)?;
    gdb_raster_notice_with_reason(path, names, &reason)
}

/// Notice text for File Geodatabase raster datasets that GDAL failed to convert: one for them all,
/// naming the first 12 with the first failure reason, or `None` when none failed.
#[cfg(not(target_arch = "wasm32"))]
fn gdb_raster_failed_notice(path: &str, failures: &[(String, String)]) -> Option<String> {
    let (first, first_reason) = failures.first()?;
    let prefix = format!("{path}: ");
    let reason = first_reason.strip_prefix(&prefix).unwrap_or(first_reason.as_str());
    let more = failures.len().saturating_sub(12);
    let what = match failures.len() {
        1 => format!("raster dataset {} couldn't be read", rustgis_data::loss::shown(first)),
        n => {
            let listed = failures.iter().take(12).map(|(n, _)| rustgis_data::loss::shown(n)).collect::<Vec<_>>().join(", ");
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            format!("{n} raster datasets ({listed}{more}) couldn't be read")
        }
    };
    Some(format!("{path}: {what}; {reason}"))
}

/// Most File Geodatabase raster datasets prepared ahead in one read, matching
/// `filegdb::MAX_TABLES` so the prepared work stays bounded while covering every raster `read_dir`
/// can return.
#[cfg(not(target_arch = "wasm32"))]
const MAX_GDB_RASTERS_AHEAD: usize = 512;

/// Off-frame GDAL probe and raster conversions prepared by [`add_data_ahead`] for a File
/// Geodatabase with several rasters, or rasters beside feature classes/tables, and no `"layer"`.
#[cfg(not(target_arch = "wasm32"))]
enum GdbRastersRead {
    Ready(std::collections::HashMap<String, super::raster::GdalRead>),
    Unavailable(rustgis_data::raster::gdal::FileGdbStatus),
    ProbeError(String),
    Cancelled(String),
}

/// The key [`add_geodatabase`]'s prepared multi-raster read of `path` is taken by.
#[cfg(not(target_arch = "wasm32"))]
fn gdb_rasters_key(path: &str, scaled: bool, crs: Option<&str>) -> String {
    format!("gdb-rasters:{}", json!([path, scaled, crs]))
}

/// Probes GDAL 3.7+ and converts `raster_names` in `path` off the UI thread, checking Cancel
/// before the probe and between rasters.
#[cfg(not(target_arch = "wasm32"))]
fn read_gdb_rasters(path: &str, raster_names: Vec<String>, crs: Option<&str>, scaled: bool) -> GdbRastersRead {
    if let Err(e) = rustgis_data::progress::check() {
        return GdbRastersRead::Cancelled(e.to_string());
    }
    let status = match rustgis_data::raster::gdal::filegdb_status() {
        Ok(status) => status,
        Err(rustgis_data::DataError::Cancelled) => return GdbRastersRead::Cancelled(rustgis_data::DataError::Cancelled.to_string()),
        Err(e) if rustgis_data::progress::check().is_err() => return GdbRastersRead::Cancelled(e.to_string()),
        Err(e) => return GdbRastersRead::ProbeError(e.to_string()),
    };
    if status != rustgis_data::raster::gdal::FileGdbStatus::Ready {
        return GdbRastersRead::Unavailable(status);
    }
    rustgis_data::progress::begin(raster_names.len());
    let mut converted = std::collections::HashMap::with_capacity(raster_names.len());
    for raster_name in raster_names {
        if let Err(e) = rustgis_data::progress::check() {
            return GdbRastersRead::Cancelled(e.to_string());
        }
        let read = super::raster::read_gdal(path, Some(&raster_name), crs, scaled);
        if let Err(e) = rustgis_data::progress::step(1) {
            return GdbRastersRead::Cancelled(e.to_string());
        }
        converted.insert(raster_name, read);
    }
    GdbRastersRead::Ready(converted)
}

/// Keep both failed reads, preferring the final fallback's explicit code over the native
/// typed cause. Context (including file names) never supplies a code.
#[cfg(not(target_arch = "wasm32"))]
fn gdal_fallback_error(path: &str, native: &rustgis_data::DataError, fallback: &str) -> String {
    use rustgis_data::error::ErrorCode;
    let context = format!("{path}: {native}; through GDAL");
    let message = ErrorCode::with_context(fallback, context);
    if ErrorCode::from_message(fallback).is_none()
        && let Some(code) = native.code()
    {
        return code.message(message);
    }
    message
}

/// One notice for the tables a refused geodatabase file left out (shown name, why): the one, or
/// how many with the first five (#4585).
#[cfg(not(target_arch = "wasm32"))]
fn gdb_refused_notice(path: &str, refused: &[(String, String)]) -> Option<String> {
    const NAMED: usize = 5;
    match refused {
        [] => None,
        [(table, why)] => Some(format!("{path}: {table} not read: {why}")),
        _ => {
            let named: Vec<String> = refused.iter().take(NAMED).map(|(table, why)| format!("{table}: {why}")).collect();
            let more = refused.len().saturating_sub(NAMED);
            let rest = if more > 0 { format!("; and {more} more") } else { String::new() };
            Some(format!("{path}: {} tables not read: {}{rest}", refused.len(), named.join("; ")))
        }
    }
}

/// A combined failure has one code only when every failed read has that same code.
#[cfg(not(target_arch = "wasm32"))]
fn gdb_failed_error(path: &str, failed: &[String]) -> String {
    use rustgis_data::error::ErrorCode;
    let Some(first) = failed.first() else { return ErrorCode::with_context("nothing could be added", path) };
    if failed.len() == 1 {
        return first.clone();
    }
    let code = ErrorCode::from_message(first);
    if code.is_some() && failed.iter().all(|failure| ErrorCode::from_message(failure) == code) {
        return failed.join("; ");
    }
    ErrorCode::with_context(&format!("several datasets couldn't be added: {}", failed.join("; ")), path)
}

/// An item of a File Geodatabase as `info.fileLayers` gives it, with its path as ArcGIS writes it.
#[cfg(not(target_arch = "wasm32"))]
fn catalog_item(item: &rustgis_data::filegdb::CatalogItem) -> Value {
    let path = match &item.dataset {
        Some(dataset) => format!("\\{dataset}\\{}", item.name),
        None => format!("\\{}", item.name),
    };
    json!({"name": item.name, "kind": item.kind, "dataset": item.dataset, "path": path})
}

/// The layers of a feature dataset added to one map: its name, the map and their ids.
#[cfg(not(target_arch = "wasm32"))]
type DatasetLayers = (String, usize, Vec<u32>);

/// The layers `result` added, each with its map: those of its `"layers"` (or its `"layer"`) are on
/// the map in view, and each of its `"onOtherMaps"` on the map it names (a local engineering
/// drawing's layers and the others land apart, #1971). Layer ids are each map's. `began` is the map
/// that was in view when the add started.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn landed_layers(s: &Session, began: usize, result: &Value) -> Vec<(usize, u32)> {
    let here = s.project.active_map;
    let id = |v: &Value| v.as_u64().and_then(|id| u32::try_from(id).ok());
    let in_view: Vec<&Value> = match result.get("layers").and_then(Value::as_array) {
        Some(ids) => ids.iter().collect(),
        None => result.get("layer").into_iter().collect(),
    };
    let elsewhere = result.get("onOtherMaps").and_then(Value::as_array).into_iter().flatten().filter_map(|other| {
        let map = other.get("map")?.as_str()?;
        // An add puts layers only on the map it began on and on maps it makes, whose names no
        // other map has. A file can hold two maps of one name, so the first of it isn't taken.
        let named = |m: &rustgis_map::Map| m.name == map;
        let at = if s.project.maps.get(began).is_some_and(named) { began } else { s.project.maps.iter().position(named)? };
        Some((at, id(other.get("layer")?)?))
    });
    in_view.into_iter().filter_map(id).map(|id| (here, id)).chain(elsewhere).collect()
}

/// The layers `added` as a result says them: the ids on the map in view (`"layers"`), then those
/// elsewhere, each with its map's name (`"onOtherMaps"`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn layers_by_view(s: &Session, added: &[(usize, u32)]) -> (Vec<Value>, Vec<Value>) {
    let here = s.project.active_map;
    let layers = added.iter().filter(|(m, _)| *m == here).map(|(_, id)| json!(id)).collect();
    let elsewhere = added
        .iter()
        .filter(|(m, _)| *m != here)
        .map(|(m, id)| json!({"map": s.project.maps.get(*m).map(|m| m.name.as_str()), "layer": id}))
        .collect();
    (layers, elsewhere)
}

/// Notes the layers `added` as `dataset`'s on the map of each, in the order added. A standalone
/// table isn't a layer, and a layer of no dataset goes in no group.
#[cfg(not(target_arch = "wasm32"))]
fn note_dataset_layers(grouped: &mut Vec<DatasetLayers>, dataset: Option<&str>, added: &[(usize, u32)]) {
    let Some(dataset) = dataset else { return };
    for &(map, id) in added {
        match grouped.iter_mut().find(|(d, m, _)| d == dataset && *m == map) {
            Some((_, _, all)) => all.push(id),
            None => grouped.push((dataset.to_string(), map, vec![id])),
        }
    }
}

/// Puts each feature dataset's layers in a group of its name, one layer or more; returns the
/// groups made on the map in view. A dataset of standalone tables alone gets none.
#[cfg(not(target_arch = "wasm32"))]
fn group_feature_datasets(s: &mut Session, file_name: &str, grouped: Vec<DatasetLayers>) -> Vec<u32> {
    use crate::notice_text::NoticeText;
    let here = s.project.active_map;
    let mut groups = Vec::new();
    let (mut ungrouped, mut cut) = (0usize, 0usize);
    for (dataset, map, mut ids) in grouped {
        let Some(m) = s.project.maps.get_mut(map) else { continue };
        if ids.is_empty() {
            continue;
        }
        if m.groups.len() >= rustgis_map::MAX_GROUPS {
            ungrouped += 1;
            continue;
        }
        let (title, was_cut) = cut_name(&dataset);
        cut += usize::from(was_cut);
        // Top first, as the map draws them (the layers went in bottom first).
        ids.reverse();
        let mut group = rustgis_map::LayerGroup::new(title);
        group.children = ids;
        let id = m.add_group(group);
        if map == here {
            groups.push(id);
        }
    }
    if ungrouped > 0 {
        let template = if ungrouped == 1 {
            "{file_name}: {count} feature dataset added without a group: a map holds at most {max} groups"
        } else {
            "{file_name}: {count} feature datasets added without a group: a map holds at most {max} groups"
        };
        let args = [
            ("file_name", file_name.to_string().into()),
            ("count", ungrouped.to_string().into()),
            ("max", rustgis_map::MAX_GROUPS.to_string().into()),
        ];
        s.notify_text(NoticeText::format(template, args), false);
    }
    if cut > 0 {
        let template = if cut == 1 {
            "{file_name}: {count} group or layer name cut to {max} characters"
        } else {
            "{file_name}: {count} group or layer names cut to {max} characters"
        };
        let args =
            [("file_name", file_name.to_string().into()), ("count", cut.to_string().into()), ("max", MAX_LAYER_NAME.to_string().into())];
        s.notify_loss(rustgis_data::loss::LossCode::ChangedCut, NoticeText::format(template, args));
    }
    groups
}

/// Adds a File Geodatabase's feature classes, tables and raster datasets (`"layer"` picks one).
/// Feature classes and tables are read without GDAL (falling back to GDAL's vector route when
/// needed); raster datasets are read through GDAL 3.7+'s `OpenFileGDB` raster route into a cached
/// COG, or skipped with one notice when GDAL 3.7+ isn't available.
#[cfg(not(target_arch = "wasm32"))]
fn add_geodatabase(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    add_geodatabase_with(s, p, path, None)
}

/// [`add_geodatabase`] with its feature classes and tables already read (`read`, on a read thread:
/// an ArcGIS package's geodatabase, [`super::packages::ahead`]), or read here when `None`.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_geodatabase_with(
    s: &mut Session,
    p: &Value,
    path: &str,
    read: Option<rustgis_data::Result<rustgis_data::filegdb::Read>>,
) -> CmdResult {
    use rustgis_data::error::ErrorCode;
    let layer = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty());
    let read = match read.unwrap_or_else(|| rustgis_data::filegdb::read_dir(Path::new(path), layer)) {
        Ok(read) => read,
        // A geodatabase file that isn't a regular file isn't for GDAL, whose open would wait on it.
        Err(e) if rustgis_data::source::gdal::available() && !rustgis_data::filegdb::refuses(&e) => {
            let out = add_gdal(s, p, path).map_err(|g| gdal_fallback_error(path, &e, &g))?;
            // A network's internal table named by "layer" is said as such, however it was read.
            if let Some(note) = layer.and_then(|l| rustgis_data::filegdb::internal_table_note(Path::new(path), l)) {
                s.say(note);
            } else if layer.is_none()
                && rustgis_data::filegdb::list(Path::new(path))
                    .is_ok_and(|listing| listing.items.iter().any(|i| i.dataset.is_some()) || !listing.internal.is_empty())
            {
                s.notify(format!("{path}: read through GDAL without feature-dataset grouping or network-table filtering"), false);
            }
            return Ok(out);
        }
        Err(e) => return Err(e.with_context(path)),
    };
    if read.rasters.is_empty() {
        scaled_ignored(s, p, SCALED_NO_BANDS);
    }
    // Single raster dataset alone: goes straight through the GDAL raster route (preserving any
    // custom "name" and consuming an off-frame read prepared by `add_data_ahead`).
    if read.layers.is_empty()
        && read.unread.is_empty()
        && read.refused.is_empty()
        && read.notes.is_empty()
        && let [raster_name] = read.rasters.as_slice()
    {
        let mut q = p.clone();
        if let Some(o) = q.as_object_mut() {
            o.insert("layer".into(), json!(raster_name));
        }
        return super::raster::add_gdal_path(s, &q, path);
    }
    // The layers of each feature dataset are added apart from the rest, to go in a group of its
    // name. One named by "layer" goes where a layer added by itself does.
    let dataset_of =
        |table: &str| layer.is_none().then(|| read.feature_datasets.iter().find(|(t, _)| t == table)).flatten().map(|(_, d)| d.as_str());
    let mut parts: Vec<(Option<&str>, Vec<rustgis_data::io::LayerRead>)> = Vec::new();
    for (dataset, report) in read.layers {
        let home = dataset_of(&dataset.name);
        let one = rustgis_data::io::LayerRead { dataset, report, styles: Vec::new(), group: None };
        match parts.iter_mut().find(|(h, _)| *h == home) {
            Some((_, reads)) => reads.push(one),
            None => parts.push((home, vec![one])),
        }
    }
    // Each part goes on top of those before it, so those holding polygons go first; among equals,
    // the first in catalog order goes last, on top.
    parts.reverse();
    parts.sort_by_key(|(_, reads)| reads.iter().map(|r| stack_rank(r.dataset.geometry_type)).min());
    let mut grouped: Vec<DatasetLayers> = Vec::new();
    // Every layer added, with its map: the parts below can land on different ones.
    let mut added: Vec<(usize, u32)> = Vec::new();
    // The tables read, then those it couldn't read (compressed, standalone raster fields), through
    // GDAL's vector route when installed; else, or if GDAL can't either, said. Raster datasets go
    // through GDAL 3.7+'s raster route (`OpenFileGDB`), or give one notice when unavailable.
    let mut results: Vec<Value> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    // A name given goes to the first layer added, so to the first part that adds one.
    let mut params = p.clone();
    for (home, reads) in parts {
        let began = s.project.active_map;
        match add_reads(s, &params, path, reads, Vec::new(), None) {
            Ok(r) => {
                let landed = landed_layers(s, began, &r);
                note_dataset_layers(&mut grouped, home, &landed);
                added.extend(landed);
                results.push(r);
                if let Some(o) = params.as_object_mut() {
                    o.remove("name");
                }
            }
            Err(e) => failed.push(ErrorCode::with_context(&e, path)),
        }
    }
    let gdal = rustgis_data::source::gdal::available();
    // A file of the geodatabase that isn't a regular file keeps GDAL from all of it: its open
    // would wait on that file (#4585).
    let kept_from_gdal = read.refused.first().map(|(_, why)| why.clone());
    // Tables a refusal leaves out (shown name, why), said as one loss when anything else is
    // added (#4585).
    let mut refused: Vec<(String, String)> = Vec::new();
    for (table, why) in read.unread {
        if let Some(refusal) = &kept_from_gdal {
            refused.push((rustgis_data::loss::shown(&table), format!("{why}; GDAL isn't tried: {refusal}")));
            continue;
        }
        let mut q = p.clone();
        if let Some(o) = q.as_object_mut() {
            o.insert("layer".into(), json!(table));
            o.remove("name");
        }
        // The name as notices show it: a table's name is the file's, and may hold control characters.
        let shown = rustgis_data::loss::shown(&table);
        let began = s.project.active_map;
        match gdal.then(|| add_gdal(s, &q, path)) {
            Some(Ok(r)) => {
                let landed = landed_layers(s, began, &r);
                note_dataset_layers(&mut grouped, dataset_of(&table), &landed);
                added.extend(landed);
                results.push(r);
            }
            Some(Err(g)) => failed.push(ErrorCode::with_context(&g, format!("{path}: {shown} not read: {why}; through GDAL"))),
            None if rustgis_data::RUNS_PROGRAMS => failed.push(format!("{path}: {shown} not read: {why} (GDAL, when installed, reads it)")),
            // Installing GDAL is no help where no program runs (a phone, #1902).
            None => failed
                .push(format!("{path}: {shown} not read: {why} (GDAL reads it, a program {} can't run)", rustgis_data::no_programs_here())),
        }
    }
    // A table whose file isn't a regular file isn't offered to GDAL: its open would wait on it too.
    for (table, why) in read.refused {
        refused.push((rustgis_data::loss::shown(&table), why));
    }
    let physical = scaled(p);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let mut rasters = None;
    let mut raster_failed: Vec<(String, String)> = Vec::new();
    if !read.rasters.is_empty() {
        let prepared = super::reads::take::<GdbRastersRead>(s, &gdb_rasters_key(path, physical, crs));
        let ready = match prepared {
            Some(GdbRastersRead::Cancelled(e)) => return Err(e),
            Some(GdbRastersRead::Unavailable(status)) => {
                rasters = gdb_raster_notice(path, &read.rasters, &status);
                None
            }
            Some(GdbRastersRead::ProbeError(reason)) => {
                rasters = gdb_raster_notice_with_reason(path, &read.rasters, &reason);
                None
            }
            Some(GdbRastersRead::Ready(ready)) => Some(ready),
            None => match rustgis_data::raster::gdal::filegdb_status() {
                Ok(rustgis_data::raster::gdal::FileGdbStatus::Ready) => Some(std::collections::HashMap::new()),
                Ok(status) => {
                    rasters = gdb_raster_notice(path, &read.rasters, &status);
                    None
                }
                Err(rustgis_data::DataError::Cancelled) => return Err(rustgis_data::DataError::Cancelled.to_string()),
                Err(e) if rustgis_data::progress::check().is_err() => return Err(e.to_string()),
                Err(e) => {
                    rasters = gdb_raster_notice_with_reason(path, &read.rasters, &e.to_string());
                    None
                }
            },
        };
        if let Some(mut ready) = ready {
            for raster_name in &read.rasters {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                let mut q = p.clone();
                if let Some(o) = q.as_object_mut() {
                    o.insert("layer".into(), json!(raster_name));
                    o.remove("name");
                }
                let began = s.project.active_map;
                let res = match ready.remove(raster_name) {
                    Some(Ok((c, r))) => super::raster::add_gdal_read(s, &q, path, physical, c, r),
                    Some(Err(e)) => Err(e),
                    None => super::raster::add_gdal_path(s, &q, path),
                };
                match res {
                    Ok(r) => {
                        added.extend(landed_layers(s, began, &r));
                        results.push(r);
                    }
                    Err(e) => {
                        if rustgis_data::progress::check().is_err() {
                            return Err(e);
                        }
                        raster_failed.push((raster_name.clone(), e));
                    }
                }
            }
        }
    }
    if results.is_empty() {
        failed.extend(refused.iter().map(|(table, why)| format!("{path}: {table} not read: {why}")));
        failed.extend(raster_failed.into_iter().map(|(_, e)| e));
        failed.extend(rasters);
        // What the geodatabase as a whole lost (tables past the limit) is said with the failure.
        let mut error = gdb_failed_error(path, &failed);
        for note in read.notes {
            error.push_str("; ");
            error.push_str(&note.text);
        }
        return Err(error);
    }
    // Something was added: what the geodatabase as a whole lost or couldn't read (tables past the
    // limit, item definitions), the layers read natively that couldn't be and unread tables are
    // still said, and any raster datasets left out (unavailable, probe failure, or conversion
    // failure) as a loss, in one notice.
    for note in read.notes {
        s.say(note);
    }
    for e in failed {
        s.notify(e, true);
    }
    if let Some(text) = gdb_refused_notice(path, &refused) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, text.into());
    }
    if let Some(text) = rasters {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, text.into());
    }
    if let Some(text) = gdb_raster_failed_notice(path, &raster_failed) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, text.into());
    }
    let groups = group_feature_datasets(s, path, grouped);
    // One result, as adding a single file gives it: every layer, the first, and the features. The
    // ids are each map's: those on the map in view are `layers`, the rest named by map (#1971).
    let (layers, elsewhere) = layers_by_view(s, &added);
    let tables: Vec<Value> = results.iter().filter_map(|r| r.get("tables").and_then(Value::as_array)).flatten().cloned().collect();
    let features = results.iter().filter_map(|r| r.get("features").and_then(Value::as_u64)).fold(0, u64::saturating_add);
    let mut out = json!({"layers": layers, "tables": tables, "features": features});
    if let (Some(o), Some(first)) = (out.as_object_mut(), layers.first()) {
        o.insert("layer".into(), first.clone());
    }
    if let (Some(o), false) = (out.as_object_mut(), elsewhere.is_empty()) {
        o.insert("onOtherMaps".into(), Value::Array(elsewhere));
    }
    if let (Some(o), Some(first)) = (out.as_object_mut(), groups.first()) {
        o.insert("group".into(), json!(first));
        o.insert("groups".into(), json!(groups));
    }
    Ok(out)
}

/// The files a local file's reader reads: List Layers in File's, and Add Data's besides its style.
/// Binds readers whose paths are fixed once the input file is known. Folder-based readers can
/// discover additional files, even when the folder's name ends in a data file's extension.
fn file_inputs(_: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::layers(std::iter::empty());
    let path = Path::new(s_req(p, "path")?);
    if !cfg!(target_arch = "wasm32") {
        inputs.file_given = Some(path.to_path_buf());
        // An Arc/Info grid, named by its folder or its `hdr.adf`: the `.adf` files of its folder, whichever is given.
        if let Some(dir) = rustgis_data::raster::aig::grid_dir(path) {
            match grid_file_places(&dir, FOLDER_LISTED) {
                Ok(places) => inputs.file_places = Some(places),
                // A folder that can't be listed is still bound, whichever spelling was given (`hdr.adf` binds only itself).
                Err(super::Unlisted::Unknown) => inputs.unlisted = super::Unlisted::UnlistedFolder(dir),
                Err(unlisted) => inputs.unlisted = unlisted,
            }
        } else if path.is_file() {
            match read_file_places(path) {
                Ok(places) => inputs.file_places = Some(places),
                Err(unlisted) => inputs.unlisted = unlisted,
            }
        }
    }
    Ok(inputs)
}

/// The files a read of the file at `path` opens, when RustGIS can list them before it runs, or why not.
fn read_file_places(path: &Path) -> Result<Vec<std::path::PathBuf>, super::Unlisted> {
    // A GrADS descriptor names its data file in its text, under any name: the files of its base
    // name beside it aren't all it opens, and its text isn't read to list them, so the call asks
    // (#3888).
    if rustgis_data::raster::grads::is_descriptor_name(&path.to_string_lossy()) {
        return Err(super::Unlisted::Unknown);
    }
    if delimited_or_workbook(path) || path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gpx")) {
        Ok(vec![path.to_path_buf()])
    } else if native_raster(path) {
        raster_file_places(path, FOLDER_LISTED)
    } else {
        super::whole::direct_file_places(path)
    }
}

/// The files an Arc/Info grid's read opens: the `.adf` files of its folder (`hdr.adf`, `dblbnd.adf`, the tiles and their
/// indexes, in whichever case the folder spells them), which the policy checks like a raster's sidecars, and the folder
/// itself, listed as well so that it is bound whichever spelling of the grid was given (`hdr.adf` binds only the files
/// named after it): the run then checks any other file in it, one made after this listing, as it opens it. It reads at most
/// `max` names of the folder, never a file's contents, and asks (as [`raster_file_places`] does) for a folder of more
/// entries.
fn grid_file_places(dir: &Path, max: usize) -> Result<Vec<std::path::PathBuf>, super::Unlisted> {
    use super::Unlisted::{LargeFolder, Unknown};
    let mut places = Vec::new();
    for (listed, entry) in std::fs::read_dir(dir).map_err(|_| Unknown)?.enumerate() {
        if listed >= max {
            return Err(LargeFolder(std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())));
        }
        let name = entry.map_err(|_| Unknown)?.file_name();
        if Path::new(&name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("adf")) {
            places.push(dir.join(name));
        }
    }
    places.push(dir.to_path_buf());
    places.sort();
    Ok(places)
}

/// A raster RustGIS reads itself ([`rustgis_data::raster::READ_EXTENSIONS`]: not a PDF's page,
/// nor a file read through GDAL).
fn native_raster(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| rustgis_data::raster::READ_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// The most entries of a file's folder looked through for its companion files: a raster's
/// ([`raster_file_places`]) and a Shapefile's (`whole::direct_file_places`).
pub(super) const FOLDER_LISTED: usize = 10_000;

/// The files a native raster read opens: the raster and the files of its base name beside it, in
/// whichever case the folder spells them (its `.aux.xml`, world file and `.prj`) (#3985). Only
/// these are checked: a sidecar made after the last listing is opened by the reader unchecked,
/// the window between admission and opening that #4005 tracks for every bound file. Sorted, so
/// two listings of an unchanged folder are equal. The call asks for a folder of more than `max`
/// entries ([`super::Unlisted::LargeFolder`]) or one that can't be listed.
///
/// It runs on the thread that resolves the command's inputs, once for each resolution of a call
/// (its review, plan and admission), and is not kept between them: a folder's modification time
/// can't tell whether an entry was added (FAT doesn't change it). The work is bounded by `max`: it
/// reads at most that many names from one folder, never a file's contents, as the reader's own
/// world-file lookup does.
pub(super) fn raster_file_places(path: &Path, max: usize) -> Result<Vec<std::path::PathBuf>, super::Unlisted> {
    use super::Unlisted::{LargeFolder, Unknown};
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // Each letter in lower case on its own, not by its neighbours (Rust's `to_lowercase` writes a
    // final sigma differently), so a name differing only in case is always matched.
    let folded = |name: &str| name.chars().flat_map(char::to_lowercase).collect::<String>();
    let stem = folded(&format!("{}.", path.file_stem().ok_or(Unknown)?.to_string_lossy()));
    let mut places = Vec::new();
    for (listed, entry) in std::fs::read_dir(dir).map_err(|_| Unknown)?.enumerate() {
        if listed >= max {
            return Err(LargeFolder(std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())));
        }
        let name = entry.map_err(|_| Unknown)?.file_name();
        if folded(&name.to_string_lossy()).starts_with(&stem) {
            places.push(dir.join(name));
        }
    }
    // A raster listed under another spelling than the one given is still checked as given; one
    // listed under its own name (`./dem.tif` for `dem.tif`) is there once.
    if !places.iter().any(|p| p.file_name() == path.file_name()) {
        places.push(path.to_path_buf());
    }
    // `read_dir`'s order isn't promised between calls, and the plan compares the lists.
    places.sort();
    Ok(places)
}

/// Add Data's files: its reader's ([`file_inputs`]) and, when it may read a QGIS style beside the
/// file ([`add_data`]), that `.qml`, whether or not it is there now: one written after this answer
/// and before the read is then still one of the files listed. A style read in a run whose files
/// were listed reads only the pictures embedded in it ([`super::qgis::read_style_beside`]), so the
/// pictures it names elsewhere aren't files it reads.
fn add_data_inputs(context: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = file_inputs(context, p)?;
    let path = Path::new(s_req(p, "path")?);
    if !cfg!(target_arch = "wasm32")
        && path.is_file()
        && b(p, "qgisStyle") != Some(false)
        && super::qgis::takes_style_beside(path)
        && let Some(places) = &mut inputs.file_places
    {
        let style = super::qgis::style_path(path);
        if !places.contains(&style) {
            places.push(style);
        }
    }
    Ok(inputs)
}

/// A delimited file or workbook has no external components in these readers.
fn delimited_or_workbook(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "csv" | "tsv" | "dat" | "txt" | "xlsx"))
}

fn file_columns_inputs(_: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::layers(std::iter::empty());
    inputs.file_places = Some(vec![s_req(p, "path")?.into()]);
    Ok(inputs)
}

/// Keeps names and integer code pages in the same form for readers and saved sources.
pub(crate) fn dbf_encoding(p: &Value) -> Result<Option<std::borrow::Cow<'_, str>>, &'static str> {
    match p.get("encoding") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(label)) => {
            let label = label.trim();
            Ok((!label.is_empty()).then_some(std::borrow::Cow::Borrowed(label)))
        }
        // A code page given as a whole number written as a decimal (932.0) is that code page.
        Some(Value::Number(page)) => Ok(Some(std::borrow::Cow::Owned(match page.as_f64() {
            Some(n) if page.as_u64().is_none() && n.fract() == 0.0 && (0.0..=f64::from(u16::MAX)).contains(&n) => format!("{n:.0}"),
            _ => page.to_string(),
        }))),
        Some(_) => Err("\"encoding\" must be a string or number"),
    }
}

/// Says `"encoding"` was ignored, when it is given, in text the interface translates.
pub(crate) fn dbf_encoding_ignored(s: &mut Session, encoding: Option<&str>) {
    if encoding.is_some() {
        s.notify_text(crate::notice_text::NoticeText::term("encoding was ignored because the data has no Shapefile or dBASE text"), false);
    }
}

/// Why `"scaled"` does nothing for data with no raster bands (a table, vector data, a photo, a
/// tile archive).
pub(crate) const SCALED_NO_BANDS: &str = "scaled was ignored because the data has no raster bands to scale";

/// Why `"scaled"` does nothing for a layer file (`.rgislyr`): its layers keep their own setting.
pub(crate) const SCALED_LAYER_FILE: &str = "scaled was ignored because a layer file keeps the settings it was saved with";

/// Why `"scaled": false` does nothing for a GeoPackage `2d-gridded-coverage`: its scale and offset
/// are always applied when read.
pub(crate) const SCALED_GPKG: &str = "scaled was ignored because a GeoPackage coverage's scale and offset are always applied";

/// Why `"scaled"` does nothing for the file or upload `name` that has no raster bands to scale:
/// a layer file's layers keep their own ([`SCALED_LAYER_FILE`]), anything else has none
/// ([`SCALED_NO_BANDS`]).
pub(crate) fn scaled_ignored_because(name: &str) -> &'static str {
    if name.to_ascii_lowercase().ends_with(".rgislyr") { SCALED_LAYER_FILE } else { SCALED_NO_BANDS }
}

/// Says `"scaled"` was ignored, when it is given, and why ([`SCALED_NO_BANDS`]), in text the
/// interface translates.
pub(crate) fn scaled_ignored(s: &mut Session, p: &Value, why: &'static str) {
    if p.get("scaled").is_some_and(|v| !v.is_null()) {
        s.notify_text(crate::notice_text::NoticeText::term(why), false);
    }
}

/// Says `"scaled"` was ignored after reading a GeoPackage: a `2d-gridded-coverage`'s scale and
/// offset are always applied (so `"scaled": false` is ignored), a `tiles` image pyramid has raster
/// bands without scale or offset (so `"scaled"` has no effect and nothing is lost), and a
/// GeoPackage with no raster table to add has no raster bands to scale. Raster tables that could
/// not be read have their own notice.
fn gpkg_scaled_ignored(s: &mut Session, p: &Value, has_rasters: bool, added_coverage: bool) {
    if added_coverage {
        if !scaled(p) {
            scaled_ignored(s, p, SCALED_GPKG);
        }
    } else if !has_rasters {
        scaled_ignored(s, p, SCALED_NO_BANDS);
    }
}

pub(crate) fn takes_dbf_encoding(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
    ["shp", "dbf", "zip"].iter().any(|format| ext.eq_ignore_ascii_case(format))
}

/// Whether a raster added by `p` has its bands' scales and offsets applied (`"scaled"`, true unless
/// `false`): its values in the units the file says they mean, or as stored.
pub(crate) fn scaled(p: &Value) -> bool {
    b(p, "scaled") != Some(false)
}

/// Adds a file ([`add_data_file`]) and applies the QGIS style beside it, a `.qml` of its base name
/// (`roads.qml` beside `roads.shp`), to each layer it made, as QGIS applies it when it opens the
/// file (#882 piece 15); `"qgisStyle": false` leaves it unapplied. Undo removes the layers and
/// their style together. In the desktop app the style is read on a read thread, after the file's
/// own read where it has one ([`with_style_beside_ahead`]); in the browser a picked file has no
/// folder to look in, so nothing is applied there. A style the run's open guard refuses stops the
/// add, saying why, and nothing is added (`qgis::style_refused`, #4005).
fn add_data(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        // A picked file has no folder, so there is no style beside it to read: said when asked.
        if b(p, "qgisStyle") == Some(true) {
            s.notify(
                "A QGIS style beside the file isn't read in the browser (a picked file has no folder to look in); pick the .qml together with the file, or add it with Import QGIS Style",
                false,
            );
        }
        return add_data_file(s, p);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if b(p, "qgisStyle") == Some(false) {
            return add_data_file(s, p);
        }
        // The style read placed with the file's, for the file it was read beside: one placed for
        // another file (never expected) is read again for this one.
        let ahead = super::reads::take_beside::<(String, Option<super::qgis::StyleBeside>)>(s)
            .filter(|(read_for, _)| ps(p, "path") == Some(read_for.as_str()))
            .map(|(_, beside)| beside);
        // Read before the file is added: a style the run's guard refuses stops the add, saying why.
        let embedded_only = super::qgis::style_pictures_embedded_only(s);
        let beside = ahead.unwrap_or_else(|| ps(p, "path").and_then(|path| super::qgis::read_style_beside(path, embedded_only)));
        if let Some(beside) = &beside {
            super::qgis::style_refused(beside)?;
        }
        let before: std::collections::HashSet<u32> = s.map().layers.iter().map(|l| l.id).collect();
        let mut result = add_data_file(s, p)?;
        let added: Vec<u32> = s.map().layers.iter().map(|l| l.id).filter(|id| !before.contains(id)).collect();
        if added.is_empty() {
            return Ok(result);
        }
        let Some(beside) = beside else { return Ok(result) };
        let style = super::qgis::apply_style_beside(s, beside, &added);
        if let Some(answer) = result.as_object_mut() {
            answer.insert("qgisStyle".into(), style);
        }
        super::raster::refresh_file_rgb(s, &mut result);
        Ok(result)
    }
}

/// Add Data's read before it runs: a package's unpack and its datasets' reads
/// ([`super::packages::ahead`]), or the file's own read ([`add_data_ahead`]), each with the QGIS
/// style beside the file ([`with_style_beside_ahead`]).
fn add_data_prepare(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if ps(p, "path").is_some_and(super::packages::is_package) {
        let embedded_only = super::qgis::style_pictures_embedded_only(s);
        return Ok(with_style_beside_ahead(p, super::packages::ahead(s, p, !s.in_place_wait), embedded_only).into());
    }
    if p.get("layers").is_some_and(|layers| !layers.is_null()) {
        #[cfg(not(target_arch = "wasm32"))]
        if ps(p, "path").is_some_and(super::layer_picks::takes_layers) {
            let embedded_only = super::qgis::style_pictures_embedded_only(s);
            return Ok(with_style_beside_ahead(p, super::layer_picks::ahead(p, !s.in_place_wait), embedded_only).into());
        }
        return Ok(None.into());
    }
    let embedded_only = super::qgis::style_pictures_embedded_only(s);
    Ok(with_style_beside_ahead(p, add_data_ahead(p, !s.in_place_wait), embedded_only).into())
}

/// Add Data's read ahead (`work`, [`add_data_ahead`]) with the QGIS style beside the file looked
/// for and read after it on the same thread, when it is wanted ([`add_data`]). A file read ahead
/// looks for its style there whether or not one is beside it now, so one written during the read
/// isn't read on the window thread when the layer lands (one written after it looked is left
/// unapplied, as one written after the add). A file opened in the command itself gets a read of
/// its own only when a style is beside it now: one written between this and the command is read
/// in the command, beside the file's own opening there, rather than making every such add a read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_style_beside_ahead(
    p: &Value,
    work: Option<super::reads::ReadWork>,
    embedded_only: bool,
) -> Option<super::reads::ReadWork> {
    let path = ps(p, "path").filter(|_| b(p, "qgisStyle") != Some(false)).map(str::to_string);
    let Some(path) = path.filter(|path| super::qgis::takes_style_beside(Path::new(path)) && Path::new(path).is_file()) else { return work };
    let work = match work {
        Some(work) => work,
        None if super::qgis::style_beside(&path).is_some() => super::reads::ahead("Add Data", format!("qgisStyle:{path}"), || ()),
        None => return None,
    };
    Some(work.with_beside(move || {
        let beside = super::qgis::read_style_beside(&path, embedded_only);
        (path, beside)
    }))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn with_style_beside_ahead(_: &Value, work: Option<super::reads::ReadWork>, _: bool) -> Option<super::reads::ReadWork> {
    work
}

/// Preserve the typed system cause and the path at Add Data's filesystem boundary.
fn file_io_error(path: &str, error: std::io::Error) -> String {
    rustgis_data::DataError::from(error).with_context(path)
}

/// Whether Add Data reads `path` as a raster RustGIS reads itself: by its name, or an Arc/Info binary grid's
/// folder or `hdr.adf` (#4633).
fn is_raster_path(path: &str) -> bool {
    rustgis_data::raster::is_raster_name(path) || rustgis_data::raster::aig::is_grid_path(path)
}

/// What Add Data checks of `p` for the file at `path` before reading it: its `encoding`, which
/// only a dBASE table takes (said when it is ignored), its `fields`, which only a Parquet file
/// takes, and its `columns`; gives the encoding. A package's dataset read ahead is checked by it too.
pub(crate) fn add_data_checks<'a>(s: &mut Session, p: &'a Value, path: &str) -> Result<Option<std::borrow::Cow<'a, str>>, String> {
    let encoding = dbf_encoding(p)?;
    if !takes_dbf_encoding(path) {
        dbf_encoding_ignored(s, encoding.as_deref());
    }
    if fields_given(p).is_some() && !is_parquet_name(path) {
        return Err(format!("{path}: {ONLY_PARQUET_TABLES}"));
    }
    columns_heard(p, path).map_err(|e| format!("{path}: {e}"))?;
    Ok(encoding)
}

/// Opens a file through its format's reader. A Shapefile CRS override is applied before any
/// conversion in both whole-file and streamed paths; the source file is never rewritten.
/// DBF picks with geometry follow the full Shapefile import path.
pub(crate) fn add_data_file(s: &mut Session, p: &Value) -> CmdResult {
    let path = s_req(p, "path")?;
    // An Arc/Info grid's folder is a raster whatever its name ends in (`x.jpg`, `x.pdf`, `x.lpk`, `x.dbf`): not a photo, a
    // PDF, a package, or a table beside a Shapefile, and its `hdr.adf` goes the same way as the folder (#4633).
    let grid = rustgis_data::raster::aig::is_grid_path(path);
    // A GrADS data file with its descriptor given as text (#3888), read with it.
    let given = super::raster::grads_ctl(p, path)?;
    // A GrADS descriptor's `UNDEF` cells kept as values (#3888); said ignored for any other file,
    // an ArcGIS package or a grid folder named `.ctl` too (a package's datasets are added without it).
    let undef = super::raster::grads_undef_for(s, p, given.is_some() || (!grid && rustgis_data::raster::grads::is_descriptor_name(path)))?;
    if let Some(ctl) = given {
        add_data_checks(s, p, path)?;
        return super::raster::add_grads_given_path(s, p, path, ctl, undef);
    }
    // An Esri package: unpacked and its datasets added (#4159); the browser has no folder to
    // unpack to, so it is refused there by name, saying how to get at its data.
    #[cfg(not(target_arch = "wasm32"))]
    if super::packages::is_package(path) {
        return super::packages::add(s, p);
    }
    if let Some(refused) = rustgis_data::formats::package_refusal(Path::new(path)).filter(|_| !grid) {
        return Err(rustgis_data::error::ErrorCode::UnsupportedPackage.message(format!("{path}: {refused}")));
    }
    // Several layers of one file, named together (#5089). Only a file with layers of its own takes
    // them: adding any other whole for each name would add what the caller didn't ask for.
    if p.get("layers").is_some_and(|layers| !layers.is_null()) {
        #[cfg(not(target_arch = "wasm32"))]
        if super::layer_picks::takes_layers(path) {
            return super::layer_picks::add(s, p, path);
        }
        return Err(format!(
            "{path}: \"layers\" names several layers of a GeoPackage, File Geodatabase, DuckDB database, GeoParquet or file GDAL reads, or datasets of an ArcGIS package, but none in the browser; there, and for any other file, add each layer with \"layer\""
        ));
    }
    let encoding = add_data_checks(s, p, path)?;
    #[cfg(not(target_arch = "wasm32"))]
    if !grid && Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("dbf")) {
        if let Some(read) = super::reads::take::<WholeRead>(s, &dbf_shapefile_key(path)) {
            if let Some(crs) = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()) {
                super::parse_crs(s, crs)?;
            }
            scaled_ignored(s, p, SCALED_NO_BANDS);
            return add_read(s, p, read?, None);
        }
        // A standalone table already read stays a table if a companion appears meanwhile.
        if !super::reads::placed_for(s, &whole_key(path))
            && let Some(shp) = rustgis_data::io::shapefile_for_dbf(Path::new(path))
        {
            let mut q = p.clone();
            q["path"] = json!(shp.display().to_string());
            // Said ignored once, above.
            if let Some(o) = q.as_object_mut() {
                o.remove("undef");
            }
            return add_data_file(s, &q);
        }
    }
    let path = &*gdb_path(path);
    // `"as": "scan"` opens a TIFF, PNG or JPEG as a picture with no coordinates, a photo too. A
    // JPEG with no GPS position (and no world file) is one already, as an untagged PNG is (#4857).
    // An Arc/Info grid folder is never a scan, whatever its folder name ends in.
    let scan = if grid {
        if super::raster::as_scan(p)? {
            return Err(format!("{path}: \"as\": \"scan\" opens a TIFF, PNG, JPEG or PDF"));
        }
        false
    } else {
        super::raster::wants_scan(p, path)?
            || (rustgis_data::photo::is_photo_name(path) && (prepared_as_scan(s, p, path) || jpeg_without_position(path)))
    };
    // A photo: a point in the photo layer, for a JPEG with a GPS position (one with none, or none
    // that can be read, is a scan above, the second said). A JPEG with a world file beside it (`.jgw`) is a picture placed by
    // it, a raster (#2075).
    let photo = !grid && !scan && rustgis_data::photo::is_photo_name(path) && !rustgis_data::raster::world::places(Path::new(path));
    // `"scaled"` is for a raster's bands; a Zarr store's are scaled as its attributes say, always.
    // A GeoPackage's feature and raster tables aren't known by name, so `add_source_read` decides
    // after the read.
    #[cfg(not(target_arch = "wasm32"))]
    let (gdal, zarr, gdb) = (
        rustgis_data::raster::gdal::is_gdal_raster_name(path),
        rustgis_data::raster::zarr::is_store(Path::new(path)),
        rustgis_data::filegdb::is_geodatabase(Path::new(path)),
    );
    #[cfg(target_arch = "wasm32")]
    let (gdal, zarr, gdb) = (false, false, false);
    let gpkg = rustgis_data::raster::is_gpkg_name(path);
    if zarr {
        scaled_ignored(s, p, "scaled was ignored because a Zarr store's scale and offset are always applied");
    } else if photo || !(is_raster_path(path) || gdal || gdb || gpkg || zip_member_layer(p, path).is_some()) {
        scaled_ignored(s, p, scaled_ignored_because(path));
    }
    if photo {
        let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(PHOTOS).to_string();
        return add_photos(s, &json!({"paths": [path], "name": name}));
    }
    if is_raster_path(path) {
        let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty());
        let page = if grid { None } else { super::raster::pdf_page(path, p)? };
        // An SRTM tile, DTED file or Arc/Info grid has no subdataset or coordinate system to
        // choose: said. Nor has a scan, which has no coordinates.
        let ignored = rustgis_data::raster::elevation_ignores_path(path, ps(p, "layer"), ps(p, "crs"))
            .or_else(|| super::raster::scan_ignores_crs(p, path, scan));
        // A PDF with layers: a group of them (#3442).
        if !grid && super::raster::wants_pdf_layers(path, p, page.as_deref(), scan)? {
            return super::raster::add_pdf(s, path, name, page.as_deref(), ignored);
        }
        let crs = super::raster::given_crs_of_path(p, path, scan)?;
        // An Arc/Info grid is saved with, and read from, its folder, whether its folder or its `hdr.adf` was given, unless the
        // folder wouldn't be read from the header given: then that header.
        let folder = rustgis_data::raster::aig::source_path(Path::new(path)).map(|dir| dir.display().to_string());
        return super::raster::add_path(s, folder.as_deref().unwrap_or(path), name, page.as_deref(), scan, ignored, scaled(p), crs, undef);
    }
    // A Zarr store's folder: its first variable, or the one "layer" names.
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::raster::zarr::is_store(Path::new(path)) {
        let mut q = json!({"path": path});
        for (from, to) in [("layer", "variable"), ("name", "name"), ("crs", "crs")] {
            if let Some(v) = p.get(from) {
                q[to] = v.clone();
            }
        }
        return super::zarr::add(s, &q);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::raster::gdal::is_gdal_raster_name(path) {
        return super::raster::add_gdal_path(s, p, path);
    }
    if path.to_ascii_lowercase().ends_with(".rgislyr") {
        return add_layer_file(s, path);
    }
    if rustgis_data::source::is_source_name(path) {
        // A Parquet or FlatGeobuf file opened ahead in the desktop app, and read whole there when it
        // is copied ([`in_place_ahead`]).
        #[cfg(not(target_arch = "wasm32"))]
        if is_opened_ahead(path)
            && let Some(Opened { source, whole, .. }) = take_opened(s, &opened_name(p, path), parquet_crs_text(p, path), None)
        {
            return add_source_read(s, p, Origin::Path(path), Some(source.map_err(|e| e.with_context(path))?), whole, None);
        }
        // A point cloud opened ahead and changed since is refused rather than opened again here,
        // on the window thread, where a list's tiles would be read without progress or Cancel.
        #[cfg(not(target_arch = "wasm32"))]
        if rustgis_data::vpc::is_cloud_path(path)
            && let Some(opened) = super::reads::take::<Opened>(s, &in_place_key(path, lidar_crs_text(p), None))
        {
            // Its own error first. An opening that took no stamp (a folder that can't be listed)
            // can't be told current: it is taken as it was read, not read again here.
            let current = opened.current(path);
            let Opened { stamp, source, whole, .. } = opened;
            let source = source.map_err(|e| e.with_context(path))?;
            if stamp.is_some() && !current {
                return Err(format!("{path}: it changed while it was being opened: add it again"));
            }
            return add_source_read(s, p, Origin::Path(path), Some(source), whole, None);
        }
        return add_source(s, p, Origin::Path(path), None);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if is_geojson(path) && !rustgis_data::cityjson::is_cityjson_name(path) {
        return add_json_path(s, p, path);
    }
    // Only a possible city model is read whole; ordinary GeoJSON keeps its streaming path.
    #[cfg(target_arch = "wasm32")]
    if path.to_ascii_lowercase().ends_with(".json")
        && !rustgis_data::cityjson::is_cityjson_name(path)
        && ["crs", "layer"].iter().any(|k| ps(p, k).is_some_and(|c| !c.trim().is_empty()))
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= rustgis_data::io::BYTES_FLOOR)
        && may_be_city_model_path(path)
    {
        let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
        if rustgis_data::io::is_cityjson(path, &bytes) {
            let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
            return add_layers(s, p, &full, &bytes, None, true, encoding.as_deref());
        }
    }
    // A Shapefile past what the whole-file reader takes is kept in place however few its records
    // (#1055), so it never has to fit in memory whole; "stream": false or Load All loads it, through
    // the same in-place reader within the whole-read budget ([`reads_shapefile_in_place`]).
    #[cfg(not(target_arch = "wasm32"))]
    let past_cap = past_cap_shapefile(path, p);
    #[cfg(not(target_arch = "wasm32"))]
    let p = past_cap.as_ref().unwrap_or(p);
    #[cfg(not(target_arch = "wasm32"))]
    if path.to_ascii_lowercase().ends_with(".shp") {
        let system = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
        let crs = system.map(|text| super::parse_crs(s, text)).transpose()?;
        let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("layer");
        if reads_shapefile_in_place(p, path) {
            let copied = b(p, "stream") == Some(false);
            let Opened { source, whole, .. } = take_opened(s, path, system, encoding.as_deref()).unwrap_or_else(|| {
                Opened::here(|| {
                    // Copied: refused for its rows before its index is built ([`refuse_whole_read_before_open`]).
                    if copied {
                        rustgis_data::source::shp::refuse_whole_read_before_open(Path::new(path), name)?;
                    }
                    Ok(Box::new(rustgis_data::source::shp::ShpSource::open_path_with_encoding(
                        Path::new(path),
                        name,
                        crs,
                        encoding.as_deref(),
                    )?))
                })
            });
            return add_source_read(s, p, Origin::Path(path), Some(source.map_err(|e| e.with_context(path))?), whole, None);
        }
        let read = match super::reads::take(s, &whole_key(path)) {
            Some(read) => read,
            None => read_shapefile_with(path, name, crs, encoding.as_deref()),
        }?;
        return add_read(s, p, read, None);
    }
    // A PMTiles archive is a tile layer (raster or vector, as its header says).
    if path.to_ascii_lowercase().ends_with(".pmtiles") {
        if cfg!(target_arch = "wasm32") {
            return Err(format!("{path}: the web app reads PMTiles archives from web addresses (Home › Add › Basemap › Add Tile Layer)"));
        }
        let full = std::path::absolute(path).map(|p| p.display().to_string()).map_err(|e| file_io_error(path, e))?;
        let mut q = json!({"url": full, "kind": "pmtiles", "top": true});
        if let Some(n) = ps(p, "name") {
            q["name"] = json!(n);
        }
        return super::tiles::add(s, &q);
    }
    // So is an MBTiles archive, read in place a tile at a time.
    if rustgis_data::mbtiles::is_mbtiles_name(path) {
        if cfg!(target_arch = "wasm32") {
            return Err(format!("{path}: in the web app, add the MBTiles file from this computer (Home › Add › Add Data)"));
        }
        let full = std::path::absolute(path).map(|p| p.display().to_string()).map_err(|e| file_io_error(path, e))?;
        // Refuse a promptly unreadable file now; a slow header is deferred without holding
        // the command thread past the same one-second budget used by map.addTiles.
        crate::render::rustgis_tiles::mbtiles::info_ready(&full, web_time::Duration::from_secs(1))?;
        let mut q = json!({"url": full, "kind": "mbtiles", "top": true});
        if let Some(n) = ps(p, "name") {
            q["name"] = json!(n);
        }
        return super::tiles::add_with_metadata_wait(s, &q, web_time::Duration::ZERO);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::filegdb::is_geodatabase(Path::new(path)) {
        return add_geodatabase(s, p, path);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::source::gdal::is_gdal_name(path) {
        return add_gdal(s, p, path);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::source::duckdb::is_duckdb_name(path) {
        let db = rustgis_data::source::duckdb::Database::File(path.into());
        // Converted on the read thread by the desktop app ([`add_data_ahead`]).
        if let Some(converted) = super::reads::take::<PreparedFile>(s, &duckdb_data_key(path, p)) {
            return land_file_tables(s, p, &db, converted?);
        }
        return add_tables(s, p, &db);
    }
    // A spreadsheet: one sheet ("layer"), read like delimited text.
    if rustgis_data::sheets::is_sheet_name(path) {
        let read = match super::reads::take(s, &whole_key(path)) {
            Some(read) => read,
            None => read_sheet_file(p, path),
        }?;
        return add_read(s, p, read, None);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if large_osm(path) {
        return add_gdal(s, p, path);
    }
    if rustgis_data::dxf::is_dxf_name(path) {
        let (full, reads) = match super::reads::take::<LayersRead>(s, &whole_key(path)) {
            Some(read) => read,
            None => read_dxf_file(p, path),
        }?;
        if let Some(crs) = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()) {
            super::say_crs_note(s, crs);
        }
        return add_reads(s, p, &full, reads, Vec::new(), None);
    }
    // A GeoTIFF member of a zip, read ahead on the desktop ([`add_data_ahead`]).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(layer) = zip_member_layer(p, path)
        && let Some(read) = super::reads::take::<ZipMemberRead>(s, &zip_member_key(path, layer))
    {
        let (full, member) = read?;
        return super::raster::add_zip_member(s, p, &full, member, None);
    }
    if rustgis_data::io::is_multi_layer_name(path) {
        // A file read ahead on the desktop ([`read_ahead_whole`]): add the prepared layers without
        // reading the file again on the UI thread.
        if let Some(read) = super::reads::take::<LayersRead>(s, &layers_key(path)) {
            if let Some(crs) = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()) {
                super::say_crs_note(s, crs);
            }
            let (full, reads) = read?;
            // City models and OSM keep the file-wide report on their first layer. A feature-service
            // PBF has only one layer, so this flag does not transfer any report for it.
            // The browser sets it for every file but a zip: `add_picked` passes over a reader that
            // tells each layer's losses apart, as the KML, GPX and GeoRSS ones do.
            #[cfg(not(target_arch = "wasm32"))]
            let whole = is_city_model_path(path) || path.to_ascii_lowercase().ends_with(".pbf");
            #[cfg(target_arch = "wasm32")]
            let whole = !path.to_ascii_lowercase().ends_with(".zip");
            return add_picked(s, p, &full, reads, whole, Vec::new(), None);
        }
        // A zip's layers, read from its file as the desktop app reads them ahead, within the size a
        // zip was read within before (`max_bytes`, [`read_layers_file`]): here for the command line,
        // Python, MCP and the tests, and on the UI thread for a desktop Add Data not read ahead.
        #[cfg(not(target_arch = "wasm32"))]
        if path.to_ascii_lowercase().ends_with(".zip") && zip_member_layer(p, path).is_none() {
            if let Some(crs) = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()) {
                super::say_crs_note(s, crs);
            }
            let (full, reads) = read_layers_file(p, path)?;
            return add_picked(s, p, &full, reads, false, Vec::new(), None);
        }
        let meta = std::fs::metadata(path).map_err(|e| file_io_error(path, e))?;
        // A KML or KMZ past the size every computer reads whole, read from its file a placemark at
        // a time: read ahead, off the UI thread, in the desktop app, it lands when the file is still
        // the one read. Not read ahead, it is read here only where no window waits (the command
        // line, Python, MCP): a file the desktop app found within that size, grown past it since,
        // is refused rather than read on the UI thread.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(read) = super::reads::take::<KmlRead>(s, &kml_key(path)) {
            let read = read?;
            if rustgis_data::kml::Stamp::of(Path::new(path)).as_ref() != Some(&read.3) {
                return Err(format!("{path}: it changed while it was read; add it again"));
            }
            return add_kml_read(s, p, read);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if large_kml(path) {
            if s.statistics_window_thread == Some(std::thread::current().id()) {
                return Err(format!("{path}: too large to read on the window thread; add it again"));
            }
            return add_kml_read(s, p, read_kml_file(p, path)?);
        }
        // A file the desktop app doesn't read ahead (a KML or KMZ, with its overlays; a LandXML;
        // RSS or Atom) is read here, on the UI thread there: within the size every computer reads,
        // as before #2408, so the window isn't held longer; said first, as it is the limit that
        // applies. The others ([`read_ahead_whole`]) take the larger limit: the desktop app reads
        // them ahead (`readjob`, for drops, pickers and Add Data), so this branch reads them for
        // the command line, Python, MCP and the tests, which hold no window.
        if let Some(e) = past_read_as_added(path, meta.len()) {
            return Err(e);
        }
        let max = rustgis_data::io::max_bytes();
        if meta.len() > max {
            return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
        }
        let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
        let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
        return add_layers(s, p, &full, &bytes, None, true, encoding.as_deref());
    }
    let read = match super::reads::take(s, &whole_key(path)) {
        Some(read) => read,
        None => read_whole(p, path),
    }?;
    add_read(s, p, read, None)
}

/// A file Add Data reads whole: the features, and what reading them said.
type WholeRead = Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String>;

/// A companion Shapefile read belongs to the initiating DBF pick even if the files go away.
#[cfg(not(target_arch = "wasm32"))]
fn dbf_shapefile_key(path: &str) -> String {
    format!("dbf-shapefile:{path}")
}

/// The key Add Data's conversion of the DuckDB file `path` is taken by (see [`super::reads`]):
/// the file, and the table and coordinate system asked for.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn duckdb_data_key(path: &str, p: &Value) -> String {
    format!("duckdb:{}", json!([path, ps(p, "layer"), ps(p, "crs")]))
}

/// The key Add Data's whole read of `path` is taken by (see [`super::reads`]).
fn whole_key(path: &str) -> String {
    format!("whole:{path}")
}

/// A city model's layers in the coordinate system given, over the one it names: what
/// [`add_layers`] reads, and Add Data's read ahead ([`read_layers_file`]).
fn city_reads(file_name: &str, bytes: &[u8], crs: Option<rustgis_data::raster::Crs>) -> Result<Vec<rustgis_data::io::LayerRead>, String> {
    Ok(rustgis_data::io::read_city_model(file_name, bytes, crs)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(mut dataset, report)| {
            dataset.source.get_or_insert_with(|| file_name.to_string());
            rustgis_data::io::LayerRead { dataset, report, styles: Vec::new(), group: Some(file_name.to_string()) }
        })
        .collect())
}

/// A city model or ZIP's layers, read whole, with the full path they are read under.
type LayersRead = Result<(String, Vec<rustgis_data::io::LayerRead>), String>;

/// The key Add Data's read of the layers at `path` is taken by.
fn layers_key(path: &str) -> String {
    format!("layers:{path}")
}

/// A KML or KMZ read from its file ([`rustgis_data::kml::read_file`]), with the full path it is
/// read under, and its ground overlays drawn ([`OverlaysDrawn`]) or, with a layer picked, left out.
#[cfg(not(target_arch = "wasm32"))]
type KmlRead = Result<KmlFile, String>;

/// A KML or KMZ read from its file: the full path, the layers, the ground overlays drawn or, with a
/// layer picked, left out, and the file's version as it was read.
#[cfg(not(target_arch = "wasm32"))]
type KmlFile =
    (String, Vec<rustgis_data::kml::Layer>, Result<OverlaysDrawn, Result<rustgis_data::kml::Overlays, String>>, rustgis_data::kml::Stamp);

/// The key Add Data's read of the KML or KMZ at `path` from its file is taken by.
#[cfg(not(target_arch = "wasm32"))]
fn kml_key(path: &str) -> String {
    format!("kml-file:{path}")
}

/// Whether Add Data reads the KML or KMZ at `path` from its file a placemark at a time, held to
/// the whole-read budget: past the size every computer reads whole
/// ([`rustgis_data::kml::reads_from_file`]), or a KMZ whose documents expand past it.
#[cfg(not(target_arch = "wasm32"))]
fn large_kml(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    (lower.ends_with(".kml") || lower.ends_with(".kmz")) && rustgis_data::kml::reads_from_file(Path::new(path))
}

/// Reads a large KML or KMZ ([`large_kml`]), and draws its ground overlays unless a layer is
/// picked (`p`): the desktop app runs this off the UI thread.
#[cfg(not(target_arch = "wasm32"))]
fn read_kml_file(p: &Value, path: &str) -> KmlRead {
    let read = rustgis_data::kml::read_file(Path::new(path)).map_err(|e| e.to_string())?;
    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    let picked = ps(p, "layer").is_some_and(|l| !l.trim().is_empty());
    // Drawn within what the whole-read budget leaves beside the layers, which `read` holds.
    let room = read.room();
    let overlays = match read.overlays {
        Ok(found) if !picked => Ok(draw_overlays(&full, found, true, Some(room)).map_err(|e| e.to_string())?),
        found => Err(found),
    };
    Ok((full, read.layers, overlays, read.stamp))
}

/// Adds the layers and ground overlays of a KML or KMZ read from its file, as [`add_layers`]
/// adds those of one read whole.
#[cfg(not(target_arch = "wasm32"))]
fn add_kml_read(s: &mut Session, p: &Value, (full, layers, overlays, _): KmlFile) -> CmdResult {
    let overlays = match overlays {
        Ok(drawn) => say_overlays(s, drawn),
        Err(found) => {
            overlays_left_out(s, &full, found);
            Vec::new()
        }
    };
    let reads = layers
        .into_iter()
        .map(|l| {
            let mut read = rustgis_data::io::LayerRead { dataset: l.dataset, report: l.report, styles: l.styles, group: None };
            // Known by the file, as a layer read whole is.
            for ds in std::iter::once(&mut read.dataset).chain(&mut read.report.split) {
                ds.source = Some(full.clone());
            }
            read
        })
        .collect();
    // Each layer has what is said of it alone, as read whole: nothing to carry over.
    add_picked(s, p, &full, reads, false, overlays, None)
}

/// Says a document's ground overlays aren't added: with a layer picked, or as they couldn't be read.
fn overlays_left_out(s: &mut Session, file_name: &str, overlays: Result<rustgis_data::kml::Overlays, String>) {
    match overlays {
        Ok((found, undrawn, over_budget)) if found.len() + undrawn + over_budget > 0 => {
            let count = found.len() + undrawn + over_budget;
            let what = if count == 1 { "ground overlay (picture) isn't" } else { "ground overlays (pictures) aren't" };
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedFeature,
                format!("{file_name}: {count} {what} added with a layer picked; add the file without \"layer\" to draw them").into(),
            );
        }
        Ok(_) => {}
        Err(e) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("{file_name}: its ground overlays (pictures) couldn't be read, so none is added: {e}").into(),
        ),
    }
}

/// The refusal of a file of several layers of `len` bytes that the desktop app reads as it is
/// added, on the UI thread (not [`read_ahead_whole`]: a KML or KMZ, a LandXML, RSS, Atom or
/// GeoRSS), past the size every computer reads, as before #2408, so the window isn't held longer.
/// Said before the larger limit, as it is the one that applies.
fn past_read_as_added(path: &str, len: u64) -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    let ahead = read_ahead_whole(path);
    #[cfg(target_arch = "wasm32")]
    let ahead = false;
    let floor = rustgis_data::io::BYTES_FLOOR;
    (!ahead && len > floor).then(|| rustgis_data::io::file_too_large(path, len, floor))
}

/// Whether the desktop app reads a file of several layers whole ahead, off the UI thread
/// ([`add_data_ahead`], [`read_layers_file`]): a ZIP, a city model, a GML, GPX or TopoJSON file,
/// an OpenStreetMap extract (`.pbf`; a large one goes to GDAL instead where it is installed, and
/// isn't read ahead, [`large_osm`]).
#[cfg(not(target_arch = "wasm32"))]
fn read_ahead_whole(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".zip", ".gml", ".gpx", ".topojson", ".pbf"].iter().any(|e| lower.ends_with(e))
        || (rustgis_data::io::is_multi_layer_name(path) && is_city_model_path(path))
}

/// Whether Add Data reads `path` as a city model's layers: a CityJSON model named `.city.json`, or
/// a `.gml` or `.xml` file whose root (in its first bytes, read here) is a CityGML city model.
#[cfg(not(target_arch = "wasm32"))]
fn is_city_model_path(path: &str) -> bool {
    use std::io::Read;
    if rustgis_data::cityjson::is_cityjson_name(path) {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".gml") || lower.ends_with(".xml")) {
        return false;
    }
    let mut head = Vec::new();
    rustgis_data::provenance::open(path)
        .and_then(|f| f.take(rustgis_data::citygml::HEAD_BYTES as u64).read_to_end(&mut head))
        .is_ok_and(|_| rustgis_data::citygml::looks_like_citygml(&head))
}

/// A city model or ZIP's layers, as [`add_layers`] reads them. The desktop runs this off the
/// UI thread; a ZIP's CRS applies to Shapefiles, text tables and unnamed city models, as when read inline.
/// Reading the compressed file and inflating one ZIP member cannot be interrupted mid-read.
#[cfg(not(target_arch = "wasm32"))]
fn read_layers_file(p: &Value, path: &str) -> LayersRead {
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    // A zip past what its record hashes (`provenance::DIGEST_MAX`) is read from its file a member
    // at a time, never held whole, within the size a zip was read within when it was held
    // (`max_bytes`, as `read_archive`; the reader refuses past it by the size it starts reading, so
    // the archive admitted is the one read), and its members within what a zip may expand to
    // (`rustgis_data::zip::MAX_TOTAL`). Its rows aren't held to the whole-read budget yet (#4678).
    // A smaller one is read whole below, so its record keeps the digest of the bytes read.
    let streamed = || std::fs::metadata(path).is_ok_and(|m| m.len() > rustgis_data::provenance::DIGEST_MAX as u64);
    if path.to_ascii_lowercase().ends_with(".zip") && streamed() {
        let file = rustgis_data::provenance::open(path).map_err(|e| file_io_error(path, e))?;
        let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
        let crs = crs.map(rustgis_data::raster::Crs::parse_coded).transpose()?;
        let reads = rustgis_data::io::read_zip_layers_file(&full, &file, &zip_options(p, crs)?, dbf_encoding(p)?.as_deref())
            .map_err(|e| e.to_string())?;
        return Ok((full, reads));
    }
    let (full, bytes) = read_archive(path)?;
    let reads = match crs {
        _ if full.to_ascii_lowercase().ends_with(".zip") => {
            let crs = crs.map(rustgis_data::raster::Crs::parse_coded).transpose()?;
            rustgis_data::io::read_zip_layers_with_encoding(&full, &bytes, &zip_options(p, crs)?, dbf_encoding(p)?.as_deref())
                .map_err(|e| e.to_string())?
        }
        Some(text) if rustgis_data::io::is_city_model(&full, &bytes) => {
            city_reads(&full, &bytes, Some(rustgis_data::raster::Crs::parse_coded(text)?))?
        }
        _ => rustgis_data::io::read_layers(&full, &bytes).map_err(|e| e.to_string())?,
    };
    Ok((full, reads))
}

/// The file at `path` read whole within the size every file of several layers is read in, with
/// the full path it is read under.
#[cfg(not(target_arch = "wasm32"))]
fn read_archive(path: &str) -> Result<(String, Vec<u8>), String> {
    let meta = std::fs::metadata(path).map_err(|e| file_io_error(path, e))?;
    if let Some(e) = past_read_as_added(path, meta.len()) {
        return Err(e);
    }
    let max = rustgis_data::io::max_bytes();
    if meta.len() > max {
        return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
    }
    let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    Ok((full, bytes))
}

/// A GeoTIFF member of a zip read whole, with the full path of the zip: what Add Data's `"layer"`
/// names when it ends in `.tif` or `.tiff`. Reading the zip and inflating the member cannot be
/// interrupted mid-read.
#[cfg(not(target_arch = "wasm32"))]
type ZipMemberRead = Result<(String, rustgis_data::io::ZipGeoTiff), String>;

/// The key Add Data's read of the GeoTIFF member `layer` of the zip at `path` is taken by.
#[cfg(not(target_arch = "wasm32"))]
fn zip_member_key(path: &str, layer: &str) -> String {
    format!("zip-member:{path}:{layer}")
}

#[cfg(not(target_arch = "wasm32"))]
fn read_zip_member_file(path: &str, layer: &str) -> ZipMemberRead {
    let (full, bytes) = read_archive(path)?;
    let member = rustgis_data::io::read_zip_geotiff(&full, &bytes, layer).map_err(|e| e.to_string())?;
    Ok((full, member))
}

/// The GeoTIFF member of a zip that `"layer"` names, when it names one: `Some` for a name ending
/// in `.tif` or `.tiff`.
pub(crate) fn zip_member_layer<'a>(p: &'a Value, path: &str) -> Option<&'a str> {
    ps(p, "layer").filter(|l| path.to_ascii_lowercase().ends_with(".zip") && rustgis_data::io::is_zip_geotiff_layer(l))
}

/// A DXF drawing read whole with its import options. Parsing checks Cancel between entities;
/// decoding and the bounded file read complete before cancellation can be observed.
fn read_dxf_file(p: &Value, path: &str) -> LayersRead {
    use std::io::Read;
    let file = rustgis_data::provenance::open(path).map_err(|e| file_io_error(path, e))?;
    let mut bytes = Vec::new();
    let max = rustgis_data::io::max_bytes();
    // One that says it is too large is refused before any of it is read.
    if let Ok(meta) = file.metadata()
        && meta.len() > max
    {
        return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
    }
    (&file).take(max + 1).read_to_end(&mut bytes).map_err(|e| file_io_error(path, e))?;
    if bytes.len() as u64 <= max {
        rustgis_data::provenance::buffer(Path::new(path), &file, &bytes);
    }
    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(rustgis_data::raster::Crs::parse_coded).transpose()?;
    Ok((full.clone(), dxf_reads(p, &full, &bytes, crs)?))
}

/// Reads drawing layers with the same limits and options for paths, uploads and text.
fn dxf_reads(
    p: &Value,
    name: &str,
    bytes: &[u8],
    crs: Option<rustgis_data::raster::Crs>,
) -> Result<Vec<rustgis_data::io::LayerRead>, String> {
    let max = rustgis_data::io::max_bytes();
    if bytes.len() as u64 > max {
        return Err(rustgis_data::io::file_too_large(name, bytes.len() as u64, max));
    }
    let opts = rustgis_data::dxf::Options {
        crs,
        layer: ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()),
        paper_space: b(p, "paperSpace").unwrap_or(false),
        blocks: b(p, "blocks").unwrap_or(true),
    };
    Ok(rustgis_data::dxf::read(name, bytes, &opts)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(dataset, report)| rustgis_data::io::LayerRead { dataset, report, styles: Vec::new(), group: None })
        .collect())
}

/// A spreadsheet's sheet ("layer"), read like delimited text.
fn read_sheet_file(p: &Value, path: &str) -> WholeRead {
    let meta = std::fs::metadata(path).map_err(|e| file_io_error(path, e))?;
    if meta.len() > super::raster::MAX_UPLOAD_BYTES as u64 {
        return Err(rustgis_data::io::file_too_large(path, meta.len(), super::raster::MAX_UPLOAD_BYTES as u64));
    }
    let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
    // Read from disk: the table keeps the workbook's path, so an export can't replace it.
    let mut read = read_sheet(p, path, &bytes)?;
    read.0.source = Some(std::path::absolute(path).map_or_else(|_| path.to_string(), |a| a.display().to_string()));
    Ok(read)
}

/// Delimited text with the options `p` gives, or another file its format's reader reads whole.
fn read_whole(p: &Value, path: &str) -> WholeRead {
    let delimited = read_delimited(p, path, || {
        let meta = std::fs::metadata(path).map_err(|e| file_io_error(path, e))?;
        // The limit the text readers keep without options too.
        let max = rustgis_data::io::max_bytes();
        if meta.len() > max {
            return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
        }
        rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))
    })?;
    if let Some(read) = delimited {
        return Ok(read);
    }
    let encoding = dbf_encoding(p)?;
    let read = || {
        let mut input = rustgis_data::io::ReadInput::path(Path::new(path));
        input.options.encoding = encoding.as_deref();
        rustgis_data::io::read_import(input).map_err(|e| whole_read_error(path, e))
    };
    // A file its edits can be written back to: the files as read, to compare with before then.
    // A Parquet file's record is made where its format is known ([`materialize_copy`]): one read
    // here may be a table, which has no GeoParquet to publish to.
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::sync::is_syncable(path) && !is_parquet_name(path) {
        return read_synced(path, read);
    }
    read()
}

/// A Shapefile read whole in coordinate system `crs`, which replaces its `.prj`, with the record
/// of what was read ([`read_synced`]).
#[cfg(not(target_arch = "wasm32"))]
fn read_shapefile_with(path: &str, name: &str, crs: Option<rustgis_data::raster::Crs>, encoding: Option<&str>) -> WholeRead {
    read_synced(path, || {
        let mut read = rustgis_data::io::read_shapefile_with_encoding(Path::new(path), name, crs, encoding).map_err(|e| {
            if crs.is_some() {
                // Keep the CRS reader's own diagnostics; typed I/O failures also name the path.
                if matches!(&e, rustgis_data::DataError::Io(_) | rustgis_data::DataError::NoReader(_)) {
                    e.with_context(path)
                } else {
                    e.to_string()
                }
            } else {
                whole_read_error(path, e)
            }
        })?;
        read.0.source = Some(path.to_string());
        Ok(read)
    })
}

/// `read`, the read of the file at `path`, with the record of what it read: the files hashed
/// just before ([`rustgis_data::sync::FileSync::around`]) and the digest of the rows read. Its
/// work grows with the file, so the desktop app makes it off the UI thread ([`add_data_ahead`]).
/// When the files couldn't be hashed the layer has no record, and a note says it can't be
/// compared with its file later.
#[cfg(not(target_arch = "wasm32"))]
fn read_synced(path: &str, read: impl FnOnce() -> WholeRead) -> WholeRead {
    // A file past what the whole-file readers take (a Shapefile's `.dbf` too) is read from its
    // file a part at a time (or refused by the read): not hashed first.
    let over = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.len() > rustgis_data::io::max_bytes());
    let shp = path.to_ascii_lowercase().ends_with(".shp");
    if over(Path::new(path)) || (shp && over(&rustgis_data::io::dbf_sidecar(Path::new(path)))) {
        // Read from its file a part at a time, it opens; Publish to Source reads it whole: said.
        let (ds, mut report) = read()?;
        report.messages.extend(super::publish::past_publish_limit(path));
        return Ok((ds, report));
    }
    let (read, files) = rustgis_data::sync::FileSync::around(Path::new(path), read).map_err(|e| format!("{path}: {e}"))?;
    finish_sync(path, read?, files)
}

/// Keeps a sync record from the same file bytes the reader used.
#[cfg(not(target_arch = "wasm32"))]
fn finish_sync(
    path: &str,
    (mut ds, mut report): (rustgis_data::Dataset, rustgis_data::ReadReport),
    files: Option<rustgis_data::sync::FileSync>,
) -> WholeRead {
    // Kept whole, as the record checks it later: a relative path would be taken from wherever
    // RustGIS runs then, not where the file was read.
    if files.is_some()
        && let Ok(full) = std::path::absolute(path)
    {
        ds.source = Some(full.display().to_string());
    }
    // A split layer has only part of the source and cannot publish over it.
    if !report.split.is_empty() {
        for other in &mut report.split {
            other.source.clone_from(&ds.source);
        }
        report.messages.push(format!("{path}: layers split by geometry type cannot publish edits back to the source file"));
        return Ok((ds, report));
    }
    report.synced = match files {
        Some(files) => Some(rustgis_data::sync::Synced::record(files, &ds).map_err(|e| format!("{path}: {e}"))?),
        None => {
            report.messages.push(format!(
                "{path}: a part of it couldn't be read to record it, so RustGIS can't tell later whether the file changed since; add it again to compare it"
            ));
            None
        }
    };
    Ok((ds, report))
}

/// Whether Add Data reads the Shapefile at `path` in place: as `p` says (the callers pass it with
/// [`past_cap_shapefile`] applied), else when it holds more records than
/// [`STREAM_ABOVE`](rustgis_map::source::STREAM_ABOVE).
#[cfg(not(target_arch = "wasm32"))]
fn streams_shapefile(p: &Value, path: &str) -> bool {
    b(p, "stream")
        .unwrap_or_else(|| rustgis_data::source::shp::record_count(Path::new(path)).is_some_and(|n| n > rustgis_map::source::STREAM_ABOVE))
}

/// Whether Add Data reads the Shapefile at `path` through its in-place reader: when it is kept in
/// place ([`streams_shapefile`]), and when it is copied but its `.shp` or `.dbf` is past what the
/// whole-file reader takes ([`rustgis_data::io::max_bytes`]). That reader holds every byte of its
/// files at once, so its cap follows the file's size; the in-place reader copies the layer a part
/// at a time within the whole-read budget, which refuses it by what its rows hold, before they are
/// read when their count alone is too many (#4678 B7). A layer that fits the budget is then never
/// refused for the size of its files.
#[cfg(not(target_arch = "wasm32"))]
fn reads_shapefile_in_place(p: &Value, path: &str) -> bool {
    let shp = Path::new(path);
    let past = |f: &Path| std::fs::metadata(f).is_ok_and(|m| m.len() > rustgis_data::io::max_bytes());
    streams_shapefile(p, path) || past(shp) || past(&rustgis_data::io::dbf_sidecar(shp))
}

/// Whether Add Data reads the GeoJSON file at `path` in place (when it is a FeatureCollection): as
/// `p` says, else when it is larger than
/// [`IN_PLACE_ABOVE`](rustgis_data::source::geojson::IN_PLACE_ABOVE).
#[cfg(not(target_arch = "wasm32"))]
fn streams_geojson(p: &Value, path: &str) -> bool {
    b(p, "stream")
        .unwrap_or_else(|| std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > rustgis_data::source::geojson::IN_PLACE_ABOVE))
}

/// Add Data's read of a GeoJSON file or of a city model with a plain JSON suffix.
#[cfg(not(target_arch = "wasm32"))]
enum JsonFileRead {
    Opened(Box<Opened>),
    Whole(Box<(rustgis_data::Dataset, rustgis_data::ReadReport)>),
    City(LayersRead),
}

#[cfg(not(target_arch = "wasm32"))]
fn json_file_key(path: &str) -> String {
    format!("json-file:{path}")
}

/// The same reader for the desktop worker and for an inline add. A small document rejected by
/// the in-place reader can be decoded from its existing buffer. With a layer or CRS given, a
/// plain JSON file may be a city model, so choose its reader from those same bytes.
#[cfg(not(target_arch = "wasm32"))]
fn read_json_path(p: &Value, path: &str, prepare: bool) -> Result<JsonFileRead, String> {
    use rustgis_data::source::geojson::{GeoJsonSource, OpenedGeoJson};
    let floor = rustgis_data::io::BYTES_FLOOR;
    let may_select_city_layers = path.to_ascii_lowercase().ends_with(".json")
        && ["layer", "crs"].iter().any(|k| ps(p, k).is_some_and(|v| !v.trim().is_empty()))
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= floor);
    let text = if streams_geojson(p, path) {
        let (stamp, tiles) = if prepare { stamped(path) } else { (None, Vec::new()) };
        let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("layer");
        match GeoJsonSource::open_or_read(Path::new(path), name) {
            Ok(OpenedGeoJson::Collection(source)) => {
                let whole = if prepare { rows_for_opening(source.as_ref(), p) } else { None };
                return Ok(JsonFileRead::Opened(Box::new(Opened { stamp, tiles, source: Ok(source), whole })));
            }
            Ok(OpenedGeoJson::Whole(text)) => text,
            Err(rustgis_data::DataError::Unsupported(_)) => {
                let len = std::fs::metadata(path).map_err(|e| file_io_error(path, e))?.len();
                return Err(format!(
                    "{path}: a GeoJSON document that isn't a FeatureCollection is read whole, so at most {} MiB; it is {} MiB. Save it as a FeatureCollection to open it whatever its size (a CityJSON model named .json: rename it .city.json)",
                    floor >> 20,
                    len.div_ceil(1 << 20)
                ));
            }
            Err(error) => return Err(error.with_context(path)),
        }
    } else if may_select_city_layers {
        use std::io::Read;
        let file = rustgis_data::provenance::open(path).map_err(|e| file_io_error(path, e))?;
        let mut text = String::new();
        (&file).take(floor + 1).read_to_string(&mut text).map_err(|e| file_io_error(path, e))?;
        if text.len() as u64 > floor {
            return Err(rustgis_data::io::file_too_large(path, text.len() as u64, floor));
        }
        rustgis_data::provenance::buffer(Path::new(path), &file, text.as_bytes());
        text
    } else {
        return read_whole(p, path).map(|read| JsonFileRead::Whole(Box::new(read)));
    };
    let bytes = text.into_bytes();
    if may_select_city_layers && rustgis_data::io::is_cityjson(path, &bytes) {
        let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
        let read = (|| {
            let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(rustgis_data::raster::Crs::parse_coded).transpose()?;
            let layers = if crs.is_some() {
                city_reads(&full, &bytes, crs)?
            } else {
                rustgis_data::io::read_layers(&full, &bytes).map_err(|e| e.to_string())?
            };
            Ok((full, layers))
        })();
        return Ok(JsonFileRead::City(read));
    }
    let read = rustgis_data::io::read_import(rustgis_data::io::ReadInput::bytes(path, &bytes)).map_err(|e| whole_read_error(path, e))?;
    let read = if rustgis_data::sync::is_syncable(path) {
        let files =
            rustgis_data::sync::FileSync::of_written(Path::new(path), &[(path.into(), bytes)]).map_err(|e| format!("{path}: {e}"))?;
        finish_sync(path, read, Some(files))?
    } else {
        read
    };
    Ok(JsonFileRead::Whole(Box::new(read)))
}

#[cfg(not(target_arch = "wasm32"))]
fn add_json_path(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    let prepared = super::reads::take::<Result<JsonFileRead, String>>(s, &json_file_key(path))
        .filter(|read| !matches!(read, Ok(JsonFileRead::Opened(opened)) if !opened.current(path)));
    match prepared.unwrap_or_else(|| read_json_path(p, path, false))? {
        JsonFileRead::Opened(opened) => {
            let Opened { source, whole, .. } = *opened;
            add_source_read(s, p, Origin::Path(path), Some(source.map_err(|e| e.with_context(path))?), whole, None)
        }
        JsonFileRead::Whole(read) => add_read(s, p, *read, None),
        JsonFileRead::City(read) => {
            if let Some(crs) = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()) {
                super::say_crs_note(s, crs);
            }
            let (full, layers) = read?;
            add_picked(s, p, &full, layers, true, Vec::new(), None)
        }
    }
}

/// Whether Add Data reads a GeoPackage table, GeoParquet or FlatGeobuf file holding `count`
/// features in place, without `"stream"`: when it holds more than
/// [`STREAM_ABOVE`](rustgis_map::source::STREAM_ABOVE), or doesn't say how many.
fn streams_by_count(count: Option<u64>) -> bool {
    count.is_none_or(|c| c > rustgis_map::source::STREAM_ABOVE)
}

/// A source opened, and its rows when [`add_source_read`] would read them whole.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type OpenedRead =
    (Box<dyn rustgis_data::source::FeatureSource>, Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>>);

/// Opens a Parquet or FlatGeobuf file from shared bytes and reads it as [`add_source_read`] would.
/// A standalone Parquet table takes its selected `fields`; a copied vector source takes all its
/// rows, including any selected GeoParquet `columns` (#3889).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_read(
    name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    fields: Option<&[String]>,
    p: &Value,
) -> rustgis_data::Result<OpenedRead> {
    // A system the command would refuse is left to it.
    let crs = given_parquet_crs(p, name).ok().flatten();
    let mut src = rustgis_data::source::open_shared_with_crs(name, bytes, parquet_layer(p, name), crs)?;
    let whole = copied_read(src.as_mut(), fields, p, None);
    Ok((src, whole))
}

/// Whether `"columns"` asks for nested columns to read (a non-empty list, or an invalid value for
/// the command to refuse). `null` and `[]` ask for none.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn columns_asked(p: &Value) -> bool {
    p.get("columns").is_some_and(|c| !c.is_null() && c.as_array().is_none_or(|c| !c.is_empty()))
}

/// Whether `src` is read in place under `p`, and whether it is a local engineering drawing (#1971)
/// forced to load whole. `None` when `src` names an engineering CRS it cannot serve in engineering
/// coordinates, which [`add_source_read`] refuses with an error.
fn streams_source(src: &dyn rustgis_data::source::FeatureSource, p: &Value) -> Option<(bool, bool)> {
    let info = src.info();
    let own = src.coord_crs() == rustgis_data::raster::Crs::Engineering || rustgis_data::raster::Crs::names_engineering(&info.crs);
    if own && src.coord_crs() != rustgis_data::raster::Crs::Engineering {
        return None;
    }
    let engineering = own || ps(p, "crs").is_some_and(rustgis_data::raster::Crs::names_engineering);
    let lidar = info.format == "LiDAR";
    let stream = !engineering && b(p, "stream").unwrap_or(lidar || streams_by_count(info.count));
    Some((stream, engineering))
}

/// What [`add_source_read`] reads of the open `src` when it copies it into the project: a
/// standalone Parquet table whole, with the columns `fields` names; a GeoPackage table, GeoParquet
/// or FlatGeobuf whole unless it is read in place (`stream`, or by its count; engineering drawings
/// are always read whole), a GeoParquet with its `columns` (`p`'s, #3889). `None` for what the
/// command reads or refuses itself: one read in place, `fields` of anything but a Parquet table,
/// an unservable engineering source, and `columns` it can't read here.
#[cfg(not(target_arch = "wasm32"))]
fn copied_read(
    src: &mut dyn rustgis_data::source::FeatureSource,
    fields: Option<&[String]>,
    p: &Value,
    path: Option<&str>,
) -> Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>> {
    use rustgis_data::source;
    let table = src.info().format == source::parquet::TABLE_FORMAT;
    let copy = fields.is_none() && streams_source(src, p).is_some_and(|(stream, _)| !stream);
    let asked = columns_asked(p);
    // A copied GeoParquet is read with its `columns` here, off the frame as without them (#3889).
    // One read in place, a file that has none to read, or `columns` that isn't a list of paths is
    // left to the command, which reads them or says why not.
    let mut with_columns = || copy && !table && chosen_columns(p).ok().flatten().is_some_and(|c| src.read_columns(&c));
    if asked && !with_columns() {
        None
    } else if table {
        Some(keep_chosen(src, fields).and_then(|()| source::materialize(src)))
    } else if copy {
        Some(materialize_copy(src, p, path))
    } else {
        None
    }
}

/// A source copied into the project, read whole ([`rustgis_data::source::split::materialize`]):
/// a GeoParquet on this computer (`path`) with the record of its file as read, as
/// [`read_synced`] makes one, so its edits can be published back to it (`source.publish`). A read
/// that splits it by geometry type has none, as each layer holds only part of the file.
/// `path` is the file `src` was opened from, `None` for one opened from bytes (an upload): a
/// `"path"` among the parameters of an upload names no file of its. A record is kept only when it
/// is the `"path"` the command was given, not a file made from it (a DuckDB result's cache, a
/// member taken out of a zip).
fn materialize_copy(
    src: &dyn rustgis_data::source::FeatureSource,
    p: &Value,
    path: Option<&str>,
) -> rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)> {
    use rustgis_data::source::split::materialize;
    // Only a file on this computer: a web address is copied with no record to publish to. Nor is
    // one read otherwise than as the file is (its main geometry column, in the system it declares,
    // with no `columns`), which publish couldn't write back as it was: that is said.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) =
        path.filter(|path| ps(p, "path") == Some(*path) && super::publish::local_file(path) && src.info().format == "GeoParquet")
    {
        let read_otherwise = if columns_asked(p) {
            Some("copied with chosen columns".to_string())
        } else if parquet_crs_text(p, path).is_some() {
            Some("read in the coordinate system given".to_string())
        } else {
            src.geometry_column().map(|column| format!("copied from its geometry column '{column}', not its main one"))
        };
        if let Some(why) = read_otherwise {
            let (ds, mut report) = materialize(src)?;
            report.messages.push(format!("{path}: {why}, so RustGIS keeps no record to publish edits back to it"));
            return Ok((ds, report));
        }
        // The record must be older than the rows it describes, and `src` reads through the handle
        // it opened before the file was hashed: the rows are read through the file opened again
        // after (only its footer is read to open it). One that opens otherwise than `src` did was
        // replaced meanwhile, and one that fails to open or read is copied as before; each is
        // copied through `src`, with no record.
        let (read, files) = rustgis_data::sync::FileSync::around(Path::new(path), || {
            let Ok(again) = rustgis_data::source::open_path(Path::new(path), parquet_layer(p, path)) else {
                return (materialize(src), Unrecorded::Unread);
            };
            // The layer's name may be its own, not the file's.
            let mut info = again.info().clone();
            info.name.clone_from(&src.info().name);
            if info != *src.info() || again.coord_crs() != src.coord_crs() {
                return (materialize(src), Unrecorded::Changed);
            }
            match materialize(again.as_ref()) {
                Err(e) if !matches!(e, rustgis_data::DataError::Cancelled) => (materialize(src), Unrecorded::Unread),
                read => (read, Unrecorded::No),
            }
        })?;
        let (read, unrecorded) = read;
        let (ds, mut report) = read?;
        let unread = format!(
            "{path}: it couldn't be read to record it, so RustGIS can't tell later whether the file changed since; add it again to compare it"
        );
        if !report.split.is_empty() {
            // As `read_synced` says of a file it splits.
            report.messages.push(format!("{path}: layers split by geometry type cannot publish edits back to the source file"));
        } else {
            match (files, unrecorded) {
                (Some(files), Unrecorded::No) => report.synced = Some(rustgis_data::sync::Synced::record(files, &ds)?),
                (Some(_), Unrecorded::Changed) => report.messages.push(format!(
                    "{path}: it changed while it was read, so RustGIS can't tell later whether the file changed since; add it again to compare it"
                )),
                _ => report.messages.push(unread),
            }
        }
        return Ok((ds, report));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (p, path);
    materialize(src)
}

/// Why [`materialize_copy`] kept no record of a file it copied, read through the file opened again.
#[cfg(not(target_arch = "wasm32"))]
enum Unrecorded {
    /// It has one.
    No,
    /// The file opened again isn't the one first opened.
    Changed,
    /// The file opened again failed to open or read.
    Unread,
}

/// Whether Add Data asks whether to copy the file at `path` into the project or link to it
/// (#2350): a `.geojson` file, a Shapefile, and a source read in place
/// other than LiDAR. The dialog and [`link_choice`] follow [`rustgis_data::formats::Format::ask_link`].
/// A `.json` might be a city model, and LiDAR always links. Case doesn't count; the path is read
/// as given, so the dialog trims what was typed before it asks.
#[cfg(not(target_arch = "wasm32"))]
pub fn asks_link(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| rustgis_data::formats::by_extension(&ext.to_ascii_lowercase()).is_some_and(|format| format.ask_link))
}

/// What Add Data's question, copy a file into the project or link to it (#2350), starts from:
/// `{"linked", "copy"}`, or `None` for a file it doesn't ask about. Asked about: a `.geojson`
/// file, a Shapefile, a GeoPackage (one choice for all of `tables`), GeoParquet and FlatGeobuf.
/// Not asked: LiDAR (always linked), a `.json` (it may be a city model, decided by size as
/// before), files read whole, and those it can't open (`layer.addData` then says why).
/// `linked` is what `layer.addData` does without `"stream"`, by the same rules
/// ([`streams_geojson`], [`past_cap_shapefile`] and [`streams_shapefile`], [`streams_by_count`],
/// linked when any table would be: the tables are opened in turn up to the first that would),
/// except a `.geojson` file: by its size alone, as reading its count means parsing it, so Add
/// Data always sends the answer (`layer.addData` unasked, once it reads such a file in place,
/// also copies one of few features). A Cancel is looked at before each table is opened and after
/// the last: the table being opened when it comes finishes, and no question is made. `copy` is
/// whether it can be read whole: every file asked about can. The whole-read budget then refuses a
/// layer by what it holds, not by the size of its file (a GeoJSON FeatureCollection a part at a
/// time, a Shapefile past what its whole-file reader takes through its in-place reader,
/// [`reads_shapefile_in_place`], #4678 B7); a smaller Shapefile is held to that reader's file size
/// alone.
#[cfg(not(target_arch = "wasm32"))]
fn link_choice(path: &str, tables: &[String]) -> Option<Value> {
    if !asks_link(path) {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let unset = json!({});
    let (linked, copy) = if lower.ends_with(".geojson") {
        (streams_geojson(&unset, path), true)
    } else if lower.ends_with(".shp") {
        (past_cap_shapefile(path, &unset).is_some() || streams_shapefile(&unset, path), true)
    } else {
        // What is left to ask about is a source read in place ([`asks_link`]).
        let gpkg = lower.ends_with(".gpkg");
        let parquet = is_parquet_name(&lower);
        let feature_tables: Vec<String> = if gpkg { rustgis_data::source::layers(Path::new(path)).ok()? } else { tables.to_vec() };
        if gpkg && feature_tables.is_empty() {
            return None;
        }
        let mut linked = false;
        let mut opened_any = false;
        for table in feature_tables.iter().map(|t| (gpkg || parquet).then_some(t.as_str())) {
            // Cancel (the chooser closed) is looked at between tables: an open may count its rows.
            rustgis_data::progress::check().ok()?;
            let src = match rustgis_data::source::open_path(Path::new(path), table) {
                Ok(src) => src,
                Err(_) if parquet => continue,
                Err(_) => return None,
            };
            opened_any = true;
            // One table read in place links them all, so those after it aren't opened.
            // A Parquet file with no geometry column is a table, always read whole: nothing to ask (#3539).
            if src.info().format == rustgis_data::source::parquet::TABLE_FORMAT {
                return None;
            }
            if streams_by_count(src.info().count) {
                linked = true;
                break;
            }
            // Every geometry column of a GeoParquet shares the same row count.
            if parquet {
                break;
            }
        }
        if parquet && !opened_any {
            return None;
        }
        // And after the last one opened: a Cancel that came while it opened gives no question.
        rustgis_data::progress::check().ok()?;
        (linked, true)
    };
    Some(json!({"linked": linked, "copy": copy}))
}

/// A large Shapefile or GeoJSON file, read in place, or a Parquet file, as Add Data opens it ahead
/// (#2446, #3539).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Opened {
    /// The size and modification time of the file and those beside it of its name (a
    /// Shapefile's `.dbf`, `.prj` and `.cpg`) as it was opened: an opening of files changed since
    /// isn't taken, as its features' places, boxes and fields are those of what they held then.
    stamp: Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>>,
    /// A virtual point cloud's tile files as its list named them when it was opened: they are
    /// looked at again, not the list read again, when the opening is taken on the window thread.
    tiles: Vec<std::path::PathBuf>,
    source: Result<Box<dyn rustgis_data::source::FeatureSource>, rustgis_data::DataError>,
    /// Its features read whole, when Add Data loads the file instead of keeping it in place (it
    /// holds few enough, and `"stream"` isn't given), so the window doesn't wait for that read.
    pub(crate) whole: Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Opened {
    /// Whether `path` (and the files it reads) is as it was when it was opened.
    fn current(&self, path: &str) -> bool {
        self.stamp.is_some() && self.stamp == stamp_with(path, &self.tiles)
    }

    /// Opens a file where the command runs (the command line, Python, or no opening made ahead).
    fn here(open: impl FnOnce() -> rustgis_data::Result<Box<dyn rustgis_data::source::FeatureSource>>) -> Self {
        Self { stamp: None, tiles: Vec::new(), source: open(), whole: None }
    }

    /// Opens `path` on the read thread and reads its features there when Add Data loads them.
    fn ahead(path: &str, p: &Value, open: impl FnOnce() -> rustgis_data::Result<Box<dyn rustgis_data::source::FeatureSource>>) -> Self {
        let (stamp, tiles) = stamped(path);
        let source = open();
        let whole = source.as_ref().ok().and_then(|source| rows_for_opening(source.as_ref(), p));
        Self { stamp, tiles, source, whole }
    }
}

/// Reads the rows on the opening's thread if Add Data would load them, including engineering
/// drawings that cannot be read in place.
#[cfg(not(target_arch = "wasm32"))]
fn rows_for_opening(
    source: &dyn rustgis_data::source::FeatureSource,
    p: &Value,
) -> Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>> {
    streams_source(source, p).is_some_and(|(stream, _)| !stream).then(|| rustgis_data::source::split::materialize(source))
}

/// Whether `path` names a Parquet file, which Add Data opens ahead ([`in_place_ahead`]).
pub(crate) fn is_parquet_name(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".parquet") || lower.ends_with(".geoparquet")
}

/// Whether Add Data opens the file at `path` ahead, and reads it there when it copies it: a
/// Parquet or FlatGeobuf file ([`in_place_ahead`], [`super::raster::reads_bytes_ahead`]).
pub(crate) fn is_opened_ahead(path: &str) -> bool {
    is_parquet_name(path) || path.to_ascii_lowercase().ends_with(".fgb")
}

/// Why `"fields"` is refused for a file of another kind, which is read whole (#3539).
pub(super) const ONLY_PARQUET_TABLES: &str = "\"fields\" reads chosen columns of a Parquet file with no geometry column only";

/// `"fields"` when given: `null` is as if left out.
pub(super) fn fields_given(p: &Value) -> Option<&Value> {
    p.get("fields").filter(|v| !v.is_null())
}

/// Refuses `"fields"` for an address `url` it would go unheard for, and one that isn't a list of
/// names ([`chosen_fields`]): only a Parquet file reads chosen columns, and these keys send the
/// address to another reader (a GeoTIFF, a GRIB range, a tile cube, a scan, a service).
/// `layer.addUrl` checks it so before it leaves the address to the app, and the app before its
/// probe.
pub fn url_fields_heard(p: &Value, url: &str) -> Result<(), String> {
    chosen_fields(p).map_err(|e| format!("{}: {e}", crate::sources::address_in_message(url)))?;
    let file = url.split(['?', '#']).next().unwrap_or(url).rsplit('/').next().unwrap_or_default();
    let other = ["cog", "bbox", "bytes", "format", "cube", "as", "service", "coverage"]
        .iter()
        .any(|k| p.get(*k).is_some_and(|v| !v.is_null() && *v != false));
    if fields_given(p).is_some() && (other || !is_parquet_name(file)) {
        return Err(format!("{}: {ONLY_PARQUET_TABLES}", crate::sources::address_in_message(url)));
    }
    // A GeoParquet's nested columns, read in place or whole, or for the features of a box (bbox);
    // not from a GRIB range, a GeoTIFF or another reader's part of the address.
    let columns = chosen_columns(p).map_err(|e| format!("{}: {e}", crate::sources::address_in_message(url)))?;
    if columns.is_some_and(|c| !c.is_empty()) {
        let shown = crate::sources::address_in_message(url);
        if !is_parquet_name(file) {
            return Err(format!("{shown}: {ONLY_GEOPARQUET_COLUMNS}"));
        }
        let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null() && *v != false);
        if let Some(key) = ["cog", "bytes", "format", "cube", "as", "service", "coverage"].into_iter().find(|k| given(k)) {
            return Err(format!("{shown}: \"columns\" can't be read with \"{key}\""));
        }
    }
    Ok(())
}

/// The columns `layer.addData`'s `"fields"` names, to read only those of a Parquet table (#3539).
/// The app reads them so too, before it reads a table by its web address.
pub fn chosen_fields(p: &Value) -> Result<Option<Vec<String>>, String> {
    let Some(v) = fields_given(p) else { return Ok(None) };
    let names: Option<Vec<String>> = v.as_array().and_then(|a| a.iter().map(|n| n.as_str().map(str::to_string)).collect());
    names.map(Some).ok_or_else(|| "\"fields\" is a list of column names".to_string())
}

/// Why `"columns"` is refused for a file of another kind (#3889).
pub(super) const ONLY_GEOPARQUET_COLUMNS: &str = rustgis_data::source::ONLY_GEOPARQUET_COLUMNS;

/// The nested columns `"columns"` names, to read as fields of a GeoParquet (#3889).
pub fn chosen_columns(p: &Value) -> Result<Option<Vec<String>>, String> {
    let Some(v) = p.get("columns").filter(|v| !v.is_null()) else { return Ok(None) };
    let paths: Option<Vec<String>> = v.as_array().and_then(|a| a.iter().map(|n| n.as_str().map(str::to_string)).collect());
    paths.map(Some).ok_or_else(|| "\"columns\" is a list of column paths".to_string())
}

/// Refuses `"columns"` that aren't a list of paths, and ones given for a file `name` that isn't a
/// Parquet file, which another reader would read without them.
pub(super) fn columns_heard(p: &Value, name: &str) -> Result<(), String> {
    if chosen_columns(p)?.is_some_and(|c| !c.is_empty()) && !is_parquet_name(name) {
        return Err(ONLY_GEOPARQUET_COLUMNS.into());
    }
    Ok(())
}

/// `src` reading the nested `columns` too, refused for a source that has none to read.
fn read_chosen_columns(src: &mut dyn rustgis_data::source::FeatureSource, columns: Option<&[String]>) -> Result<(), String> {
    match columns {
        Some(paths) if !paths.is_empty() && !src.read_columns(paths) => Err(ONLY_GEOPARQUET_COLUMNS.into()),
        _ => Ok(()),
    }
}

/// `src` keeping only the columns `fields` names ([`chosen_fields`]); all of them without.
fn keep_chosen(src: &mut dyn rustgis_data::source::FeatureSource, fields: Option<&[String]>) -> rustgis_data::Result<()> {
    match fields {
        Some(names) if !src.keep_fields(names)? => Err(rustgis_data::DataError::Format(ONLY_PARQUET_TABLES.into())),
        _ => Ok(()),
    }
}

/// The size and modification time (where the file system keeps one) of `path` and of the files
/// beside it with the same name before the extension, in any case (a Shapefile's parts, or a
/// GeoPackage's SQLite WAL/SHM/journal sidecars), by name. A virtual point cloud's tiles are
/// stamped with it by [`stamped`].
/// One that names no file (a dangling link) is left out, as the opening can't read it either;
/// `None` when the folder can't be listed or another can't be looked at.
#[cfg(not(target_arch = "wasm32"))]
fn file_stamp(path: &str) -> Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>> {
    let mut stamp = file_stamp_beside(path)?;
    stamp.sort();
    Some(stamp)
}

/// [`file_stamp`] of the file and those beside it of its name, without a list's tiles.
#[cfg(not(target_arch = "wasm32"))]
fn file_stamp_beside(path: &str) -> Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>> {
    let path = Path::new(path);
    let stem = path.file_stem()?.to_str()?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut stamp = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if !Path::new(&name).file_stem().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(stem)) {
            continue;
        }
        // The file a link names: its own size and time are what change.
        match std::fs::metadata(entry.path()) {
            Ok(m) if m.is_file() => stamp.push((name, m.len(), m.modified().ok())),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(stamp)
}

/// [`file_stamp`] taken on the read thread, with a virtual point cloud's tile files as its list
/// names them ([`Opened::tiles`]).
#[cfg(not(target_arch = "wasm32"))]
fn stamped(path: &str) -> (Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>>, Vec<std::path::PathBuf>) {
    // The list's own stamp first: a list rewritten while its tiles are found changes it. A list
    // whose tiles can't be found keeps only that stamp: the reader refuses what `tile_paths`
    // does, so an opening that succeeds is of a list changed since, and the stamp no longer matches.
    let Some(mut stamp) = file_stamp_beside(path) else { return (None, Vec::new()) };
    let tiles =
        if rustgis_data::vpc::is_vpc_name(path) { rustgis_data::vpc::tile_paths(Path::new(path)).unwrap_or_default() } else { Vec::new() };
    stamp.extend(rustgis_data::vpc::tile_stamps(Path::new(path), &tiles));
    stamp.sort();
    (Some(stamp), tiles)
}

/// [`file_stamp`] with a virtual point cloud's tiles as `tiles` names them, without reading its
/// list again: a list changed since changes its own stamp.
#[cfg(not(target_arch = "wasm32"))]
fn stamp_with(path: &str, tiles: &[std::path::PathBuf]) -> Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>> {
    let mut stamp = file_stamp_beside(path)?;
    stamp.extend(rustgis_data::vpc::tile_stamps(Path::new(path), tiles));
    stamp.sort();
    Some(stamp)
}

/// Add Data's opening of `path` in the system `crs` names, made ahead in the desktop app
/// ([`in_place_ahead`]), while the file is as it was then; `None` otherwise (the command line,
/// Python, or a file changed since), for the command to open it itself.
#[cfg(not(target_arch = "wasm32"))]
fn take_opened(s: &mut Session, path: &str, crs: Option<&str>, encoding: Option<&str>) -> Option<Opened> {
    let opened = super::reads::take::<Opened>(s, &in_place_key(path, crs, encoding))?;
    let path = path.split_once('\0').map_or(path, |(path, _)| path);
    opened.current(path).then_some(opened)
}

/// The `"layer"` given for a GeoParquet named `name`: the geometry column it reads, keeping its
/// exact identifier (a whitespace-only value is ignored, as on other commands).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn parquet_layer<'a>(p: &'a Value, name: &str) -> Option<&'a str> {
    ps(p, "layer").filter(|l| !l.trim().is_empty()).filter(|_| is_parquet_name(name))
}

/// Returns `p` without `"layer"`, and whether a non-blank `"layer"` was present, so a GeoParquet
/// fetched by its web address always reads its main geometry column (matching range reads).
pub(super) fn without_parquet_layer<'a>(p: &'a Value, name: &str) -> (std::borrow::Cow<'a, Value>, bool) {
    if is_parquet_name(name) && ps(p, "layer").is_some_and(|l| !l.trim().is_empty()) {
        let mut stripped = p.clone();
        if let Some(obj) = stripped.as_object_mut() {
            obj.remove("layer");
        }
        (std::borrow::Cow::Owned(stripped), true)
    } else {
        (std::borrow::Cow::Borrowed(p), false)
    }
}

/// Announces that `"layer"` is ignored for a GeoParquet opened by its web address.
fn parquet_url_layer_ignored(s: &mut Session, label: &str) {
    s.notify(format!("{label}: \"layer\" isn't used for a GeoParquet by its web address; reading its main geometry column"), false);
}

/// What a Parquet or FlatGeobuf file opened ahead is known by: its path, and for a GeoParquet the
/// geometry column `"layer"` names after a NUL, which no path holds.
#[cfg(not(target_arch = "wasm32"))]
fn opened_name(p: &Value, path: &str) -> String {
    match parquet_layer(p, path) {
        Some(layer) => format!("{path}\0{layer}"),
        None => path.to_string(),
    }
}

/// The key of Add Data's opening of `path` in place, in the coordinate system `crs` names (see
/// [`super::reads`]).
#[cfg(not(target_arch = "wasm32"))]
fn in_place_key(path: &str, crs: Option<&str>, encoding: Option<&str>) -> String {
    format!("in-place:{}", json!([path, crs, encoding]))
}

/// Opens an in-place provider, point cloud, or Shapefile on the read thread.
#[cfg(not(target_arch = "wasm32"))]
fn in_place_ahead(p: &Value, path: &str) -> Option<super::reads::ReadWork> {
    const NAME: &str = "Add Data";
    let lower = path.to_ascii_lowercase();
    let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("layer").to_string();
    // A Parquet or FlatGeobuf file, opened, and read whole here when Add Data copies it into the
    // project (#3539, #4901): a Parquet file with no geometry column is a standalone table.
    if is_opened_ahead(path) {
        // A "fields" that isn't a list is refused by add_data, not here.
        let (path, fields, q) = (path.to_string(), chosen_fields(p).ok()?, p.clone());
        // A GeoParquet's geometry column "layer" names, in the system given it, which the command
        // parses (and refuses) itself.
        let layer = parquet_layer(p, &path).map(str::to_string);
        let crs = given_parquet_crs(p, &path).ok()?;
        return Some(super::reads::ahead(NAME, in_place_key(&opened_name(p, &path), parquet_crs_text(p, &path), None), move || {
            let (stamp, tiles) = stamped(&path);
            let mut source = rustgis_data::source::open_path_with_crs(Path::new(&path), layer.as_deref(), &[], crs);
            let whole = source.as_mut().ok().and_then(|src| copied_read(src.as_mut(), fields.as_deref(), &q, Some(&path)));
            Opened { stamp, tiles, source, whole }
        }));
    }
    if rustgis_data::vpc::is_cloud_path(path) {
        let text = lidar_crs_text(p);
        let crs = parse_lidar_crs(p).ok()?;
        let key = in_place_key(path, text, None);
        let (path, q) = (path.to_string(), p.clone());
        return Some(super::reads::ahead(NAME, key, move || {
            let (stamp, tiles) = stamped(&path);
            let source = rustgis_data::source::open_path_with_crs(Path::new(&path), None, &[], crs);
            // Read whole here when Add Data copies it: with `"stream": false`, or as an engineering
            // drawing, which is always copied ([`streams_source`]).
            let copy = |src: &dyn rustgis_data::source::FeatureSource| streams_source(src, &q).is_some_and(|(stream, _)| !stream);
            let whole = source.as_ref().ok().filter(|src| copy(src.as_ref())).map(|src| rustgis_data::source::materialize(src.as_ref()));
            Opened { stamp, tiles, source, whole }
        }));
    }
    if !lower.ends_with(".shp") {
        return None;
    }
    let q = past_cap_shapefile(path, p).unwrap_or_else(|| p.clone());
    if !reads_shapefile_in_place(&q, path) {
        return None;
    }
    let text = ps(&q, "crs").map(str::trim).filter(|c| !c.is_empty());
    // One add_data can't parse it refuses as it runs.
    let crs = text.map(rustgis_data::raster::Crs::parse_typed).transpose().ok()?;
    let encoding = dbf_encoding(&q).ok()?.map(std::borrow::Cow::into_owned);
    let (key, path) = (in_place_key(path, text, encoding.as_deref()), path.to_string());
    let copied = b(&q, "stream") == Some(false);
    Some(super::reads::ahead(NAME, key, move || {
        Opened::ahead(&path, &q, || {
            // Copied: refused for its rows before its index is built.
            if copied {
                rustgis_data::source::shp::refuse_whole_read_before_open(Path::new(&path), &name)?;
            }
            Ok(Box::new(rustgis_data::source::shp::ShpSource::open_path_with_encoding(Path::new(&path), &name, crs, encoding.as_deref())?))
        })
    }))
}

/// Add Data's read of the file `p` names, made before it runs ([`super::reads`]): a raster read
/// whole, opened as a desktop preview (`pending`, when `preview` is true) or converted by GDAL, a
/// GeoJSON read whole, delimited text, a spreadsheet or a city model (CityJSON or CityGML) or DXF
/// drawing read into its layers, a Shapefile read whole, a large Shapefile or GeoJSON file opened
/// in place ([`in_place_ahead`]), a standalone dBASE table, or a GeoPackage's raster and feature
/// tables ([`gpkg_tables_ahead`]), or a DuckDB file's tables converted. `None` for any other file,
/// which [`add_data`] reads as it adds it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_data_ahead(p: &Value, preview: bool) -> Option<super::reads::ReadWork> {
    use super::reads::ahead;
    const NAME: &str = "Add Data";
    // A GrADS data file with its descriptor given as text (#3888), read as `add_data` reads it.
    // A failing `"ctl"` returns `None` immediately instead of scheduling an unused read.
    let raw_path = ps(p, "path")?;
    if let Some(ctl) = super::raster::grads_ctl(p, raw_path).ok()? {
        let _ = dbf_encoding(p).ok()?;
        if fields_given(p).is_some() || columns_heard(p, raw_path).is_err() {
            return None;
        }
        let (path, ctl, undef) = (raw_path.to_string(), ctl.to_string(), super::raster::grads_undef(p).ok()?);
        let key = super::raster::grads_given_key(&path, &ctl, undef);
        return Some(ahead(NAME, key, move || super::raster::read_grads_given_path(&path, &ctl, undef)));
    }
    let encoding = dbf_encoding(p).ok()?;
    let path = gdb_path(ps(p, "path")?).into_owned();
    // A grid's folder called `x.dbf` is a raster, not the table of a Shapefile beside it.
    if !rustgis_data::raster::aig::is_grid_path(&path)
        && let Some(shp) = rustgis_data::io::shapefile_for_dbf(Path::new(&path))
    {
        let mut q = p.clone();
        q["path"] = json!(shp.display().to_string());
        // Opened in place, it is taken by its own key as add_data goes on to the Shapefile.
        if let Some(work) = in_place_ahead(&q, &shp.display().to_string()) {
            return Some(work);
        }
        return add_data_ahead(&q, preview).map(|work| work.with_key(dbf_shapefile_key(&path)));
    }
    // As in Add Data, a grid or Zarr directory takes precedence over a vector file suffix.
    let zarr = rustgis_data::raster::zarr::is_store(Path::new(&path));
    if !rustgis_data::raster::aig::is_grid_path(&path)
        && !zarr
        && let Some(work) = in_place_ahead(p, &path)
    {
        return Some(work);
    }
    let grid_before = rustgis_data::raster::aig::is_grid_path(&path);
    if grid_before && super::raster::as_scan(p).ok()? {
        return None;
    }
    let scan = !grid_before && (super::raster::wants_scan(p, &path).ok()? || jpeg_without_position(&path));
    if !grid_before && !scan && rustgis_data::photo::is_photo_name(&path) && !rustgis_data::raster::world::places(Path::new(&path)) {
        return None;
    }
    if is_raster_path(&path) {
        // An Arc/Info grid is read, and its layer reopened, by its folder whichever of its names was given.
        // (The header itself when reading the folder wouldn't take the header given: `Hdr.Adf` alone, or `HDR.ADF` beside `hdr.adf`.)
        let path = rustgis_data::raster::aig::source_path(Path::new(&path)).map_or(path, |dir| dir.display().to_string());
        // A page that isn't one is refused when the command runs; a grid's folder has none, whatever it is called.
        let grid = rustgis_data::raster::aig::is_grid_path(&path);
        let page = if grid { None } else { super::raster::pdf_page(&path, p).ok()? };
        if !grid && super::raster::wants_pdf_layers(&path, p, page.as_deref(), scan).ok()? {
            let key = super::raster::pdf_key(&path, page.as_deref());
            return Some(ahead(NAME, key, move || super::raster::read_pdf(&path, page.as_deref())));
        }
        let physical = scaled(p);
        let crs = super::raster::given_crs_of_path(p, &path, scan).ok()?.map(str::to_string);
        let key = super::raster::read_key(&path, page.as_deref(), scan, physical, preview, crs.as_deref());
        return Some(ahead(NAME, key, move || super::raster::read_raster(&path, page.as_deref(), scan, physical, preview, crs.as_deref())));
    }
    if zarr {
        return None;
    }
    if rustgis_data::raster::is_gpkg_name(&path) {
        return gpkg_tables_ahead(p, &path);
    }
    if rustgis_data::raster::gdal::is_gdal_raster_name(&path) {
        let text = |k: &str| ps(p, k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let physical = scaled(p);
        let (key, layer, crs) = (super::raster::gdal_key(&path, physical), text("layer"), text("crs"));
        return Some(ahead(NAME, key, move || super::raster::read_gdal(&path, layer.as_deref(), crs.as_deref(), physical)));
    }
    if rustgis_data::filegdb::is_geodatabase(Path::new(&path)) {
        let layer = ps(p, "layer").map(str::trim).filter(|v| !v.is_empty());
        let physical = scaled(p);
        let crs = ps(p, "crs").map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        match layer {
            Some(l) => {
                if let Ok(rf) = rustgis_data::filegdb::raster_files(Path::new(&path), Some(l)) {
                    let raster_name = rf.name;
                    let key = super::raster::gdal_key(&path, physical);
                    return Some(ahead(NAME, key, move || {
                        rustgis_data::progress::check().map_err(|e| e.to_string())?;
                        super::raster::read_gdal(&path, Some(&raster_name), crs.as_deref(), physical)
                    }));
                }
            }
            None => {
                if let Ok(listing) = rustgis_data::filegdb::list(Path::new(&path)) {
                    // Use the sole-raster key only when landing will also take the sole-raster
                    // shortcut (`read.notes.is_empty()`): omitted internal tables or past-limit
                    // notices route landing through the batch `gdb_rasters_key` path instead.
                    match listing.entries.as_slice() {
                        [only] if only.raster && listing.internal.is_empty() && listing.past_limit.is_none() => {
                            let raster_name = only.name.clone();
                            let key = super::raster::gdal_key(&path, physical);
                            return Some(ahead(NAME, key, move || {
                                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                                super::raster::read_gdal(&path, Some(&raster_name), crs.as_deref(), physical)
                            }));
                        }
                        _ => {
                            let raster_names: Vec<String> =
                                listing.entries.into_iter().filter(|e| e.raster).map(|e| e.name).take(MAX_GDB_RASTERS_AHEAD).collect();
                            if !raster_names.is_empty() {
                                let key = gdb_rasters_key(&path, physical, crs.as_deref());
                                return Some(ahead(NAME, key, move || read_gdb_rasters(&path, raster_names, crs.as_deref(), physical)));
                            }
                        }
                    }
                }
            }
        }
    }
    if rustgis_data::dxf::is_dxf_name(&path) {
        let (key, q) = (whole_key(&path), p.clone());
        return Some(ahead(NAME, key, move || read_dxf_file(&q, &path)));
    }
    let lower = path.to_ascii_lowercase();
    if is_geojson(&path)
        && !rustgis_data::cityjson::is_cityjson_name(&path)
        && (b(p, "stream") == Some(true) || std::fs::metadata(&path).is_ok_and(|m| m.is_file()))
    {
        let (key, q) = (json_file_key(&path), p.clone());
        return Some(ahead(NAME, key, move || read_json_path(&q, &path, true)));
    }
    // A DuckDB file: its tables listed and each converted, Cancel looked at between tables, as
    // Add Data From Database does (#4605); the layers are added where the command runs.
    // One the command refuses (`fields`, or `columns`, which only Parquet takes) isn't converted.
    if rustgis_data::source::duckdb::is_duckdb_name(&path) {
        if fields_given(p).is_some() || columns_heard(p, &path).is_err() {
            return None;
        }
        let key = duckdb_data_key(&path, p);
        let db = rustgis_data::source::duckdb::Database::File(path.into());
        let wanted = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
        let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
        return Some(ahead(NAME, key, move || -> PreparedFile { convert_file_tables(&db, wanted.as_deref(), crs.as_deref()) }));
    }
    // A ZIP, a city model, a GML or a GPX file: its layers, read whole. A KML or KMZ (with its
    // ground overlays) and a LandXML file are read as they are added,
    // except a KML or KMZ past the size every computer reads whole, read from its file here.
    if large_kml(&path) {
        let key = kml_key(&path);
        let p = p.clone();
        return Some(ahead(NAME, key, move || read_kml_file(&p, &path)));
    }
    if let Some(layer) = zip_member_layer(p, &path) {
        let (key, layer) = (zip_member_key(&path, layer), layer.to_string());
        return Some(ahead(NAME, key, move || read_zip_member_file(&path, &layer)));
    }
    if read_ahead_whole(&path) && !large_osm(&path) {
        let (key, q) = (layers_key(&path), p.clone());
        return Some(ahead(NAME, key, move || read_layers_file(&q, &path)));
    }
    // A Shapefile read whole, in the coordinate system given if one is: as add_data reads it (one
    // past the whole-file reader's cap, or with more records than it takes, is read in place).
    if lower.ends_with(".shp") {
        let q = past_cap_shapefile(&path, p).unwrap_or_else(|| p.clone());
        if reads_shapefile_in_place(&q, &path) {
            return None;
        }
        let key = whole_key(&path);
        let crs = ps(&q, "crs").map(str::trim).filter(|c| !c.is_empty()).map(rustgis_data::raster::Crs::parse_typed).transpose().ok()?;
        let name = Path::new(&path).file_stem().and_then(|n| n.to_str()).unwrap_or("layer").to_string();
        let encoding = encoding.map(std::borrow::Cow::into_owned);
        return Some(ahead(NAME, key, move || read_shapefile_with(&path, &name, crs, encoding.as_deref())));
    }
    let (key, q) = (whole_key(&path), p.clone());
    if rustgis_data::sheets::is_sheet_name(&path) {
        return Some(ahead(NAME, key, move || read_sheet_file(&q, &path)));
    }
    (is_delimited_name(&path) || lower.ends_with(".dbf")).then(|| ahead(NAME, key, move || read_whole(&q, &path)))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn add_data_ahead(_: &Value, _: bool) -> Option<super::reads::ReadWork> {
    None
}

/// Adds every layer of a file that holds several: the Shapefiles (and other files) of a zip, a KML
/// or KMZ's points, lines and polygons drawn in its styles, a GPX's waypoints, routes, tracks and
/// track points. `"layer"` picks one by name; a name given applies to the first.
pub(crate) fn add_layers(
    s: &mut Session,
    p: &Value,
    file_name: &str,
    bytes: &[u8],
    zoom: Option<bool>,
    local_file: bool,
    encoding: Option<&str>,
) -> CmdResult {
    // A LandXML file in a coordinate system it doesn't say.
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let landxml = rustgis_data::landxml::is_landxml_name(file_name)
        || (file_name.to_ascii_lowercase().ends_with(".xml")
            && rustgis_data::landxml::looks_like_landxml(&String::from_utf8_lossy(bytes.get(..bytes.len().min(4096)).unwrap_or(bytes))));
    let lower = file_name.to_ascii_lowercase();
    let kml = lower.ends_with(".kml") || lower.ends_with(".kmz");
    // A KML's ground overlays (pictures) are raster layers, added after its placemarks.
    // Past the size a KML is read within, it is refused below without being scanned first.
    let within = bytes.len() as u64 <= rustgis_data::io::BYTES_FLOOR;
    let picked = ps(p, "layer").is_some_and(|l| !l.trim().is_empty());
    let overlays = if kml && !picked && within { ground_overlays(s, file_name, bytes, local_file)? } else { Vec::new() };
    // A layer picked leaves the document's ground overlays (pictures, not layers) out: said.
    if kml && picked && within {
        overlays_left_out(s, file_name, rustgis_data::kml::ground_overlays(file_name, bytes).map_err(|e| e.to_string()));
    }
    // A GeoTIFF member of a zip: a raster layer, not one of its vector layers.
    if let Some(want) = zip_member_layer(p, file_name) {
        let member = rustgis_data::io::read_zip_geotiff(file_name, bytes, want).map_err(|e| e.to_string())?;
        return super::raster::add_zip_member(s, p, file_name, member, zoom);
    }
    // A DXF drawing: its coordinate system (it never says) and one of its own layers.
    let dxf = rustgis_data::dxf::is_dxf_name(file_name);
    let reads = match crs.filter(|_| landxml) {
        _ if lower.ends_with(".zip") => {
            let crs = crs.map(|text| super::parse_crs(s, text)).transpose()?;
            rustgis_data::io::read_zip_layers_with_encoding(file_name, bytes, &zip_options(p, crs)?, encoding).map_err(|e| e.to_string())?
        }
        // A city model (CityJSON or CityGML) with a coordinate system given, which takes the place
        // of any it names.
        _ if crs.is_some() && rustgis_data::io::is_city_model(file_name, bytes) => {
            let crs = crs.map(|text| super::parse_crs(s, text)).transpose()?;
            city_reads(file_name, bytes, crs)?
        }
        _ if dxf => dxf_reads(p, file_name, bytes, crs.map(|text| super::parse_crs(s, text)).transpose()?)?,
        Some(c) => {
            let crs = super::parse_crs(s, c)?;
            rustgis_data::landxml::read(file_name, bytes, Some(crs))
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(dataset, report)| rustgis_data::io::LayerRead { dataset, report, styles: Vec::new(), group: None })
                .collect()
        }
        None => match rustgis_data::io::read_layers(file_name, bytes) {
            Ok(r) => r,
            // A document of overlays only.
            Err(_) if !overlays.is_empty() => Vec::new(),
            Err(e) => return Err(e.to_string()),
        },
    };
    if dxf {
        return add_reads(s, p, file_name, reads, overlays, zoom);
    }
    let whole = rustgis_data::io::is_city_model(file_name, bytes) || rustgis_data::osm::looks_like_osm_pbf(bytes);
    add_picked(s, p, file_name, reads, whole, overlays, zoom)
}

/// Adds the layers a file gave, or the one `"layer"` picks. `whole` carries the first layer's
/// file-wide report for city models and OSM; OSM has no layer-local height message to remove.
fn add_picked(
    s: &mut Session,
    p: &Value,
    file_name: &str,
    mut reads: Vec<rustgis_data::io::LayerRead>,
    whole: bool,
    overlays: Vec<(String, rustgis_data::raster::Raster)>,
    zoom: Option<bool>,
) -> CmdResult {
    let lower = file_name.to_ascii_lowercase();
    if let Some(want) = ps(p, "layer").map(str::trim).filter(|t| !t.is_empty()) {
        let names: Vec<String> = reads.iter().map(|r| r.dataset.name.clone()).collect();
        // By its full name or its last word ("tracks" for "walk tracks").
        let pick = |n: &str| n.eq_ignore_ascii_case(want) || n.rsplit(' ').next().is_some_and(|w| w.eq_ignore_ascii_case(want));
        // A city model's first layer holds what the file as a whole says, after its own one
        // notice: that its heights were dropped (it has no other). OSM has no such height notice.
        // In a zip, a model is the one member that gives several layers, and it says so for its own layers only.
        // A reader that tells each layer's losses apart (`alone`) needs nothing carried over.
        let same = |a: &rustgis_data::io::LayerRead, b: &rustgis_data::io::LayerRead| a.dataset.source == b.dataset.source;
        let file_wide: Vec<(Option<String>, rustgis_data::ReadReport)> = reads
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                !pick(&r.dataset.name)
                    && r.report.alone.is_none()
                    && !reads.iter().take(*i).any(|o| same(o, r))
                    && (whole || (lower.ends_with(".zip") && reads.iter().skip(i + 1).any(|o| same(o, r))))
            })
            .map(|(_, r)| {
                let mut said = r.report.clone();
                // What the zip says of itself goes to the picked layer once, below.
                if lower.ends_with(".zip") {
                    let prefix = format!("{file_name}: ");
                    said.messages.retain(|n| !n.text.starts_with(&prefix));
                }
                // The layer's own Z/M note, by its code: that layer says it.
                if r.dataset.zm_dropped
                    && let Some(at) = said.messages.iter().position(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedZm))
                {
                    said.messages.drain(at..=at);
                }
                (r.dataset.source.clone(), said)
            })
            .collect();
        // What a zip says of itself (members skipped, overlays not drawn) sits on its first layer,
        // named by the zip: it goes with whichever layer is picked.
        let zip_wide: Vec<rustgis_data::loss::Note> = match reads.first() {
            Some(first) if lower.ends_with(".zip") && !pick(&first.dataset.name) => {
                let prefix = format!("{file_name}: ");
                first.report.messages.iter().filter(|n| n.text.starts_with(&prefix)).cloned().collect()
            }
            _ => Vec::new(),
        };
        reads.retain(|r| pick(&r.dataset.name));
        if reads.is_empty() {
            return Err(format!("{file_name}: no layer '{want}' (layers: {})", names.join(", ")));
        }
        for kept in &mut reads {
            // The first layer's report has the whole file's losses: say only the picked one's.
            let Some(alone) = kept.report.alone.take() else { continue };
            kept.report.skipped = alone.skipped;
            let said = std::mem::replace(&mut kept.report.messages, alone.messages);
            // On a zip's first layer, what the zip says of itself stays.
            if lower.ends_with(".zip") {
                let prefix = format!("{file_name}: ");
                kept.report.messages.extend(said.iter().filter(|n| n.text.starts_with(&prefix)).cloned());
            }
        }
        if let Some(kept) = reads.first_mut() {
            kept.report.messages.extend(zip_wide);
        }
        for (source, said) in file_wide {
            if let Some(kept) = reads.iter_mut().find(|r| r.dataset.source == source) {
                kept.report.messages.extend(said.messages);
                kept.report.skipped += said.skipped;
            }
        }
    }
    add_reads(s, p, file_name, reads, overlays, zoom)
}

/// Adds the layers a file gave and its ground overlays: a layer that can't be added is skipped
/// and said, the others are still added. A name given goes to the first layer added. The
/// overlays go in first and the layers bottom first ([`stack_rank`]), so no image or polygon
/// covers the file's points.
fn add_reads(
    s: &mut Session,
    p: &Value,
    file_name: &str,
    mut reads: Vec<rustgis_data::io::LayerRead>,
    overlays: Vec<(String, rustgis_data::raster::Raster)>,
    zoom: Option<bool>,
) -> CmdResult {
    let mut q = p.clone();
    let expanded = reads.iter().any(|read| !read.report.split.is_empty());
    if expanded {
        // Expand after picking objects by name, and before stacking their individual layers.
        reads.sort_by_key(|r| {
            r.report.split.iter().fold(stack_rank(r.dataset.geometry_type), |rank, ds| rank.min(stack_rank(ds.geometry_type)))
        });
        let mut expanded_reads = Vec::new();
        for (index, mut read) in reads.into_iter().enumerate() {
            let others = std::mem::take(&mut read.report.split);
            if !others.is_empty() {
                let base = if index == 0 { ps(p, "name").map(str::trim).filter(|s| !s.is_empty()) } else { None };
                let base = base.unwrap_or(&read.dataset.name);
                for mut dataset in others {
                    dataset.name = rustgis_data::source::split::layer_name(base, dataset.geometry_type);
                    expanded_reads.push(rustgis_data::io::LayerRead {
                        dataset,
                        report: Default::default(),
                        styles: Vec::new(),
                        group: None,
                    });
                }
                read.report.messages = read.report.messages.prefixed(base);
                read.dataset.name = rustgis_data::source::split::layer_name(base, read.dataset.geometry_type);
                if index == 0
                    && let Some(params) = q.as_object_mut()
                {
                    params.remove("name");
                }
            }
            expanded_reads.push(read);
        }
        reads = expanded_reads;
    }
    let frame_expanded = expanded && !reads.is_empty() && zoom.unwrap_or_else(|| super::map_is_empty(s));
    let mut added: Vec<(Value, usize)> = Vec::new();
    let mut failed = Vec::new();
    // Listed after the layers in the result, as before they went in first. On an empty map the
    // first layer added is what is framed, as before, not the first image.
    let mut images: Vec<(Value, usize)> = Vec::new();
    let frame_first = !frame_expanded && zoom.is_none() && !reads.is_empty() && super::map_is_empty(s);
    let image_zoom = if frame_first || frame_expanded { Some(false) } else { zoom };
    let mut read_zoom = if frame_expanded {
        Some(false)
    } else if frame_first {
        Some(true)
    } else {
        zoom
    };
    let mut expanded_ids: Vec<u32> = Vec::new();
    for (name, raster) in overlays {
        match super::raster::add_overlay(s, &name, raster, image_zoom) {
            Ok(r) => images.push((r, s.project.active_map)),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    reads.sort_by_key(|r| stack_rank(r.dataset.geometry_type));
    // A city model that gives two or more layers goes in a group of its own (#4135). One pass over
    // the reads: only the layers drawn count (a type with no geometry comes in as a table), and the
    // models that don't fit under the map's group limit are added loose, said below.
    let mut counted: Vec<(String, usize)> = Vec::new();
    {
        let mut slot: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for r in &reads {
            let Some(g) = r.group.as_deref() else { continue };
            let at = *slot.entry(g).or_insert_with(|| {
                counted.push((g.to_string(), 0));
                counted.len() - 1
            });
            counted[at].1 += usize::from(r.dataset.geometry_type != GeometryType::None);
        }
    }
    let mut models: Vec<(String, Vec<(usize, u32)>)> =
        counted.into_iter().filter(|(_, drawn)| *drawn > 1).map(|(m, _)| (m, Vec::new())).collect();
    let room = rustgis_map::MAX_GROUPS.saturating_sub(s.map().groups.len());
    let ungrouped = models.len().saturating_sub(room);
    models.truncate(room);
    let slot: std::collections::HashMap<String, usize> = models.iter().enumerate().map(|(i, (m, _))| (m.clone(), i)).collect();
    // A name given names the group of a model added by itself; a zip's goes to its first layer.
    let group_name = ps(p, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty() && models.len() == 1 && !file_name.to_ascii_lowercase().ends_with(".zip"))
        .map(str::to_string);
    if group_name.is_some()
        && let Some(o) = q.as_object_mut()
    {
        o.remove("name");
    }
    for read in reads {
        let name = read.dataset.name.clone();
        let styles = read.styles;
        let group = read.group;
        // A layer that can't be added is skipped and said; the others are still added. A name
        // given goes to the first layer actually added.
        match add_read(s, &q, (read.dataset, read.report), read_zoom) {
            Ok(r) => {
                let map_idx = s.project.active_map;
                if let Some(id) = r.get("layer").and_then(Value::as_u64).and_then(|i| u32::try_from(i).ok()) {
                    apply_styles(s, id, &styles);
                    if frame_expanded && map_idx == s.project.active_map {
                        expanded_ids.push(id);
                    }
                    if let Some(at) = group.as_deref().and_then(|g| slot.get(g)) {
                        models[*at].1.push((map_idx, id));
                    }
                }
                // A standalone table isn't drawn, so it frames nothing.
                if !frame_expanded && r.get("layer").is_some() {
                    read_zoom = zoom;
                }
                added.push((r, map_idx));
                if let Some(o) = q.as_object_mut() {
                    o.remove("name");
                }
            }
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    // Frame all split layers together once; otherwise, if no layer was added to frame the empty
    // map, the first image frames it, as it did before.
    if frame_expanded && !expanded_ids.is_empty() {
        s.zoom_to_layers(&expanded_ids, rustgis_map::ExtentOf::All);
    } else if (read_zoom == Some(true) || (frame_expanded && expanded_ids.is_empty()))
        && let Some((first, first_map)) = images.first()
        && *first_map == s.project.active_map
    {
        zoom_to_added(s, first);
    }
    added.extend(images);
    if added.is_empty() {
        return Err(failed.join("; "));
    }
    for f in &failed {
        s.notify(format!("{file_name}: {f}"), true);
    }
    if ungrouped > 0 {
        use crate::notice_text::NoticeText;
        let template = if ungrouped == 1 {
            "{file_name}: {count} city model added without a group: a map holds at most {max} groups"
        } else {
            "{file_name}: {count} city models added without a group: a map holds at most {max} groups"
        };
        let args = [
            ("file_name", file_name.to_string().into()),
            ("count", ungrouped.to_string().into()),
            ("max", rustgis_map::MAX_GROUPS.to_string().into()),
        ];
        s.notify_text(NoticeText::format(template, args), false);
    }
    let here = s.project.active_map;
    let mut groups: Vec<u32> = Vec::new();
    let mut cut = 0usize;
    for (model, ids) in models {
        // Only one layer got in (the others failed, said above): loose, with the name given.
        if let ([(map_idx, id)], Some(name)) = (ids.as_slice(), &group_name) {
            // As `layer.rename` names a layer: both names, the name given its own (a repeat of
            // another layer's is allowed there), here cut to the limit and said.
            let (name, was_cut) = cut_name(name);
            if let Some(layer) = s.project.maps.get_mut(*map_idx).and_then(|m| m.layer_mut(*id)) {
                layer.dataset.name.clone_from(&name);
                layer.name = name;
            }
            cut += usize::from(was_cut);
        }
        if ids.len() < 2 {
            continue;
        }
        let Some(&(map_idx, _)) = ids.first() else { continue };
        let mut group_ids: Vec<u32> = ids.iter().filter(|(m, _)| *m == map_idx).map(|(_, id)| *id).collect();
        if group_ids.len() < 2 {
            continue;
        }
        let (title, was_cut) = cut_name(group_name.as_deref().unwrap_or(&rustgis_data::io::city_model_group_name(&model)));
        cut += usize::from(was_cut);
        // Top first, as the map draws them (the layers went in bottom first).
        group_ids.reverse();
        let mut group = rustgis_map::LayerGroup::new(title);
        group.children = group_ids;
        if let Some(m) = s.project.maps.get_mut(map_idx) {
            let gid = m.add_group(group);
            if map_idx == here {
                groups.push(gid);
            }
        }
    }
    if cut > 0 {
        use crate::notice_text::NoticeText;
        let template = if cut == 1 {
            "{file_name}: {count} group or layer name cut to {max} characters"
        } else {
            "{file_name}: {count} group or layer names cut to {max} characters"
        };
        let args =
            [("file_name", file_name.to_string().into()), ("count", cut.to_string().into()), ("max", MAX_LAYER_NAME.to_string().into())];
        s.notify_loss(rustgis_data::loss::LossCode::ChangedCut, NoticeText::format(template, args));
    }
    // A local engineering drawing's layers and the others land on maps of their own (#1971): the
    // ids are each map's, so those on the map in view are `layers`, the rest named by map.
    let layers: Vec<Value> = added.iter().filter(|(_, m)| *m == here).filter_map(|(r, _)| r.get("layer").cloned()).collect();
    let elsewhere: Vec<Value> = added
        .iter()
        .filter(|(_, m)| *m != here)
        .filter_map(|(r, m)| {
            let id = r.get("layer")?;
            Some(json!({"map": s.project.maps.get(*m).map(|m| m.name.as_str()), "layer": id}))
        })
        .collect();
    let tables: Vec<Value> = added.iter().filter_map(|(r, _)| r.get("table").cloned()).collect();
    let features = added.iter().filter_map(|(r, _)| r.get("features").and_then(Value::as_u64)).fold(0, u64::saturating_add);
    let mut out = json!({"layers": layers, "tables": tables, "features": features});
    if !elsewhere.is_empty() {
        out["onOtherMaps"] = Value::Array(elsewhere);
    }
    if let Some(first) = groups.first() {
        out["group"] = json!(first);
        out["groups"] = json!(groups);
    }
    // The first layer, as the result of adding a single file says it.
    if let Some(first) = layers.first() {
        out["layer"] = first.clone();
    }
    // `"zoom": true` frames everything added, not only the file's last layer (each `add_read`
    // above framed its own).
    if zoom == Some(true) {
        zoom_to_added(s, &out);
    }
    Ok(out)
}

/// A KML or KMZ's ground overlays as rasters: pictures inside a KMZ, or files beside a KML on
/// disk (by a relative path that stays in its folder). Overlays that can't be drawn are said.
fn ground_overlays(
    s: &mut Session,
    file_name: &str,
    bytes: &[u8],
    local_file: bool,
) -> Result<Vec<(String, rustgis_data::raster::Raster)>, String> {
    match rustgis_data::kml::ground_overlays(file_name, bytes) {
        Ok(overlays) => overlays_drawn(s, file_name, overlays, local_file),
        // Overlays that can't even be listed (a KMZ entry too large to expand) are said.
        Err(e) => {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedFeature,
                format!("{file_name}: its ground overlays (pictures) couldn't be read, so none is added: {e}").into(),
            );
            Ok(Vec::new())
        }
    }
}

/// The ground overlays of [`rustgis_data::kml::ground_overlays`] drawn, and those that can't be
/// said in one notice.
fn overlays_drawn(
    s: &mut Session,
    file_name: &str,
    overlays: rustgis_data::kml::Overlays,
    local_file: bool,
) -> Result<Vec<(String, rustgis_data::raster::Raster)>, String> {
    let drawn = draw_overlays(file_name, overlays, local_file, None).map_err(|e| e.to_string())?;
    Ok(say_overlays(s, drawn))
}

/// Ground overlays drawn as rasters, and the notice of those that can't be, if any.
type OverlaysDrawn = (Vec<(String, rustgis_data::raster::Raster)>, Option<String>);

/// Says what [`draw_overlays`] couldn't draw, and gives the rasters.
fn say_overlays(s: &mut Session, (out, note): OverlaysDrawn) -> Vec<(String, rustgis_data::raster::Raster)> {
    if let Some(note) = note {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, note.into());
    }
    out
}

/// Draws ground overlays (their pictures read, beside a local document too, and made rasters),
/// with no session, so the desktop app can do it off the UI thread. Within `room` bytes when
/// given: a picture read from beside the document and each picture decoded (including its actual
/// rotated output grid) are charged to it, and one that doesn't fit is left out and counted.
/// Cancel is looked at before each overlay, and stops the drawing.
fn draw_overlays(
    file_name: &str,
    (found, undrawn, mut over_budget): rustgis_data::kml::Overlays,
    local_file: bool,
    mut room: Option<usize>,
) -> rustgis_data::Result<OverlaysDrawn> {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    let dir = local_file.then(|| Path::new(file_name).parent()).flatten().filter(|d| d.is_absolute());
    for (g, picture) in found {
        rustgis_data::progress::check()?;
        let from_kmz = picture.is_some();
        let href = g.href.trim();
        // Why a picture isn't read from beside the document.
        enum Beside {
            /// Not in the file or beside it.
            Missing,
            /// Beside it, past the room left.
            OverRoom,
            /// Beside it but unreadable, and why.
            Unreadable(String),
        }
        let picture = picture.ok_or(Beside::Missing).or_else(|_| {
            // Beside the document: no web addresses, absolute paths or climbing out of its folder.
            let rel = Path::new(href);
            let safe = !href.contains("://")
                    && rel.components().next().is_some()
                    // Only names (no root, drive prefix or `..`), so it stays in the folder on
                    // Windows too (`C:x`, `\\x`).
                    && rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
            if !safe {
                return Err(Beside::Missing);
            }
            let p = dir.ok_or(Beside::Missing)?.join(rel);
            rustgis_data::open_guard::check_named_by(&p, Path::new(file_name)).map_err(|e| Beside::Unreadable(e.to_string()))?;
            // Only a missing picture isn't beside it; one that can't be looked at says why.
            // (Followed as the read follows it: a link to nothing is missing too.)
            match std::fs::metadata(&p) {
                // Within the room, which the picture's file takes while it is read.
                Ok(meta) if room.is_some_and(|room| usize::try_from(meta.len()).map_or(true, |len| len > room)) => {
                    return Err(Beside::OverRoom);
                }
                Ok(_) => {}
                // (A file named as a folder on its way, `a.png/b.png`, isn't beside it either.)
                Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                    return Err(Beside::Missing);
                }
                Err(e) => return Err(Beside::Unreadable(e.to_string())),
            }
            let cap = (256u64 << 20) - 1;
            let limit = room.map_or(cap, |r| cap.min(r as u64));
            crate::project::read_file(&p, limit).map_err(|why| {
                // If the companion file grew past `room` between metadata and read, count it as over budget.
                if room.is_some_and(|r| (r as u64) < cap && std::fs::metadata(&p).is_ok_and(|m| m.len() > r as u64)) {
                    Beside::OverRoom
                } else {
                    Beside::Unreadable(why)
                }
            })
        });
        let picture = match picture {
            // Past the room left: counted with the others that don't fit.
            Err(Beside::OverRoom) => {
                over_budget += 1;
                continue;
            }
            Ok(p) => p,
            Err(Beside::Missing) => {
                notes.push(format!("{} (its picture {href} isn't in the file or beside it)", g.name));
                continue;
            }
            Err(Beside::Unreadable(why)) => {
                notes.push(format!("{} (its picture {href} can't be read: {why})", g.name));
                continue;
            }
        };
        // A KMZ picture's compressed/raw bytes were already deducted from `room` by `Doc::pictures`;
        // a companion file beside a plain KML is held live during decoding and charged here.
        let decode_room = room.map(|left| if from_kmz { left } else { left.saturating_sub(picture.len()) });
        match rustgis_data::raster::from_image_within(&g.name, &picture, g.bbox, g.rotation, decode_room) {
            Ok(Some(r)) => {
                // What the raster keeps is held beside the layers.
                if let Some(left) = room.as_mut() {
                    let kept = r.bands.len().saturating_mul(r.width as usize).saturating_mul(r.height as usize).saturating_mul(4);
                    *left = left.saturating_sub(kept);
                }
                out.push((g.name.clone(), r));
            }
            Ok(None) => over_budget += 1,
            Err(rustgis_data::DataError::Cancelled) => return Err(rustgis_data::DataError::Cancelled),
            Err(e) => notes.push(format!("{} ({e})", g.name)),
        }
    }
    if undrawn > 0 {
        notes.push(format!("{undrawn} ground overlays without a picture or a box (LatLonBox)"));
    }
    if over_budget > 0 {
        notes.push(format!("{over_budget} ground overlays left out: their pictures don't fit in the memory left to read them"));
    }
    let note = (!notes.is_empty()).then(|| format!("{file_name}: {}", notes.join("; ")));
    Ok((out, note))
}

/// Draws a layer in the styles its file declares (KML): unique values of its `style` field, each
/// style's colours and widths, the layer's default symbol for anything a style leaves unset.
fn apply_styles(s: &mut Session, id: u32, styles: &[(String, rustgis_data::kml::Style)]) {
    use rustgis_map::Symbol;
    // A legend of hundreds of styles helps no one; such files keep the default symbol.
    if styles.is_empty() || styles.len() > 64 {
        return;
    }
    let Some(layer) = s.map_mut().layer_mut(id) else { return };
    let g = layer.dataset.geometry_type;
    let base = match &layer.renderer {
        Renderer::Single(sym) => *sym,
        _ => Symbol::default_for(g, id),
    };
    let rgba = |c: [u8; 4]| Rgba::new(c[0], c[1], c[2], c[3]);
    let classes = styles
        .iter()
        .map(|(name, st)| {
            let mut sym = base;
            match g {
                GeometryType::Point => {
                    if let Some(c) = st.icon {
                        sym.fill = rgba(c);
                    }
                    if let Some(k) = st.scale {
                        sym.size = (base.size * k).clamp(2.0, 40.0);
                    }
                }
                GeometryType::Polyline => {
                    if let Some(c) = st.stroke {
                        sym.stroke = rgba(c);
                        sym.fill = rgba(c);
                    }
                    if let Some(w) = st.width {
                        sym.stroke_width = w.clamp(0.3, 20.0);
                    }
                }
                _ => {
                    if let Some(c) = st.fill {
                        sym.fill = rgba(c);
                    }
                    if !st.filled {
                        sym.fill = Rgba::TRANSPARENT;
                    }
                    if let Some(c) = st.stroke {
                        sym.stroke = rgba(c);
                    }
                    if let Some(w) = st.width {
                        sym.stroke_width = w.clamp(0.0, 20.0);
                    }
                    if !st.outlined {
                        sym.stroke = Rgba::TRANSPARENT;
                    }
                }
            }
            (name.clone(), sym)
        })
        .collect();
    layer.renderer = Renderer::Unique {
        field: "style".into(),
        classes,
        other: base,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
    };
}

/// The layers a file holds, without adding them: a GeoPackage's feature tables, a GDAL dataset's
/// layers, or the one layer of other files. `layer.addData` takes a name with `"layer"`. A file
/// Add Data can link instead of copying says how it would take it, in `"link"`, when `"link": true`
/// asks ([`link_choice`]): it opens a GeoPackage's tables, up to the first read in place, which
/// the other callers (List Tables, Repair Data Source) don't need.
fn file_layers(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut v = listed_layers(s, p)?;
    #[cfg(not(target_arch = "wasm32"))]
    if b(p, "link") == Some(true)
        && let Some(path) = ps(p, "path")
    {
        let tables: Vec<String> = v["layers"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        if let Some(link) = link_choice(path, &tables) {
            v["link"] = link;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(path) = ps(p, "path") {
        let columns = nested_columns(path);
        if !columns.is_empty() {
            v["columns"] = json!(columns);
        }
    }
    Ok(v)
}

/// A GeoParquet's nested columns that `layer.addData`'s `"columns"` reads, each `{"path", "kind"}`
/// ([`rustgis_data::source::FeatureSource::nested_columns`]): none for another file, or one that
/// doesn't open (adding it says why). The file is opened, not read.
#[cfg(not(target_arch = "wasm32"))]
fn nested_columns(path: &str) -> Vec<Value> {
    let lower = path.trim().to_ascii_lowercase();
    if !(lower.ends_with(".parquet") || lower.ends_with(".geoparquet")) || rustgis_data::progress::check().is_err() {
        return Vec::new();
    }
    let Ok(src) = rustgis_data::source::open_path(Path::new(path.trim()), None) else { return Vec::new() };
    src.nested_columns().into_iter().map(|(path, kind)| json!({"path": path, "kind": kind})).collect()
}

/// Whether `info.fileLayers` with `p` is read ahead ([`file_layers_prepare`]): an ArcGIS package.
pub fn lists_package_ahead(p: &Value) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return ps(p, "path").is_some_and(super::packages::is_package);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = p;
        false
    }
}

/// [`file_layers`]' read made ahead: an ArcGIS package unpacked and its datasets listed on the read
/// thread (#4650). Other files are listed as the command runs, as before.
fn file_layers_prepare(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if ps(p, "path").is_some_and(super::packages::is_package) {
        return Ok(super::packages::list_ahead(s, p).into());
    }
    let _ = (s, p);
    Ok(None::<super::reads::ReadWork>.into())
}

/// [`file_layers`]' listing.
pub(crate) fn listed_layers(s: &mut Session, p: &Value) -> CmdResult {
    let path = s_req(p, "path")?;
    #[cfg(not(target_arch = "wasm32"))]
    if super::packages::is_package(path) {
        return super::packages::list(s, p);
    }
    let path = &*gdb_path(path);
    let err = |e: rustgis_data::DataError| e.with_context(path);
    // A geodatabase read without GDAL; through GDAL if it can't be and GDAL is installed.
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::filegdb::is_geodatabase(Path::new(path)) {
        match rustgis_data::filegdb::list(Path::new(path)) {
            Ok(listing) => {
                let layers: Vec<&str> = listing.entries.iter().map(|e| e.name.as_str()).collect();
                let rasters: Vec<&str> = listing.entries.iter().filter(|e| e.raster).map(|e| e.name.as_str()).collect();
                let mut out = json!({"count": layers.len(), "layers": layers});
                if !rasters.is_empty() {
                    out["rasters"] = json!(rasters);
                }
                if !listing.items.is_empty() {
                    out["items"] = listing.items.iter().map(catalog_item).collect();
                }
                // The datasets past the limit aren't listed: counted, and said with their first names.
                if let Some((left_out, note)) = listing.past_limit {
                    out["leftOut"] = json!(left_out);
                    s.say(note);
                }
                if let Some((left_out, note)) = listing.items_past_limit {
                    out["itemsLeftOut"] = json!(left_out);
                    s.say(note);
                }
                return Ok(out);
            }
            // A geodatabase file that isn't a regular file isn't for GDAL, whose open would wait on it.
            Err(e) if rustgis_data::source::gdal::available() && !rustgis_data::filegdb::refuses(&e) => {
                let layers = rustgis_data::source::gdal::layers(Path::new(path))
                    .map_err(|g| gdal_fallback_error(path, &e, &g.with_context(path)))?;
                return Ok(json!({"count": layers.len(), "layers": layers}));
            }
            Err(e) => return Err(e.with_context(path)),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::source::gdal::is_gdal_name(path) {
        let layers = rustgis_data::source::gdal::layers(Path::new(path)).map_err(err)?;
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if rustgis_data::source::duckdb::is_duckdb_name(path) {
        let tables = rustgis_data::source::duckdb::tables(Path::new(path)).map_err(err)?;
        let layers: Vec<String> = tables.iter().map(|t| t.label()).collect();
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    if rustgis_data::source::is_source_name(path) {
        #[cfg(not(target_arch = "wasm32"))]
        let layers = {
            let mut layers = rustgis_data::source::layers(Path::new(path)).map_err(err)?;
            if rustgis_data::raster::is_gpkg_name(path) {
                // A raster catalog that can't be read leaves the feature tables listed, and says so.
                let rasters = rustgis_data::raster::gpkg::list_tables(Path::new(path)).unwrap_or_else(|e| {
                    s.notify_loss(
                        rustgis_data::loss::LossCode::DroppedFeature,
                        format!("{path}: its raster tables couldn't be listed: {e}").into(),
                    );
                    Vec::new()
                });
                for rt in rasters {
                    if !layers.iter().any(|existing| existing.eq_ignore_ascii_case(&rt.table_name)) {
                        layers.push(rt.table_name);
                    }
                }
                layers.sort();
            }
            layers
        };
        #[cfg(target_arch = "wasm32")]
        let layers = rustgis_data::source::layers(Path::new(path)).map_err(err)?;
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    let metadata = std::fs::metadata(path).map_err(|error| file_io_error(path, error))?;
    if !metadata.is_file() {
        return Err(format!("{path}: not a regular file"));
    }
    if rustgis_data::sheets::is_sheet_name(path) {
        let meta = &metadata;
        if meta.len() > super::raster::MAX_UPLOAD_BYTES as u64 {
            return Err(rustgis_data::io::file_too_large(path, meta.len(), super::raster::MAX_UPLOAD_BYTES as u64));
        }
        let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
        let layers = rustgis_data::sheets::sheet_names(&bytes).map_err(err)?;
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if large_osm(path) {
        let layers = rustgis_data::source::gdal::layers(Path::new(path)).map_err(err)?;
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    // A DXF drawing's own layers (the ones it draws on), picked with "layer".
    if rustgis_data::dxf::is_dxf_name(path) {
        let meta = &metadata;
        let max = rustgis_data::io::max_bytes();
        if meta.len() > max {
            return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
        }
        let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
        let layers = rustgis_data::dxf::layers(path, &bytes).map_err(err)?;
        return Ok(json!({"count": layers.len(), "layers": layers}));
    }
    // Sniff a plain .json before considering a whole-file city-model read.
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let model_json =
        path.to_ascii_lowercase().ends_with(".json") && metadata.len() <= rustgis_data::io::BYTES_FLOOR && may_be_city_model_path(path);
    if rustgis_data::io::is_multi_layer_name(path) || model_json {
        let meta = &metadata;
        // Listed within the size Add Data takes it at.
        if let Some(e) = past_read_as_added(path, meta.len()) {
            return Err(e);
        }
        let max = rustgis_data::io::max_bytes();
        if meta.len() > max {
            return Err(rustgis_data::io::file_too_large(path, meta.len(), max));
        }
        let bytes = rustgis_data::provenance::read(path).map_err(|e| file_io_error(path, e))?;
        let zip = path.to_ascii_lowercase().ends_with(".zip");
        let layers: Vec<String> = match crs.filter(|_| zip || rustgis_data::io::is_city_model(path, &bytes)) {
            Some(crs) => {
                let crs = Some(super::parse_crs(s, crs)?);
                let read = if zip {
                    rustgis_data::io::read_zip_in(path, &bytes, crs)
                } else {
                    rustgis_data::io::read_city_model(path, &bytes, crs)
                };
                read.map_err(err)?.into_iter().map(|(ds, _)| ds.name).collect()
            }
            None if rustgis_data::io::is_multi_layer_name(path) || rustgis_data::io::is_cityjson(path, &bytes) => {
                rustgis_data::io::read_layers(path, &bytes).map_err(err)?.into_iter().map(|l| l.dataset.name).collect()
            }
            // Not CityJSON: a single layer, listed below.
            None => Vec::new(),
        };
        if !layers.is_empty() || rustgis_data::io::is_multi_layer_name(path) {
            return Ok(json!({"count": layers.len(), "layers": layers}));
        }
    }
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !rustgis_data::io::READ_EXTENSIONS.contains(&ext.as_str()) && !rustgis_data::raster::is_raster_name(path) {
        return Err(format!("{path}: not a data file RustGIS reads"));
    }
    let name = Path::new(path).file_stem().and_then(|n| n.to_str()).unwrap_or("layer");
    Ok(json!({"count": 1, "layers": [name]}))
}

/// Reads at most 64 KiB to route a plain .json without allocating the whole file.
/// An inconclusive head keeps the existing whole-file fallback (within its size cap), so a
/// CityJSON root type after a large metadata value or extension member still works. A root type
/// or CityObjects key lets us stop before its payload. A features key alone is inconclusive:
/// CityJSON permits extension members, and its root type may follow them.
fn may_be_city_model_path(path: &str) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    match rustgis_data::provenance::open(path).and_then(|f| f.take(64 << 10).read_to_end(&mut head)) {
        Ok(_) => json_city_model_head(&head),
        Err(_) => true, // The existing reader reports the I/O error.
    }
}

/// Inspects root keys only; nested properties and strings cannot identify a city model.
fn json_city_model_head(head: &[u8]) -> bool {
    use serde::Deserializer;
    use serde::de::{IgnoredAny, MapAccess, Visitor};
    struct Head<'a>(&'a std::cell::Cell<Option<bool>>);
    impl<'de> Visitor<'de> for Head<'_> {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON document's root object")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<bool, M::Error> {
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "type" => self.0.set(Some(map.next_value::<String>()? == "CityJSON")),
                    "CityObjects" => self.0.set(Some(true)),
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                        continue;
                    }
                }
                // Stop without consuming the payload. serde otherwise requires the closing
                // brace after visit_map; the decision deliberately survives this sentinel error.
                return Err(serde::de::Error::custom("JSON format decided"));
            }
            self.0.set(Some(false));
            Ok(false)
        }
    }
    let head = head.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(head);
    let decided = std::cell::Cell::new(None);
    let _ = serde_json::Deserializer::from_slice(head).deserialize_map(Head(&decided));
    decided.get().unwrap_or(true)
}

/// Whether a file name is GeoJSON's (`.geojson` or `.json`).
#[cfg(not(target_arch = "wasm32"))]
fn is_geojson(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".geojson") || lower.ends_with(".json")
}

/// Where a source file is: on disk, or uploaded (its name and bytes).
pub(crate) enum Origin<'a> {
    Path(&'a str),
    Bytes(&'a str, std::sync::Arc<Vec<u8>>),
    /// A PostGIS table, always opened by the caller (desktop only).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "database sources are desktop only"))]
    Postgis(&'a rustgis_map::source::PostgisOrigin),
    /// A MySQL or MariaDB table, always opened by the caller (desktop only).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "database sources are desktop only"))]
    Mysql(&'a rustgis_map::source::MysqlOrigin),
    /// A SQL Server table, always opened by the caller (desktop only).
    #[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "database sources are desktop only"))]
    Sqlserver(&'a rustgis_map::source::SqlServerOrigin),
}

/// Most GeoPackage tables added at once.
const MAX_TABLES: usize = 32;

/// The tables Add Data brings from a GeoPackage on disk when no `"layer"` names one.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct WholeGpkg {
    /// Its feature tables, the first [`MAX_TABLES`].
    pub(super) features: Vec<String>,
    /// Its raster tables, in the order its catalog lists them, as far as the room those leave.
    pub(super) rasters: Vec<(String, rustgis_data::raster::gpkg::RasterDataType)>,
    /// The tables it leaves out, with the number of all the tables when that is over the most.
    pub(super) skipped: Vec<String>,
    pub(super) total: Option<usize>,
}

/// What adding the GeoPackage at `path` whole brings: feature tables to [`MAX_TABLES`], then raster
/// tables while there is room. The add and what finds a layer brought by it (a package's selection)
/// share this, so they can't differ.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn gpkg_whole_tables(path: &Path) -> rustgis_data::Result<WholeGpkg> {
    let mut features = rustgis_data::source::layers(path)?;
    let rasters = rustgis_data::raster::gpkg::list_tables(path)?;
    let all_count = features.len() + rasters.len();
    let total = (all_count > MAX_TABLES).then_some(all_count);
    if features.len() > MAX_TABLES {
        let mut skipped = features.split_off(MAX_TABLES);
        skipped.extend(rasters.into_iter().map(|r| r.table_name));
        return Ok(WholeGpkg { features, rasters: Vec::new(), skipped, total });
    }
    let room = MAX_TABLES - features.len();
    let mut left = rasters.into_iter();
    let brought = left.by_ref().take(room).map(|rt| (rt.table_name, rt.data_type)).collect();
    Ok(WholeGpkg { features, rasters: brought, skipped: left.map(|r| r.table_name).collect(), total })
}

/// The raster tables of a GeoPackage on disk read ahead of Add Data on the read thread
/// ([`gpkg_tables_ahead`]), each with its read, by table name.
#[cfg(not(target_arch = "wasm32"))]
type GpkgRasters = Vec<(String, rustgis_data::Result<rustgis_data::raster::Raster>)>;

/// A GeoPackage on disk read ahead of Add Data on the read thread ([`gpkg_tables_ahead`]).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct GpkgAhead {
    /// The file as it was read ([`file_stamp`]): a read of a file changed since isn't taken.
    stamp: Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>>,
    rasters: GpkgRasters,
    /// The feature tables opened ahead on the read thread, with their whole read when Add Data
    /// copies them into the project, by table name (#4901). Carrying the opened source avoids
    /// reopening and rescanning the table (such as mandatory Z/M count scans) on the window thread.
    features: Vec<(String, OpenedRead)>,
}

/// The feature tables Add Data adds from a GeoPackage on disk, as [`add_source_read`] picks them:
/// the one `selected` names, or, with none selected, the first [`MAX_TABLES`].
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_feature_plan(path: &str, selected: Option<&str>) -> rustgis_data::Result<Vec<String>> {
    let features = rustgis_data::source::layers(Path::new(path))?;
    Ok(match selected {
        Some(wanted) => features.into_iter().filter(|t| t.eq_ignore_ascii_case(wanted)).take(1).collect(),
        None => features.into_iter().take(MAX_TABLES).collect(),
    })
}

/// The key of a GeoPackage's tables read ahead: its path and the table `"layer"` names.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_tables_key(path: &str, selected: Option<&str>) -> String {
    format!("gpkg-tables:{path}\u{0}{}", selected.unwrap_or(""))
}

/// The raster tables Add Data adds from a GeoPackage on disk, as [`add_source_read`] picks them:
/// the one `selected` names when no feature table has that name, or, with none selected, those
/// that fit beside the feature tables within [`MAX_TABLES`].
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_raster_plan(path: &str, selected: Option<&str>) -> rustgis_data::Result<Vec<String>> {
    let features = rustgis_data::source::layers(Path::new(path))?;
    if let Some(wanted) = selected {
        if features.iter().any(|t| t.eq_ignore_ascii_case(wanted)) {
            return Ok(Vec::new());
        }
        let rasters = rustgis_data::raster::gpkg::list_tables(Path::new(path))?;
        return Ok(rasters.into_iter().find(|t| t.table_name.eq_ignore_ascii_case(wanted)).map(|t| t.table_name).into_iter().collect());
    }
    let room = MAX_TABLES.saturating_sub(features.len());
    Ok(rustgis_data::raster::gpkg::list_tables(Path::new(path))?.into_iter().take(room).map(|t| t.table_name).collect())
}

/// A GeoPackage's stamp ([`file_stamp`]) without SQLite's `-shm` shared-memory WAL index, whose
/// mtime updates on every read-only open. Real writes modify the main file, `-wal`, or `-journal`.
/// On Unix, SQLite names `-wal` and `-journal` beside the resolved target when opened through a
/// symlink, so resolved-target sidecars are observed too (matching [`crate::observe`]).
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_stamp(path: &str) -> Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>> {
    let mut stamp = file_stamp(path)?;
    stamp.retain(|(name, _, _)| !name.to_string_lossy().to_ascii_lowercase().ends_with("-shm"));
    let p = Path::new(path);
    if let Ok(resolved) = std::fs::canonicalize(p)
        && resolved != p
    {
        for suffix in ["-wal", "-journal"] {
            let mut sidecar = resolved.as_os_str().to_owned();
            sidecar.push(suffix);
            match std::fs::metadata(&sidecar) {
                Ok(m) if m.is_file() => stamp.push((sidecar, m.len(), m.modified().ok())),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        stamp.sort();
    }
    Some(stamp)
}

/// Confirms `before` and `after` ([`gpkg_stamp`] taken before and after reading a GeoPackage on
/// the read thread) match apart from an empty `-wal` that SQLite's own read-only open creates for
/// a WAL-mode database, returning `after` as the steady-state stamp to check at landing.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_read_stamp(
    before: Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>>,
    after: Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>>,
) -> Option<Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)>> {
    let (before, after) = (before?, after?);
    for entry in &before {
        if !after.contains(entry) {
            return None;
        }
    }
    for entry in &after {
        if before.contains(entry) {
            continue;
        }
        let lower = entry.0.to_string_lossy().to_ascii_lowercase();
        let own_wal = lower.ends_with("-wal") && entry.1 == 0;
        if !own_wal {
            return None;
        }
    }
    Some(after)
}

/// Add Data's read of a GeoPackage's raster and feature tables, made on the read thread so
/// decoding tiles and opening or copying feature tables doesn't hold the window; it looks at
/// Cancel between tiles, tables, and rows, but not inside one table's open (where counting rows
/// or mandatory Z/M is one table scan). Which tables it reads is looked up here, from the
/// file's catalog. `None` for a GeoPackage with no table to add (or a catalog that can't be read),
/// which [`add_source_read`] opens as it runs.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_tables_ahead(p: &Value, path: &str) -> Option<super::reads::ReadWork> {
    let selected = ps(p, "layer").map(str::trim).filter(|t| !t.is_empty());
    let names = gpkg_raster_plan(path, selected).unwrap_or_default();
    // Its feature tables are opened here and read whole where Add Data copies them; `"fields"` and
    // non-empty `"columns"` are for Parquet files, and the command refuses them.
    let tables =
        if fields_given(p).is_some() || columns_asked(p) { Vec::new() } else { gpkg_feature_plan(path, selected).unwrap_or_default() };
    if names.is_empty() && tables.is_empty() {
        return None;
    }
    let key = gpkg_tables_key(path, selected);
    let (path, q) = (path.to_string(), p.clone());
    Some(super::reads::ahead("Add Data", key, move || -> GpkgAhead {
        let before = gpkg_stamp(&path);
        let mut rasters = Vec::with_capacity(names.len());
        for name in names {
            let read = rustgis_data::raster::gpkg::read_path(Path::new(&path), Some(&name));
            let cancelled = matches!(read, Err(rustgis_data::DataError::Cancelled));
            rasters.push((name, read));
            if cancelled {
                let stamp = gpkg_read_stamp(before, gpkg_stamp(&path));
                return GpkgAhead { stamp, rasters, features: Vec::new() };
            }
        }
        let mut features = Vec::new();
        for table in tables {
            if rustgis_data::progress::check().is_err() {
                break;
            }
            let Ok(mut src) = rustgis_data::source::open_path(Path::new(&path), Some(&table)) else { continue };
            let whole = copied_read(src.as_mut(), None, &q, Some(&path));
            let cancelled = matches!(whole, Some(Err(rustgis_data::DataError::Cancelled)));
            features.push((table, (src, whole)));
            if cancelled {
                break;
            }
        }
        let stamp = gpkg_read_stamp(before, gpkg_stamp(&path));
        GpkgAhead { stamp, rasters, features }
    }))
}

/// The desktop byte import's table selection and reads, shared by uploads and downloads.
#[cfg(not(target_arch = "wasm32"))]
pub struct GpkgBytesRead {
    selected_raster: Option<GpkgRaster<rustgis_data::raster::Raster>>,
    contents: Vec<(String, u64)>,
    total: Option<usize>,
    skipped: Vec<String>,
    feature: Option<OpenedRead>,
    rasters: Vec<GpkgRaster<rustgis_data::Result<rustgis_data::raster::Raster>>>,
}

#[cfg(not(target_arch = "wasm32"))]
type GpkgRaster<T> = (String, rustgis_data::raster::gpkg::RasterDataType, T);

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn read_gpkg_bytes(label: &str, bytes: &[u8], p: &Value, ahead: bool) -> Result<GpkgBytesRead, String> {
    use rustgis_data::source::gpkg::GpkgUpload;
    let err = |e: rustgis_data::DataError| e.with_context(label);
    let upload = GpkgUpload::new(bytes).map_err(err)?;
    let selected = ps(p, "layer").map(str::trim).filter(|t| !t.is_empty());
    let features = upload.feature_tables().map_err(err)?;
    let mut read =
        GpkgBytesRead { selected_raster: None, contents: Vec::new(), total: None, skipped: Vec::new(), feature: None, rasters: Vec::new() };
    if let Some(wanted) = selected {
        if !features.iter().any(|t| t.eq_ignore_ascii_case(wanted)) {
            let rasters = upload.raster_tables().map_err(err)?;
            if let Some(rt) = rasters.iter().find(|t| t.table_name.eq_ignore_ascii_case(wanted)) {
                let raster = upload.read_raster(&rt.table_name).map_err(err)?;
                read.selected_raster = Some((rt.table_name.clone(), rt.data_type, raster));
                return Ok(read);
            }
            let mut names: Vec<&str> = features.iter().map(String::as_str).chain(rasters.iter().map(|r| r.table_name.as_str())).collect();
            names.sort();
            return Err(format!("{label}: no feature or raster table '{wanted}' (tables: {})", names.join(", ")));
        }
    } else {
        read.contents = upload.unsupported_table_counts().map_err(err)?;
        let rasters = upload.raster_tables().map_err(err)?;
        // Desktop byte imports add the first feature table and as many rasters as there is room for.
        let room = MAX_TABLES.saturating_sub(usize::from(!features.is_empty()));
        if rasters.len() > room {
            read.total = Some(features.len() + rasters.len());
            read.skipped.extend(rasters.iter().skip(room).map(|r| r.table_name.clone()));
        }
        for rt in rasters.into_iter().take(room) {
            rustgis_data::progress::check().map_err(err)?;
            let result = upload.read_raster(&rt.table_name);
            read.rasters.push((rt.table_name, rt.data_type, result));
        }
    }
    if !features.is_empty() {
        let mut src = upload.open(selected).map_err(|e| match gpkg_contents_note(&read.contents) {
            Some(note) => format!("{}; {note}", err(e)),
            None => err(e),
        })?;
        let whole = if ahead { copied_read(&mut src, None, p, None) } else { None };
        read.feature = Some((Box::new(src), whole));
    }
    Ok(read)
}

/// What a whole-file add omitted from the GeoPackage's catalog.
fn gpkg_contents_note(contents: &[(String, u64)]) -> Option<String> {
    let omitted: Vec<String> = contents
        .iter()
        .map(|(kind, count)| {
            if kind == "attributes" {
                format!("{count} attribute-only table(s) not added: GeoPackage attribute tables are not supported")
            } else if kind == "features" {
                format!("{count} feature table(s) not added: no geometry column is registered")
            } else if kind == "tiles" || kind == "2d-gridded-coverage" {
                format!("{count} {kind} table(s) not added: {}", rustgis_data::raster::GPKG_RASTER_DESKTOP_ONLY)
            } else {
                format!("{count} {kind} table(s) not added: only GeoPackage feature tables are supported")
            }
        })
        .collect();
    (!omitted.is_empty()).then(|| omitted.join("; "))
}

/// Says a `"crs"` given with a GeoPackage's raster tables was ignored: their coordinate system is
/// the one the GeoPackage gives them.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_raster_crs_ignored(s: &mut Session, p: &Value, label: &str) {
    if ps(p, "crs").is_some_and(|c| !c.trim().is_empty()) {
        s.notify(format!("{label}: crs was ignored for its raster tables: a GeoPackage gives their coordinate system"), false);
    }
}

/// One raster table of the GeoPackage at `path`: the read made ahead on the read thread when
/// `ahead` holds it ([`gpkg_tables_ahead`]), else read here.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_raster_read(ahead: &mut GpkgRasters, path: &str, table: &str) -> rustgis_data::Result<rustgis_data::raster::Raster> {
    if let Some(i) = ahead.iter().position(|(name, _)| name == table) {
        return ahead.swap_remove(i).1;
    }
    rustgis_data::raster::gpkg::read_path(Path::new(path), Some(table))
}

/// Most skipped tables named in `layer.addData`'s result (`skippedCount` counts them all, and
/// `info.fileLayers` lists them).
const MAX_SKIPPED_NAMED: usize = 100;

/// Adds a GeoPackage, GeoParquet or FlatGeobuf file: each feature table becomes a layer. Large
/// sources (or any, with `"stream": true`) are streamed, read in place a view at a time; smaller
/// ones are loaded whole, so they can be edited.
pub(crate) fn add_source(s: &mut Session, p: &Value, origin: Origin<'_>, zoom: Option<bool>) -> CmdResult {
    add_source_with(s, p, origin, None, zoom)
}

/// [`add_source`], with the source already open (its one table).
fn add_source_with(
    s: &mut Session,
    p: &Value,
    origin: Origin<'_>,
    opened: Option<Box<dyn rustgis_data::source::FeatureSource>>,
    zoom: Option<bool>,
) -> CmdResult {
    add_source_read(s, p, origin, opened, None, zoom)
}

/// [`add_source_with`], with the open source's features already read whole (`whole`, made ahead
/// on the read thread, #2446) when it is loaded rather than kept in place.
///
/// A GeoPackage on disk has its raster and feature tables read ahead on the read thread
/// ([`gpkg_tables_ahead`]). Desktop GeoPackage downloads also prepare their tables on the worker,
/// using the same read as desktop byte imports.
/// Each read looks at Cancel between tiles, tables, and rows, but not inside one table's open
/// (where counting rows or mandatory Z/M is one table scan).
pub(crate) fn add_source_read(
    s: &mut Session,
    p: &Value,
    origin: Origin<'_>,
    opened: Option<Box<dyn rustgis_data::source::FeatureSource>>,
    whole: Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>>,
    zoom: Option<bool>,
) -> CmdResult {
    add_source_prepared(
        s,
        p,
        origin,
        opened,
        whole,
        zoom,
        #[cfg(not(target_arch = "wasm32"))]
        None,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn add_gpkg_bytes_read(
    s: &mut Session,
    p: &Value,
    name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    read: GpkgBytesRead,
    zoom: Option<bool>,
) -> CmdResult {
    add_source_prepared(s, p, Origin::Bytes(name, bytes), None, None, zoom, Some(read))
}

fn add_source_prepared(
    s: &mut Session,
    p: &Value,
    origin: Origin<'_>,
    mut opened: Option<Box<dyn rustgis_data::source::FeatureSource>>,
    mut whole: Option<rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>>,
    zoom: Option<bool>,
    #[cfg(not(target_arch = "wasm32"))] gpkg_bytes: Option<GpkgBytesRead>,
) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    use rustgis_data::raster::gpkg::RasterDataType;
    use rustgis_data::source;
    let label = match &origin {
        Origin::Path(p) | Origin::Bytes(p, _) => p.to_string(),
        Origin::Postgis(o) => o.database.clone(),
        Origin::Mysql(o) => o.database.clone(),
        Origin::Sqlserver(o) => o.database.clone(),
    };
    let lidar_crs = if matches!(&origin, Origin::Path(path) | Origin::Bytes(path, _) if rustgis_data::vpc::is_cloud_path(path)) {
        lidar_crs_text(p).map(|text| super::parse_crs(s, text)).transpose()?
    } else {
        None
    };
    // A GeoParquet's coordinates read in the system given, whatever the file declares. One that
    // can't be read is refused once the file is known to be one: a Parquet table has no
    // coordinates, and ignores it, as it did before a GeoParquet took one.
    let parquet_crs_given = match &origin {
        Origin::Path(name) | Origin::Bytes(name, _) => given_parquet_crs(p, name),
        _ => Ok(None),
    };
    let parquet_crs = parquet_crs_given.clone().ok().flatten();
    let err = |e: rustgis_data::DataError| e.with_context(&label);
    // Tables past the cap, said in the result as well as in a notice, so the CLI, the MCP server
    // and the AI Assistant know the file holds more than was added.
    let mut skipped: Vec<String> = Vec::new();
    let mut total = None;
    let is_parquet = matches!(&origin, Origin::Path(path) | Origin::Bytes(path, _) if is_parquet_name(path));
    let selected =
        if is_parquet { ps(p, "layer").filter(|t| !t.trim().is_empty()) } else { ps(p, "layer").map(str::trim).filter(|t| !t.is_empty()) };
    let is_gpkg = matches!(&origin, Origin::Path(path) | Origin::Bytes(path, _) if rustgis_data::raster::is_gpkg_name(path));
    #[cfg(not(target_arch = "wasm32"))]
    let mut gpkg_bytes = match (&origin, gpkg_bytes) {
        (_, Some(read)) => Some(read),
        (Origin::Bytes(name, bytes), None) if is_gpkg => Some(read_gpkg_bytes(name, bytes, p, false)?),
        _ => None,
    };
    // A desktop byte import that explicitly names one raster adds it directly, as on disk.
    #[cfg(not(target_arch = "wasm32"))]
    if let (Origin::Bytes(file, bytes), Some(read)) = (&origin, gpkg_bytes.as_mut())
        && let Some((table, kind, raster)) = read.selected_raster.take()
    {
        let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| raster.name.clone());
        let mut rl = rustgis_map::RasterLayer::from_shared(raster, (*file).to_string(), bytes.clone());
        rl.subdataset = Some(table);
        gpkg_raster_crs_ignored(s, p, &label);
        let added = super::raster::add_file_raster(s, &title, rl, zoom, None)?;
        gpkg_scaled_ignored(s, p, true, kind == RasterDataType::GriddedCoverage);
        return Ok(added);
    }
    // A GeoPackage's tables read ahead on the read thread ([`gpkg_tables_ahead`]), while the file
    // is as it was then.
    #[cfg(not(target_arch = "wasm32"))]
    let GpkgAhead { rasters: mut gpkg_ahead, features: mut gpkg_features, .. } = match &origin {
        Origin::Path(path) if is_gpkg => super::reads::take::<GpkgAhead>(s, &gpkg_tables_key(path, selected))
            .filter(|ahead| ahead.stamp.is_some() && ahead.stamp == gpkg_stamp(path))
            .unwrap_or_default(),
        _ => GpkgAhead::default(),
    };
    // On desktop, when "layer" explicitly selects a GeoPackage raster table (or names neither a
    // feature nor a raster table), handle it directly before opening a feature source.
    #[cfg(not(target_arch = "wasm32"))]
    if is_gpkg && let (Origin::Path(path), Some(wanted)) = (&origin, selected) {
        // The feature tables first: a feature table named is opened as before, without the raster
        // catalog being looked at.
        let feature_tables = source::layers(Path::new(path)).map_err(err)?;
        if !feature_tables.iter().any(|t| t.eq_ignore_ascii_case(wanted)) {
            let raster_tables = rustgis_data::raster::gpkg::list_tables(Path::new(path)).map_err(err)?;
            if let Some(rt) = raster_tables.iter().find(|t| t.table_name.eq_ignore_ascii_case(wanted)) {
                let r = gpkg_raster_read(&mut gpkg_ahead, path, &rt.table_name).map_err(err)?;
                let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| r.name.clone());
                let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| (*path).to_string());
                let mut rl = rustgis_map::RasterLayer::from_path(r, full);
                rl.subdataset = Some(rt.table_name.clone());
                gpkg_raster_crs_ignored(s, p, &label);
                let added = super::raster::add_file_raster(s, &title, rl, zoom, None)?;
                gpkg_scaled_ignored(s, p, true, rt.data_type == RasterDataType::GriddedCoverage);
                return Ok(added);
            }
            let mut all_names: Vec<&str> =
                feature_tables.iter().map(String::as_str).chain(raster_tables.iter().map(|r| r.table_name.as_str())).collect();
            all_names.sort();
            return Err(format!("{label}: no feature or raster table '{wanted}' (tables: {})", all_names.join(", ")));
        }
    }
    // In the browser, refuse a "layer" naming a GeoPackage raster table with a clear message.
    #[cfg(target_arch = "wasm32")]
    if is_gpkg
        && let Some(wanted) = selected
        && let Origin::Bytes(_, bytes) = &origin
    {
        // Only for a clearer refusal: a catalog it can't read leaves the feature reader to answer.
        let raster_tables = source::gpkg_mem::raster_tables(source::Shared(bytes.clone())).unwrap_or_default();
        if raster_tables.iter().any(|t| t.eq_ignore_ascii_case(wanted)) {
            return Err(format!("{label}: '{wanted}': {}", rustgis_data::raster::GPKG_RASTER_DESKTOP_ONLY));
        }
    }
    // Report unsupported contents for a whole-file add, not a deliberate table selection.
    let contents = match (&origin, selected.is_none()) {
        #[cfg(not(target_arch = "wasm32"))]
        (Origin::Path(path), true) if rustgis_data::raster::is_gpkg_name(path) => {
            source::gpkg::unsupported_table_counts(Path::new(path)).map_err(err)?
        }
        #[cfg(not(target_arch = "wasm32"))]
        (Origin::Bytes(_, _), true) => gpkg_bytes.as_ref().map_or_else(Vec::new, |read| read.contents.clone()),
        #[cfg(target_arch = "wasm32")]
        (Origin::Bytes(name, bytes), true) if rustgis_data::raster::is_gpkg_name(name) => {
            source::gpkg_mem::unsupported_table_counts(source::Shared(bytes.clone())).map_err(err)?
        }
        _ => Vec::new(),
    };
    let attribute_note = gpkg_contents_note(&contents);
    #[cfg(not(target_arch = "wasm32"))]
    let mut gpkg_raster_paths: Vec<(String, RasterDataType)> = Vec::new();
    #[cfg(not(target_arch = "wasm32"))]
    let mut gpkg_raster_uploads = Vec::new();
    #[cfg(not(target_arch = "wasm32"))]
    let mut gpkg_bytes_has_features = true;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(read) = gpkg_bytes {
        total = read.total;
        skipped = read.skipped;
        gpkg_raster_uploads = read.rasters;
        gpkg_bytes_has_features = read.feature.is_some();
        if let Some((source, rows)) = read.feature {
            opened = Some(source);
            whole = rows;
        }
    }
    let tables: Vec<Option<String>> = match (selected, &origin) {
        (Some(t), _) => vec![Some(t.to_string())],
        #[cfg(not(target_arch = "wasm32"))]
        (None, Origin::Path(path)) if rustgis_data::raster::is_gpkg_name(path) => {
            let whole = gpkg_whole_tables(Path::new(path)).map_err(err)?;
            total = whole.total;
            skipped = whole.skipped;
            gpkg_raster_paths.extend(whole.rasters);
            whole.features.into_iter().map(Some).collect()
        }
        #[cfg(not(target_arch = "wasm32"))]
        (None, Origin::Bytes(name, _)) if rustgis_data::raster::is_gpkg_name(name) && !gpkg_bytes_has_features => Vec::new(),
        // In the browser an uploaded GeoPackage adds every table, listed by the pure-Rust reader.
        // The desktop adds the first feature table from one private SQLite copy shared with
        // inspection, reporting other tables through the source notes; files on disk add all.
        #[cfg(target_arch = "wasm32")]
        (None, Origin::Bytes(name, bytes)) if rustgis_data::raster::is_gpkg_name(name) => {
            let mut all = source::gpkg_mem::layers(source::Shared(bytes.clone())).map_err(err)?;
            if all.len() > MAX_TABLES {
                total = Some(all.len());
                skipped = all.split_off(MAX_TABLES);
            }
            all.into_iter().map(Some).collect()
        }
        _ => vec![None],
    };
    #[cfg(not(target_arch = "wasm32"))]
    let has_rasters = !gpkg_raster_paths.is_empty() || !gpkg_raster_uploads.is_empty();
    #[cfg(target_arch = "wasm32")]
    let has_rasters = false;
    if tables.is_empty() && !has_rasters {
        #[cfg(not(target_arch = "wasm32"))]
        let noun = if is_gpkg { "no feature or raster tables" } else { "no feature tables" };
        #[cfg(target_arch = "wasm32")]
        let noun = "no feature tables";
        return Err(match &attribute_note {
            Some(note) => format!("{label}: {noun}; {note}"),
            None => format!("{label}: {noun}"),
        });
    }
    let empty_before = super::map_is_empty(s);
    // Whether a layer read in place went to a map made ready for it, to be framed there (#1971).
    let mut moved = false;
    let mut ids = Vec::new();
    // The map each of `ids` landed on (#1971).
    let mut landed: Vec<usize> = Vec::new();
    let mut streamed = false;
    let mut features = 0u64;
    // A table can give several layers, one for each geometry type.
    let mut tables_added = 0usize;
    let fields = chosen_fields(p)?;
    let columns = chosen_columns(p)?;
    for table in tables {
        let mut table_whole = whole.take();
        // A GeoPackage feature table opened (and copied, if applicable) ahead on the read thread.
        #[cfg(not(target_arch = "wasm32"))]
        if opened.is_none()
            && let Some(t) = &table
            && let Some(i) = gpkg_features.iter().position(|(name, _)| name.eq_ignore_ascii_case(t))
        {
            let (src, read) = gpkg_features.swap_remove(i).1;
            opened = Some(src);
            if table_whole.is_none() {
                table_whole = read;
            }
        }
        let mut src = match opened.take() {
            Some(src) => src,
            None => match &origin {
                Origin::Path(path) => source::open_path_with_crs(Path::new(path), table.as_deref(), &[], lidar_crs.or(parquet_crs)),
                Origin::Bytes(name, bytes) => {
                    source::open_shared_with_crs(name, bytes.clone(), table.as_deref(), lidar_crs.or(parquet_crs))
                }
                Origin::Postgis(_) | Origin::Mysql(_) | Origin::Sqlserver(_) => {
                    Err(rustgis_data::DataError::Format("the table isn't open".into()))
                }
            }
            .map_err(|e| match (&parquet_crs_given, &attribute_note) {
                // Opened without the system given, which can't be read: both are said.
                (Err(crs), _) => format!("{crs}; {}", err(e)),
                (Ok(_), Some(note)) => format!("{}; {note}", err(e)),
                (Ok(_), None) => err(e),
            })?,
        };
        // A read made ahead without the system given is made again in it.
        if read_in_given(src.as_mut(), parquet_crs).map_err(err)? {
            table_whole = None;
        }
        read_chosen_columns(src.as_mut(), columns.as_deref()).map_err(|e| format!("{label}: {e}"))?;
        let info = src.info().clone();
        if fields.is_some() && info.format != source::parquet::TABLE_FORMAT {
            return Err(format!("{label}: {ONLY_PARQUET_TABLES}"));
        }
        // A Parquet file with no geometry column is a standalone table, read whole (#3539).
        if info.format == source::parquet::TABLE_FORMAT {
            let read = table_whole
                .take()
                .unwrap_or_else(|| keep_chosen(src.as_mut(), fields.as_deref()).and_then(|()| source::materialize(src.as_ref())));
            let (mut ds, report) = read.map_err(err)?;
            // Kept, so a tool's output can't write over the file the table was read from.
            ds.source = Some(label.clone());
            if !matches!(parquet_crs_given, Ok(None)) {
                s.notify(format!("{label}: \"crs\" ignored: a Parquet table has no geometry to read in it"), false);
            }
            return add_read(s, p, (ds, report), zoom);
        }
        // A GeoParquet's coordinates are read in the system given, which must be one.
        if let Err(crs) = &parquet_crs_given {
            return Err(crs.clone());
        }
        // What the system given says of itself (a shift its WKT gives that isn't applied), now the
        // file is known to have coordinates to read in it.
        if let (Ok(Some(_)), Origin::Path(name) | Origin::Bytes(name, _)) = (&parquet_crs_given, &origin) {
            said_parquet_crs(s, p, name)?;
        }
        // A point cloud is always read in place, so a project keeps its file's path, not millions
        // of points; its colours come from a sample of it.
        let lidar = info.format == "LiDAR";
        let style = if lidar { lidar_renderer(src.as_ref(), s.map().layers.len() as u32) } else { None };
        // A local engineering drawing (#1971) is read whole, in its own metres: a window read in
        // place is kept in longitude/latitude, where it has no place, as is a source that gives
        // its features there.
        let Some((stream, engineering)) = streams_source(src.as_ref(), p) else {
            return Err(format!(
                "{label}: a local engineering drawing, with no place on the globe, which this source gives only in longitude/latitude"
            ));
        };
        if engineering && b(p, "stream") == Some(true) {
            s.notify(format!("{label}: read whole, as a local engineering drawing isn't read in place"), false);
        }
        // A name given applies to a single table.
        let name = match ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) if ids.is_empty() => n.to_string(),
            _ => info.name.clone(),
        };
        if stream {
            let saved_table = if is_parquet { src.geometry_column().map(str::to_string) } else { table.clone() };
            let mut layer = match &origin {
                Origin::Path(path) => {
                    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
                    rustgis_map::source::SourceLayer::from_path(full, saved_table, src)
                }
                Origin::Bytes(file, bytes) => rustgis_map::source::SourceLayer::from_bytes(*file, bytes.clone(), saved_table, src),
                Origin::Postgis(o) => rustgis_map::source::SourceLayer::from_postgis((*o).clone(), src),
                Origin::Mysql(o) => rustgis_map::source::SourceLayer::from_mysql((*o).clone(), src),
                Origin::Sqlserver(o) => rustgis_map::source::SourceLayer::from_sqlserver((*o).clone(), src),
            };
            layer.lidar_crs = lidar_crs;
            layer.columns = columns.clone().unwrap_or_default();
            layer.parquet_crs = parquet_crs;
            if info.format == "Shapefile" {
                layer.dbf_encoding = dbf_encoding(p)?.map(std::borrow::Cow::into_owned);
                layer.shapefile_crs =
                    ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(rustgis_data::raster::Crs::parse_coded).transpose()?;
            }
            // Read in place, it has a place on the globe (a drawing is read whole, above): never
            // on a drawing's map (#1971), and framed on a map made for it.
            moved |= super::navigate::map_for_system(s, rustgis_data::raster::Crs::LonLat, &name);
            let unique = unique_name(s, &name);
            for n in &info.notes {
                s.say(n.clone().prefixed(&unique));
            }
            let id = s.map_mut().add_streamed(unique.clone(), layer);
            if let Some(l) = s.map_mut().layer_mut(id) {
                // Kept with the layer, as a materialized read keeps it (see Dataset::zm_dropped).
                l.dataset.zm_dropped = info.zm_dropped;
                l.dataset.crs_block = info.crs_block.clone();
                if let Some(r) = style.clone() {
                    l.renderer = r;
                }
            }
            s.active_layer = Some(id);
            ids.push(id);
            landed.push(s.project.active_map);
            streamed = true;
            // A file may keep any count (a GeoPackage's `gpkg_ogr_contents`): past the largest total, that.
            features = features.saturating_add(info.count.unwrap_or(0));
            s.notify(
                format!(
                    "{unique}: {} features, read in place a view at a time (Load All Features loads them into memory)",
                    info.count.map(|c| c.to_string()).unwrap_or_else(|| "many".into())
                ),
                false,
            );
        } else {
            let (ds, mut report) = table_whole
                .take()
                .unwrap_or_else(|| {
                    let path = match &origin {
                        Origin::Path(path) => Some(*path),
                        _ => None,
                    };
                    materialize_copy(src.as_ref(), p, path)
                })
                .map_err(err)?;
            // The rows skipped while it was read, said as its other messages are: read here, or
            // ahead of the command (the desktop app's way), from the source opened with it.
            source::say_skipped(src.as_ref(), &mut report);
            // The record of the file read, kept with the layer: by its whole path, as a relative one
            // would be taken from wherever RustGIS runs later.
            let synced = report.synced.take();
            let synced_source = synced.as_ref().and(match &origin {
                #[cfg(not(target_arch = "wasm32"))]
                Origin::Path(path) => std::path::absolute(path).ok().map(|a| a.display().to_string()),
                _ => None,
            });
            let mut synced = synced.filter(|_| synced_source.is_some());
            // A layer for each geometry type when a feature mixes them (#4837), the bottom one first.
            let mut layers = std::mem::take(&mut report.split);
            let split = !layers.is_empty();
            layers.push(ds);
            layers.sort_by_key(|ds| stack_rank(ds.geometry_type));
            // The names the read gave them, with those they have here: its messages name them so.
            let mut named = Vec::new();
            for mut ds in layers {
                let read_as = ds.name.clone();
                ds.name = if split { source::split::layer_name(&name, ds.geometry_type) } else { name.clone() };
                ds.source = Some(synced_source.clone().filter(|_| !split).unwrap_or_else(|| label.clone()));
                if info.format == "Shapefile" {
                    ds.dbf_encoding = dbf_encoding(p)?.map(std::borrow::Cow::into_owned);
                }
                features = features.saturating_add(ds.features.len() as u64);
                let id = add_dataset(s, ds);
                if let Some(l) = s.map_mut().layer_mut(id) {
                    if let Some(r) = style.clone() {
                        l.renderer = r;
                    }
                    if !split {
                        l.synced = synced.take();
                    }
                }
                say_missing_codes(s, Some(id));
                named.push((format!("{read_as}: "), s.map().layer(id).map_or(read_as, |l| l.name.clone())));
                ids.push(id);
                landed.push(s.project.active_map);
            }
            // The source names itself by its file (a DuckDB result's cache file); the layer has the
            // name the user knows. Layers split by type are said by the name they share.
            if split {
                named.push((format!("{}: ", info.name), name));
            }
            for m in report.messages {
                // As the layer is named: its name may differ from the source's.
                s.say(m.map_text(|t| {
                    let shown =
                        named.iter().find_map(|(read_as, shown)| t.strip_prefix(read_as.as_str()).map(|rest| format!("{shown}: {rest}")));
                    shown.unwrap_or_else(|| t.clone())
                }));
            }
        }
        tables_added += 1;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let added_coverage = if has_rasters {
        let mut raster_failures: Vec<String> = Vec::new();
        let mut added_coverage = false;
        let mut add_one_raster = |s: &mut Session,
                                  table_name: String,
                                  data_type: RasterDataType,
                                  read: rustgis_data::Result<rustgis_data::raster::Raster>|
         -> Result<(), String> {
            match read {
                Ok(r) => {
                    let title = match ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
                        Some(n) if ids.is_empty() => n.to_string(),
                        _ => r.name.clone(),
                    };
                    let mut rl = match &origin {
                        Origin::Path(path) => {
                            let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| (*path).to_string());
                            rustgis_map::RasterLayer::from_path(r, full)
                        }
                        Origin::Bytes(file_name, bytes) => {
                            rustgis_map::RasterLayer::from_shared(r, (*file_name).to_string(), bytes.clone())
                        }
                        _ => return Ok(()),
                    };
                    rl.subdataset = Some(table_name);
                    let before = s.project.active_map;
                    let added = super::raster::add_file_raster(s, &title, rl, Some(false), None)?;
                    if let Some(id) = added["layer"].as_u64().and_then(|v| u32::try_from(v).ok()) {
                        ids.push(id);
                        landed.push(s.project.active_map);
                        // Gone to a map made for it (#1971): framed there.
                        moved |= s.project.active_map != before;
                    }
                    tables_added += 1;
                    if data_type == RasterDataType::GriddedCoverage {
                        added_coverage = true;
                    }
                }
                // Cancel stops the whole add, as it does between feature tables.
                Err(e @ rustgis_data::DataError::Cancelled) => return Err(err(e)),
                Err(e) => raster_failures.push(format!("'{table_name}' ({e})")),
            }
            Ok(())
        };
        if let Origin::Path(path) = &origin {
            for (table_name, data_type) in gpkg_raster_paths {
                let read = gpkg_raster_read(&mut gpkg_ahead, path, &table_name);
                add_one_raster(s, table_name, data_type, read)?;
            }
        }
        for (table_name, data_type, read) in gpkg_raster_uploads {
            add_one_raster(s, table_name, data_type, read)?;
        }
        if !raster_failures.is_empty() {
            // One notice for them all, naming the first few.
            const NAMED: usize = 5;
            let count = raster_failures.len();
            let more = if count > NAMED { format!("; and {} more", count - NAMED) } else { String::new() };
            let reason = format!(
                "{count} raster table(s) not added: {}{more}",
                raster_failures.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join("; ")
            );
            if ids.is_empty() {
                return Err(match &attribute_note {
                    Some(note) => format!("{label}: {reason}; {note}"),
                    None => format!("{label}: {reason}"),
                });
            }
            s.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedFeature, format!("{label}: {reason}")));
        }
        gpkg_raster_crs_ignored(s, p, &label);
        added_coverage
    } else {
        false
    };
    #[cfg(target_arch = "wasm32")]
    let added_coverage = false;
    if is_gpkg {
        gpkg_scaled_ignored(s, p, has_rasters, added_coverage);
    }
    // A local engineering drawing's tables and the others land on maps of their own (#1971): the
    // ids are each map's, so those on the map in view are the layers, the rest named by map.
    let here = s.project.active_map;
    let elsewhere: Vec<Value> = ids
        .iter()
        .zip(&landed)
        .filter(|(_, m)| **m != here)
        .map(|(id, m)| json!({"map": s.project.maps.get(*m).map(|m| m.name.as_str()), "layer": id}))
        .collect();
    let shown: Vec<u32> = ids.iter().zip(&landed).filter(|(_, m)| **m == here).map(|(id, _)| *id).collect();
    if zoom.unwrap_or(empty_before || moved) {
        s.zoom_to_layers(&shown, rustgis_map::ExtentOf::All);
    }
    if let Some(note) = attribute_note {
        s.notify(format!("{label}: {note}"), false);
    }
    let first = shown.first().copied();
    let mut out = json!({"layer": first, "layers": shown, "features": features, "streamed": streamed});
    if !elsewhere.is_empty() {
        out["onOtherMaps"] = Value::Array(elsewhere);
    }
    // Said once the tables are in: a failure above is the error instead.
    if let Some(total) = total {
        // Fewer than the cap when some of the first tables couldn't be read (said above).
        let added =
            if tables_added < MAX_TABLES { format!("{tables_added} of the first {MAX_TABLES}") } else { format!("the first {MAX_TABLES}") };
        s.notify(
            format!("{label}: added {added} of {total} tables; add others by name with \"layer\" (info.fileLayers lists them)"),
            false,
        );
        out["tables"] = json!(total);
        out["skippedCount"] = json!(skipped.len());
        // Named up to a bound, so a file of thousands of tables can't flood an agent's context.
        out["skipped"] = json!(skipped.iter().take(MAX_SKIPPED_NAMED).collect::<Vec<_>>());
    }
    Ok(out)
}

pub(super) fn lidar_crs_text(p: &Value) -> Option<&str> {
    ps(p, "crs").map(str::trim).filter(|text| !text.is_empty())
}

/// `"crs"` as given for a GeoParquet named `name` (a path, a file name or an address); `None` for
/// another kind of file, which reads `"crs"` its own way.
pub(super) fn parquet_crs_text<'a>(p: &'a Value, name: &str) -> Option<&'a str> {
    // An address's query and fragment aren't its name; a local file's `?` and `#` are.
    let name = if name.contains("://") { name.split(['?', '#']).next().unwrap_or(name) } else { name };
    is_parquet_name(name).then(|| lidar_crs_text(p)).flatten()
}

/// The coordinate system `"crs"` gives a GeoParquet named `name`: its coordinates are read in it
/// whatever the file declares, and a usable system the file declares that differs is said set
/// aside. `None` for another kind of file.
pub fn given_parquet_crs(p: &Value, name: &str) -> Result<Option<rustgis_data::raster::Crs>, String> {
    parquet_crs_text(p, name).map(rustgis_data::raster::Crs::parse_coded).transpose()
}

/// [`given_parquet_crs`], saying what [`super::parse_crs`] says of the system given (a shift its
/// WKT gives that isn't applied): for the read that makes the layer, where the reads made ahead of
/// it parse it without a word.
pub fn said_parquet_crs(s: &mut Session, p: &Value, name: &str) -> Result<Option<rustgis_data::raster::Crs>, String> {
    parquet_crs_text(p, name).map(|text| super::parse_crs(s, text)).transpose()
}

/// A `"crs"` given a Parquet table read by its address said ignored, as for the file added by path:
/// a table has no coordinates.
pub fn parquet_table_crs_ignored(s: &mut Session, p: &Value, url: &str) {
    if parquet_crs_text(p, url).is_some() {
        let at = crate::sources::address_in_message(url);
        s.notify(format!("{at}: \"crs\" ignored: a Parquet table has no geometry to read in it"), false);
    }
}

/// `src` reading its coordinates in `crs` ([`given_parquet_crs`]), unless it was opened in it
/// already (a source that was opened in the system it holds, say by its declaration, is opened
/// again, so what it says is said of the system given). Whether it was changed here.
fn read_in_given(src: &mut dyn rustgis_data::source::FeatureSource, crs: Option<rustgis_data::raster::Crs>) -> rustgis_data::Result<bool> {
    crs.map_or(Ok(false), |crs| src.assign_crs(crs))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn parse_lidar_crs(p: &Value) -> Result<Option<rustgis_data::raster::Crs>, String> {
    lidar_crs_text(p).map(rustgis_data::raster::Crs::parse_coded).transpose()
}

/// ASPRS's standard classes, coloured as LiDAR viewers commonly show them.
const ASPRS: [(i64, [u8; 3]); 13] = [
    (0, [0xA8, 0xA8, 0xA8]),
    (1, [0xA8, 0xA8, 0xA8]),
    (2, [0xA6, 0x7C, 0x52]),
    (3, [0xB5, 0xDB, 0x7E]),
    (4, [0x5F, 0xB0, 0x4A]),
    (5, [0x1F, 0x6E, 0x2C]),
    (6, [0xE0, 0x5A, 0x3C]),
    (7, [0xFF, 0x3D, 0xF2]),
    (9, [0x3C, 0x8C, 0xDC]),
    (10, [0x80, 0x60, 0x40]),
    (11, [0x55, 0x55, 0x55]),
    (17, [0xE6, 0xB8, 0x3A]),
    (18, [0xFF, 0x3D, 0xF2]),
];

/// A point cloud's style: small dots by ASPRS class when it has several, else by elevation; from a
/// sample of its points.
fn lidar_renderer(src: &dyn rustgis_data::source::FeatureSource, seed: u32) -> Option<Renderer> {
    let info = src.info();
    let sample = src.read(&rustgis_data::source::Request { extent: None, limit: 100_000, own: None }).ok()?;
    let mut ds = rustgis_data::Dataset::new(info.name.clone(), GeometryType::Point, info.fields.clone());
    ds.features = sample.features.into();
    let mut base = rustgis_map::Symbol::default_for(GeometryType::Point, seed);
    base.size = 2.0;
    base.stroke_width = 0.0;
    let classes = ds.field_index("classification").map(|i| ds.unique_values(i, &[], 64).len()).unwrap_or(0);
    if classes >= 2 {
        let mut r = Renderer::unique(&ds, &[], "classification", Ramp::Harbour, base).ok()?;
        if let Renderer::Unique { classes, .. } = &mut r {
            for (value, sym) in classes.iter_mut() {
                if let Some((_, [red, g, b_])) = ASPRS.iter().find(|(c, _)| value.parse::<i64>().ok() == Some(*c)) {
                    sym.fill = Rgba::rgb(*red, *g, *b_);
                }
            }
        }
        Some(r)
    } else {
        Renderer::graduated(&ds, &[], "z", 7, ClassMethod::Quantile, Ramp::Terrain, base).ok()
    }
}

/// The parameters with `"stream": true` for a Shapefile whose `.shp` or `.dbf` is past what the
/// whole-file reader takes on every computer ([`rustgis_data::io::BYTES_FLOOR`]), when they don't
/// say whether to stream; `None` otherwise. Read in place, it never needs memory for it whole, so a
/// computer whose reader takes more streams it too.
#[cfg(not(target_arch = "wasm32"))]
fn past_cap_shapefile(path: &str, p: &Value) -> Option<Value> {
    let shp = Path::new(path);
    let past = |f: &Path| std::fs::metadata(f).is_ok_and(|m| m.len() > rustgis_data::io::BYTES_FLOOR);
    if !path.to_ascii_lowercase().ends_with(".shp") || b(p, "stream").is_some() || !(past(shp) || past(&rustgis_data::io::dbf_sidecar(shp)))
    {
        return None;
    }
    let mut q = p.clone();
    q.as_object_mut()?.insert("stream".into(), json!(true));
    Some(q)
}

/// An OpenStreetMap extract past what the native reader takes on every computer
/// ([`rustgis_data::io::BYTES_FLOOR`]), opened through GDAL instead when it is installed
/// (country-size extracts): GDAL converts it once to a file read in place.
#[cfg(not(target_arch = "wasm32"))]
fn large_osm(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".pbf")
        && std::fs::metadata(path).is_ok_and(|m| m.len() > rustgis_data::io::BYTES_FLOOR)
        && rustgis_data::source::gdal::available()
}

/// Adds a file GDAL reads (KML, GPX, File Geodatabase, DXF…): each layer is converted once into an
/// indexed FlatGeobuf in the cache, then added like one (streamed when large). A layer mixing
/// geometry types becomes a layer per type.
#[cfg(not(target_arch = "wasm32"))]
fn add_gdal(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let (converted, failed) =
        rustgis_data::source::gdal::convert(Path::new(path), ps(p, "layer"), crs).map_err(|e| e.with_context(path))?;
    // Layers GDAL couldn't convert are said, so the file isn't taken for whole.
    for f in failed {
        s.notify(format!("{path}: {f}"), true);
    }
    // What the conversion dropped of the parts' Z or M values, as a fresh conversion says it.
    let (lost, unknown) = zm_notices(path, &converted);
    if let Some(text) = lost {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedZm, text.into());
    }
    if let Some(text) = unknown {
        s.notify(text, false);
    }
    let original = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    let parts = gdal_parts(converted, &original, crs);
    add_converted(s, p, path, &original, parts)
}

/// What GDAL's conversion of `path` says of its parts' Z or M values, once for each kind: the
/// parts that had some, with their total (a loss), and the parts that couldn't be counted. A part
/// alone is named in a fresh conversion's words; several are counted and named, the first ten.
#[cfg(not(target_arch = "wasm32"))]
fn zm_notices(path: &str, converted: &[rustgis_data::source::gdal::Converted]) -> (Option<String>, Option<String>) {
    let named = |parts: &[&rustgis_data::source::gdal::Converted]| {
        let mut names: Vec<String> = parts.iter().take(10).map(|c| format!("'{}'", c.name)).collect();
        if parts.len() > 10 {
            names.push(format!("{} more", parts.len() - 10));
        }
        names.join(", ")
    };
    let lost: Vec<_> = converted.iter().filter(|c| c.zm_dropped > 0).collect();
    let unknown: Vec<_> = converted.iter().filter(|c| c.zm_dropped == 0 && c.zm_unknown).collect();
    let lost = match lost.as_slice() {
        [] => None,
        [one] => Some(format!(
            "{path}: GDAL: '{}' contains Z or M coordinates on {} source feature(s); conversion keeps only XY coordinates",
            one.name, one.zm_dropped
        )),
        many => Some(format!(
            "{path}: GDAL: {} layers ({}) contain Z or M coordinates on {} source feature(s); conversion keeps only XY coordinates",
            many.len(),
            named(many),
            many.iter().map(|c| c.zm_dropped).fold(0u64, u64::saturating_add)
        )),
    };
    let unknown = match unknown.as_slice() {
        [] => None,
        [one] => Some(format!(
            "{path}: GDAL: '{}': an unknown number of source feature(s) may have had Z or M coordinates dropped; conversion keeps only XY coordinates",
            one.name
        )),
        many => Some(format!(
            "{path}: GDAL: {} layers ({}): an unknown number of source feature(s) may have had Z or M coordinates dropped; conversion keeps only XY coordinates",
            many.len(),
            named(many)
        )),
    };
    (lost, unknown)
}

/// GDAL's conversions of the file `original` as the layers to add: the layers in the file's order,
/// each layer split by geometry type with its parts bottom first ([`bottom_first`]). A layer of
/// one type (no family) is a part alone, so the sort leaves it as it is.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn gdal_parts(mut converted: Vec<rustgis_data::source::gdal::Converted>, original: &str, crs: Option<&str>) -> Vec<Converted> {
    for layer in converted.chunk_by_mut(|a, b| a.layer == b.layer) {
        layer.sort_by_key(|c| c.family.map(bottom_first));
    }
    converted
        .into_iter()
        .map(|c| Converted {
            path: c.path,
            name: c.name,
            unprojected: c.unprojected,
            in_lonlat: c.in_lonlat,
            // A declared layer whose count failed is taken as having lost them, as a fresh
            // conversion takes it.
            zm_dropped: c.zm_dropped > 0 || (c.zm_unknown && c.zm_declared),
            origin: ConvertedOrigin::Gdal(rustgis_map::source::GdalOrigin {
                path: original.to_string(),
                layer: c.layer,
                family: c.family,
                crs: crs.map(str::to_string),
            }),
            replayed_dataset: None,
        })
        .collect()
}

/// Where a layer of this geometry type goes among the layers one file or source gives: polygons
/// first, then lines, then points, and standalone tables (which aren't drawn) last, so a name
/// given goes to a map layer. Each new layer goes on top, so the points end on top and none of
/// them hides under the source's own polygons. Every command that adds a source as several layers
/// adds them in this order (#1488).
pub(crate) fn stack_rank(geometry: GeometryType) -> u8 {
    match geometry {
        GeometryType::Polygon => 0,
        GeometryType::Polyline => 1,
        GeometryType::Point => 2,
        GeometryType::None => 3,
    }
}

/// [`stack_rank`] for one part of a source split by geometry type.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn bottom_first(family: rustgis_data::source::Family) -> u8 {
    use rustgis_data::source::Family;
    stack_rank(match family {
        Family::Polygons => GeometryType::Polygon,
        Family::Lines => GeometryType::Polyline,
        Family::Points => GeometryType::Point,
    })
}

/// The database a command names in `database`, with the `password` given remembered for the
/// session.
#[cfg(not(target_arch = "wasm32"))]
pub fn database_param(p: &Value) -> Option<rustgis_data::source::duckdb::Database> {
    use rustgis_data::source::duckdb::{Database, remember_password};
    let d = ps(p, "database").map(str::trim).filter(|d| !d.is_empty())?;
    let db = match Database::parse(d) {
        Database::File(f) => Database::File(std::path::absolute(&f).unwrap_or(f)),
        pg => pg,
    };
    if let (Database::Postgres(dsn) | Database::Mysql(dsn) | Database::Sqlserver(dsn), Some(pw)) =
        (&db, ps(p, "password").filter(|pw| !pw.is_empty()))
    {
        remember_password(dsn, pw);
    }
    Some(db)
}

/// Parses the SQL command's `database` and optional `password` without mutating the session's
/// global password cache, refusing database engines that are read live instead of via DuckDB.
#[cfg(not(target_arch = "wasm32"))]
fn parse_sql_database(p: &Value) -> Result<(Option<rustgis_data::source::duckdb::Database>, Option<String>), String> {
    use rustgis_data::source::duckdb::Database;
    let Some(d) = ps(p, "database").map(str::trim).filter(|d| !d.is_empty()) else {
        return Ok((None, None));
    };
    let (db, inline) = Database::parse_secret(d);
    match db {
        Database::Mysql(_) | Database::Sqlserver(_) => {
            Err("SQL queries don't run on MySQL, MariaDB or SQL Server databases: add their tables with Home › Add › Add Data › Database…"
                .into())
        }
        Database::File(f) => Ok((Some(Database::File(std::path::absolute(&f).unwrap_or(f))), None)),
        pg @ Database::Postgres(_) => {
            let pw = ps(p, "password").filter(|pw| !pw.is_empty()).map(str::to_string).or(inline);
            Ok((Some(pg), pw))
        }
    }
}

/// The database an SQL query names in `database` ([`database_param`]): a DuckDB file or a
/// PostgreSQL connection, never a MySQL, MariaDB or SQL Server one (read live instead).
#[cfg(not(target_arch = "wasm32"))]
pub fn sql_database_param(p: &Value) -> Result<Option<rustgis_data::source::duckdb::Database>, String> {
    let (db, password) = parse_sql_database(p)?;
    if let (Some(rustgis_data::source::duckdb::Database::Postgres(dsn)), Some(pw)) = (&db, password.as_deref()) {
        rustgis_data::source::duckdb::remember_password(dsn, pw);
    }
    Ok(db)
}

/// The tables of a database (a live connection or a DuckDB file) that have a geometry column.
pub(super) fn database_tables(_s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = p;
        Err("databases are read through DuckDB in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let db = database_param(p).ok_or("database is required")?;
        let err = |e: rustgis_data::DataError| e.with_context(db.short());
        match LiveDb::connect(&db) {
            // An Esri geodatabase lists its classes and registered tables too: `items` has the
            // rows the connection browser shows, `tables` the labels of the non-spatial ones.
            Some(Ok(LiveDb::Sqlserver(conn))) => {
                let (rows, geodatabase, problem) = super::connections::sqlserver_listing(&conn).map_err(err)?;
                let mut out = super::connections::listing_result(&rows, geodatabase, problem);
                if rows.iter().any(|r| r.get("item").is_some()) {
                    let tables: Vec<&str> =
                        rows.iter().filter(|r| r["item"] == "table").filter_map(|r| r.get("label").and_then(Value::as_str)).collect();
                    out["tables"] = json!(tables);
                    out["items"] = json!(rows);
                }
                Ok(out)
            }
            Some(live) => {
                let layers: Vec<String> = live.map_err(err)?.tables().map_err(err)?.iter().map(LiveTable::label).collect();
                Ok(json!({"count": layers.len(), "layers": layers}))
            }
            None => {
                let layers: Vec<String> = rustgis_data::source::duckdb::tables_of(&db).map_err(err)?.iter().map(|t| t.label()).collect();
                Ok(json!({"count": layers.len(), "layers": layers}))
            }
        }
    }
}

/// Adds the tables of a database (a PostgreSQL connection or a DuckDB file) that have a geometry
/// column, or the one `layer` names.
fn add_database(s: &mut Session, p: &Value) -> CmdResult {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err("databases are read through DuckDB in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let db = database_param(p).ok_or("database is required")?;
        // DuckDB itself converts a file's tables, so a system given for one takes no place.
        if !matches!(db, rustgis_data::source::duckdb::Database::File(_)) {
            ps(p, "crs").map(super::count_typed_crs).transpose()?;
        }
        // Probed on a thread of its own by the desktop app ([`add_database_ahead`]).
        // A read placed for this add is a PostGIS probe or a DuckDB file's conversion, by its kind.
        if matches!(db, rustgis_data::source::duckdb::Database::File(_)) {
            if let Some(converted) = super::reads::take::<PreparedFile>(s, &database_key(p)) {
                return land_file_tables(s, p, &db, converted?);
            }
        } else if let Some(prepared) = super::reads::take::<PreparedDatabase>(s, &database_key(p)) {
            let (live, listed, probed, _reservations) = prepared?;
            return land_live(s, p, &db, &live, probed, listed);
        }
        add_tables(s, p, &db)
    }
}

/// A PostGIS database's tables listed and probed ahead: the connection, the tables kept and
/// each probed, or the add's error.
#[cfg(not(target_arch = "wasm32"))]
type PreparedDatabase = Result<(LiveDb, Listed, Vec<Probed>, Vec<crate::LivePostgisReservation>), String>;

/// A DuckDB file's tables converted ahead (#4605), or the add's error.
#[cfg(not(target_arch = "wasm32"))]
type PreparedFile = Result<ConvertedFile, String>;

/// A DuckDB file's tables, each converted into GeoParquet in the cache (or why it wasn't), with
/// how many there were before [`rustgis_data::source::duckdb::MAX_TABLES`] and the names past it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ConvertedFile {
    /// The file (and its write-ahead log) as it was before converting: a file changed by the time
    /// the tables land is refused, so the rows added always come with the file they came from.
    pub(crate) stamp: Option<FileStamp>,
    pub(crate) total: usize,
    pub(crate) skipped: Vec<String>,
    pub(crate) converted: Vec<(rustgis_data::source::duckdb::Table, rustgis_data::Result<rustgis_data::source::duckdb::Output>)>,
}

/// A DuckDB file's size and time of change, and its `.wal`'s, if it has one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type FileStamp = [Option<(u64, std::time::SystemTime)>; 2];

/// What [`FileStamp`] keeps of the DuckDB file `db` now (its `.wal` too, which [`file_stamp`] doesn't
/// take for a sidecar); `None` for a database that isn't a file.
#[cfg(not(target_arch = "wasm32"))]
fn duckdb_stamp(db: &rustgis_data::source::duckdb::Database) -> Option<FileStamp> {
    let rustgis_data::source::duckdb::Database::File(f) = db else { return None };
    let stamp = |p: &std::path::Path| std::fs::metadata(p).ok().and_then(|m| Some((m.len(), m.modified().ok()?)));
    let mut wal = f.clone().into_os_string();
    wal.push(".wal");
    Some([stamp(f), stamp(std::path::Path::new(&wal))])
}

/// The key of `layer.addDatabase`'s read made ahead. It holds the address with its secrets left
/// out, and a hash of the address as given, so it needn't hold a password as text, and two
/// addresses that redact alike still get keys of their own. The hash is salted once per run, so
/// a key seen anywhere can't be checked against guesses at the password.
#[cfg(not(target_arch = "wasm32"))]
fn database_key(p: &Value) -> String {
    use std::hash::BuildHasher;
    static SALT: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    let address = ps(p, "database");
    let keyed = SALT.get_or_init(std::collections::hash_map::RandomState::new).hash_one(address);
    let shown = address.map(crate::sources::redact);
    format!("database:{}:{keyed:016x}", json!([shown, ps(p, "layer"), ps(p, "crs")]))
}

/// Whether the app runs `layer.addDatabase` with `p` on its read queue: a PostGIS database is
/// connected to and its tables probed there, and a DuckDB file's tables converted there
/// ([`add_database_ahead`], #4605); MySQL, MariaDB and SQL Server where it runs. Only the address
/// is read: nothing is remembered before the command is let run.
#[cfg(not(target_arch = "wasm32"))]
pub fn reads_database_ahead(p: &Value) -> bool {
    let Some(d) = ps(p, "database").map(str::trim).filter(|d| !d.is_empty()) else { return false };
    matches!(
        rustgis_data::source::duckdb::Database::parse_secret(d).0,
        rustgis_data::source::duckdb::Database::Postgres(_) | rustgis_data::source::duckdb::Database::File(_)
    )
}

/// What `layer.addDatabase` reads of a PostGIS database, made by the desktop app on a thread of
/// its own: connecting, listing its tables and probing each (its geometry types, SRID, extent,
/// count and columns), several tables at once; a database of many tables over a slow link held
/// the window for as long (#4302). The layers are added where the command runs. Other
/// databases, and a script or the command line, read where the command runs. Cancel is looked
/// at after connecting, after listing and between tables; connecting (its timeout, 10 seconds
/// unless the connection says) and listing (one statement, within the statement timeout) are
/// single steps without a check. It connects with the password this add was given (kept with
/// the read, as another add of the database may be queued behind it), which the command then
/// remembers for the session as it lands.
#[cfg(not(target_arch = "wasm32"))]
fn add_database_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    use rustgis_data::source::duckdb::Database;
    // A DuckDB file: its tables listed and each converted on the read thread, Cancel looked at
    // between tables (#4605); the layers are added where the command runs.
    // Only the address is read: a password is remembered when the command runs, not here.
    if let Some(Database::File(f)) = ps(p, "database").map(str::trim).filter(|d| !d.is_empty()).map(|d| Database::parse_secret(d).0) {
        let db = Database::File(std::path::absolute(&f).unwrap_or(f));
        let wanted = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
        let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
        let work = super::reads::ahead("Add Data From Database", database_key(p), move || -> PreparedFile {
            convert_file_tables(&db, wanted.as_deref(), crs.as_deref())
        });
        return Ok(Some(work).into());
    }
    ps(p, "crs").map(super::count_typed_crs).transpose()?;
    let Some((db @ Database::Postgres(_), inline)) = ps(p, "database").map(str::trim).filter(|d| !d.is_empty()).map(Database::parse_secret)
    else {
        return Ok(super::reads::Preparation::default());
    };
    // As `database_param` takes them: the `password` given over one in the address.
    let password = ps(p, "password").filter(|pw| !pw.is_empty()).map(str::to_string).or(inline);
    let wanted = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    let live_postgis = s.live_postgis.clone();
    let work = super::reads::ahead("Add Data From Database", database_key(p), move || -> PreparedDatabase {
        let label = db.short();
        let original = db.label();
        let err = |e: rustgis_data::DataError| e.with_context(&label);
        let Database::Postgres(dsn) = &db else { return Err(format!("{label}: not a database read live")) };
        let live = LiveDb::Postgis(rustgis_data::source::postgis::connect_given(dsn, password.as_deref()).map_err(err)?);
        rustgis_data::progress::check().map_err(err)?;
        let tables = list_live(&live, wanted.as_deref()).map_err(err)?;
        rustgis_data::progress::check().map_err(err)?;
        let mut listed = Listed::new(tables, 0, Vec::new(), &label)?;
        // Reserve every PostGIS table fail-closed (`server_id: None`) before `probe_live` opens
        // its source so a concurrent `pg.exportLayer(replace: true)` cannot slip between probe and
        // `land_live` (#4975).
        let reservations: Vec<_> = listed
            .tables
            .iter()
            .map(|t| {
                crate::LivePostgisReservation::new(
                    live_postgis.clone(),
                    t.label(),
                    rustgis_map::source::PostgisOrigin { database: original.clone(), table: t.label(), family: None, crs: crs.clone() },
                    None,
                )
            })
            .collect();
        let probed = probe_live(&live, std::mem::take(&mut listed.tables), crs.as_deref()).map_err(err)?;
        Ok((live, listed, probed, reservations))
    });
    Ok(Some(work).into())
}

#[cfg(target_arch = "wasm32")]
fn add_database_ahead(s: &mut Session, p: &Value, c: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    super::reads::no_read(s, p, c)
}

/// Adds the tables of a database that have a geometry column (or the one `layer` names): a
/// DuckDB file's each converted once into GeoParquet in the cache, a connection's afresh.
#[cfg(not(target_arch = "wasm32"))]
fn add_tables(s: &mut Session, p: &Value, db: &rustgis_data::source::duckdb::Database) -> CmdResult {
    if let Some(live) = LiveDb::connect(db) {
        return add_live(s, p, db, live);
    }
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let converted = convert_file_tables(db, ps(p, "layer").map(str::trim).filter(|l| !l.is_empty()), crs)?;
    land_file_tables(s, p, db, converted)
}

/// The name a database is said by, and the one kept as where its layers came from.
#[cfg(not(target_arch = "wasm32"))]
fn database_names(db: &rustgis_data::source::duckdb::Database) -> (String, String) {
    use rustgis_data::source::duckdb::Database;
    match db {
        Database::File(f) => {
            (f.display().to_string(), std::path::absolute(f).map(|p| p.display().to_string()).unwrap_or_else(|_| f.display().to_string()))
        }
        Database::Postgres(_) | Database::Mysql(_) | Database::Sqlserver(_) => (db.short(), db.label()),
    }
}

/// Lists a database's tables with a geometry column (or the one `wanted` names) and converts each
/// into GeoParquet in the cache, without the session: where the command runs, or on the desktop's
/// read thread ([`add_database_ahead`], #4605), Cancel looked at between tables. One table's
/// failure is the add's error; one of several is kept for [`land_file_tables`] to say. The tables
/// are converted one after another, as before: each is a run of the `duckdb` program, which takes
/// the memory and threads a table needs, so several at once would compete for them.
#[cfg(not(target_arch = "wasm32"))]
fn convert_file_tables(
    db: &rustgis_data::source::duckdb::Database,
    wanted: Option<&str>,
    crs: Option<&str>,
) -> Result<ConvertedFile, String> {
    use rustgis_data::source::duckdb;
    let (path, _) = database_names(db);
    let path = path.as_str();
    let err = |e: rustgis_data::DataError| e.with_context(path);
    let tables = match wanted {
        Some(l) => vec![duckdb::find_table_of(db, l).map_err(err)?],
        None => duckdb::tables_of(db).map_err(err)?,
    };
    if tables.is_empty() {
        return Err(format!("{path}: no tables with a geometry column"));
    }
    // Tables past the cap, said in the result as well as in a notice (as for a GeoPackage).
    let total = tables.len();
    let mut tables = tables;
    let skipped: Vec<String> =
        if total > duckdb::MAX_TABLES { tables.split_off(duckdb::MAX_TABLES).iter().map(|t| t.label()).collect() } else { Vec::new() };
    let single = tables.len() == 1;
    let stamp = duckdb_stamp(db);
    let mut converted = Vec::with_capacity(tables.len());
    for t in tables {
        rustgis_data::progress::check().map_err(err)?;
        let out = duckdb::convert_table_of(db, &t, crs);
        if single && let Err(e) = out {
            return Err(err(e));
        }
        converted.push((t, out));
    }
    Ok(ConvertedFile { stamp, total, skipped, converted })
}

/// Adds the tables [`convert_file_tables`] converted: an empty one left out quietly, one that
/// failed said, the rest added as layers.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn land_file_tables(s: &mut Session, p: &Value, db: &rustgis_data::source::duckdb::Database, c: ConvertedFile) -> CmdResult {
    use rustgis_data::source::duckdb;
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let (path, original) = database_names(db);
    let path = path.as_str();
    let ConvertedFile { stamp, total, skipped, converted } = c;
    if stamp.is_some() && stamp != duckdb_stamp(db) {
        return Err(format!("{path} changed while its tables were converted: add it again"));
    }
    let mut parts = Vec::new();
    let mut empty = 0usize;
    for (t, out) in converted {
        let out = match out {
            Ok(o) => o,
            // Empty tables (common in a PostGIS database: its TIGER geocoder's) are left out quietly.
            Err(rustgis_data::DataError::Format(m)) if m == duckdb::NO_ROWS => {
                empty += 1;
                continue;
            }
            // A table that fails doesn't stop the others.
            Err(e) => {
                s.notify(e.with_context(format!("{path}: {}", t.label())), true);
                continue;
            }
        };
        let origin = |family| rustgis_map::source::DuckdbOrigin {
            sql: None,
            database: Some(original.clone()),
            table: Some(t.label()),
            crs: crs.map(str::to_string),
            family,
        };
        parts.extend(duckdb_parts(s, &t.label(), out, origin));
    }
    if parts.is_empty() && empty > 0 {
        return Err(format!("{path}: the tables with a geometry column are empty"));
    }
    let mut out = add_converted(s, p, path, &original, parts)?;
    // Said once the tables are in: a failure above is the error instead.
    if empty > 0 {
        s.notify(format!("{path}: {empty} empty tables were left out"), false);
    }
    if !skipped.is_empty() {
        s.notify(
            format!(
                "{path}: added the first {} of {total} tables; add others by name with \"layer\" (info.fileLayers lists them)",
                duckdb::MAX_TABLES
            ),
            false,
        );
        out["tables"] = json!(total);
        out["skippedCount"] = json!(skipped.len());
        out["skipped"] = json!(skipped.iter().take(MAX_SKIPPED_NAMED).collect::<Vec<_>>());
    }
    Ok(out)
}

/// A database whose tables are read live: PostGIS, MySQL, MariaDB or SQL Server.
#[cfg(not(target_arch = "wasm32"))]
enum LiveDb {
    Postgis(std::sync::Arc<rustgis_data::source::postgis::Conn>),
    Mysql(std::sync::Arc<rustgis_data::source::mysql::Conn>),
    Sqlserver(std::sync::Arc<rustgis_data::source::sqlserver::Conn>),
}

/// A geometry column of a [`LiveDb`]'s table.
#[cfg(not(target_arch = "wasm32"))]
enum LiveTable {
    Postgis(rustgis_data::source::postgis::Table),
    Mysql(rustgis_data::source::mysql::Table),
    Sqlserver(rustgis_data::source::sqlserver::Table),
}

#[cfg(not(target_arch = "wasm32"))]
impl LiveTable {
    fn label(&self) -> String {
        match self {
            LiveTable::Postgis(t) => t.label(),
            LiveTable::Mysql(t) => t.label(),
            LiveTable::Sqlserver(t) => t.label(),
        }
    }

    /// The name of the layer the table gives: a geodatabase class's alias, else its short name
    /// (as the connection tree shows it); any other table's label.
    fn display(&self) -> String {
        match self {
            LiveTable::Sqlserver(t) => t.alias.clone().or_else(|| t.short.clone()).unwrap_or_else(|| t.label()),
            t => t.label(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl LiveDb {
    /// Connects to a database read live (the user adding it, so the client's own credentials
    /// serve); `None` for a DuckDB file.
    fn connect(db: &rustgis_data::source::duckdb::Database) -> Option<rustgis_data::Result<LiveDb>> {
        use rustgis_data::source::{duckdb::Database, mysql, postgis, sqlserver};
        match db {
            Database::Postgres(dsn) => Some(postgis::connect(dsn, true).map(LiveDb::Postgis)),
            Database::Mysql(address) => Some(mysql::connect(address, true).map(LiveDb::Mysql)),
            Database::Sqlserver(address) => Some(sqlserver::connect(address, true).map(LiveDb::Sqlserver)),
            Database::File(_) => None,
        }
    }

    fn tables(&self) -> rustgis_data::Result<Vec<LiveTable>> {
        use rustgis_data::source::{mysql, postgis, sqlserver};
        Ok(match self {
            LiveDb::Postgis(c) => postgis::tables(c)?.into_iter().map(LiveTable::Postgis).collect(),
            LiveDb::Mysql(c) => mysql::tables(c)?.into_iter().map(LiveTable::Mysql).collect(),
            LiveDb::Sqlserver(c) => sqlserver::tables(c)?.into_iter().map(LiveTable::Sqlserver).collect(),
        })
    }

    fn find(&self, name: &str) -> rustgis_data::Result<LiveTable> {
        use rustgis_data::source::{mysql, postgis};
        Ok(match self {
            LiveDb::Postgis(c) => LiveTable::Postgis(postgis::find_table(c, name)?),
            LiveDb::Mysql(c) => LiveTable::Mysql(mysql::find_table(c, name)?),
            LiveDb::Sqlserver(c) => LiveTable::Sqlserver(find_sqlserver(c, name)?),
        })
    }

    fn families(&self, t: &LiveTable) -> rustgis_data::Result<Vec<rustgis_data::source::Family>> {
        use rustgis_data::source::{mysql, postgis, sqlserver};
        match (self, t) {
            (LiveDb::Postgis(c), LiveTable::Postgis(t)) => postgis::families(c, t),
            (LiveDb::Mysql(c), LiveTable::Mysql(t)) => mysql::families(c, t),
            (LiveDb::Sqlserver(c), LiveTable::Sqlserver(t)) => sqlserver::families(c, t),
            _ => Err(rustgis_data::DataError::Format("the table is of another database".into())),
        }
    }

    fn open(
        &self,
        t: &LiveTable,
        family: rustgis_data::source::Family,
        crs: Option<&str>,
    ) -> rustgis_data::Result<Box<dyn rustgis_data::source::FeatureSource>> {
        use rustgis_data::source::{mysql, postgis, sqlserver};
        Ok(match (self, t) {
            (LiveDb::Postgis(c), LiveTable::Postgis(t)) => Box::new(postgis::PostgisSource::open(c.clone(), t.clone(), Some(family), crs)?),
            (LiveDb::Mysql(c), LiveTable::Mysql(t)) => Box::new(mysql::MysqlSource::open(c.clone(), t.clone(), Some(family), crs)?),
            (LiveDb::Sqlserver(c), LiveTable::Sqlserver(t)) => {
                Box::new(sqlserver::SqlServerSource::open(c.clone(), t.clone(), Some(family), crs)?)
            }
            _ => return Err(rustgis_data::DataError::Format("the table is of another database".into())),
        })
    }
}

/// A SQL Server table by name. In an enterprise geodatabase the catalog reads the name first, so
/// a class is found by its short name or Pro's `db.schema.table` too, and its table carries the
/// class alias, feature dataset and short name; a class whose table has no native spatial column
/// (SDEBINARY or other storage) is refused, saying so. Any other name is looked up as the
/// database's own.
#[cfg(not(target_arch = "wasm32"))]
fn find_sqlserver(
    conn: &rustgis_data::source::sqlserver::Conn,
    name: &str,
) -> rustgis_data::Result<rustgis_data::source::sqlserver::Table> {
    use rustgis_data::source::{geodatabase::ItemKind, sqlserver};
    if let Some(catalog) = sqlserver::geodatabase(conn) {
        let class = |n: &str| catalog.find(n).filter(|i| i.kind == ItemKind::FeatureClass);
        // The name as given first; then as a table of several spatial columns is labelled,
        // `table:column`.
        let (base, column) = split_column(name);
        let found = class(name).map(|i| (i, None)).or_else(|| column.and_then(|c| class(base).map(|i| (i, Some(c)))));
        if let Some((item, column)) = found {
            return class_table(item, &sqlserver::tables(conn)?, column);
        }
    }
    sqlserver::find_table(conn, name)
}

/// A table's name and the column it names after `:`, as [`rustgis_data::source::sqlserver::Table::label`]
/// writes a table of several spatial columns.
#[cfg(not(target_arch = "wasm32"))]
fn split_column(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once(':') {
        Some((table, column)) if !column.trim().is_empty() => (table, Some(column.trim())),
        _ => (name, None),
    }
}

/// The spatial column of the database's `tables` a registered feature class reads, carrying the
/// class alias, feature dataset and short name. A `column` asked for by name is the one read,
/// whichever of the table's it is (the definition speaks for the shape column only), and an
/// error when the table has no such spatial column. Without one it is the class's shape column,
/// else its table's first ([`fallbacks_note`] says so). A class with none is stored in a format
/// RustGIS doesn't read (SDEBINARY or other storage).
#[cfg(not(target_arch = "wasm32"))]
fn class_table(
    item: &rustgis_data::source::geodatabase::Item,
    tables: &[rustgis_data::source::sqlserver::Table],
    column: Option<&str>,
) -> rustgis_data::Result<rustgis_data::source::sqlserver::Table> {
    let full = format!("{}.{}", item.schema, item.table);
    let named = |n: &str| tables.iter().find(|t| t.is_named(n));
    let found = match column {
        Some(column) => Some(
            named(&format!("{full}:{column}"))
                .ok_or_else(|| rustgis_data::DataError::Format(format!("{} has no geometry or geography column '{column}'", item.name)))?,
        ),
        None => {
            let shape = item.shape_column.as_deref();
            // A cut list may hold another column of the table and not its shape column: that one
            // isn't read in its place.
            let cut = shape.is_some() && rustgis_data::source::sqlserver::tables_cut(tables);
            shape.and_then(|shape| named(&format!("{full}:{shape}"))).or_else(|| named(&full).filter(|_| !cut))
        }
    };
    let Some(t) = found else {
        // A cut list can't say the table has no spatial column.
        let why = if rustgis_data::source::sqlserver::tables_cut(tables) {
            format!("{}: its spatial column wasn't found: {}", item.name, rustgis_data::source::sqlserver::tables_cut_note())
        } else {
            format!("{} is {UNREAD_STORAGE}", item.name)
        };
        return Err(rustgis_data::DataError::Unsupported(why));
    };
    Ok(rustgis_data::source::sqlserver::Table {
        alias: item.alias.clone(),
        dataset: item.dataset.clone(),
        short: Some(item.short_name().to_string()),
        ..t.clone()
    })
}

/// Why a class whose table holds no native spatial column isn't read.
#[cfg(not(target_arch = "wasm32"))]
const UNREAD_STORAGE: &str = "stored in a format RustGIS doesn't read (SDEBINARY or another non-native storage)";

/// A class read from a column other than the shape column it registers, which isn't among its
/// table's spatial columns, as [`fallbacks_note`] names it; `None` when it is read from its shape
/// column or registers none.
#[cfg(not(target_arch = "wasm32"))]
fn fallback(item: &rustgis_data::source::geodatabase::Item, table: &rustgis_data::source::sqlserver::Table) -> Option<String> {
    let shape = item.shape_column.as_deref().filter(|shape| !shape.eq_ignore_ascii_case(&table.column))?;
    Some(format!("{} ({}, not {shape})", item.name, table.column))
}

/// The first few of `names`, and how many more there are.
pub(crate) fn first_names(names: &[String]) -> String {
    const NAMED: usize = 5;
    let shown = names.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(NAMED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The one notice for the classes read from another column than their shape column
/// ([`fallback`]), with their count.
#[cfg(not(target_arch = "wasm32"))]
fn fallbacks_note(classes: &[String]) -> Option<String> {
    let names = first_names(classes);
    match classes.len() {
        0 => None,
        1 => Some(format!(
            "1 feature class is read from a spatial column other than the shape column it registers, which isn't a geometry or geography column: {names}"
        )),
        n => Some(format!(
            "{n} feature classes are read from a spatial column other than the shape column they register, which isn't a geometry or geography column: {names}"
        )),
    }
}

/// What adding a whole geodatabase leaves out or reads another way.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct GdbLeft {
    /// The registered tables, which are added by name.
    tables: usize,
    /// The classes whose tables hold no native spatial column, by name.
    unread: Vec<String>,
    /// The classes read from another column than their shape column ([`fallback`]).
    fallbacks: Vec<String>,
    /// That the database's list of spatial columns was cut, when it was.
    cut: Option<String>,
}

/// The layers adding a whole geodatabase adds (its classes with a spatial column and its other
/// spatial tables), and what it leaves.
#[cfg(not(target_arch = "wasm32"))]
fn geodatabase_layers(listing: rustgis_data::source::sqlserver::GdbListing) -> (Vec<rustgis_data::source::sqlserver::Table>, GdbLeft) {
    let mut left = GdbLeft { tables: listing.tables.len(), cut: listing.cut_note(), ..Default::default() };
    let mut tables = Vec::new();
    for (item, table) in listing.classes {
        match table {
            Some(table) => {
                left.fallbacks.extend(fallback(&item, &table));
                tables.push(table);
            }
            None => left.unread.push(item.name),
        }
    }
    tables.extend(listing.other);
    (tables, left)
}

/// The notice for the classes a whole-geodatabase add leaves out for want of a spatial column,
/// naming the first few. With the list of spatial columns `cut`, that isn't put down to their
/// storage: their columns may be past the cut.
#[cfg(not(target_arch = "wasm32"))]
fn unread_note(unread: &[String], cut: bool) -> Option<String> {
    let names = first_names(unread);
    match (unread.len(), cut) {
        (0, _) => None,
        (1, false) => Some(format!("1 feature class was left out: {UNREAD_STORAGE}: {names}")),
        (n, false) => Some(format!("{n} feature classes were left out: {UNREAD_STORAGE}: {names}")),
        (1, true) => Some(format!("1 feature class was left out: no spatial column was found for it among those read: {names}")),
        (n, true) => Some(format!("{n} feature classes were left out: no spatial column was found for them among those read: {names}")),
    }
}

/// The notice for the registered tables a whole-geodatabase add leaves to be named.
#[cfg(not(target_arch = "wasm32"))]
fn unadded_note(tables: usize) -> String {
    format!("{tables} tables not added; add one by name with \"layer\"")
}

/// An add's error with what the add left (`notes`) after it.
#[cfg(not(target_arch = "wasm32"))]
fn with_left(error: String, notes: &[String]) -> String {
    if notes.is_empty() { error } else { format!("{error}; {}", notes.join("; ")) }
}

/// The fewest rows a registered table is read to, however little memory there is.
#[cfg(not(target_arch = "wasm32"))]
const TABLE_ROWS_FLOOR: usize = 10_000;

/// What a row of a registered table is planned at: a row of a hundred fields, about 5 KiB loaded
/// (AGENTS.md, "Size for real data").
#[cfg(not(target_arch = "wasm32"))]
const TABLE_ROW_BYTES: u64 = 5 << 10;

/// The most rows of a registered table read at once: `MAX_EDITABLE`, fewer once RustGIS holds
/// more than half the memory, never below the floor ([`rustgis_data::memory::planned`], #2431).
/// A table with more rows is read to the limit, and the read says so with its row count.
#[cfg(not(target_arch = "wasm32"))]
fn table_rows() -> usize {
    rustgis_data::memory::planned(TABLE_ROWS_FLOOR, rustgis_data::source::sqlserver::MAX_EDITABLE, TABLE_ROW_BYTES)
}

/// Adds a registered non-spatial table of an enterprise geodatabase as a standalone table,
/// loaded whole (through its versioned view when it has one), up to [`table_rows`]: one copy of
/// its rows, as any loaded table holds. It runs on the calling thread as the rest of
/// `layer.addDatabase` does: the work is one bounded statement the server answers or times out,
/// with no loop of its own between whose items Cancel could be looked at.
#[cfg(not(target_arch = "wasm32"))]
fn add_geodatabase_table(
    s: &mut Session,
    p: &Value,
    conn: &rustgis_data::source::sqlserver::Conn,
    item: &rustgis_data::source::geodatabase::Item,
    label: &str,
) -> CmdResult {
    let read = rustgis_data::source::sqlserver::read_table(conn, item, table_rows()).map_err(|e| e.with_context(label))?;
    let rows = read.0.features.len();
    let added = add_read(s, p, read, None)?;
    Ok(table_result(&added["id"], rows))
}

/// What adding a registered table answers with: no layer, the table's id, and the rows read as
/// its `features`.
#[cfg(not(target_arch = "wasm32"))]
fn table_result(id: &Value, rows: usize) -> Value {
    json!({"layer": null, "layers": [], "tables": [id], "features": rows})
}

/// What to say of a class added by the name `wanted` when it is read from another column than
/// its shape column ([`fallback`]); nothing when `wanted` names the column, which is then the
/// one asked for.
#[cfg(not(target_arch = "wasm32"))]
fn named_fallback(
    wanted: &str,
    item: &rustgis_data::source::geodatabase::Item,
    table: &rustgis_data::source::sqlserver::Table,
) -> Option<String> {
    if split_column(wanted).1.is_some() { None } else { fallback(item, table) }
}

/// Adds the tables of a PostGIS, MySQL, MariaDB or SQL Server database that have a geometry
/// column (or the one `layer` names), read live: large ones a view at a time, others loaded
/// whole. A column of mixed geometry types becomes a layer per type.
#[cfg(not(target_arch = "wasm32"))]
fn add_live(s: &mut Session, p: &Value, db: &rustgis_data::source::duckdb::Database, live: rustgis_data::Result<LiveDb>) -> CmdResult {
    let label = db.short();
    let err = |e: rustgis_data::DataError| e.with_context(&label);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let live = live.map_err(err)?;
    let wanted = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty());
    // An enterprise geodatabase: a registered table is added whole, as a standalone table; all
    // its classes are added without a name, and the tables it registers are left to be named.
    // A class that can't be read, or is read from another column than its shape column, is said.
    let mut unadded = 0;
    let mut said: Vec<String> = Vec::new();
    let tables = match (&live, wanted) {
        (LiveDb::Sqlserver(conn), Some(l)) => {
            let table = rustgis_data::source::sqlserver::geodatabase(conn)
                .and_then(|catalog| catalog.find(l).filter(|i| i.kind == rustgis_data::source::geodatabase::ItemKind::Table).cloned());
            if let Some(item) = table {
                return add_geodatabase_table(s, p, conn, &item, &label);
            }
            let found = live.find(l).map_err(err)?;
            // A column asked for by name is the one wanted, so only the class's own choice is said.
            if let LiveTable::Sqlserver(t) = &found
                && let Some(catalog) = rustgis_data::source::sqlserver::geodatabase(conn)
                && let Some(item) = catalog.find(l).filter(|i| i.kind == rustgis_data::source::geodatabase::ItemKind::FeatureClass)
            {
                said.extend(fallbacks_note(&named_fallback(l, item, t).into_iter().collect::<Vec<_>>()));
            }
            vec![found]
        }
        (LiveDb::Sqlserver(conn), None) => match rustgis_data::source::sqlserver::geodatabase_tables(conn).map_err(err)? {
            Some(listing) => {
                let (tables, left) = geodatabase_layers(listing);
                unadded = left.tables;
                said.extend(left.cut.clone());
                said.extend(unread_note(&left.unread, left.cut.is_some()));
                said.extend(fallbacks_note(&left.fallbacks));
                tables.into_iter().map(LiveTable::Sqlserver).collect()
            }
            None => live.tables().map_err(err)?,
        },
        _ => list_live(&live, wanted).map_err(err)?,
    };
    let mut listed = Listed::new(tables, unadded, said, &label)?;
    let _reservations: Vec<_> = if matches!(live, LiveDb::Postgis(_)) {
        let original = db.label();
        listed
            .tables
            .iter()
            .map(|t| {
                s.reserve_live_postgis(
                    t.label(),
                    rustgis_map::source::PostgisOrigin {
                        database: original.clone(),
                        table: t.label(),
                        family: None,
                        crs: crs.map(str::to_string),
                    },
                    None,
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let probed = probe_live(&live, std::mem::take(&mut listed.tables), crs).map_err(err)?;
    land_live(s, p, db, &live, probed, listed)
}

/// The tables of a database named `wanted`, or all of them with a geometry column.
#[cfg(not(target_arch = "wasm32"))]
fn list_live(live: &LiveDb, wanted: Option<&str>) -> rustgis_data::Result<Vec<LiveTable>> {
    match wanted {
        Some(l) => Ok(vec![live.find(l)?]),
        None => live.tables(),
    }
}

/// The tables an add of a live database reads, at most [`rustgis_data::source::duckdb::MAX_TABLES`],
/// and what it says once they are in.
#[cfg(not(target_arch = "wasm32"))]
struct Listed {
    tables: Vec<LiveTable>,
    /// What the add left or reads another way, said once it succeeds.
    said: Vec<String>,
    /// The tables there were, before the cap.
    total: usize,
    /// The labels of those past the cap.
    skipped: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Listed {
    /// The tables kept of `tables`: none is the add's error, carrying what it left.
    fn new(mut tables: Vec<LiveTable>, unadded: usize, mut said: Vec<String>, label: &str) -> Result<Listed, String> {
        use rustgis_data::source::duckdb::MAX_TABLES;
        if unadded > 0 {
            said.push(unadded_note(unadded));
        }
        // Said once the add succeeds; a failed command's notices are withdrawn, so a failure carries
        // them in its error.
        if tables.is_empty() {
            return Err(with_left(format!("{label}: no tables with a geometry column"), &said));
        }
        let total = tables.len();
        let skipped: Vec<String> =
            if total > MAX_TABLES { tables.split_off(MAX_TABLES).iter().map(|t| t.label()).collect() } else { Vec::new() };
        Ok(Listed { tables, said, total, skipped })
    }
}

/// A table of a live database, probed: its geometry families, each opened (its SRID, extent,
/// count and columns asked of the server), or why not.
#[cfg(not(target_arch = "wasm32"))]
struct Probed {
    table: LiveTable,
    families: rustgis_data::Result<Vec<(rustgis_data::source::Family, rustgis_data::Result<Box<dyn rustgis_data::source::FeatureSource>>)>>,
}

/// Probes `tables` on a few threads at once, in their order. Cancel stops it between tables; a
/// probe already asked of the server runs until the server answers or its statement times out.
#[cfg(not(target_arch = "wasm32"))]
fn probe_live(live: &LiveDb, tables: Vec<LiveTable>, crs: Option<&str>) -> rustgis_data::Result<Vec<Probed>> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let n = tables.len();
    rustgis_data::progress::begin(n);
    let probe = |t: &LiveTable| {
        live.families(t).map(|mut families| {
            families.sort_by_key(|f| bottom_first(*f));
            families.into_iter().map(|family| (family, live.open(t, family, crs))).collect()
        })
    };
    let slots: Vec<Mutex<Option<Probed>>> = (0..n).map(|_| Mutex::new(None)).collect();
    let tables: Vec<Mutex<Option<LiveTable>>> = tables.into_iter().map(|t| Mutex::new(Some(t))).collect();
    let next = AtomicUsize::new(0);
    // Takes the next table until none is left or Cancel; each thread its own.
    let work = || -> rustgis_data::Result<()> {
        loop {
            rustgis_data::progress::check()?;
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some(t) = tables.get(i).and_then(|t| t.lock().unwrap_or_else(|e| e.into_inner()).take()) else { return Ok(()) };
            let families = probe(&t);
            if let Some(slot) = slots.get(i) {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Probed { table: t, families });
            }
            rustgis_data::progress::step(1)?;
        }
    };
    let (progress, guard, still, capture) = (
        rustgis_data::progress::current(),
        rustgis_data::open_guard::current(),
        rustgis_data::source::remote::current_still(),
        rustgis_data::diagnostics::Capture::current(),
    );
    let helper = || {
        let _diagnostics = capture.enter();
        let _progress = rustgis_data::progress::install(progress.clone());
        rustgis_data::open_guard::with_guard(guard.clone(), || rustgis_data::source::remote::with_optional_still(still.clone(), work))
    };
    let mut done = Ok(());
    std::thread::scope(|scope| {
        // A thread the system refuses costs speed: this one probes too.
        // As many PostGIS tables at once as the server's pool of clients holds. A MySQL or SQL
        // Server connection runs one statement at a time, so its tables go one after another.
        let at_once = if matches!(live, LiveDb::Postgis(_)) { rustgis_data::source::postgis::read_clients() } else { 1 };
        let helpers: Vec<_> = (1..at_once.min(rustgis_data::threads::for_items(n)))
            .filter_map(|_| std::thread::Builder::new().name("rustgis-database-probe".into()).spawn_scoped(scope, helper).ok())
            .collect();
        done = work();
        for h in helpers {
            // A bug in a reader is raised again here, where the command's own catch reports it.
            let r = h.join().unwrap_or_else(|payload| std::panic::resume_unwind(payload));
            if done.is_ok() {
                done = r;
            }
        }
    });
    done?;
    Ok(slots.into_iter().filter_map(|slot| slot.into_inner().unwrap_or_else(|e| e.into_inner())).collect())
}

/// Losses kept from a database source whose read count is zero: omitted-row losses (such as rows
/// left out for another SRID) still apply when no rows matched, while assumptions that apply only
/// to imported rows (such as `AssumedCrs` on an empty unconstrained table) are suppressed.
#[cfg(not(target_arch = "wasm32"))]
fn retained_empty_losses(notes: &rustgis_data::loss::Notes, name: &str) -> Vec<rustgis_data::loss::Note> {
    notes
        .iter()
        .filter(|note| note.loss == Some(rustgis_data::loss::LossCode::DroppedFeature))
        .cloned()
        .map(|note| note.prefixed(name))
        .collect()
}

/// Adds the probed tables of a live database as layers (see [`add_live`]).
#[cfg(not(target_arch = "wasm32"))]
fn land_live(
    s: &mut Session,
    p: &Value,
    db: &rustgis_data::source::duckdb::Database,
    live: &LiveDb,
    probed: Vec<Probed>,
    listed: Listed,
) -> CmdResult {
    use rustgis_data::source::duckdb::MAX_TABLES;
    let label = db.short();
    let original = db.label();
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    let Listed { said, total, skipped, .. } = listed;
    let single = probed.len() == 1;
    let empty_before = super::map_is_empty(s);
    let (mut ids, mut features, mut streamed, mut empty) = (Vec::new(), 0u64, false, 0usize);
    let mut empty_losses = Vec::new();
    for Probed { table: t, families } in probed {
        // A table that fails doesn't stop the others.
        let fail = |s: &mut Session, e: String| -> Result<(), String> {
            if single {
                // The only one: its failure is the command's, carrying what the add left.
                return Err(with_left(e, &said));
            }
            s.notify(rustgis_data::error::ErrorCode::with_context(&e, format!("{label}: {}", t.label())), true);
            Ok(())
        };
        let fail_data = |s: &mut Session, e: &rustgis_data::DataError| -> Result<(), String> {
            if single {
                // The only one: its failure is the command's, carrying what the add left.
                return Err(with_left(super::data_error_message(e), &said));
            }
            s.notify(e.with_context(format!("{label}: {}", t.label())), true);
            Ok(())
        };
        let families = match families {
            Ok(f) => f,
            Err(e) => {
                fail_data(s, &e)?;
                continue;
            }
        };
        let mixed = families.len() > 1;
        // A table is empty when none of its families has rows, not when they failed.
        let (mut added, mut failed) = (false, false);
        for (family, src) in families {
            let src = match src {
                Ok(src) => src,
                Err(e) => {
                    failed = true;
                    fail_data(s, &e)?;
                    continue;
                }
            };
            let name = match ps(p, "name").map(str::trim).filter(|n| !n.is_empty() && single && !mixed) {
                Some(n) => n.to_string(),
                None if mixed => format!("{} ({})", t.display(), family.label()),
                None => t.display(),
            };
            if src.info().count == Some(0) {
                empty_losses.extend(retained_empty_losses(&src.info().notes, &name));
                continue;
            }
            let (database, table, family, crs) = (original.clone(), t.label(), Some(family), crs.map(str::to_string));
            let (pg, my, ms);
            let origin = match live {
                LiveDb::Postgis(_) => {
                    pg = rustgis_map::source::PostgisOrigin { database, table, family, crs };
                    Origin::Postgis(&pg)
                }
                LiveDb::Mysql(_) => {
                    my = rustgis_map::source::MysqlOrigin { database, table, family, crs };
                    Origin::Mysql(&my)
                }
                LiveDb::Sqlserver(_) => {
                    ms = rustgis_map::source::SqlServerOrigin { database, table, family, crs };
                    Origin::Sqlserver(&ms)
                }
            };
            let _pg_reservation = match origin {
                Origin::Postgis(pg) => Some(s.reserve_live_postgis(name.clone(), pg.clone(), None)),
                _ => None,
            };
            let mut q = json!({"name": name});
            if let Some(v) = p.get("stream") {
                q["stream"] = v.clone();
            }
            let r = match add_source_with(s, &q, origin, Some(src), None) {
                Ok(r) => r,
                Err(e) => {
                    failed = true;
                    fail(s, e)?;
                    continue;
                }
            };
            added = true;
            features = features.saturating_add(r["features"].as_u64().unwrap_or(0));
            streamed |= r["streamed"].as_bool().unwrap_or(false);
            let new_ids: Vec<u32> =
                r["layers"].as_array().into_iter().flatten().filter_map(Value::as_u64).filter_map(|i| u32::try_from(i).ok()).collect();
            if let LiveDb::Postgis(conn) = live {
                // Re-read server identity after rows have been materialized so a reconnect during
                // the read never leaves an earlier server's identity on the installed layer.
                let server_id = rustgis_data::source::postgis::server_identity(conn);
                for id in &new_ids {
                    if let Some(layer) = s.map_mut().layer_mut(*id) {
                        layer.postgis_server_id = server_id.clone();
                    }
                }
                s.sync_live_postgis();
            }
            ids.extend(new_ids);
        }
        if !added && !failed {
            empty += 1;
        }
    }
    if ids.is_empty() {
        let error = if empty > 0 && single {
            format!("{label}: the table is empty")
        } else if empty > 0 {
            format!("{label}: the tables with a geometry column are empty")
        } else {
            format!("{label}: none of its tables could be added")
        };
        let losses: Vec<String> = empty_losses.iter().map(|note| note.text.clone()).collect();
        return Err(with_left(with_left(error, &said), &losses));
    }
    for note in empty_losses {
        s.say(note);
    }
    if empty_before {
        s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
    }
    // Empty tables (common in a PostGIS database: its TIGER geocoder's) are left out quietly.
    if empty > 0 {
        s.notify(format!("{label}: {empty} empty tables were left out"), false);
    }
    for note in said {
        s.notify(format!("{label}: {note}"), false);
    }
    let mut out = json!({"layer": ids.first(), "layers": ids, "features": features, "streamed": streamed});
    if !skipped.is_empty() {
        s.notify(format!("{label}: added the first {MAX_TABLES} of {total} tables; add others by name with \"layer\" (info.databaseTables lists them)"), false);
        out["tables"] = json!(total);
        out["skippedCount"] = json!(skipped.len());
        out["skipped"] = json!(skipped.iter().take(MAX_SKIPPED_NAMED).collect::<Vec<_>>());
    }
    Ok(out)
}

/// Read-ahead key for a prepared `layer.addSql` result (#4846).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const ADD_SQL_AHEAD: &str = "layer.addSql";

/// Inputs extracted for a background `layer.addSql` read without mutating the session's global
/// password cache (#4846, #5201).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct SqlSpec {
    sql: String,
    database: Option<rustgis_data::source::duckdb::Database>,
    password: Option<String>,
    crs: Option<String>,
    name: String,
    stream: Option<bool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl SqlSpec {
    /// Whether this query explicitly declined streaming (`"stream": false`, #5201).
    pub(crate) fn declines_stream(&self) -> bool {
        self.stream == Some(false)
    }

    /// Copies the query identity fields needed to build a [`PreparedSql::refused`] after running
    /// `self`, without retaining any database password (#5201).
    pub(crate) fn for_refusal(&self) -> Self {
        Self {
            sql: self.sql.clone(),
            database: self.database.clone(),
            password: None,
            crs: self.crs.clone(),
            name: String::new(),
            stream: self.stream,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
type MaterializedDataset = rustgis_data::Result<(rustgis_data::Dataset, rustgis_data::ReadReport)>;

#[cfg(not(target_arch = "wasm32"))]
type PreparedSqlPart = (rustgis_data::source::Family, Option<MaterializedDataset>);

/// Prepared DuckDB query output carried from a read-ahead or script/task worker to `add_sql`,
/// checked against its SQL, normalized database label, CRS, and streaming choice so landing
/// refuses a mismatched query rather than running DuckDB or materializing rows on the window
/// thread (#4846, #5201).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PreparedSql {
    sql: String,
    database: Option<String>,
    crs: Option<String>,
    /// Prepared `"stream"` option (`Some(b(p, "stream"))`) checked at landing; `None` only in
    /// unit tests that inject a raw `Output` directly without preparing it through `run_sql_spec`.
    stream: Option<Option<bool>>,
    result: Result<rustgis_data::source::duckdb::Output, String>,
    /// Non-streamed parts materialized on the background worker in `bottom_first` order, moved
    /// into [`Converted::replayed_dataset`] at landing so row materialization stays off the
    /// window thread (`None` per entry when that part streams in place, #5201).
    materialized_parts: Vec<PreparedSqlPart>,
    /// Worker-created layers from copy-ahead recording:
    /// `(map_instance, layer_id, layer_instance, features, materialized_dataset_and_report)`.
    /// Both `features` and the materialized dataset share the worker's `Arc`-backed row storage
    /// (0x extra row copy), letting live script replay reuse the materialized dataset and its
    /// [`rustgis_data::ReadReport`] notices without re-reading GeoParquet on the window thread and
    /// preserving `Features::shares` for later copy-ahead steps (`analysis.route`, `gp.run`, etc.).
    /// Empty for direct/task/trailing SQL.
    created_layers: Vec<(u64, u32, u64, rustgis_data::Features, Option<(rustgis_data::Dataset, rustgis_data::ReadReport)>)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl PreparedSql {
    /// Whether this prepared query ended with an error.
    pub(crate) fn is_err(&self) -> bool {
        self.result.is_err()
    }

    /// A prepared step that failed or was refused (for example, when queued steps exceed the
    /// materialization memory budget, #5201).
    pub(crate) fn refused(spec: SqlSpec, err: String) -> Self {
        let full = spec.database.as_ref().map(|d| d.label());
        Self {
            sql: spec.sql,
            database: full,
            crs: spec.crs,
            stream: Some(spec.stream),
            result: Err(err),
            materialized_parts: Vec::new(),
            created_layers: Vec::new(),
        }
    }

    /// Estimated bytes held by this step's already-materialized non-streamed datasets (#5201).
    pub(crate) fn materialized_bytes(&self) -> usize {
        self.materialized_parts.iter().fold(0usize, |total, (_, read)| {
            let Some(Ok((ds, report))) = read else {
                return total;
            };
            let split_bytes = report.split.iter().fold(0usize, |n, extra| n.saturating_add(extra.features.held_bytes()));
            total.saturating_add(ds.features.held_bytes()).saturating_add(split_bytes)
        })
    }

    /// Drops any materialized datasets and removes fresh DuckDB output files written for this
    /// prepared step (used when a step is refused after running, #5201).
    pub(crate) fn discard(self) {
        let Self { result, materialized_parts, created_layers, .. } = self;
        drop(materialized_parts);
        drop(created_layers);
        if let Ok(out) = result {
            for part in &out.parts {
                let _ = std::fs::remove_file(&part.path);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn from_output_for_test(
        sql: &str,
        database: Option<&str>,
        crs: Option<&str>,
        out: rustgis_data::source::duckdb::Output,
    ) -> Self {
        Self {
            sql: sql.to_string(),
            database: database.map(str::to_string),
            crs: crs.map(str::to_string),
            stream: None,
            result: Ok(out),
            materialized_parts: Vec::new(),
            created_layers: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn materialized_count(&self) -> usize {
        self.materialized_parts.iter().filter(|(_, read)| matches!(read, Some(Ok(_)))).count()
    }

    #[cfg(test)]
    pub(crate) fn streamed_for_test(spec: SqlSpec, out: rustgis_data::source::duckdb::Output) -> Self {
        let full = spec.database.as_ref().map(|d| d.label());
        let materialized_parts = out.parts.iter().map(|part| (part.family, None)).collect();
        Self {
            sql: spec.sql,
            database: full,
            crs: spec.crs,
            stream: Some(spec.stream),
            result: Ok(out),
            materialized_parts,
            created_layers: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn materialized_allocation_key(&self, index: usize) -> Option<std::sync::Weak<rustgis_data::Table>> {
        self.materialized_parts.get(index).and_then(|(_, read)| read.as_ref()?.as_ref().ok().map(|(ds, _)| ds.features.allocation_key()))
    }
}

/// Builds the `add_source_read` parameter object for one converted part (`"name"` and `"stream"`),
/// shared between background SQL preparation and [`add_converted_inner`] so [`streams_source`]
/// makes the exact same streaming decision on the worker and at landing (#5201).
#[cfg(not(target_arch = "wasm32"))]
fn converted_part_params(part_name: &str, single_override: Option<&str>, stream: Option<&Value>) -> Value {
    let mut q = json!({"name": single_override.unwrap_or(part_name)});
    if let Some(v) = stream {
        q["stream"] = v.clone();
    }
    q
}

/// Materializes `src` when [`streams_source`] says it will be loaded whole rather than streamed
/// in place (explicit `"stream": false`, small result `<= STREAM_ABOVE`, or a local Engineering
/// CRS source). Returns `None` for streamed or refused sources (#5201).
#[cfg(not(target_arch = "wasm32"))]
fn materialize_if_not_streamed(src: &dyn rustgis_data::source::FeatureSource, q: &Value) -> Option<MaterializedDataset> {
    matches!(streams_source(src, q), Some((false, _))).then(|| rustgis_data::source::split::materialize(src))
}

/// Materializes every non-streamed GeoParquet part of `out` on the background worker using the
/// same [`ParquetSource::open_converted_path`], [`streams_source`], and
/// [`rustgis_data::source::split::materialize`] path that [`add_converted_inner`] uses at
/// landing (#5201). Sorts `out.parts` by [`bottom_first`] so part order matches [`duckdb_parts`].
///
/// Checks Cancel before each part and after the loop and propagates
/// [`rustgis_data::DataError::Cancelled`] immediately so a cancelled run drops all partially
/// materialized datasets. Non-cancel open and materialization errors are carried per-part so
/// [`add_converted_inner`] reports or skips them identically to synchronous execution without
/// re-opening or re-reading on the window thread; `None` is kept only for parts that opened
/// cleanly and will stream (or be refused as an unservable engineering source).
#[cfg(not(target_arch = "wasm32"))]
fn materialize_sql_parts(
    out: &mut rustgis_data::source::duckdb::Output,
    name: &str,
    database: Option<&rustgis_data::source::duckdb::Database>,
    stream: Option<bool>,
) -> Result<Vec<PreparedSqlPart>, String> {
    use rustgis_data::source::{duckdb::Database, parquet::ParquetSource};
    let original = match database {
        Some(Database::File(path)) => Some(path.as_path()),
        _ => None,
    };
    let mixed = out.parts.len() > 1;
    out.parts.sort_by_key(|p| bottom_first(p.family));
    let stream_val = stream.map(|s| json!(s));
    let mut materialized = Vec::with_capacity(out.parts.len());
    for part in &out.parts {
        rustgis_data::progress::check().map_err(|e| super::data_error_message(&e))?;
        let part_name = if mixed { format!("{name} ({})", part.family.label()) } else { name.to_string() };
        let q = converted_part_params(&part_name, None, stream_val.as_ref());
        let read = match ParquetSource::open_converted_path(&part.path, &part_name, original, None) {
            Ok(opened) => materialize_if_not_streamed(&opened, &q),
            Err(rustgis_data::DataError::Cancelled) => {
                return Err(super::data_error_message(&rustgis_data::DataError::Cancelled));
            }
            // Carry non-cancel open errors as this part's materialization error so landing reports
            // or skips them per existing single-/multi-part rules without falling back to opening
            // or materializing on the window thread.
            Err(e) => Some(Err(e)),
        };
        if matches!(read, Some(Err(rustgis_data::DataError::Cancelled))) {
            return Err(super::data_error_message(&rustgis_data::DataError::Cancelled));
        }
        materialized.push((part.family, read));
    }
    rustgis_data::progress::check().map_err(|e| super::data_error_message(&e))?;
    Ok(materialized)
}

/// Finalizes a background `layer.addSql` result after DuckDB has written `out`, materializing
/// non-streamed parts off the window thread while checking Cancel and removing fresh DuckDB
/// output files on error (#5201).
#[cfg(not(target_arch = "wasm32"))]
fn finish_sql_spec(spec: SqlSpec, mut out: rustgis_data::source::duckdb::Output) -> PreparedSql {
    let SqlSpec { sql, database, crs, name, stream, .. } = spec;
    let full = database.as_ref().map(|d| d.label());
    let mut materialized_parts = Vec::new();
    let result = match materialize_sql_parts(&mut out, &name, database.as_ref(), stream) {
        Ok(parts) => {
            materialized_parts = parts;
            Ok(out)
        }
        Err(e) => {
            for part in &out.parts {
                let _ = std::fs::remove_file(&part.path);
            }
            Err(e)
        }
    };
    PreparedSql { sql, database: full, crs, stream: Some(stream), result, materialized_parts, created_layers: Vec::new() }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn finish_sql_spec_for_test(spec: SqlSpec, out: rustgis_data::source::duckdb::Output) -> PreparedSql {
    finish_sql_spec(spec, out)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn materialize_sql_source_for_test(
    src: &dyn rustgis_data::source::FeatureSource,
    stream: Option<bool>,
) -> Option<MaterializedDataset> {
    let stream_val = stream.map(|s| json!(s));
    let q = converted_part_params(&src.info().name, None, stream_val.as_ref());
    materialize_if_not_streamed(src, &q)
}

/// Extracts `layer.addSql`'s DuckDB inputs without touching the session's global password cache.
/// Returns `None` for SQL pane results (`"ran"`), missing `"sql"`, or live-only database engines
/// so `add_sql` handles those inline (#4846, #5201).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sql_spec_from_params(p: &Value) -> Option<SqlSpec> {
    if p.get("ran").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let sql = ps(p, "sql")?.to_string();
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Query").to_string();
    let stream = b(p, "stream");
    let (database, password) = parse_sql_database(p).ok()?;
    Some(SqlSpec { sql, database, password, crs, name, stream })
}

/// Runs `query` with an optional PostgreSQL password: inside a worker-local password scope
/// (`with_local_passwords`), remembers the password in that worker-local scope so later ordered
/// SQL steps inherit it without mutating global session state; outside one, isolates it to this
/// single query (#4846).
#[cfg(not(target_arch = "wasm32"))]
fn run_duckdb_with_password(
    query: &rustgis_data::source::duckdb::Query<'_>,
    password: Option<&str>,
) -> rustgis_data::Result<rustgis_data::source::duckdb::Output> {
    use rustgis_data::source::duckdb;
    match (query.database, password) {
        (Some(duckdb::Database::Postgres(dsn)), Some(pw)) if duckdb::has_local_passwords() => {
            duckdb::remember_password(dsn, pw);
            duckdb::run(query)
        }
        (Some(duckdb::Database::Postgres(dsn)), Some(pw)) => duckdb::with_given_password(dsn, pw, || duckdb::run(query)),
        _ => duckdb::run(query),
    }
}

/// Runs `spec` through DuckDB off the window thread and materializes any non-streamed GeoParquet
/// parts so landing moves them in via `replayed_dataset` without reading rows on the window thread.
/// Checks Cancel before and after the query and while materializing each part (`external::run`
/// also kills the DuckDB child process on Cancel every 50 ms, #4846, #5201).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn run_sql_spec(spec: SqlSpec) -> PreparedSql {
    use rustgis_data::source::duckdb;
    let run = (|| -> Result<duckdb::Output, String> {
        rustgis_data::progress::check().map_err(|e| super::data_error_message(&e))?;
        let query = duckdb::Query { sql: &spec.sql, database: spec.database.as_ref(), crs: spec.crs.as_deref() };
        run_duckdb_with_password(&query, spec.password.as_deref()).map_err(|e| super::data_error_message(&e))
    })();
    match run {
        Ok(out) => finish_sql_spec(spec, out),
        Err(e) => PreparedSql::refused(spec, e),
    }
}

/// Prepares `layer.addSql`'s DuckDB query on a background worker with indeterminate progress and
/// Cancel, holding any materialized non-streamed parts (1.0x) until landing moves them into the
/// layer or discards them; SQL pane results (`"ran"`) stay on the existing inline path (#4846,
/// #5201).
#[cfg(not(target_arch = "wasm32"))]
fn prepare_add_sql(_s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let Some(spec) = sql_spec_from_params(p) else {
        return Ok(super::reads::Preparation::default());
    };
    let work = super::reads::ahead("Add Data From SQL", ADD_SQL_AHEAD.into(), move || {
        rustgis_data::progress::begin(0);
        rustgis_data::source::duckdb::with_local_passwords(|| run_sql_spec(spec))
    });
    Ok(Some(work).into())
}

#[cfg(target_arch = "wasm32")]
fn prepare_add_sql(s: &mut Session, p: &Value, c: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    super::reads::no_read(s, p, c)
}

/// Runs a DuckDB query and adds its result as a layer (a layer per geometry type it mixes).
///
/// On the desktop, direct calls, tasks, and scripts prepare the DuckDB query off the window thread
/// via [`prepare_add_sql`], `prepare_task`, or `script_ahead`, and landing refuses any prepared
/// result whose SQL, database, or CRS changed rather than re-running DuckDB on the window thread.
/// The inline `duckdb::run` path below serves direct synchronous callers (CLI, Python, tests),
/// copy-ahead recording on a worker thread, and task or script steps after a file-writing command
/// whose output file must exist before the query runs (#4846).
fn add_sql(s: &mut Session, p: &Value) -> CmdResult {
    let sql = s_req(p, "sql")?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, sql);
        Err("SQL queries run through DuckDB in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        use rustgis_data::source::duckdb;
        let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
        // A result the app ran off the frame (the SQL pane), taken only for the query and database
        // it came from (the layer saves them); or a read-ahead/script worker result for the same
        // SQL+database; or the query run now (#4846).
        if p.get("ran").is_some_and(|v| !v.is_null()) && !s.policy_user() {
            return Err("internal query results are reserved for the app".into());
        }
        let recording = matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_)));
        let (database, given_password) = if recording {
            // While recording on a script worker copy, avoid mutating global password state
            // before the live script lands (#4846).
            parse_sql_database(p)?
        } else {
            (sql_database_param(p)?, None)
        };
        let full = database.as_ref().map(|d| d.label());
        let ran = p.get("ran").and_then(Value::as_u64);
        let mut prepared_parts: Vec<PreparedSqlPart> = Vec::new();
        let mut worker_created: Vec<(u64, u32, u64, rustgis_data::Features, Option<(rustgis_data::Dataset, rustgis_data::ReadReport)>)> =
            Vec::new();
        let out = match ran {
            Some(id) => {
                let (_, ran_sql, ran_db, out) =
                    s.sql_results.iter().find(|(r, ..)| *r == id).ok_or("that query result is no longer kept: run the query again")?;
                if ran_sql != sql || *ran_db != full {
                    return Err("that query result came from another query or database: run the query again".into());
                }
                out.clone()
            }
            None => {
                let ahead = match super::reads::take::<PreparedSql>(s, ADD_SQL_AHEAD) {
                    Some(ready) => Some(ready),
                    None => super::gp::take_read::<PreparedSql>(s, "layer.addSql", p)?,
                };
                match ahead {
                    Some(ready) => {
                        if ready.sql != sql
                            || ready.database != full
                            || ready.crs.as_deref() != crs
                            || ready.stream.is_some_and(|prepared_stream| prepared_stream != b(p, "stream"))
                        {
                            return Err("the SQL query changed since it was prepared: run it again".into());
                        }
                        prepared_parts = ready.materialized_parts;
                        worker_created = ready.created_layers;
                        ready.result?
                    }
                    None => {
                        let run = || -> Result<duckdb::Output, String> {
                            if recording {
                                rustgis_data::progress::check().map_err(|e| super::data_error_message(&e))?;
                            }
                            let query = duckdb::Query { sql, database: database.as_ref(), crs };
                            let out =
                                run_duckdb_with_password(&query, given_password.as_deref()).map_err(|e| super::data_error_message(&e))?;
                            if recording {
                                rustgis_data::progress::check().map_err(|e| super::data_error_message(&e))?;
                            }
                            Ok(out)
                        };
                        match run() {
                            Ok(out) => out,
                            Err(err) => {
                                if recording {
                                    super::gp::record_read(
                                        s,
                                        "layer.addSql",
                                        p,
                                        PreparedSql {
                                            sql: sql.to_string(),
                                            database: full.clone(),
                                            crs: crs.map(str::to_string),
                                            stream: Some(b(p, "stream")),
                                            result: Err(err.clone()),
                                            materialized_parts: Vec::new(),
                                            created_layers: Vec::new(),
                                        },
                                    );
                                }
                                return Err(err);
                            }
                        }
                    }
                }
            }
        };
        let recorded_out = (recording && ran.is_none()).then(|| out.clone());
        let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Query");
        let origin = |family| rustgis_map::source::DuckdbOrigin {
            sql: Some(sql.to_string()),
            database: full.clone(),
            table: None,
            crs: crs.map(str::to_string),
            family,
        };
        let mut parts = duckdb_parts(s, name, out, origin);
        if !worker_created.is_empty() && parts.len() == worker_created.len() {
            for (part, (_, _, _, _, replayed_ds)) in parts.iter_mut().zip(&mut worker_created) {
                part.replayed_dataset = replayed_ds.take().map(Ok);
            }
        } else if !prepared_parts.is_empty()
            && parts.len() == prepared_parts.len()
            && parts
                .iter()
                .zip(&prepared_parts)
                .all(|(part, (family, _))| matches!(&part.origin, ConvertedOrigin::Duckdb(d) if d.family == *family))
        {
            for (part, (_, replayed)) in parts.iter_mut().zip(prepared_parts) {
                part.replayed_dataset = replayed;
            }
        }
        // The name given names the layer, or the layers by geometry type.
        let mut q = p.clone();
        if let Some(o) = q.as_object_mut() {
            o.remove("name");
        }
        let mut recorded_reports: Vec<(String, Option<rustgis_data::ReadReport>)> = Vec::new();
        let added = add_converted_inner(
            s,
            &q,
            "the query",
            full.as_deref().unwrap_or("DuckDB query"),
            parts,
            recorded_out.is_some().then_some(&mut recorded_reports),
        )?;
        // A "may": DuckDB doesn't say what its KML reader left out, so this isn't a counted loss.
        if duckdb::reads_kml(sql) {
            s.notify_text(
                crate::notice_text::NoticeText::format(
                    "{name}: ST_Read may give only a KML or KMZ file's name and description, without its ExtendedData fields",
                    [("name", name.to_string().into())],
                ),
                false,
            );
        }
        let landed_map = s.map().instance_id();
        let live_ids: Vec<u32> =
            added["layers"].as_array().into_iter().flatten().filter_map(Value::as_u64).filter_map(|i| u32::try_from(i).ok()).collect();
        if worker_created.len() == live_ids.len() {
            for ((worker_map, worker_id, worker_instance, worker_features, _), live_id) in worker_created.into_iter().zip(&live_ids) {
                if let Some(layer) = s.map_mut().layer_mut(*live_id) {
                    if layer.dataset.features.len() == worker_features.len() {
                        layer.dataset.features = worker_features;
                    }
                    let live_instance = layer.instance_id();
                    super::gp::bind_replayed_map(s, worker_map, landed_map);
                    super::gp::bind_replayed_layer(s, worker_map, worker_id, worker_instance, *live_id, live_instance);
                }
            }
        }
        if let Some(out) = recorded_out {
            let mut reports = recorded_reports.into_iter();
            let live_layers: Vec<(u64, u32, u64, rustgis_data::Features, Option<(rustgis_data::Dataset, rustgis_data::ReadReport)>)> =
                live_ids
                    .iter()
                    .filter_map(|&id| {
                        let (read_name, report) = reports.next().unzip();
                        s.map().layer(id).map(|l| {
                            let ds = (!l.is_streamed()).then(|| {
                                let mut dataset = l.dataset.clone();
                                if let Some(read_name) = read_name {
                                    dataset.name = read_name;
                                }
                                (dataset, report.flatten().unwrap_or_default())
                            });
                            (landed_map, id, l.instance_id(), l.dataset.features.clone(), ds)
                        })
                    })
                    .collect();
            let created: Vec<(u64, u32, u64)> = live_layers.iter().map(|&(m, lid, inst, _, _)| (m, lid, inst)).collect();
            super::gp::record_read_with_layers(
                s,
                "layer.addSql",
                p,
                PreparedSql {
                    sql: sql.to_string(),
                    database: full,
                    crs: crs.map(str::to_string),
                    stream: Some(b(p, "stream")),
                    result: Ok(out),
                    materialized_parts: Vec::new(),
                    created_layers: live_layers,
                },
                created,
            );
        }
        // The result is used: forgotten once its layers are in (kept if adding failed).
        if let Some(id) = ran {
            s.sql_results.retain(|(r, ..)| *r != id);
        }
        Ok(added)
    }
}

/// The layers of a DuckDB result: named `name`, or `name (points)` and so on when it mixes
/// geometry types, then bottom first ([`bottom_first`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn duckdb_parts(
    s: &mut Session,
    name: &str,
    mut out: rustgis_data::source::duckdb::Output,
    origin: impl Fn(rustgis_data::source::Family) -> rustgis_map::source::DuckdbOrigin,
) -> Vec<Converted> {
    if out.skipped > 0 {
        // A row is a layer's feature: one without geometry isn't added, and its values go with it.
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("{name}: {} rows without a geometry were left out", out.skipped),
        ));
    }
    // Z and M values are dropped as DuckDB writes the result: one notice for all its parts.
    let zm = out.parts.iter().fold(0u64, |n, p| n.saturating_add(p.zm_dropped));
    if zm > 0 {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedZm, format!("{name}: {}", rustgis_data::zm_note(Some(zm))).into());
    }
    let mixed = out.parts.len() > 1;
    out.parts.sort_by_key(|p| bottom_first(p.family));
    out.parts
        .into_iter()
        .map(|part| Converted {
            path: part.path,
            name: if mixed { format!("{name} ({})", part.family.label()) } else { name.to_string() },
            // A geometry that says no coordinate system is usually longitude/latitude: only
            // coordinates past it are pointed out (in add_converted).
            unprojected: false,
            in_lonlat: false,
            zm_dropped: part.zm_dropped > 0,
            origin: ConvertedOrigin::Duckdb(origin(part.family)),
            replayed_dataset: None,
        })
        .collect()
}

/// A layer another program (GDAL, DuckDB) converted into the cache.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Converted {
    path: std::path::PathBuf,
    name: String,
    /// Its coordinates are the source's own, in a coordinate system it doesn't say.
    unprojected: bool,
    /// Its coordinate system is one RustGIS can't read, so it was converted to longitude/latitude.
    in_lonlat: bool,
    /// The conversion dropped Z or M values (said as it ran), kept with the layer so an export
    /// says so too.
    zm_dropped: bool,
    origin: ConvertedOrigin,
    /// Pre-materialized dataset (or its non-cancel materialization error) and
    /// [`rustgis_data::ReadReport`] notices from background SQL preparation or script copy-ahead
    /// recording, moved into landing so rows are neither re-read on the window thread nor cloned,
    /// while preserving all notices (#4846, #5201).
    replayed_dataset: Option<MaterializedDataset>,
}

#[cfg(not(target_arch = "wasm32"))]
enum ConvertedOrigin {
    Gdal(rustgis_map::source::GdalOrigin),
    Duckdb(rustgis_map::source::DuckdbOrigin),
}

/// Adds converted layers like the files they are (streamed when large), remembering where they came
/// from so a project can convert them again. `label` names the source in messages, `original` is
/// the layers' source.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_converted(s: &mut Session, p: &Value, label: &str, original: &str, converted: Vec<Converted>) -> CmdResult {
    add_converted_inner(s, p, label, original, converted, None)
}

#[cfg(not(target_arch = "wasm32"))]
fn add_converted_inner(
    s: &mut Session,
    p: &Value,
    label: &str,
    original: &str,
    converted: Vec<Converted>,
    mut recorded_reports: Option<&mut Vec<(String, Option<rustgis_data::ReadReport>)>>,
) -> CmdResult {
    let empty_before = super::map_is_empty(s);
    let parts = converted.len();
    let single = parts == 1;
    let (mut ids, mut features, mut streamed) = (Vec::new(), 0u64, false);
    let mut converted_lonlat: Vec<String> = Vec::new();
    let source_layer = |o: &ConvertedOrigin| match o {
        ConvertedOrigin::Gdal(g) => g.layer.clone(),
        ConvertedOrigin::Duckdb(d) => d.table.clone().unwrap_or_default(),
    };
    for c in converted {
        let q = converted_part_params(&c.name, ps(p, "name").filter(|_| single), p.get("stream"));
        let file = c.path.display().to_string();
        let mut part_report: Option<rustgis_data::ReadReport> = None;
        // One layer that can't be added doesn't stop the others.
        let added = match &c.origin {
            ConvertedOrigin::Gdal(_) => {
                rustgis_data::source::fgb::FgbSource::open_converted_path(&c.path, &c.name, Path::new(original), None)
                    .map_err(|e| e.with_context(original))
                    .and_then(|opened| add_source_with(s, &q, Origin::Path(&file), Some(Box::new(opened)), None))
            }
            ConvertedOrigin::Duckdb(d) => {
                use rustgis_data::source::{duckdb::Database, parquet::ParquetSource};
                match c.replayed_dataset {
                    Some(Err(e)) => Err(e.with_context(&file)),
                    replayed => {
                        let database = d.database.as_deref().map(Database::parse);
                        let original = match &database {
                            Some(Database::File(path)) => Some(path.as_path()),
                            _ => None,
                        };
                        ParquetSource::open_converted_path(&c.path, &c.name, original, None).map_err(|e| e.with_context(&file)).and_then(
                            |opened| {
                                let whole = match replayed {
                                    Some(replayed) => Some(replayed),
                                    None if recorded_reports.is_some() => {
                                        materialize_if_not_streamed(&opened, &q).inspect(|materialized| {
                                            if let Ok((_, r)) = materialized {
                                                let mut kept = r.clone();
                                                kept.split.clear();
                                                part_report = Some(kept);
                                            }
                                        })
                                    }
                                    None => None,
                                };
                                add_source_read(s, &q, Origin::Path(&file), Some(Box::new(opened)), whole, None)
                            },
                        )
                    }
                }
            }
        };
        let r = match added {
            Ok(r) => r,
            Err(e) if !single => {
                s.notify(rustgis_data::error::ErrorCode::with_context(&e, &c.name), true);
                continue;
            }
            Err(e) => return Err(e),
        };
        features = features.saturating_add(r["features"].as_u64().unwrap_or(0));
        streamed |= r["streamed"].as_bool().unwrap_or(false);
        for id in r["layers"].as_array().into_iter().flatten().filter_map(Value::as_u64).filter_map(|i| u32::try_from(i).ok()) {
            if let Some(reports) = recorded_reports.as_deref_mut() {
                reports.push((c.name.clone(), part_report.clone()));
            }
            if let Some(l) = s.map_mut().layer_mut(id) {
                l.dataset.source = Some(original.to_string());
                l.dataset.zm_dropped |= c.zm_dropped;
                if let Some(src) = &mut l.source {
                    match &c.origin {
                        ConvertedOrigin::Gdal(g) => src.gdal = Some(g.clone()),
                        ConvertedOrigin::Duckdb(d) => src.duckdb = Some(d.clone()),
                    }
                }
            }
            // The source couldn't be reprojected, or its coordinates go past longitude/latitude:
            // its coordinate system is unknown.
            let e = s.map().layer(id).map(|l| l.extent()).unwrap_or_default();
            let outside = !e.is_empty() && (e.min_x < -181.0 || e.max_x > 181.0 || e.min_y < -91.0 || e.max_y > 91.0);
            // Said once for the file below, naming each source layer once, not each part of it.
            if c.in_lonlat {
                let layer = source_layer(&c.origin);
                if !converted_lonlat.contains(&layer) {
                    converted_lonlat.push(layer);
                }
            }
            if outside || (c.unprojected && matches!(c.origin, ConvertedOrigin::Gdal(_))) {
                s.notify(
                    format!("{}: the data doesn't say its coordinate system; add it again with \"crs\" (such as EPSG:2263)", c.name),
                    true,
                );
            }
            ids.push(id);
        }
    }
    if !converted_lonlat.is_empty() {
        let names: Vec<&str> = converted_lonlat.iter().map(String::as_str).collect();
        s.notify(rustgis_data::source::gdal::in_lonlat_notes(&names), false);
    }
    if empty_before {
        s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
    }
    if ids.is_empty() {
        return Err(format!("{label}: none of its layers could be added"));
    }
    if !single && let Some(name) = ps(p, "name") {
        s.notify_text(
            crate::notice_text::NoticeText::format(
                "Name '{name}' was not used: {parts} converted layer parts keep their generated names",
                [("name", crate::project::short_name(name).into()), ("parts", parts.to_string().into())],
            ),
            false,
        );
    }
    Ok(json!({"layer": ids.first(), "layers": ids, "features": features, "streamed": streamed}))
}

/// A name cut to [`MAX_LAYER_NAME`] characters, its last one an ellipsis, and whether it was cut
/// (as a PDF's group name is; `layer.rename` refuses a longer one instead, #1817).
fn cut_name(name: &str) -> (String, bool) {
    if name.chars().count() <= MAX_LAYER_NAME {
        return (name.to_string(), false);
    }
    (format!("{}\u{2026}", name.chars().take(MAX_LAYER_NAME - 1).collect::<String>()), true)
}

fn unique_name(s: &Session, base: &str) -> String {
    let mut name = base.to_string();
    let mut i = 1;
    while s.map().layer_by_name(&name).is_some() {
        i += 1;
        name = format!("{base} ({i})");
    }
    name
}

/// The active (or named) layer is streamed.
fn need_streamed(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if l.is_streamed() => None,
        Some(_) => Some("this layer's features are already in memory"),
        None => Some(super::NO_ACTIVE_LAYER),
    }
}

/// Reinterprets the layer's native coordinates in a replacement CRS. Validate the complete
/// replacement before mutating the layer; undo then restores geometry, metadata and caches.
fn define_projection(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let crs = super::parse_crs(s, s_req(p, "crs")?)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if l.is_raster() || l.is_streamed() {
        return Err(
            "Define Projection needs a vector layer loaded into memory; import a Shapefile with a crs override for a streamed layer".into(),
        );
    }
    let ds = rustgis_data::io::define_projection(&l.dataset, crs).map_err(|e| e.to_string())?;
    // Across the line between a local engineering drawing and the globe (#1971), the layer alone
    // on its map takes the map with it; among others it would share the map with the other kind.
    let engineering = ds.coord_crs() == rustgis_data::raster::Crs::Engineering;
    let m = s.map();
    let crossing =
        ds.geometry_type != rustgis_data::GeometryType::None && engineering != (m.projection == rustgis_map::Projection::Engineering);
    if crossing {
        // The map's other layers with a place are of the kind the map shows, and tiles that are
        // data have a place on the globe.
        if m.layers.iter().any(|o| o.id != id && super::navigate::placed_system(o).is_some()) || (engineering && super::holds_tile_data(m))
        {
            let now =
                if engineering { "a local engineering drawing, with no place on the globe" } else { "a layer with a place on the globe" };
            return Err(format!(
                "Define Projection: {} would be {now}, and map '{}' shows layers of the other kind: copy it to a map of its own first",
                l.name, m.name
            ));
        }
        let n = super::navigate::ready_map(s.map_mut(), engineering);
        let map = s.map().name.clone();
        super::navigate::say_tiles_removed(s, &map, n);
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.dataset = ds;
    l.touch_geometry();
    Ok(json!({"layer": id, "crs": crs.label()}))
}

/// Loads a streamed layer's features into memory, so it can be edited like any other layer.
fn load_all(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let (mut ds, unread) = super::whole::take_or_read(s, id)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    // Named as the layer is now: it may have been renamed while the read ran.
    ds.name = l.dataset.name.clone();
    ds.dbf_encoding = l.source.as_ref().and_then(|source| source.dbf_encoding.clone());
    let n = ds.features.len();
    unread.say(s);
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.dataset = ds;
    l.dataset.windowed = false;
    l.source = None;
    l.selection.clear();
    l.touch_geometry();
    Ok(json!({"layer": id, "features": n}))
}

/// Load All's read of the streamed layer `p` names, made before it runs ([`super::reads`]), on a
/// copy of the layer.
pub(crate) fn load_all_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    super::whole::ahead(s, p, "Load All Features")
}

/// Adds a layer file: a layer with its data, symbology and labels.
fn add_layer_file(s: &mut Session, path: &str) -> CmdResult {
    let bytes = crate::project::read_file(Path::new(path), 512 << 20)?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{path} isn't a RustGIS layer file"))?;
    add_layer_text(s, &text)
}

/// Adds a layer from a layer file's JSON, read from the user's own disk or given by the user.
pub(crate) fn add_layer_text(s: &mut Session, text: &str) -> CmdResult {
    let reach = s.file_reach(&Value::Null);
    add_layer_text_within(s, text, reach)
}

/// [`add_layer_text`] for a layer file whose addresses reach no wider than `reach`
/// ([`Session::file_reach`]).
pub(crate) fn add_layer_text_within(s: &mut Session, text: &str, reach: crate::render::rustgis_tiles::address::Reach) -> CmdResult {
    let names_columns = crate::project::requires(text, "layer file", crate::project::PARQUET_GEOMETRY_COLUMN)?;
    if super::group_file::holds_group(text) {
        return super::group_file::add_within(s, text, reach, &Value::Null);
    }
    let mut layer: rustgis_map::Layer =
        crate::project::parsed(text, "layer file")?.map_err(|e| format!("not a RustGIS layer file: {e}"))?;
    if layer.dataset.source.as_deref().is_some_and(|source| source.starts_with("geolibre-pending:")) {
        return Err("a layer file cannot contain runtime GeoLibre download reservations".into());
    }
    if !names_columns {
        crate::project::clear_legacy_parquet_tables([&mut layer]);
    }
    for notice in crate::project::label_losses::layer_notices(text, &layer, true, false) {
        s.say_read(notice);
    }
    for (code, text) in crate::project::label_losses::effect_notices(std::iter::once(&layer)) {
        s.notify_loss(code, text);
    }
    for notice in crate::project::picture_notices([&layer], []) {
        s.notify_text(notice, false);
    }
    // A binding in a file is no authority to use a login here.
    crate::s3_connections::clear_bindings(layer.addresses_mut());
    crate::project::clear_login_bindings(layer.addresses_mut());
    // Before anything it names is read (the repair below reads it).
    let named = crate::received::hold(layer.addresses_mut(), reach);
    named.say(s, &format!("the layer file '{}'", layer.name));
    // A local engineering drawing and a layer with a place on the globe never share a map (#1971);
    // on a map made for it, it is framed.
    let moved = super::navigate::placed_system(&layer).is_some_and(|system| super::navigate::map_for_system(s, system, &layer.name));
    // A fresh id and a unique name in this map; the rest goes through project repair.
    let base = layer.name.clone();
    let mut i = 1;
    while s.map().layer_by_name(&layer.name).is_some() {
        i += 1;
        layer.name = format!("{base} ({i})");
    }
    // Named as it is added.
    for (code, text) in crate::style_read_notices([&layer], []) {
        s.notify_loss(code, text);
    }
    if let Some((code, text)) = crate::vertical_unread_notice([(layer.name.as_str(), &layer.dataset)]) {
        s.notify_loss(code, text);
    }
    if let Some((code, text)) = crate::attention::exclusions::read_notices([&layer]) {
        s.notify_loss(code, text);
    }
    layer.clear_read_counts();
    super::effects::unmask_tone(s, &layer.name, &mut layer.tone);
    let id = s.map_mut().add_layer(layer);
    settle_added(s, &[id])?;
    s.active_layer = Some(id);
    if moved {
        s.zoom_to_layers(&[id], rustgis_map::ExtentOf::All);
    }
    Ok(json!({"layer": id}))
}

/// Settles layers `ids` just added to the map in view from a layer file: the project repaired
/// around them, the databases they read resolved, and what reading their rasters left out said.
pub(crate) fn settle_added(s: &mut Session, ids: &[u32]) -> Result<(), String> {
    super::connections::clear_active();
    for notice in s.project.normalize_text() {
        s.say_read(notice);
    }
    super::connections::restore_active(s);
    s.wait_in_place_reads()?;
    // A raster's system is known only once it is read: a local engineering drawing and a layer
    // with a place on the globe never share a map (#1971). Refused, the add is rolled back.
    if let Some(why) = super::navigate::kinds_mixed(s.map()) {
        return Err(format!("{why}: add the layer file to a map of its own (New Map) first"));
    }
    // A raster drawing is known as one only once read: the map, holding layers of its kind alone,
    // becomes the drawing's, as an empty map does for a drawing added (`map_for_system`).
    let m = s.map();
    if super::navigate::projection_refused(m, &m.projection).is_some() {
        let engineering = m.projection != rustgis_map::Projection::Engineering;
        let map = m.name.clone();
        let n = super::navigate::ready_map(s.map_mut(), engineering);
        if !engineering {
            s.map_mut().basemap = s.new_map_basemap.unwrap_or(rustgis_map::Basemap::Paper);
        }
        super::navigate::say_tiles_removed(s, &map, n);
        s.notify(
            if engineering {
                format!("Map '{map}' shows the layer file's local engineering drawing: no basemap, coordinates in metres")
            } else {
                format!("Map '{map}' shows the layer file's layers with a place on the globe in Web Mercator")
            },
            false,
        );
        s.zoom_to_layers(ids, rustgis_map::ExtentOf::All);
    }
    super::project::settle_saved_conversions(s);
    let active = s.project.active_map;
    super::raster::say_relief_out_of_range(s, active..active + 1, |l| ids.contains(&l.id));
    // Only the databases the added layers read can change here.
    let m = s.map();
    let keys: Vec<_> = ids.iter().filter_map(|id| m.layer(*id)?.source.as_ref()).flat_map(super::connections::layer_keys).collect();
    super::connections::resolve_keys(s, &keys);
    crate::s3_connections::resolve_project_s3(s);
    super::connections::note_waiting(s);
    // What reading their rasters left out is said, as for a raster added (one still read in the
    // background isn't here yet).
    let m = s.map();
    let lost: Vec<rustgis_data::loss::Note> = ids
        .iter()
        .filter_map(|id| m.layer(*id))
        .filter_map(|l| Some((&l.name, l.raster.as_ref()?.preview_ok("listing held raster metadata")?)))
        .flat_map(|(name, d)| d.lost.iter().map(|l| l.clone().prefixed(name)))
        .collect();
    for l in lost {
        s.say(l);
    }
    Ok(())
}

/// The most polylines added at once.
const MAX_POLYLINES: usize = 10_000;

/// Adds encoded polylines (routes from Google, OSRM or Valhalla) as a line layer.
fn add_encoded_polyline(s: &mut Session, p: &Value) -> CmdResult {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value as V};
    let texts: Vec<&str> = match p.get("polyline") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).take(MAX_POLYLINES + 1).collect(),
        _ => return Err("polyline is required (text, or a list of texts)".into()),
    };
    if texts.len() > MAX_POLYLINES {
        return Err(format!("at most {MAX_POLYLINES} polylines at once"));
    }
    let precision = match f(p, "precision") {
        Some(v) if v.fract() == 0.0 && (1.0..=10.0).contains(&v) => v as u32,
        Some(v) => return Err(format!("precision {v}: give a whole number from 1 to 10 (5 for Google and OSRM, 6 for Valhalla)")),
        None => 5,
    };
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Polyline");
    let mut ds =
        Dataset::new(name, GeometryType::Polyline, vec![Field::new("index", FieldType::Integer), Field::new("points", FieldType::Integer)]);
    for (i, t) in texts.iter().enumerate() {
        let pts = rustgis_data::interop::decode_polyline(t, precision).map_err(|e| format!("polyline {}: {e}", i + 1))?;
        if pts.len() < 2 {
            return Err(format!("polyline {}: a line needs at least two points", i + 1));
        }
        let n = pts.len() as i64;
        ds.push_next(Some(Geometry::Line(vec![pts])), vec![V::Int(i as i64 + 1), V::Int(n)]);
    }
    add_read(s, p, (ds, rustgis_data::ReadReport::default()), None)
}

/// Adds a sheet of a spreadsheet (`"layer"` names it; the first by default), read like delimited
/// text with the same options.
pub(crate) fn add_sheet(s: &mut Session, p: &Value, file_name: &str, bytes: &[u8], zoom: Option<bool>) -> CmdResult {
    let read = read_sheet(p, file_name, bytes)?;
    add_read(s, p, read, zoom)
}

fn read_sheet(p: &Value, file_name: &str, bytes: &[u8]) -> Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String> {
    let stem = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("sheet");
    let opts = csv_options(p)?.unwrap_or_default();
    let sheet = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty());
    let (dataset, mut report) = rustgis_data::sheets::read(bytes, stem, sheet, &opts).map_err(|e| format!("{file_name}: {e}"))?;
    if let (Some(text), Some(crs)) = (ps(p, "crs"), opts.crs)
        && let Some(note) = rustgis_data::raster::wkt::typed_crs_note(text, crs)
    {
        report.messages.push(note.prefixed("crs"));
    }
    Ok((dataset, report))
}

/// The `x`, `y`, `wkt`, `crs` and `delimiter` parameters for a delimited text file, when any is
/// given.
pub(crate) fn csv_options(p: &Value) -> Result<Option<rustgis_data::io::CsvOptions>, String> {
    let text = |k: &str| ps(p, k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let (x, y, wkt, crs, delimiter) = (text("x"), text("y"), text("wkt"), text("crs"), ps(p, "delimiter").filter(|d| !d.is_empty()));
    if x.is_none() && y.is_none() && wkt.is_none() && crs.is_none() && delimiter.is_none() {
        return Ok(None);
    }
    let crs = crs.map(|c| rustgis_data::raster::Crs::parse_coded(&c)).transpose()?;
    let delimiter = parse_delimiter(delimiter)?;
    Ok(Some(rustgis_data::io::CsvOptions { x, y, wkt, crs, delimiter, ..Default::default() }))
}

/// What a zip's delimited and workbook members are read with: the `x`, `y`, `wkt` and `delimiter`
/// given (as [`csv_options`]), and the coordinate system `crs`.
fn zip_options(p: &Value, crs: Option<rustgis_data::raster::Crs>) -> Result<rustgis_data::io::CsvOptions, String> {
    Ok(rustgis_data::io::CsvOptions { crs, ..csv_options(p)?.unwrap_or_default() })
}

/// A `delimiter` parameter: one character, or `\t`/`tab`; blank (a form field left empty) is none
/// given, the delimiter found from the file.
fn parse_delimiter(d: Option<&str>) -> Result<Option<u8>, String> {
    match d {
        None | Some("") => Ok(None),
        Some("\\t" | "tab" | "\t") => Ok(Some(b'\t')),
        Some(d) if d.len() == 1 && d.is_ascii() && !d.starts_with(['"', '\n', '\r']) => Ok(d.bytes().next()),
        Some(d) => Err(format!("delimiter '{d}': give one character, such as ; or \\t")),
    }
}

fn file_columns(_s: &mut Session, p: &Value) -> CmdResult {
    columns_in_file(s_req(p, "path")?, p)
}

/// `info.fileColumns` for the file at `path` (the desktop app's Add Delimited Text).
pub fn columns_in_file(path: &str, p: &Value) -> CmdResult {
    use std::io::Read;
    let metadata = std::fs::metadata(path).map_err(|error| file_io_error(path, error))?;
    if !metadata.is_file() {
        return Err(format!("{path}: not a regular file"));
    }
    // Add Data's limits: a spreadsheet is read whole, delimited text within the text readers' limit.
    let sheet = rustgis_data::sheets::is_sheet_name(path);
    let limit = if sheet { super::raster::MAX_UPLOAD_BYTES as u64 } else { rustgis_data::io::max_bytes() };
    let meta = &metadata;
    if meta.len() > limit {
        return Err(rustgis_data::io::file_too_large(path, meta.len(), limit));
    }
    if rustgis_data::io::is_gzip_text_name(path) {
        let reader = rustgis_data::provenance::open(path).map_err(|e| file_io_error(path, e))?;
        let prefix = rustgis_data::io::gzip_text_prefix(reader, COLUMNS_PREFIX).map_err(|e| e.with_context(path))?;
        let plain = path.get(..path.len().saturating_sub(3)).unwrap_or(path);
        return gzip_columns(plain, &prefix, p);
    }
    let mut bytes = Vec::new();
    let mut file = rustgis_data::provenance::open(path).map_err(|e| file_io_error(path, e))?;
    let read = if sheet { file.read_to_end(&mut bytes) } else { (&file).take(COLUMNS_PREFIX as u64).read_to_end(&mut bytes) };
    read.map_err(|e| file_io_error(path, e))?;
    if sheet {
        rustgis_data::provenance::buffer(Path::new(path), &file, &bytes);
    }
    columns_of(path, &bytes, p)
}

/// Gzip import accepts UTF-8 only. A bounded picker prefix may end inside one character.
fn gzip_columns(plain: &str, prefix: &[u8], p: &Value) -> CmdResult {
    let text = match std::str::from_utf8(prefix) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(prefix.get(..e.valid_up_to()).unwrap_or_default()).unwrap_or_default(),
        Err(_) => return Err(format!("{plain}.gz: gzip text must be UTF-8; decompress and add as .txt for another encoding")),
    };
    columns_of(plain, text.as_bytes(), p)
}

/// What `info.fileColumns` reads of delimited text: its header and first rows, not all of it.
const COLUMNS_PREFIX: usize = 8 << 20;

/// The columns of a delimited text file or a spreadsheet's sheet (`"layer"`), with the separator
/// (`"delimiter"`, or the one found) and the x/y or WKT columns found for `"crs"`:
/// `{"columns", "x", "y", "wkt", "delimiter"}`. `info.fileColumns` for a file's bytes (the web
/// app's Add Delimited Text).
pub fn columns_of(name: &str, bytes: &[u8], p: &Value) -> CmdResult {
    let err = |e: rustgis_data::DataError| e.with_context(name);
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(rustgis_data::raster::Crs::parse_coded).transpose()?;
    let c = if rustgis_data::sheets::is_sheet_name(name) {
        let sheet = ps(p, "layer").map(str::trim).filter(|l| !l.is_empty());
        rustgis_data::sheets::columns(bytes, sheet, crs).map_err(err)?
    } else if rustgis_data::io::is_gzip_text_name(name) {
        let prefix = rustgis_data::io::gzip_text_prefix(bytes, COLUMNS_PREFIX).map_err(err)?;
        let plain = name.get(..name.len().saturating_sub(3)).unwrap_or(name);
        return gzip_columns(plain, &prefix, p);
    } else if is_delimited_name(name) {
        let bytes = bytes.get(..COLUMNS_PREFIX).unwrap_or(bytes);
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            // The part read may end inside a character.
            Err(e) if e.error_len().is_none() => {
                std::str::from_utf8(bytes.get(..e.valid_up_to()).unwrap_or_default()).unwrap_or_default().into()
            }
            // Another encoding (Latin-1, UTF-16), as reading the file takes it.
            Err(_) => rustgis_data::io::delimited_text(name, bytes).map_err(err)?.0,
        };
        rustgis_data::io::csv_columns(&text, parse_delimiter(ps(p, "delimiter"))?, crs).map_err(err)?
    } else {
        return Err(format!("{name}: not delimited text (CSV, TSV, TXT, DAT, or gzip-compressed text) or a spreadsheet"));
    };
    Ok(json!({
        "columns": c.names,
        "x": c.x,
        "y": c.y,
        "wkt": c.wkt,
        "delimiter": c.delimiter.map(|d| char::from(d).to_string()),
    }))
}

/// Whether a file name is delimited text (CSV, TSV, TXT or DAT).
fn is_delimited_name(name: &str) -> bool {
    rustgis_data::io::is_delimited_name(name)
}

/// Reads delimited text with the options `p` gives, or `None` when it gives none (or the file
/// isn't delimited text).
fn read_delimited(
    p: &Value,
    name: &str,
    bytes: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<Option<(rustgis_data::Dataset, rustgis_data::ReadReport)>, String> {
    if !is_delimited_name(name) {
        return Ok(None);
    }
    if csv_options(p)?.is_none() {
        return Ok(None);
    }
    read_delimited_bytes(p, name, &bytes()?).map(Some)
}

/// Adds file context to a reader error. A size refusal already names the file it could not read,
/// which may be a sidecar of the requested file.
fn whole_read_error(path: &str, error: rustgis_data::DataError) -> String {
    let message = error.to_string();
    if rustgis_data::io::file_size_error_args(&message).is_some() || message.starts_with(&format!("{path}:")) {
        return message;
    }
    // A reader that names the file by its name alone (the delimited and gzip readers) is named
    // once, by the path given.
    let file = Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
    match message.strip_prefix(file).filter(|rest| rest.starts_with(':')) {
        Some(rest) => format!("{path}{rest}"),
        None => error.with_context(path),
    }
}

/// Reads local/uploaded delimited bytes with the same options and CRS notices on every path.
pub(crate) fn read_delimited_bytes(
    p: &Value,
    name: &str,
    bytes: &[u8],
) -> Result<(rustgis_data::Dataset, rustgis_data::ReadReport), String> {
    let opts = csv_options(p)?.unwrap_or_default();
    let (ds, mut report) = rustgis_data::io::read_delimited_bytes(name, bytes, &opts).map_err(|e| whole_read_error(name, e))?;
    if let (Some(text), Some(crs)) = (ps(p, "crs"), opts.crs)
        && let Some(note) = rustgis_data::raster::wkt::typed_crs_note(text, crs)
    {
        report.messages.push(note.prefixed("crs"));
    }
    Ok((ds, report))
}

/// The last segment of `url`'s path, without its query, control characters, backslashes or colons:
/// the file name [`url_file_name`] starts from.
fn url_last_segment(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let path = path.split_once("://").map_or(path, |(_, rest)| rest.split_once('/').map_or("", |(_, p)| p));
    path.rsplit('/').find(|p| !p.is_empty()).unwrap_or("").chars().filter(|c| !c.is_control() && !matches!(c, '\\' | ':')).collect()
}

/// The refusal of an Esri package by the file name of its address `url`, its query and fragment
/// left out ([`rustgis_data::formats::package_refusal`]); `None` for any other address.
fn package_address(url: &str) -> Option<rustgis_data::DataError> {
    rustgis_data::formats::package_refusal(Path::new(&url_last_segment(url)))
}

/// The longest file name [`url_file_name`] keeps.
const MAX_URL_FILE_NAME: usize = 120;

/// The notice to give when [`url_file_name`] cut `url`'s file name, which names the layer unless
/// `p` gives a `name` (#2639); `command` is the command's title. None when it wasn't cut, a name
/// is given, or the download (`bytes`) is a zip, whose layers are named by the files in it. A
/// `.shp` address's zip is the one made of its parts, named from the address, so it counts.
pub(crate) fn url_name_cut(command: &str, url: &str, p: &Value, bytes: &[u8]) -> Option<String> {
    let full = url_last_segment(url);
    let shp = Path::new(&full).extension().is_some_and(|e| e.eq_ignore_ascii_case("shp"));
    let n = full.chars().count();
    // A short name first, so the common case doesn't read the download again.
    if n <= MAX_URL_FILE_NAME || ps(p, "name").is_some_and(|n| !n.trim().is_empty()) || (is_zip(bytes) && !shp) {
        return None;
    }
    // Decided by the stem the layer is named from: a long extension that isn't one (`a.xxx…`)
    // is dropped, not cut.
    let kept = url_file_name(url, bytes).ok()?;
    let stem = |name: &str| Path::new(name).file_stem().and_then(|s| s.to_str()).map_or(0, |s| s.chars().count());
    // A CityJSON model's ".city" is added, not kept from the address.
    let kept_stem = Path::new(&kept).file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let kept_stem = kept_stem.strip_suffix(".city").filter(|_| !full.to_ascii_lowercase().contains(".city.")).unwrap_or(kept_stem);
    (kept_stem.chars().count() < stem(&full)).then(|| {
        format!(
            "{command}: the address's file name is {n} characters, so the file name the layer is named from is cut to {MAX_URL_FILE_NAME} (give a name to choose it)"
        )
    })
}

/// The bounded name and original lowercase extension, shared by the reader and capability checks.
fn url_file_name_parts(url: &str) -> (String, String) {
    let full = url_last_segment(url);
    let raw_ext = Path::new(&full).extension().and_then(|e| e.to_str());
    let ext = raw_ext.map(str::to_ascii_lowercase).unwrap_or_default();
    // At most 120 characters, keeping an extension shorter than 60 (a long `.shp` name is still one).
    let last: String = match raw_ext {
        Some(e) if full.chars().count() > MAX_URL_FILE_NAME && e.chars().count() < 60 => {
            format!("{}.{e}", full.chars().take(MAX_URL_FILE_NAME - 1 - e.chars().count()).collect::<String>())
        }
        _ => full.chars().take(MAX_URL_FILE_NAME).collect(),
    };
    (last, ext)
}

/// The file name for data downloaded from `url`: its last path segment when that has an extension
/// RustGIS reads, else `<segment or "data">.<ext>` with the extension its contents suggest
/// (an error when they suggest none). The name is cut to 120 characters, keeping an extension
/// shorter than 60; a `.shp` address whose download is a zip of its parts is named `<stem>.zip`.
/// JPEG 2000 named or recognised by its contents is refused where GDAL can't run (the browser).
pub fn url_file_name(url: &str, bytes: &[u8]) -> Result<String, String> {
    let (last, ext) = url_file_name_parts(url);
    // JPEG 2000 (Sentinel-2's imagery) is read through GDAL, which the browser can't run.
    let jpeg2000_only_on_desktop = |name: String| {
        if cfg!(target_arch = "wasm32") { Err(super::raster::JPEG2000_WEB_LIMITATION.to_string()) } else { Ok(name) }
    };
    if rustgis_data::raster::is_jpeg2000_name(&last) {
        return jpeg2000_only_on_desktop(last);
    }
    // A `.shp` address comes with its files fetched beside it, zipped ([`download_data`]).
    if ext == "shp" && is_zip(bytes) {
        return Ok(format!("{}.zip", Path::new(&last).file_stem().and_then(|s| s.to_str()).unwrap_or("layer")));
    }
    if url_names_format(&last, &ext) {
        return Ok(last);
    }
    let stem = Path::new(&last).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("data");
    // A CityJSON model at an address with no other format in its name: JSON, but not GeoJSON.
    if std::str::from_utf8(bytes).is_ok_and(rustgis_data::cityjson::looks_like_cityjson) {
        return Ok(format!("{stem}.city.json"));
    }
    match rustgis_data::io::sniff_extension(bytes) {
        Some(ext) => {
            let name = format!("{stem}.{ext}");
            if rustgis_data::raster::is_jpeg2000_name(&name) { jpeg2000_only_on_desktop(name) } else { Ok(name) }
        }
        None => {
            Err("not a data format RustGIS reads (GeoJSON, CSV, GeoParquet, FlatGeobuf, GeoPackage, zipped Shapefiles, KML, GPX, GeoTIFF)"
                .into())
        }
    }
}

/// An option Add Data From URL offers under Advanced for an address: a parameter of
/// `layer.addUrl` and the value ticking it sends, with its checkbox's label and hint.
pub struct UrlOption {
    pub key: &'static str,
    pub value: Value,
    pub label: &'static str,
    pub help: &'static str,
}

/// The options `url` has. A new one is an entry here: the dialog draws what this lists.
pub fn url_options(url: &str) -> Vec<UrlOption> {
    let url = url.trim();
    let mut options = Vec::new();
    if rustgis_data::ogc::pageable(url) {
        options.push(UrlOption {
            key: "allPages",
            value: Value::Bool(true),
            label: "Read every page (up to the limit)",
            help: "A service sends a limited number of features at once: read the rest page by page, drawn as the service draws them.",
        });
    }
    // A JPEG with a GPS position is read as a geotagged photo unless asked as a scan; other pictures
    // without coordinates, a JPEG with no position too, open as scans anyway. A dated address can't be opened as one.
    if rustgis_data::photo::is_photo_name(&url_last_segment(url)) && !rustgis_data::time::is_template(url) {
        options.push(UrlOption {
            key: "as",
            value: Value::from("scan"),
            label: "Open as a scan (a picture with no coordinates)",
            help: "A JPEG with a GPS position is otherwise read as a geotagged photo: tick this for a map or plan to place with Georeference.",
        });
    }
    options
}

/// `p` with `"allPages": true` also asked as `"service": true`, its older name, which everything
/// that reads a download's parameters knows.
pub fn paged_params(p: &Value) -> std::borrow::Cow<'_, Value> {
    let mut p = std::borrow::Cow::Borrowed(p);
    if super::b(&p, "allPages") == Some(true) {
        p.to_mut()["service"] = Value::Bool(true);
    }
    p
}

/// The notice for an answer added as it came that is only part of what the service holds
/// ([`unread_pages`](rustgis_data::ogc::unread_pages)), by the layer's name.
fn unread_pages_note(p: &Value, url: &str, bytes: &[u8]) -> Option<rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    let note = rustgis_data::ogc::unread_pages(url, bytes)?;
    let label = ps(p, "name").map(str::to_string).unwrap_or_else(|| crate::sources::address_in_message(url));
    let text = format!("{label}: {note}");
    // A protocol buffer answer's reader says the loss itself: this only adds how to read on.
    let said = rustgis_data::esripbf::is_esripbf(bytes);
    Some(if said { Note::plain(text) } else { Note::loss(LossCode::DroppedOverLimit, text) })
}

pub(crate) fn url_names_format(name: &str, ext: &str) -> bool {
    (ext != "json"
        && (rustgis_data::io::READ_EXTENSIONS.contains(&ext)
            || rustgis_data::raster::is_raster_name(name)
            || rustgis_data::raster::grads::is_descriptor_name(name)
            || matches!(ext, "tsv" | "mbtiles" | "pmtiles")))
        || rustgis_data::cityjson::is_cityjson_name(name)
}

/// An address whose name doesn't say its format may serve a TIFF too, as [`url_may_be_ascii`].
pub(crate) fn url_may_be_tiff(url: &str) -> bool {
    url_may_supply(url, rustgis_data::raster::is_tiff_name)
}

/// A saved URL import with a CRS might read a GeoParquet: its name says so, or names no format,
/// and the download is named by its contents ([`url_file_name`]).
pub(crate) fn url_may_be_parquet(url: &str) -> bool {
    url_may_supply(url, is_parquet_name)
}

/// A saved URL import with a CRS might read ASCII: its suffix names a grid, or the reader will
/// sniff its contents (an ambiguous `.json` included). Kept beside the reader's format rules.
pub(crate) fn url_may_be_ascii(url: &str) -> bool {
    // The name the reader takes ([`url_file_name_parts`]), a long one cut as it cuts it.
    url_may_supply(url, rustgis_data::raster::is_ascii_name)
}

/// Without a recognized format in the address, the response may still be a dBASE file or ZIP.
pub(crate) fn url_may_take_dbf_encoding(url: &str) -> bool {
    url_may_supply(url, takes_dbf_encoding)
}

/// An unrecognized filename can still yield a LAS or LAZ download when its bytes identify it.
pub(crate) fn url_may_supply_lidar(url: &str) -> bool {
    url_may_supply(url, rustgis_data::lidar::is_lidar_name)
}

fn url_may_supply(url: &str, accepts_name: impl FnOnce(&str) -> bool) -> bool {
    let (name, ext) = url_file_name_parts(url);
    accepts_name(&name) || (!url_names_format(&name, &ext) && !rustgis_data::raster::is_jpeg2000_name(&name))
}

/// Identifies a bounded data download using the same filename and companion rules as its reader.
/// Discovery, content-sniffed imports and external drivers keep conservative account checks.
pub(crate) fn fixed_download_urls(p: &Value) -> Option<Vec<String>> {
    let url = p.get("url")?.as_str()?;
    if url.is_empty()
        || url.trim() != url
        || ["allPages", "service", "coverage"].iter().any(|key| p.get(key).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)))
        || ["geolibreProject", "geolibreLayer", "geolibreZarr"].iter().any(|key| p.get(key).is_some())
        || rustgis_data::time::is_template(url)
    {
        return None;
    }
    let name = url_file_name(url, &[]).ok()?;
    // A GrADS descriptor's data file is named in its text: its address isn't known before the
    // descriptor is read, so it keeps the conservative check.
    if rustgis_data::raster::is_jpeg2000_name(&name) || rustgis_data::raster::grads::is_descriptor_name(&name) {
        return None;
    }
    let mut urls = vec![url.to_string()];
    if let Some(parts) = rustgis_data::io::shapefile_part_urls(url) {
        urls.extend(parts.into_iter().map(|(_, url)| url));
    }
    Some(urls)
}

/// Downloads data from a web address and adds it (the command line, MCP and the assistant; the
/// app downloads off the frame and adds the bytes). In the browser, where nothing may wait, the
/// request is kept for the app ([`Session::request_url`]), which downloads and adds it as its own
/// Home › Add › Add Data › From URL does, so a plugin, a script or the assistant can add data by address too.
/// Its errors quote addresses without their keys: the assistant's and MCP's tools return them as
/// they are.
pub(crate) fn add_url(s: &mut Session, p: &Value) -> CmdResult {
    let owner = s.continuation()?;
    let p = paged_params(p);
    let p = p.as_ref();
    let url = ps(p, "url").map(str::trim).unwrap_or("");
    let out = add_url_as_given(s, p).map_err(|e| {
        // Only the package guard below is a classified cause here; fetched text cannot supply a code.
        let failure = rustgis_data::error::Fail::from_legacy(e.as_str());
        match failure.code() {
            Some(code) if code == rustgis_data::error::ErrorCode::UnsupportedPackage && package_address(url).is_some() => {
                code.message(crate::sources::message_with_address(url, failure.body()))
            }
            _ => crate::sources::message_with_address(url, &e),
        }
    })?;
    s.check_continuation(&owner)?;
    Ok(out)
}

/// Parses the optional document origin (`"from"`, `"fromDocument"`) on a URL-loading command,
/// returning `(origin_for_address_check, public_document_reach)`.
pub fn request_origin(p: &Value) -> Result<(Option<&str>, bool), String> {
    let from = match p.get("from") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let s = s.trim();
            (!s.is_empty()).then_some(s)
        }
        Some(_) => return Err("\"from\" must be a string".into()),
    };
    let from_document = match p.get("fromDocument") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => return Err("\"fromDocument\" must be true or false".into()),
    };
    let from_public = from.is_some_and(|u| {
        crate::render::rustgis_tiles::address::reach(crate::render::rustgis_tiles::logins::inner(u))
            == crate::render::rustgis_tiles::address::Reach::Public
    });
    let public = from_document.unwrap_or(false) || from_public;
    let origin = if public && from.is_none() { Some("https://document.invalid/") } else { from };
    Ok((origin, public))
}

/// Selects observed provenance registered by native UI code for this exact asset and document.
/// JSON alone cannot grant that provenance; unregistered requests keep the conservative parser.
pub fn request_origin_for<'a>(s: &Session, p: &'a Value) -> Result<(Option<&'a str>, bool), String> {
    let parsed = request_origin(p)?;
    if s.document_assets.0 != s.opened {
        return Ok(parsed);
    }
    let Some(from) = p.get("from").and_then(Value::as_str).map(str::trim) else { return Ok(parsed) };
    let Some(url) = p.get("url").and_then(Value::as_str).map(str::trim) else { return Ok(parsed) };
    let key = (crate::render::rustgis_tiles::logins::inner(url.trim()).to_string(), from.to_string());
    let Some(origin) = s.document_assets.1.get(&key) else { return Ok(parsed) };
    let plain = crate::render::rustgis_tiles::logins::inner(url);
    let selected = if s.policy_user() && plain != url {
        p.get("connection")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(|id| crate::service_logins::bind_logged_in(s, id, plain).map(|bound| bound == url))
            .transpose()?
            .unwrap_or(false)
    } else {
        false
    };
    // Only a native user's explicit, live session login can replace the document's binding.
    // Its plain destination still has to pass the document's observed network reach.
    origin.check(if selected { plain } else { url })?;
    Ok((
        Some(from),
        origin.reach() == crate::render::rustgis_tiles::address::Reach::Public
            || p.get("fromDocument").and_then(Value::as_bool) == Some(true),
    ))
}

/// Binds an asset request without letting normalization invent a document's login selection.
/// Registered plain assets stay anonymous until the native user names a connection; already
/// bound document assets retain their verified binding.
pub fn asset_request_params<'a>(s: &mut Session, p: &'a Value) -> Result<std::borrow::Cow<'a, Value>, String> {
    let url = p.get("url").and_then(Value::as_str).map(str::trim);
    let from = p.get("from").and_then(Value::as_str).map(str::trim);
    let selected = p.get("connection").and_then(Value::as_str).is_some_and(|id| !id.trim().is_empty());
    let registered_plain = url.zip(from).is_some_and(|(url, from)| {
        let plain = crate::render::rustgis_tiles::logins::inner(url);
        s.document_assets.0 == s.opened && plain == url && s.document_assets.1.contains_key(&(plain.to_string(), from.to_string()))
    });
    if registered_plain && !selected {
        let mut anonymous = p.clone();
        anonymous["anonymous"] = json!(true);
        return crate::service_logins::request_params(s, &anonymous).map(|p| std::borrow::Cow::Owned(p.into_owned()));
    }
    crate::service_logins::request_params(s, p)
}

impl Session {
    /// Records an exact asset's transport-observed provenance from trusted native UI dispatch.
    /// Non-user ingress cannot populate this runtime-only table, and a full table fails closed.
    pub fn remember_document_asset(&mut self, url: &str, origin: crate::render::rustgis_tiles::address::Origin) -> Result<(), String> {
        if !self.policy_user() {
            return Err("only native UI dispatch records document provenance".into());
        }
        origin.check(url)?;
        if self.document_assets.0 != self.opened {
            self.document_assets = (self.opened, Default::default());
        }
        let key = (crate::render::rustgis_tiles::logins::inner(url.trim()).to_string(), origin.url().to_string());
        if self.document_assets.1.len() >= 16_384 && !self.document_assets.1.contains_key(&key) {
            return Err("too many document assets are open; reopen the project to register more".into());
        }
        self.document_assets.1.insert(key, origin);
        Ok(())
    }
}

/// Network reach ceiling implied by `(origin, public)` from [`request_origin`].
pub fn origin_ceiling(origin: Option<&str>, public: bool) -> crate::render::rustgis_tiles::address::Reach {
    use crate::render::rustgis_tiles::{address, logins};
    if origin.is_some_and(|u| address::reach(logins::inner(u)) == address::Reach::Forbidden) {
        address::Reach::Forbidden
    } else if public {
        address::Reach::Public
    } else {
        address::Reach::Local
    }
}

/// Records the reach a URL (and its Shapefile parts) was requested with: a document's request
/// restricts it to public addresses; a user's own request without an origin clears that again.
pub fn mark_url_reach(url: &str, origin: Option<&str>, public: bool) {
    use crate::render::rustgis_tiles::cache;
    if public {
        cache::restrict_to_public(url);
        if let Some(parts) = rustgis_data::io::shapefile_part_urls(url) {
            for (_, part) in parts {
                cache::restrict_to_public(&part);
            }
        }
    } else if origin.is_none() {
        cache::allow_named(url);
        if let Some(parts) = rustgis_data::io::shapefile_part_urls(url) {
            for (_, part) in parts {
                cache::allow_named(&part);
            }
        }
    }
}

/// Whether the command running now is a step of a task, notebook or script, which the steps after
/// it wait on. A plugin's host call is also a step, but its explicit download handoff resumes the
/// plugin with the result. Script lines have no such continuation.
fn ordered_step(s: &Session) -> bool {
    s.task_running || s.notebook_running || (s.steps_running > 0 && !s.policy_plugin())
}

/// Refuses `what` of `url`, a read the app makes off its window, to a step running on the window's
/// thread. The app runs a task's, a notebook's and a script's steps there, where waiting would hold
/// the window with Cancel out of reach, and the steps after it can't run until the read lands: to be
/// asked before anything is fetched.
#[cfg(not(target_arch = "wasm32"))]
fn refuse_window_step(s: &Session, url: &str, what: &str) -> Result<(), String> {
    if ordered_step(s) && s.on_window_thread {
        return Err(crate::sources::message_with_address(
            url,
            &format!(
                "{what} is read off the window, which a task, notebook or script step can't wait for: add it on its own, then run the steps"
            ),
        ));
    }
    Ok(())
}

fn add_url_as_given(s: &mut Session, p: &Value) -> CmdResult {
    let (origin, public) = request_origin_for(s, p)?;
    if (origin.is_some() || public)
        && let Some(raw) = ps(p, "url").map(str::trim).filter(|u| !u.is_empty())
    {
        let _ = web_address(raw)?;
        crate::render::rustgis_tiles::address::check_reach(raw, origin_ceiling(origin, public))?;
    }
    let bound = asset_request_params(s, p)?;
    let p = bound.as_ref();
    let (origin, public) = request_origin_for(s, p).map_err(|e| e.to_string()).map(|(o, pub_)| (o.or(origin), pub_ || public))?;
    if !s.import_completion(p) {
        no_geolibre_state(p)?;
    }
    // Marks a service's document, read and kept for `service.add`: as a download, no layer would come.
    if super::plugins::fetch::is_document(p) {
        return Err("\"document\" is internal to service.add: leave it out".into());
    }
    let url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
    // An Esri package is refused by its address's file name, before anything is fetched (#4159).
    if let Some(refused) = package_address(url) {
        return Err(rustgis_data::error::ErrorCode::UnsupportedPackage.message(refused.to_string()));
    }
    let encoding = dbf_encoding(p)?;
    url_fields_heard(p, url)?;
    // A GrADS data file with its descriptor given as text (#3888): checked before anything is fetched.
    let given = grads_given(p, url)?;
    super::raster::grads_undef_for(s, p, is_grads_address(url) || given.is_some())?;
    // A plugin command run again once the download it left to the app was added (#1202): what
    // adding it answered, as often as the run asks for it (the app downloaded and added it once).
    // Answering it changes nothing (the layer is its own undo step).
    let wanted = s.asked_for(p);
    // A window of the view is answered by the one asked in the view the command sees now.
    let wanted = match p.get("bbox") {
        Some(bbox)
            if s.leave_downloads && is_view(Some(bbox)) && (!rustgis_data::source::is_remote_name(url) || b(p, "cog") == Some(true)) =>
        {
            let at = ps(p, "url").map(str::trim).unwrap_or_default();
            Session::with_view(&wanted, Some(window_settled(s, p, at, None)?.bbox))
        }
        _ => wanted,
    };
    if s.leave_downloads
        && let Some((answer, added)) = s.rerun_answer(&wanted)
    {
        s.request_only = true;
        // Added to another map than the one shown now: the command's next steps would act on this
        // one, where the layer's id isn't it. (A failed download added nothing: its error stands.)
        if added.added_any() && added.map != s.map().instance_id() {
            return Err(match s.project.maps.iter().find(|m| m.instance_id() == added.map) {
                Some(m) => format!(
                    "{url}: its download was added to map '{}', not the map shown now: show that map and run the command again",
                    m.name
                ),
                None => format!("{url}: its download was added to a map since taken away, not the map shown now: run the command again"),
            });
        }
        // What it added (a layer, a tile layer) may have been undone while the command waited,
        // and a layer added since may have its id: said, not named.
        let missing = answer
            .as_ref()
            .ok()
            .and_then(|v| v.get("layer"))
            .and_then(Value::as_u64)
            .is_some_and(|id| u32::try_from(id).ok().and_then(|id| s.map().layer(id)).is_none());
        if missing || added.gone(s.map()) {
            return Err(crate::sources::message_with_address(
                url,
                "the layer its download added was removed or undone before the command ran again",
            ));
        }
        if super::plugins::fetch::table_gone(&answer, &s.project) {
            return Err(crate::sources::message_with_address(
                url,
                "the table its download added was removed or undone before the command ran again",
            ));
        }
        return added.answer_now(s.map(), &answer);
    }
    // An address read through a saved S3 connection is judged by the address it wraps; the whole
    // address stays what is fetched and kept.
    let lower = web_address(url)?;
    if origin.is_some() || public {
        crate::render::rustgis_tiles::address::check_reach(url, origin_ceiling(origin, public))?;
    }
    if public || origin.is_some() || s.policy_user() {
        mark_url_reach(url, origin, public);
    }
    // A scan (`"as"`) keeps the pixels and none of the coordinates: the file is downloaded whole and
    // read as one (`add_named_bytes` checks it is an image), never read in place.
    let scan = super::raster::as_scan(p)?;
    // A GrADS read with "ctl" has no area (its "bbox" is refused above), and its "where" and
    // "cellSize" are said ignored when it is read ([`super::raster::grads_ctl`]).
    let vector_area = if given.is_some() { None } else { vector_url_extent(p, url)? };
    // A window of a cloud-optimised GeoTIFF, read as a raster (opengeos/RustGIS#1204), or a box of a
    // grid. A `false` box is no box, as with a range ([`asks_rows`]).
    let window = p.get("bbox").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
    // A GrADS descriptor's address with a box: only the rows of its data file that hold the box. Its
    // data file isn't a GRIB file, so a `"bytes"` range is refused with what else the box doesn't read.
    if window && is_grads_address(url) {
        let settled = grads_box_settled(s, p, url, None, public)?;
        dbf_encoding_ignored(s, encoding.as_deref());
        return add_url_box(s, p, url, &settled);
    }
    // A byte range of a GRIB file (`"bytes"`, #2428): only that range is downloaded, and read as
    // the file. The browser refuses it ([`byte_range`]).
    // With a box (`"bbox"`, #3055), only the record's headers and the rows of the box. A `false`
    // is no box, as [`byte_range`] reads it.
    #[cfg(not(target_arch = "wasm32"))]
    if asks_rows(p) {
        dbf_encoding_ignored(s, encoding.as_deref());
        return add_url_rows(s, p, url, public);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(range) = byte_range(p, url)? {
        dbf_encoding_ignored(s, encoding.as_deref());
        return add_url_range(s, p, url, range, public, anonymous);
    }
    #[cfg(target_arch = "wasm32")]
    byte_range(p, url)?;
    if let Some(extent) = vector_area {
        let ordered = ordered_step(s);
        #[cfg(not(target_arch = "wasm32"))]
        refuse_window_step(s, url, "a vector area")?;
        #[cfg(not(target_arch = "wasm32"))]
        if ordered || (!s.leave_downloads && !s.vector_area_off_frame) {
            dbf_encoding_ignored(s, encoding.as_deref());
            if is_parquet_name(&url_file_name_parts(url).0) && ps(p, "layer").is_some_and(|l| !l.trim().is_empty()) {
                parquet_url_layer_ignored(s, &crate::sources::address_in_message(url));
            }
            let address = crate::service_logins::fetch_url(anonymous, url);
            let columns = chosen_columns(p)?.unwrap_or_default();
            let crs = said_parquet_crs(s, p, url)?;
            let read = wait_for_vector_url_extent(&address, extent, ps(p, "where").map(str::to_string), columns, crs)?;
            return add_read(s, p, read, b(p, "zoom"));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = extent;
            if ordered {
                return Err("read the vector area before running this automation in the browser".into());
            }
        }
        let mut asked = p.clone();
        asked["url"] = json!(url);
        return s.request_url(&asked);
    }
    if !window && given.is_none() && p.get("cellSize").is_some_and(|v| !v.is_null()) {
        return Err(format!("{url}: \"cellSize\" goes with \"bbox\": give a box, or leave it out"));
    }
    if window {
        window_checks(p, url, scan)?;
        #[cfg(not(target_arch = "wasm32"))]
        refuse_window_step(s, url, "a box")?;
        // Read here, waiting for its tiles, by the desktop and the command line. A plugin's command
        // run by the app leaves what would wait to the app, off the frame ([`read_cog_window`]), as
        // the browser does with every window (#3881); a box that can't be read is refused now, while
        // the command runs.
        #[cfg(not(target_arch = "wasm32"))]
        if !s.leave_downloads {
            dbf_encoding_ignored(s, encoding.as_deref());
            return add_cog_window(s, p, url);
        }
        let settled = window_settled(s, p, url, None)?;
        let mut asked = p.clone();
        asked["url"] = json!(url);
        // `"view"` is the view now: the app reads the window on a later frame, and a command run
        // again after a download sees the view it first ran with only while it runs. The request
        // keeps the box beside what was asked, by which a run again is answered.
        s.window_view = is_view(p.get("bbox")).then_some(settled.bbox);
        let queued = s.request_url(&asked);
        s.window_view = None;
        return queued;
    }
    // A PMTiles archive is read a tile at a time, never downloaded whole.
    if lower.split(['?', '#']).next().is_some_and(|p| p.ends_with(".pmtiles")) {
        if scan {
            return Err(format!("{url}: a PMTiles archive is tiles, not a picture: it can't be opened as a scan"));
        }
        let mut q = json!({"url": url, "kind": "pmtiles", "top": true});
        if let Some(n) = ps(p, "name") {
            q["name"] = json!(n);
        }
        if let Some(connection) = p.get("connection") {
            q["connection"] = connection.clone();
        }
        if b(p, "anonymous") == Some(true) {
            q["anonymous"] = json!(true);
        }
        dbf_encoding_ignored(s, encoding.as_deref());
        return super::tiles::add(s, &q);
    }
    // A dated address (one file per date, `{date:YYYY}`) is read in place, following the time
    // slider: a GeoTIFF on the web, before anything fetches the address as it is.
    if rustgis_data::time::is_template(url) {
        if scan {
            return Err(format!("{url}: a dated address is read in place with its coordinates, so it can't be opened as a scan"));
        }
        let web = lower.starts_with("https://") || lower.starts_with("http://");
        return if is_tiff_url(url) && web {
            dbf_encoding_ignored(s, encoding.as_deref());
            add_cog(s, p, url, false)
        } else {
            Err(format!(
                "{url}: dated addresses work for cloud-optimised GeoTIFFs on the web (http, https) here, and for tile layers (map.addTiles)"
            ))
        };
    }
    // A FlatGeobuf or GeoParquet: read in place by range when it has a spatial index (or a bbox
    // covering), otherwise downloaded whole.
    if rustgis_data::source::is_remote_name(url) && scan {
        return Err(format!("{url}: \"as\": \"scan\" opens a TIFF, PNG or JPEG"));
    }
    // A plugin's command run by the app (the desktop): what would wait (reading a header, a
    // probe, a download) is left to the app, which does it off the frame, as in the browser.
    #[cfg(not(target_arch = "wasm32"))]
    if s.leave_downloads {
        // A data cube's GeoTIFF (`"cube"`, as `stac.addCube` adds them) is a tile layer whose
        // tiles are read in place on later frames: nothing waits, so it is added now, its header
        // unread, as in the browser (#2418). Left to the app, no tile layer would come. One that
        // isn't cloud-optimised says so as the map draws it (its header's error, as any tile
        // layer's). The address is a web one (`web_address` above).
        let tiff = is_tiff_url(url) || b(p, "cog").unwrap_or(false);
        if b(p, "cube") == Some(true) && tiff && !scan && !b(p, "whole").unwrap_or(false) {
            dbf_encoding_ignored(s, encoding.as_deref());
            return add_cog(s, p, url, false);
        }
        // The address as the app downloads it (trimmed): the request, its download and the
        // command run again all name it the same.
        let mut asked = p.clone();
        asked["url"] = json!(url);
        return s.request_url(&asked);
    }
    // An address the app found to be a GeoTIFF (`"cog"`) is one whatever its name says.
    if rustgis_data::source::is_remote_name(url) && !super::b(p, "whole").unwrap_or(false) && !super::b(p, "cog").unwrap_or(false) {
        // Opened in the system given a GeoParquet, so one it declares that RustGIS refuses doesn't
        // stop it (said by add_remote, which parses it again). One that can't be read is refused
        // once the file is known to be a GeoParquet: a Parquet table ignores it.
        let crs_given = given_parquet_crs(p, url);
        let crs = crs_given.clone().ok().flatten();
        // In the browser nothing may wait: the app has fetched what opening needs already.
        #[cfg(target_arch = "wasm32")]
        let opened = rustgis_data::source::open_url_now_in(url, crs);
        #[cfg(not(target_arch = "wasm32"))]
        let opened = rustgis_data::source::open_url_blocking_in(&crate::service_logins::fetch_url(anonymous, url), crs);
        match opened {
            Ok(src) => {
                dbf_encoding_ignored(s, encoding.as_deref());
                return add_remote(s, p, url, src);
            }
            // A Parquet table: by range, only the chunks of its columns read (#3539). In the
            // browser, and in the app (which downloads what it can't read in place), downloaded.
            // By the error's own words, not a refusing server's (#3938).
            #[cfg(not(target_arch = "wasm32"))]
            Err(e) if rustgis_data::source::remote::own_words(&e.to_string()).contains(rustgis_data::source::parquet::TABLE_BY_ADDRESS) => {
                // A table has no nested columns to read: refused, as the same file on disk is.
                if chosen_columns(p)?.is_some_and(|c| !c.is_empty()) {
                    return Err(format!("{}: {ONLY_GEOPARQUET_COLUMNS}", crate::sources::address_in_message(url)));
                }
                let address = crate::service_logins::fetch_url(anonymous, url);
                match rustgis_data::source::read_table_url_blocking(&address, chosen_fields(p)?) {
                    Ok(Some(read)) => {
                        dbf_encoding_ignored(s, encoding.as_deref());
                        parquet_table_crs_ignored(s, p, url);
                        return add_read(s, p, read, b(p, "zoom"));
                    }
                    Ok(None) => {}
                    // A server that stops answering ranges partway: downloaded, as below. By the
                    // error's own words, not a refusing server's (#3938).
                    Err(e) if rustgis_data::source::remote::reads_whole(&e.to_string()) => {}
                    Err(e) => return Err(remote_open_failed(url, &e)),
                }
            }
            // By the error's own words, not a refusing server's (#3938).
            Err(e) if rustgis_data::source::remote::reads_whole(&e.to_string()) => {}
            // Opened without the system given, which can't be read: both are said.
            Err(e) => {
                let failed = remote_open_failed(url, &e);
                return Err(match crs_given {
                    Err(crs) => format!("{crs}; {failed}"),
                    Ok(_) => failed,
                });
            }
        }
    }
    // A GeoTIFF: read in place when it is cloud-optimised (tiled), otherwise downloaded whole. One
    // the app has probed already says so (`"cog"`).
    let tiff = is_tiff_url(url) || super::b(p, "cog").unwrap_or(false);
    #[cfg(target_arch = "wasm32")]
    {
        // Nothing may wait here: a GeoTIFF is taken to be cloud-optimised (the layer says if not).
        if tiff && !scan && !super::b(p, "whole").unwrap_or(false) {
            dbf_encoding_ignored(s, encoding.as_deref());
            return add_cog(s, p, url, false);
        }
        // Downloaded by the app off the frame and added when it lands.
        s.request_url(p)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Redact the known address before composing any reason: a query value can contain
        // unescaped whitespace, so splitting an arbitrary error into URL words is not safe.
        let named = |e: String| crate::sources::message_with_address(url, &e);
        // A URL a web document restricted to public addresses stays so: a request from a local
        // origin (or none) doesn't lift the restriction its earlier request set.
        let public =
            public || crate::render::rustgis_tiles::cache::ceiling_for(url) == crate::render::rustgis_tiles::address::Reach::Public;
        // A service's features with no app to leave them to (the CLI, a script, a task): read in
        // pages as the app reads them, not as one answer cut at the service's record limit (#1144).
        // A GeoTIFF keeps its own path below, read in place when it can be.
        if super::b(p, "service").unwrap_or(false) && !tiff {
            let label = ps(p, "name").map(str::to_string).unwrap_or_else(|| crate::sources::address_in_message(url));
            let bounds = super::service::bounds_of(p.get("bounds"))?;
            // The cut judged from the bytes the layer is named from, as they are named.
            let mut cut = None;
            let file = |bytes: &[u8]| {
                cut = url_name_cut("Add Data From URL", url, p, bytes);
                url_file_name(url, bytes)
            };
            dbf_encoding_ignored(s, encoding.as_deref());
            let r = super::service::add_service_layer(s, p, &label, url, bounds, public, b(p, "zoom"), file).map_err(named)?;
            if let Some(cut) = cut {
                s.notify(cut, false);
            }
            return Ok(r);
        }
        let fetch_url = crate::service_logins::fetch_url(anonymous, url);
        // An address without a file name may be a GeoTIFF too: its first bytes are read to see,
        // and anything that doesn't answer as one is downloaded whole, as before. When `"ctl"` is
        // given, the address is always downloaded whole and read with the descriptor instead.
        let unnamed = given.is_none() && !tiff && is_unnamed_url(url);
        if (tiff || unnamed) && !scan && !super::b(p, "whole").unwrap_or(false) {
            // A data cube's file is asked for as one: a GeoTIFF in strips is drawn in place then
            // (#2592), where a single one is downloaded whole.
            let (_, mut look) = crate::render::rustgis_tiles::cog::split(url);
            look.cube |= super::b(p, "cube") == Some(true);
            let asked = crate::render::rustgis_tiles::cog::with_look(url, &look);
            let cog = match crate::render::rustgis_tiles::cog::probe_blocking(&crate::service_logins::fetch_url(anonymous, &asked)) {
                Ok(cog) => cog,
                Err(_) if unnamed => false,
                Err(e) => return Err(named(e)),
            };
            if cog {
                dbf_encoding_ignored(s, encoding.as_deref());
                return add_cog(s, p, url, true);
            }
        }
        // The members of a zip a read by range left out (#5084), said once it is added.
        let mut unfetched = None;
        let bytes = if is_grads_address(url) {
            download_grads_blocking_with(url, public, anonymous)?
        } else if rustgis_data::io::shapefile_part_urls(url).is_some() {
            download_shapefile_blocking_with(url, public, anonymous)?
        } else if let Some(want) =
            super::zip_range::wanted(url, ps(p, "layer"), b(p, "whole") == Some(true)).filter(|_| p.get("bytes").is_none_or(Value::is_null))
        {
            // Only the members "layer" picks, by range, where the server answers ranges (#5084).
            let (zip, note) = super::zip_range::fetch_blocking(&fetch_url, want, public).map_err(named)?;
            unfetched = note;
            zip
        } else if public {
            crate::render::rustgis_tiles::cache::download_public_within(
                &fetch_url,
                crate::render::rustgis_tiles::cache::MAX_DOWNLOAD,
                crate::render::rustgis_tiles::cache::BLOCKING_TIMEOUT,
            )
            .map_err(crate::render::rustgis_tiles::cache::large_file_hint)
            .map_err(named)?
        } else {
            crate::render::rustgis_tiles::cache::download_blocking(&fetch_url).map_err(named)?
        };
        let name = match &given {
            Some((name, _)) => name.clone(),
            None => url_file_name(url, &bytes).map_err(named)?,
        };
        let left_out = parts_left_out(url, &bytes, p);
        let cut = url_name_cut("Add Data From URL", url, p, &bytes);
        let unread = unread_pages_note(p, url, &bytes);
        // A WCS coverage's own system it was asked for in, for an answer that doesn't say it.
        let asked = if b(p, "coverage") == Some(true) { super::raster::coverage_system(s, p, url) } else { None };
        let (params, layer_ignored) = without_parquet_layer(p, &name);
        let r = super::raster::add_named_bytes_read(
            s,
            params.as_ref(),
            name,
            bytes,
            b(p, "zoom"),
            super::raster::ByteRead {
                asked,
                encoding: encoding.as_deref(),
                fetched: is_grads_address(url),
                given: given.as_ref().map(|g| g.1),
                ..Default::default()
            },
        )
        .map_err(named)?;
        if layer_ignored {
            parquet_url_layer_ignored(s, &crate::sources::address_in_message(url));
        }
        super::zip_range::say_left_out(s, unfetched);
        for note in [left_out, cut].into_iter().flatten() {
            s.notify(note, false);
        }
        if let Some(note) = unread {
            s.say(note);
        }
        Ok(r)
    }
}

/// The most octets a `"bytes"` range may ask for (64 MiB): a record of a model's file, not the file.
pub const MAX_RANGE: u64 = 64 << 20;

/// The range `layer.addUrl` is asked for (`"bytes": [first, last]`, octets counted from 0, both
/// included, as HTTP's `Range` writes them), checked: of a GRIB file only (by its address's name,
/// or `"format": "grib"`), at most [`MAX_RANGE`], and with nothing that reads an address another
/// way. A box (`"bbox"`) may come with it: then only the rows of the box are read ([`asks_rows`]).
/// `None` without `"bytes"`. The browser refuses it: a range from another site needs that site's
/// leave (CORS), which comes in a later part.
pub fn byte_range(p: &Value, url: &str) -> Result<Option<(u64, u64)>, String> {
    let grib = match p.get("format") {
        None | Some(Value::Null) => false,
        Some(Value::String(f)) if f.trim().eq_ignore_ascii_case("grib") => true,
        // Without a range, another format is left as before ranges (an unknown key, ignored).
        Some(_) if p.get("bytes").is_none_or(Value::is_null) => false,
        Some(_) => return Err("\"format\" is \"grib\", the one format a byte range is read as".into()),
    };
    let asked = match p.get("bytes") {
        None | Some(Value::Null) if grib => return Err("\"format\" goes with \"bytes\": give a range, or leave it out".into()),
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(v)) if v.len() == 2 => v[0].as_u64().zip(v[1].as_u64()),
        Some(_) => None,
    };
    let Some((first, last)) = asked else {
        return Err("\"bytes\" is [first, last]: two octet offsets counted from 0, both included".into());
    };
    if first > last {
        return Err(format!("\"bytes\": the first octet ({first}) comes after the last ({last})"));
    }
    if last - first >= MAX_RANGE {
        return Err(format!("\"bytes\": {} octets asked for, more than a range may have (64 MiB)", (last - first).saturating_add(1)));
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if !rustgis_data::raster::grib::is_grib_name(path) {
        // An address naming another format is that format, whatever "format" says.
        if let Some(name) = url_file_name(url, &[]).ok().filter(|_| grib) {
            return Err(format!("\"bytes\": the address names {name}, not a GRIB file"));
        }
        if !grib {
            return Err("\"bytes\" reads a range of a GRIB file (an address ending in .grb, .grib, .grb2 or .grib2, or \"format\": \"grib\"): a range of another format isn't a file".into());
        }
    }
    // The browser's refusal comes before the keys a range doesn't go with: what it says holds
    // whatever else is asked.
    if cfg!(target_arch = "wasm32") {
        return Err("\"bytes\" works on the desktop and the command line for now: in the browser, a range from another site needs that site's leave (CORS)".into());
    }
    let other = ["cellSize", "as", "allPages", "service", "coverage", "cube", "cog", "whole", "dates"];
    if let Some(k) = other.iter().find(|k| p.get(**k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))) {
        return Err(format!("\"bytes\" doesn't go with \"{k}\": a range is downloaded and read as a GRIB file"));
    }
    if rustgis_data::time::is_template(url) {
        return Err("\"bytes\" doesn't go with a dated address: give the file's own address".into());
    }
    Ok(Some((first, last)))
}

/// Whether `p` asks for the rows of a box of a GRIB record (`"bytes"` with `"bbox"`, #3055): both
/// given, neither `false` (a `false` box is no box). Not a GrADS grid's box, which refuses `"bytes"`
/// ([`asks_grads_box`]).
pub fn asks_rows(p: &Value) -> bool {
    !asks_grads_box(p) && ["bytes", "bbox"].iter().all(|k| p.get(*k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)))
}

/// The address a range is downloaded from: `url` with the range the fetchers send as `Range`
/// ([`cache::RANGE`]); its reach is the address's own.
///
/// [`cache::RANGE`]: crate::render::rustgis_tiles::cache::RANGE
pub fn ranged_address(url: &str, (first, last): (u64, u64)) -> String {
    format!("{url}{}{first}-{last}", crate::render::rustgis_tiles::cache::RANGE)
}

/// A range's answer is as long as the range and starts a GRIB message: a server answering fewer
/// octets (a range past the file's end), or a range that isn't a record (whatever its octets read
/// as, said), is refused, never read as the record. Other addresses pass.
pub fn check_range_answer(url: &str, bytes: &[u8]) -> Result<(), String> {
    match crate::render::rustgis_tiles::cache::split_range(url) {
        (_, Some((first, last))) if bytes.len() as u64 != (last - first).saturating_add(1) => Err(format!(
            "the server answered {} octets of the {} asked for (\"bytes\": [{first}, {last}]): check the range against the file's inventory",
            bytes.len(),
            (last - first).saturating_add(1)
        )),
        (_, Some(_)) if !bytes.starts_with(b"GRIB") => Err(match rustgis_data::io::sniff_extension(bytes) {
            Some(ext) => format!(
                "the range doesn't start a GRIB message: its octets read as a .{ext} file (check the range against the file's inventory)"
            ),
            None => "the range doesn't start a GRIB message (check the range against the file's inventory)".to_string(),
        }),
        _ => Ok(()),
    }
}

/// A range's download failed: one whose answer was longer than the range (a server answering the
/// whole file from octet 0) says why.
pub fn range_failed(url: &str, e: String) -> String {
    let (_, range) = crate::render::rustgis_tiles::cache::split_range(url);
    // By the error's own words, not a refusing server's (#3938).
    if range.is_some() && crate::render::rustgis_tiles::cache::own_words(&e).contains("larger than") {
        format!("{e}, more than the range asked for: {}", crate::render::rustgis_tiles::cache::NO_RANGES)
    } else {
        e
    }
}

/// Downloads a GRIB file's range ([`byte_range`]) and adds it (the command line); a plugin's
/// command on the desktop leaves it to the app, which downloads it off the frame. A server that
/// ignores the range is refused before the file comes ([`cache::NO_RANGES`]), or once its answer
/// is longer than the range.
///
/// [`cache::NO_RANGES`]: crate::render::rustgis_tiles::cache::NO_RANGES
#[cfg(not(target_arch = "wasm32"))]
fn add_url_range(s: &mut Session, p: &Value, url: &str, range: (u64, u64), public: bool, anonymous: bool) -> CmdResult {
    use crate::render::rustgis_tiles::cache;
    if s.leave_downloads {
        let mut asked = p.clone();
        asked["url"] = json!(url);
        return s.request_url(&asked);
    }
    let named = |e: String| crate::sources::message_with_address(url, &e);
    let ranged = ranged_address(url, range);
    let fetch_ranged = crate::service_logins::fetch_url(anonymous, &ranged);
    let len = usize::try_from(range.1 - range.0 + 1).unwrap_or(usize::MAX);
    let public = public || cache::ceiling_for(url) == crate::render::rustgis_tiles::address::Reach::Public;
    let bytes = if public {
        cache::download_public_within(&fetch_ranged, len, cache::BLOCKING_TIMEOUT)
    } else {
        cache::download_blocking_within(&fetch_ranged, len, cache::BLOCKING_TIMEOUT)
    };
    // Without `large_file_hint`: a range timing out isn't helped by downloading the whole file.
    let bytes = bytes.map_err(|e| range_failed(&ranged, e)).map_err(named)?;
    check_range_answer(&ranged, &bytes).map_err(named)?;
    let name = url_file_name(&ranged, &bytes).map_err(named)?;
    super::raster::add_named_bytes(s, p, name, bytes, b(p, "zoom")).map_err(named)
}

/// Adds the rows of a box of a GRIB record (`"bytes"` with `"bbox"`, #3055), read here
/// ([`read_grib_rows_until`]) on the command line. A plugin's command on the desktop leaves them to
/// the app, which reads them off the frame as it reads a window of a cloud-optimised GeoTIFF
/// ([`read_cog_window_until`]), with Cancel: the request keeps the range and the box, by which the
/// command run again is answered.
#[cfg(not(target_arch = "wasm32"))]
fn add_url_rows(s: &mut Session, p: &Value, url: &str, public: bool) -> CmdResult {
    let settled = rows_settled(s, p, url, None, public)?;
    add_url_box(s, p, url, &settled)
}

/// Adds the rows of a box `settled` from `p`: read here on the command line; a plugin's command on
/// the desktop, and the browser, leave them to the app, which reads them off the frame.
fn add_url_box(s: &mut Session, p: &Value, url: &str, settled: &WindowAsked) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    refuse_window_step(s, url, "a box")?;
    #[cfg(not(target_arch = "wasm32"))]
    if !s.leave_downloads {
        let read = read_cog_window(settled)?;
        // A Cancel during the read's last step (a box's GeoTIFF written) still adds nothing.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        return add_window(s, p, read);
    }
    let mut asked = p.clone();
    asked["url"] = json!(url);
    // `"view"` is the view now, as for a window ([`window_settled`]).
    s.window_view = is_view(p.get("bbox")).then_some(settled.bbox);
    let queued = s.request_url(&asked);
    s.window_view = None;
    queued
}

/// Whether `p` asks for the rows of a box of a GrADS grid by its `.ctl` address (`"bbox"`, not
/// `false`, #3888).
pub fn asks_grads_box(p: &Value) -> bool {
    p.get("bbox").is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)) && ps(p, "url").map(str::trim).is_some_and(is_grads_address)
}

/// The rows of a box of a GrADS grid by its `.ctl` address (`p`, a `layer.addUrl` with `"bbox"`),
/// checked on the frame, which holds the view (`"view"` is `seen` when given): what
/// [`read_grads_box_until`] needs, on any thread. `public`: the address may reach only the internet.
fn grads_box_settled(s: &Session, p: &Value, url: &str, seen: Option<[f64; 4]>, public: bool) -> Result<WindowAsked, String> {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    // What a box of a grid doesn't read: no coarser levels, scan or tiles, one variable, and none of
    // the keys of a GRIB file, a table, a PDF or a coverage.
    let unread: Vec<&str> = WINDOW_UNREAD
        .iter()
        .copied()
        .chain(["cellSize", "as", "whole", "cog", "cube", "scaled", "allPages"])
        .chain(["bytes", "format", "pdfLayers", "fields", "columns", "coverageCrs"])
        .filter(|k| p.get(*k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)))
        .collect();
    if !unread.is_empty() {
        return Err(format!(
            "{url}: the rows of a box of a GrADS grid (\"bbox\" with a .ctl address) don't read {}: leave it out",
            unread.join(", ")
        ));
    }
    let bbox = window_box(s, p, seen).map_err(|e| format!("{url}: {e}"))?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let public = public || cache::ceiling_for(url) == Reach::Public;
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    let grads = Some(GradsBox { public, anonymous, undef: super::raster::grads_undef(p)? });
    Ok(WindowAsked { url: url.to_string(), bbox, cell: None, name, bands: None, auto_cell: false, rows: None, grads, scaled: false })
}

/// What a box of a GrADS grid asks for once its descriptor `ctl` came from `here`: the data file's
/// address and name, the descriptor, and the rows of the box, in the grid's longitudes
/// ([`box_in_file_longitudes`]). A box outside the grid, or across its seam, is refused.
fn grads_box_plan(
    asked: &WindowAsked,
    here: &str,
    ctl: &[u8],
    public: bool,
) -> Result<(String, String, rustgis_data::raster::grads::Descriptor, rustgis_data::raster::grads::BoxRows), String> {
    // The grid's own size isn't what is read: the box's cells are checked when they are.
    let (data_url, name) = grads_data_file(here, ctl, public, usize::MAX, usize::MAX)?;
    let named = |e: String| grads_failed(&asked.url, e);
    let d = rustgis_data::raster::grads::Descriptor::parse_bytes(ctl).map_err(|e| named(e.to_string()))?;
    let ([west, _, east, _], [w, s, e, n]) = (d.edges(), asked.bbox);
    let (bw, be) = box_in_file_longitudes(w, e, west, east).map_err(named)?;
    let mut plan = d.box_rows([bw, s, be, n]).map_err(|e| named(e.to_string()))?;
    // A box of the whole world, laid from the grid's west edge, reaches past it too.
    if e - w >= 360.0 - 1e-9 && east - west < 360.0 - 1e-9 && !plan.cut.contains(&"west") {
        plan.cut.insert(0, "west");
    }
    let (len, most) = (plan.last - plan.first + 1, crate::render::rustgis_tiles::cache::MAX_DOWNLOAD);
    if len > most as u64 {
        return Err(named(format!(
            "the box's rows take {len} bytes of its data file, more than one download may hold ({most}): take a box with fewer rows"
        )));
    }
    Ok((data_url, name, d, plan))
}

/// The box of a GrADS grid read from `run`, its rows ([`grads_box_plan`]), made the layer the
/// project keeps, as a GeoTIFF of the box, as a window is ([`CogWindow`]). `run` holds the rows at
/// `within`, and `whole` says why the data file came whole instead. `go_on` (the app's Cancel) is
/// looked at before the cells are read and before the GeoTIFF is written, and the read looks at its
/// own Cancel at each row. Writing the GeoTIFF is one step: a Cancel then is heard once it is made.
///
/// Memory: the box's grid (4 bytes a cell) beside `run`, which is freed before the GeoTIFF is
/// written: at most the larger of `run` and the GeoTIFF, with one grid.
fn grads_box_window(
    asked: &WindowAsked,
    g: &GradsBox,
    (d, plan): (&rustgis_data::raster::grads::Descriptor, &rustgis_data::raster::grads::BoxRows),
    (run, within): (Vec<u8>, std::ops::Range<usize>),
    whole: Option<String>,
    go_on: &dyn Fn() -> Result<(), String>,
) -> Result<CogWindow, String> {
    use rustgis_data::raster::grads;
    let named = |e: String| grads_failed(&asked.url, e);
    let file = url_file_name_parts(&asked.url).0;
    let stem = Path::new(&file).file_stem().and_then(|n| n.to_str()).filter(|n| !n.is_empty()).unwrap_or("grads").to_string();
    go_on()?;
    let octets = run.get(within).unwrap_or_default();
    let fetched = octets.len();
    let mut r = grads::read_box(d, &stem, plan, octets, rustgis_data::raster::max_samples()).map_err(|e| named(e.to_string()))?;
    drop(run);
    if !g.undef {
        grads::keep_undef(&mut r);
    }
    let (rows, of) = plan.rows_of(d);
    let read = whole.unwrap_or_else(|| {
        format!("{rows} of the grid's {of} rows were fetched by range ({fetched} bytes of its data file) and cut to the box")
    });
    let mut notes = vec![read.into()];
    if !plan.cut.is_empty() {
        notes.push(format!("the box reaches past the grid's {} edge(s): it is cut to the grid", plan.cut.join(", ")).into());
    }
    go_on()?;
    rustgis_data::progress::check().map_err(|e| named(e.to_string()))?;
    let bytes = rustgis_data::raster::geotiff::write_all(&r).map_err(|e| named(e.to_string()))?;
    let name = asked.name.clone().unwrap_or_else(|| stem.clone());
    let layer = rustgis_map::RasterLayer::from_written(r, format!("{stem}.tif"), bytes);
    Ok(CogWindow { name, layer, notes, answer: None })
}

/// A data file downloaded whole for a box ([`grads_box_whole`]) that failed to come, said as
/// [`grads_data_failed`] says it, its limit the whole download's.
fn grads_whole_failed(data_url: &str, name: &str, e: String) -> String {
    let context = format!("GrADS descriptor: its data file {name} couldn't be fetched");
    // What a native timeout may mean (the browser has none of its own).
    #[cfg(not(target_arch = "wasm32"))]
    let e = crate::render::rustgis_tiles::cache::large_file_hint(e);
    grads_failed(data_url, rustgis_data::error::ErrorCode::with_context(&e, context))
}

/// [`grads_box_window`] from the whole data file `data`, downloaded because its server doesn't
/// answer ranges: the box's rows are read where they lie in it, a sequential record's marker checked
/// first, and that it came whole is said.
fn grads_box_whole(
    asked: &WindowAsked,
    g: &GradsBox,
    planned: (&rustgis_data::raster::grads::Descriptor, &rustgis_data::raster::grads::BoxRows),
    (data_url, name): (&str, &str),
    data: Vec<u8>,
    go_on: &dyn Fn() -> Result<(), String>,
) -> Result<CogWindow, String> {
    if is_html_page(&data) {
        return Err(grads_data_page(data_url, name));
    }
    let (d, plan) = planned;
    let place = |at: u64| usize::try_from(at).unwrap_or(usize::MAX).min(data.len());
    if let Some(at) = plan.marker {
        let marker = data.get(place(at)..place(at.saturating_add(4))).unwrap_or_default();
        d.check_marker(marker).map_err(|e| grads_failed(&asked.url, e.to_string()))?;
    }
    let within = place(plan.first)..place(plan.last.saturating_add(1));
    let note = format!(
        "{}, so its data file {name} was downloaded whole ({} bytes) and cut to the box",
        crate::render::rustgis_tiles::cache::NO_RANGES,
        data.len()
    );
    grads_box_window(asked, g, planned, (data, within), Some(note), go_on)
}

/// Reads the rows of a box of a GrADS grid by its `.ctl` address ([`grads_box_settled`], #3888): the
/// descriptor, then only the data file's rows that hold the box, in one range, cut to its columns
/// ([`grads_box_window`]); of a sequential file, its record's marker before them, a range of 4 bytes. A server that doesn't answer ranges has the data file downloaded whole
/// and cut to the same box, said once. The requests wait at most one
/// [`cache::BLOCKING_TIMEOUT`] together; `stop` (the app's Cancel) is looked at before each.
/// Needs no [`Session`].
///
/// [`cache::BLOCKING_TIMEOUT`]: crate::render::rustgis_tiles::cache::BLOCKING_TIMEOUT
#[cfg(not(target_arch = "wasm32"))]
fn read_grads_box_until(asked: &WindowAsked, g: &GradsBox, stop: &std::sync::atomic::AtomicBool) -> Result<CogWindow, String> {
    use crate::render::rustgis_tiles::{address::Reach, cache, cog};
    let url = asked.url.as_str();
    let until = std::time::Instant::now() + cache::BLOCKING_TIMEOUT;
    let stopped = || stop.load(std::sync::atomic::Ordering::Relaxed);
    let get = |u: &str, max: usize, ceiling: Reach| -> Result<cache::Fetched, String> {
        if stopped() {
            return Err(cog::STOPPED.to_string());
        }
        let fetch_u = crate::service_logins::fetch_url(g.anonymous, u);
        let fetched = cache::download_blocking_with_origin_within(&fetch_u, max, shared_wait_left(until)?, &[], ceiling);
        // A transfer cut short by Cancel is said as stopped, whatever its own error.
        if fetched.is_err() && stopped() {
            return Err(cog::STOPPED.to_string());
        }
        fetched
    };
    let first = if g.public { Reach::Public } else { Reach::Local };
    let max = usize::try_from(rustgis_data::raster::grads::MAX_DESCRIPTOR_BYTES).unwrap_or(usize::MAX);
    let ctl = get(url, max, first).map_err(|e| grads_failed(url, cache::large_file_hint(e)))?;
    let here = ctl.origin.clone().without_anonymous();
    let (data_url, name, d, plan) = grads_box_plan(asked, here.url(), &ctl.bytes, g.public)?;
    let go_on = || if stopped() { Err(cog::STOPPED.to_string()) } else { Ok(()) };
    let range = |(first, last): (u64, u64)| {
        let ranged = ranged_address(&data_url, (first, last));
        let len = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
        get(&ranged, len, here.reach()).map(|f| f.bytes).map_err(|e| range_failed(&ranged, e))
    };
    let run = match plan.marker.map(|at| range((at, at + 3))).transpose() {
        Ok(marker) => {
            if let Some(marker) = marker {
                d.check_marker(&marker).map_err(|e| grads_failed(url, e.to_string()))?;
            }
            range((plan.first, plan.last))
        }
        Err(e) => Err(e),
    };
    match run {
        Ok(run) => {
            let within = 0..run.len();
            grads_box_window(asked, g, (&d, &plan), (run, within), None, &go_on)
        }
        Err(e) if e.contains(cache::NO_RANGES) => {
            let whole = get(&data_url, cache::MAX_DOWNLOAD, here.reach());
            let whole = whole.map_err(|e| grads_whole_failed(&data_url, &name, e))?;
            grads_box_whole(asked, g, (&d, &plan), (&data_url, &name), whole.bytes, &go_on)
        }
        Err(e) => Err(grads_data_failed(&data_url, &name, e)),
    }
}

/// The rows of a box of a GRIB record (`p`, a `layer.addUrl` with `"bytes"` and `"bbox"`), checked
/// on the frame, which holds the view (`"view"` is `seen` when given): what [`read_grib_rows_until`]
/// needs, on any thread. `public`: the address may reach only the internet (a plugin's).
fn rows_settled(s: &Session, p: &Value, url: &str, seen: Option<[f64; 4]>, public: bool) -> Result<WindowAsked, String> {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    let Some(range) = byte_range(p, url)? else { return Err("\"bbox\" with \"bytes\" needs the range".into()) };
    // The keys of other kinds of address, which a window doesn't read either ([`window_checks`]).
    let unread: Vec<&str> =
        WINDOW_UNREAD.iter().copied().filter(|k| p.get(*k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))).collect();
    if !unread.is_empty() {
        return Err(format!("{url}: the rows of a box (\"bbox\" with \"bytes\") don't read {}: leave it out", unread.join(", ")));
    }
    let bbox = match p.get("bbox").and_then(Value::as_array).map(|a| a.iter().map(Value::as_f64).collect::<Vec<_>>()).as_deref() {
        // Across the antimeridian (west greater than east): rows hold every longitude, so the box
        // is cut on each side of it and laid out as one (`grib::cut`).
        Some(&[Some(w), Some(so), Some(e), Some(n)]) if w > e => {
            // `[180, …, -180, …]` is no width at all.
            if !in_degrees([w, so, e, n]) || e + 360.0 <= w {
                return Err("bbox is [west, south, east, north] in degrees, or \"view\"".into());
            }
            [w, so, e, n]
        }
        _ => window_box(s, p, seen)?,
    };
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    let public = public || cache::ceiling_for(url) == Reach::Public;
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    let rows = Some(RowsAsked { range, public, anonymous });
    Ok(WindowAsked { url: url.to_string(), bbox, cell: None, name, bands: None, auto_cell: false, rows, grads: None, scaled: false })
}

/// Reads the rows of a box of a GRIB record ([`rows_settled`]): the record's first octets
/// ([`grib::HEAD`]), then the rest of its headers and its bitmap where they go on past those
/// ([`grib::Plan::More`], at most [`grib::HEAD_READS`] reads in all), then one range for the rows
/// of the box, cut to its columns. A record that can't be read by rows ([`grib::Plan::Whole`]) is
/// downloaded whole (the octets the headers' reads don't hold) and cut to the same box, and a note
/// says why. The layer keeps the box's cells as a GeoTIFF, as a window of a cloud-optimised
/// one does. Each request waits at most [`cache::BLOCKING_TIMEOUT`]. `stop` (the app's Cancel, or
/// its project closed) is looked at before each request; the app also stops a transfer under way
/// at its next bytes (the request's `Still`). Needs no [`Session`].
///
/// [`grib::HEAD`]: rustgis_data::raster::grib::HEAD
/// [`grib::Plan::Whole`]: rustgis_data::raster::grib::Plan::Whole
/// [`grib::Plan::More`]: rustgis_data::raster::grib::Plan::More
/// [`grib::HEAD_READS`]: rustgis_data::raster::grib::HEAD_READS
/// [`cache::BLOCKING_TIMEOUT`]: crate::render::rustgis_tiles::cache::BLOCKING_TIMEOUT
#[cfg(not(target_arch = "wasm32"))]
fn read_grib_rows_until(asked: &WindowAsked, rows: &RowsAsked, stop: &std::sync::atomic::AtomicBool) -> Result<CogWindow, String> {
    use crate::render::rustgis_tiles::{cache, cog};
    use rustgis_data::raster::grib;
    let url = asked.url.as_str();
    let (range, bbox) = (rows.range, asked.bbox);
    let named = |e: String| crate::sources::message_with_address(url, &e);
    let fetch = |first: u64, last: u64| -> Result<Vec<u8>, String> {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(named(cog::STOPPED.to_string()));
        }
        let ranged = ranged_address(url, (first, last));
        let fetch_ranged = crate::service_logins::fetch_url(rows.anonymous, &ranged);
        let len = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
        let bytes = if rows.public {
            cache::download_public_within(&fetch_ranged, len, cache::BLOCKING_TIMEOUT)
        } else {
            cache::download_blocking_within(&fetch_ranged, len, cache::BLOCKING_TIMEOUT)
        };
        // A transfer cut short by Cancel is said as stopped, whatever its own error.
        if bytes.is_err() && stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(named(cog::STOPPED.to_string()));
        }
        let bytes = bytes.map_err(|e| range_failed(&ranged, e)).map_err(named)?;
        if bytes.len() != len {
            return Err(named(format!("the server answered {} octets of the {len} asked for (octets {first} to {last})", bytes.len())));
        }
        Ok(bytes)
    };
    let len = range.1 - range.0 + 1;
    let head_end = range.0 + len.min(grib::HEAD) - 1;
    let mut head = fetch(range.0, head_end)?;
    check_range_answer(&ranged_address(url, (range.0, head_end)), &head).map_err(named)?;
    let file = url_file_name(&ranged_address(url, range), &head).map_err(named)?;
    let stem = Path::new(&file).file_stem().and_then(|n| n.to_str()).unwrap_or("raster");
    let octets = |n: u64| if n >= 1_000_000 { format!("{:.1} MB", n as f64 / 1e6) } else { format!("{} kB", n.div_ceil(1000)) };
    let data = |e: rustgis_data::DataError| named(e.to_string());
    // Headers longer than the first read, or a bitmap: read on where the section lengths say,
    // each read appended, at most `HEAD_READS` in all.
    let mut reads = 1;
    let plan = loop {
        match grib::plan(&head, len, bbox).map_err(data)? {
            grib::Plan::More(n) if reads < grib::HEAD_READS => {
                let more = fetch(range.0 + head.len() as u64, range.0 + n - 1)?;
                head.try_reserve_exact(more.len()).map_err(|_| named("the record's headers are more than memory allows".into()))?;
                head.extend_from_slice(&more);
                reads += 1;
            }
            grib::Plan::More(_) => break Err(format!("headers in more than {} reads can't be read row by row", grib::HEAD_READS)),
            grib::Plan::Whole(why) => break Err(why),
            grib::Plan::Rows(rows) => break Ok(rows),
        }
    };
    let (r, note) = match plan {
        Ok(rows) => {
            // A record no longer than its first read is all here already.
            let here = usize::try_from(rows.run.0).ok().zip(usize::try_from(rows.run.1).ok()).and_then(|(a, b)| head.get(a..=b));
            let (run, read) = match here {
                Some(run) => (run.to_vec(), head.len()),
                None => {
                    let run = fetch(range.0 + rows.run.0, range.0 + rows.run.1)?;
                    let read = head.len() + run.len();
                    (run, read)
                }
            };
            let r = rows.read(&run, stem).map_err(data)?;
            (r, format!("read {} of {} rows ({} of {})", rows.rows.0, rows.rows.1, octets(read as u64), octets(len)))
        }
        Err(why) => {
            // The octets not read yet, after those the headers' reads hold: never read twice.
            if (head.len() as u64) < len {
                let rest = fetch(range.0 + head.len() as u64, range.1)?;
                head.try_reserve_exact(rest.len()).map_err(|_| named("the record is more than memory allows".into()))?;
                head.extend_from_slice(&rest);
            }
            let whole = head;
            let r = grib::read_bytes(&whole, stem).and_then(|r| grib::cut(r, bbox)).map_err(data)?;
            (r, format!("{why}: the whole record was downloaded ({}) and cut to the box", octets(len)))
        }
    };
    let bytes = rustgis_data::raster::geotiff::write_all(&r).map_err(data)?;
    let name = asked.name.clone().unwrap_or_else(|| stem.to_string());
    let mut layer = rustgis_map::RasterLayer::from_written(r, format!("{stem}.tif"), bytes);
    // Where the cells came from, saved with them: the address, the range and the box.
    layer.rows = Some(rustgis_map::RowsOf { url: url.to_string(), bytes: [range.0, range.1], bbox });
    Ok(CogWindow { name, layer, notes: vec![note.into()], answer: None })
}

/// Whether a Shapefile's part other than its `.dbf` can be done without: it isn't there (404 or
/// 410, or 403, which S3 answers for a missing object to those who can't list the bucket). A 403
/// to an address read with keys ([`keyed`]) fails instead, as they may not cover the part.
fn part_not_there(ext: &str, url: &str, e: &str) -> bool {
    ext != "dbf"
        && match crate::render::rustgis_tiles::cache::http_status(e) {
            Some(404 | 410) => true,
            Some(403) => !keyed(url),
            _ => false,
        }
}

/// The statuses a Shapefile's part answers when it isn't there ([`part_not_there`]): expected, so
/// they are noted once per server rather than recorded as failed requests.
fn part_absences(ext: &str, url: &str) -> &'static [u16] {
    match ext {
        "dbf" => &[],
        _ if keyed(url) => &[404, 410],
        _ => &[404, 410, 403],
    }
}

/// Whether an address is read with keys: one with a user and password, or whose query holds a key,
/// token or signature (what `sources::redact` takes out), or a saved S3 connection.
fn keyed(url: &str) -> bool {
    // A user and password, or a key, token or signature in the query, is what redaction takes out;
    // a query like `?v=2` carries none.
    // (Redaction drops a fragment too, which carries no key.)
    // (A trailing `?` or `&`, which redaction drops too, carries none either.)
    let bare = url.split('#').next().unwrap_or(url).trim_end_matches(['?', '&']);
    crate::sources::redact(bare) != bare || rustgis_data::s3_address::is_wrapper(url)
}

/// A part that arrived: itself, or `None` for an optional one that a web page answered for (an
/// error for the `.dbf`, which can't be done without).
fn page_part(ext: &str, b: Vec<u8>) -> Result<Option<Vec<u8>>, String> {
    match (is_web_page(&b), ext) {
        (false, _) => Ok(Some(b)),
        (true, "dbf") => Err("a web page answered, not a .dbf".into()),
        (true, _) => Ok(None),
    }
}

/// Whether downloaded bytes are a web page, not a Shapefile's part: a site that serves its page for
/// any address it doesn't have. A required part (`.shp`, `.dbf`) answered so fails; an optional
/// one is done without, as one that isn't there.
fn is_web_page(b: &[u8]) -> bool {
    b.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'<')
}

/// Whether downloaded bytes are a zip archive (its first local file header).
fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// A Shapefile's `.shp` or part that failed, named by its address without its keys or signature
/// (the `.shp`'s query, which the parts carry too).
fn part_failed(url: &str, e: String) -> String {
    let why = status_hint(url, &e);
    format!("{}{why}", crate::sources::message_with_address(url, &e))
}

/// What a Shapefile's 403 may mean: S3 answers a signed request for a file that isn't there as it
/// answers a signature that doesn't cover it, and an unsigned one for a missing file so too.
fn status_hint(url: &str, e: &str) -> &'static str {
    match crate::render::rustgis_tiles::cache::http_status(e) {
        Some(403) if keyed(url) => {
            " (to an address read with keys, this may also mean the file isn't there, or that the keys or signature don't cover it: a presigned address signs one file, so a Shapefile's parts need addresses of their own; zip them and add the zip)"
        }
        Some(403) => " (S3 also answers this for a file that isn't there, to those who can't list its bucket)",
        _ => "",
    }
}

/// A part's download error, saying that a size limit is what was left of the one the Shapefile's
/// files share (a part is fetched within what the `.shp` and the parts before it left).
fn over_shared_limit(e: String) -> String {
    if e.starts_with("larger than ") { format!("{e}, what the .shp and the parts before it left of the download limit") } else { e }
}

/// What a Shapefile added by its `.shp` address (#1238) was read without, said: its `.shx`, `.prj`
/// or `.cpg` when they weren't found beside it. The address is said without its keys or signature;
/// a `crs` given (`p`) stands for the `.prj`.
fn parts_left_out(url: &str, bytes: &[u8], p: &Value) -> Option<String> {
    rustgis_data::io::shapefile_part_urls(url)?;
    let given_crs = ps(p, "crs").is_some_and(|c| !c.trim().is_empty());
    // Each Shapefile by its name: a zip the address answered with may hold several (the first
    // few named, the rest counted).
    const NAMED: usize = 5;
    // With `layer`, only the Shapefile added is said, picked as the read layers are (by its name
    // or its last word).
    let want = ps(p, "layer").map(str::trim).filter(|w| !w.is_empty());
    let picked = |shp: &str| {
        let stem = Path::new(shp).file_stem().and_then(|s| s.to_str()).unwrap_or(shp);
        want.is_none_or(|w| stem.eq_ignore_ascii_case(w) || stem.rsplit(' ').next().is_some_and(|l| l.eq_ignore_ascii_case(w)))
    };
    let lacking: Vec<_> = rustgis_data::io::shapefile_zip_lacks(bytes).into_iter().filter(|(shp, _)| picked(shp)).collect();
    let more = lacking.len().saturating_sub(NAMED);
    let mut said: Vec<String> = lacking
        .into_iter()
        .take(NAMED)
        // A name from the archive, without control characters and at most 80 characters.
        .map(|(shp, lacks)| {
            let shp: String = shp.chars().filter(|c| !c.is_control()).collect();
            (if shp.chars().count() > 80 { format!("{}…", shp.chars().take(79).collect::<String>()) } else { shp }, lacks)
        })
        .map(|(shp, lacks)| {
            let names = lacks.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ");
            let crs = if lacks.contains(&"prj") && !given_crs { "; its coordinates are read as longitude/latitude" } else { "" };
            let them = if lacks.len() == 1 { "it" } else { "them" };
            format!(
                "{shp}: no {names} found or readable beside it ({} of 3 optional files missing), so it was read without {them}{crs}",
                lacks.len()
            )
        })
        .collect();
    if more > 0 {
        said.push(format!("and {more} more Shapefiles without some of theirs"));
    }
    (!said.is_empty()).then(|| format!("{}: {}", crate::sources::address_in_message(url), said.join("; ")))
}

/// Where a Shapefile's parts are asked for once its `.shp` has answered ([`shapefile_parts_after`]).
pub(crate) struct PartsAfter {
    /// Each part's extension and address.
    pub(crate) parts: Vec<(&'static str, String)>,
    /// How far the parts may reach.
    pub(crate) reach: crate::render::rustgis_tiles::address::Reach,
}

/// An address's query (without its fragment), or nothing.
fn address_query(url: &str) -> &str {
    let url = url.split('#').next().unwrap_or(url);
    url.find('?').map_or("", |i| &url[i..])
}

/// Whether a redirect from `from` to `to` stayed on the same server: the same web origin, or the
/// same one moved from `http` to `https`. Not for an address without a web origin (`s3://`, a saved
/// S3 connection's): its parts stay beside it.
fn same_server(from: &str, to: &str) -> bool {
    use crate::render::rustgis_tiles::logins::origin;
    match (origin(from), origin(to)) {
        (Some(from), Some(to)) => from == to || from.strip_prefix("http://").is_some_and(|f| to.strip_prefix("https://") == Some(f)),
        _ => false,
    }
}

/// Where a Shapefile's parts are asked for once its `.shp` has answered from `here` (after any
/// redirect; `url` is the address given, without an anonymous-read mark):
/// - beside the `.shp` where it answered, when the redirect stayed on the same server and the
///   final address names a `.shp` with the query given (#4586): a Shapefile moved to another
///   folder, a redirect left at its old address. After a redirect, the parts reach no further than
///   the `.shp` did (without one, as far as the request may, as before);
/// - otherwise beside the address given, as before (#1238): a redirect to another server (a CDN,
///   a storage, Git LFS's), a final address that names no `.shp` (a download service's own address
///   for that one file) or whose query the redirect changed (a signature for that one file, which
///   the parts can't carry). There the server answers each part's own address, which may redirect
///   it in turn.
///
/// A request restricted to public addresses checks each part's address against that reach.
pub(crate) fn shapefile_parts_after(
    url: &str,
    here: &crate::render::rustgis_tiles::address::Origin,
    public: bool,
) -> Result<PartsAfter, String> {
    use crate::render::rustgis_tiles::address::Reach;
    let ceiling = if public { Reach::Public } else { Reach::Local };
    let beside_here = rustgis_data::io::shapefile_part_urls(here.url())
        .filter(|_| same_server(url, here.url()) && address_query(here.url()) == address_query(url));
    let after = match beside_here {
        Some(parts) if here.url() != url => PartsAfter { parts, reach: here.clone().narrow_reach(ceiling).reach() },
        Some(parts) => PartsAfter { parts, reach: ceiling },
        None => PartsAfter { parts: rustgis_data::io::shapefile_part_urls(url).unwrap_or_default(), reach: ceiling },
    };
    if public {
        for (_, part) in &after.parts {
            crate::render::rustgis_tiles::address::check_reach(part, after.reach).map_err(|e| part_failed(part, e))?;
        }
    }
    Ok(after)
}

/// What is left of a download's wait that its parts share, ending at `until`. Run out, the next
/// part isn't asked for (a zero timeout may mean none): that is the download's own deadline, so
/// it is a network timeout, said with where a large file goes instead (#4972).
#[cfg(not(target_arch = "wasm32"))]
fn shared_wait_left(until: std::time::Instant) -> Result<std::time::Duration, String> {
    use crate::render::rustgis_tiles::cache;
    match until.saturating_duration_since(std::time::Instant::now()) {
        w if w.is_zero() => Err(cache::large_file_hint(rustgis_data::error::ErrorCode::NetworkTimeout.message("timed out"))),
        w => Ok(w),
    }
}

/// A Shapefile by its `.shp` address, waited for (#1238): the `.shp`, then its `.dbf`, `.shx`,
/// `.prj` and `.cpg` where [`shapefile_parts_after`] says (each but the `.dbf` only when it is
/// there), zipped, within one download's budget together.
#[cfg(not(target_arch = "wasm32"))]
fn download_shapefile_blocking_with(url: &str, public: bool, anonymous: bool) -> Result<Vec<u8>, String> {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    // One wait for all the parts together, as for one download.
    let until = std::time::Instant::now() + cache::BLOCKING_TIMEOUT;
    // Past it, a part isn't asked for at all (a zero timeout may mean none), and a timeout says
    // where a large file goes instead.
    let within = |u: &str, max: usize, omit: &'static [u16], ceiling: Reach| {
        let fetch_u = crate::service_logins::fetch_url(anonymous, u);
        let w = shared_wait_left(until)?;
        cache::download_blocking_with_origin_within(&fetch_u, max, w, omit, ceiling).map_err(cache::large_file_hint)
    };
    let ceiling = if public { Reach::Public } else { Reach::Local };
    let fetched = within(url, cache::MAX_DOWNLOAD, &[], ceiling).map_err(|e| part_failed(url, e))?;
    let (here, shp) = (fetched.origin.without_anonymous(), fetched.bytes);
    // Already zipped (a server answering the address with its parts): read as it is.
    if is_zip(&shp) {
        return Ok(shp);
    }
    if is_web_page(&shp) {
        return Err(part_failed(url, "a web page answered, not a .shp".into()));
    }
    let name = url_file_name(url, &shp).map_err(|e| part_failed(url, e))?;
    let after = shapefile_parts_after(url, &here, public)?;
    let mut left = cache::MAX_DOWNLOAD.saturating_sub(shp.len());
    let mut got = Vec::new();
    for (ext, u) in after.parts {
        match within(&u, left, part_absences(ext, &u), after.reach).and_then(|f| page_part(ext, f.bytes)) {
            Ok(None) => {}
            Ok(Some(b)) => {
                left = left.saturating_sub(b.len());
                got.push((ext, b));
            }
            Err(e) if part_not_there(ext, &u, &e) => {}
            Err(e) => return Err(part_failed(&u, over_shared_limit(e))),
        }
    }
    cache::check_still(&cache::current_still())?;
    zipped_within(&name, shp, got, left).map_err(|e| part_failed(url, e))
}

/// The GrADS data file at `url` and the descriptor given for it as text (`"ctl"`, #3888): its name
/// in the address, and the text ([`super::raster::grads_ctl`]); `None` when no `"ctl"` is given.
/// The address is downloaded whole, as any file is, and read with the text.
pub fn grads_given<'a>(p: &'a Value, url: &str) -> Result<Option<(String, &'a str)>, String> {
    let name = url_file_name_parts(url).0;
    Ok(super::raster::grads_ctl(p, &name)?.map(|ctl| (name, ctl)))
}

/// Whether `url` is a GrADS descriptor's (`.ctl`) address: its data file is fetched beside it
/// ([`download_grads`]).
fn is_grads_address(url: &str) -> bool {
    rustgis_data::raster::grads::is_descriptor_name(&url_file_name_parts(url).0)
}

/// What a GrADS descriptor fetched by address (`ctl`) asks for next: its data file's address and
/// name, once it is read and its grid is checked against what a raster holds (at most `cells`
/// cells), so a grid too large to read is refused before its data file is asked for. `url` is where
/// the descriptor answered (after any redirect, without an anonymous-read mark): the data file is
/// beside it. A data file that couldn't fit in `room` bytes (its header and one time, at least)
/// isn't asked for either. A request restricted to public addresses checks the data file's address
/// too, as the descriptor's (named in the descriptor's text, it can't be known before).
fn grads_data_file(url: &str, ctl: &[u8], public: bool, room: usize, cells: usize) -> Result<(String, String), String> {
    use rustgis_data::raster::grads::Descriptor;
    if is_web_page(ctl) {
        return Err(grads_failed(url, "a web page answered, not a .ctl".into()));
    }
    let d = Descriptor::parse_bytes(ctl).map_err(|e| grads_failed(url, e.to_string()))?;
    d.check_size(cells).map_err(|e| grads_failed(url, e.to_string()))?;
    let data = d.data_file_url(url).map_err(|e| grads_failed(url, e.to_string()))?;
    if let Some(least) = d.min_data_bytes().filter(|least| usize::try_from(*least).map_or(true, |l| l > room)) {
        let name = &d.data_file;
        return Err(grads_failed(
            &data,
            format!(
                "GrADS descriptor: its data file {name} is at least {least} bytes, more than the download limit leaves for it ({room})"
            ),
        ));
    }
    // Defence in depth: the data address is the descriptor's own address with one file name in
    // place of another (host, port and query kept), so it is as reachable as the descriptor,
    // which a public-restricted request has already had checked before it was fetched.
    if public {
        crate::render::rustgis_tiles::address::check(&data, Some(url)).map_err(|e| grads_failed(&data, e))?;
    }
    Ok((data, d.data_file))
}

/// Whether a data file's bytes are a web page (an error page answered with a 200), not a grid:
/// one that starts, past blanks, with an HTML document's opening. A grid's first byte may be `<`,
/// so only a page's own tags count.
pub(crate) fn is_html_page(b: &[u8]) -> bool {
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    let start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    let head: Vec<u8> = b[start..].iter().take(14).map(u8::to_ascii_lowercase).collect();
    [&b"<!doctype html"[..], b"<html", b"<head", b"<body"].iter().any(|tag| head.starts_with(tag))
}

/// A data file that is a web page, said as its failure.
fn grads_data_page(data_url: &str, name: &str) -> String {
    grads_data_failed(data_url, name, "a web page answered, not a data file".into())
}

/// A GrADS descriptor's data file that failed to come, named by its address.
fn grads_data_failed(data_url: &str, name: &str, e: String) -> String {
    let e = if e.starts_with("larger than ") { format!("{e}, what the .ctl left of the download limit") } else { e };
    let context = format!("GrADS descriptor: its data file {name} couldn't be fetched");
    grads_failed(data_url, rustgis_data::error::ErrorCode::with_context(&e, context))
}

/// A GrADS descriptor's or its data file's failure, named by its address without its keys or
/// signature, with what a 403 may mean ([`status_hint`] says it for a Shapefile's parts).
fn grads_failed(url: &str, e: String) -> String {
    let why = match crate::render::rustgis_tiles::cache::http_status(&e) {
        Some(403) if keyed(url) => {
            " (to an address read with keys, this may also mean the file isn't there, or that the keys or signature don't cover it: a presigned address signs one file, so the descriptor's data file needs a signature of its own)"
        }
        Some(403) => " (S3 also answers this for a file that isn't there, to those who can't list its bucket)",
        _ => "",
    };
    format!("{}{why}", crate::sources::message_with_address(url, &e))
}

/// A GrADS descriptor by its `.ctl` address, waited for (#3888): the descriptor, then the data file
/// it names beside it, held as one ([`rustgis_data::raster::grads::pack`]) within one download's
/// budget together. The data file is downloaded whole.
#[cfg(not(target_arch = "wasm32"))]
fn download_grads_blocking_with(url: &str, public: bool, anonymous: bool) -> Result<Vec<u8>, String> {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    use rustgis_data::raster::grads::{MAX_DESCRIPTOR_BYTES, PACK_FRAMING, pack};
    // One wait for both together, as for one download.
    let until = std::time::Instant::now() + cache::BLOCKING_TIMEOUT;
    let within = |u: &str, max: usize, ceiling: Reach| {
        let fetch_u = crate::service_logins::fetch_url(anonymous, u);
        let w = shared_wait_left(until)?;
        cache::download_blocking_with_origin_within(&fetch_u, max, w, &[], ceiling).map_err(cache::large_file_hint)
    };
    let ceiling = if public { Reach::Public } else { Reach::Local };
    let ctl = within(url, MAX_DESCRIPTOR_BYTES as usize, ceiling).map_err(|e| grads_failed(url, e))?;
    // The data file is beside the descriptor where it answered (it may have been moved), and
    // reaches no further than it did.
    let here = ctl.origin.clone().without_anonymous();
    let room = cache::MAX_DOWNLOAD.saturating_sub(ctl.bytes.len() + PACK_FRAMING);
    let (data_url, name) = grads_data_file(here.url(), &ctl.bytes, public, room, rustgis_data::raster::max_samples())?;
    let data = within(&data_url, room, here.reach()).map_err(|e| grads_data_failed(&data_url, &name, e))?.bytes;
    if is_html_page(&data) {
        return Err(grads_data_page(&data_url, &name));
    }
    cache::check_still(&cache::current_still())?;
    pack(data, &ctl.bytes).map_err(|e| grads_failed(url, e.to_string()))
}

/// [`download_grads_blocking_with`] as callbacks, off the frame (the desktop app and the browser):
/// `done` gets the descriptor and its data file held as one, within `max` bytes together.
fn download_grads(url: &str, public: bool, max: usize, done: crate::render::rustgis_tiles::cache::Done) {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    use rustgis_data::raster::grads::{MAX_DESCRIPTOR_BYTES, PACK_FRAMING, pack};
    let url = url.to_string();
    let first = url.clone();
    // An address given as read anonymously (marked so) asks for its data file the same way.
    let anonymous = crate::render::rustgis_tiles::s3::split_anonymous(&url).1;
    let on_ctl: cache::FetchedDone = Box::new(move |r| {
        let ctl = match r {
            Ok(ctl) => ctl,
            Err(e) => return done(Err(grads_failed(&url, e))),
        };
        // The data file is beside the descriptor where it answered (it may have been moved), and
        // reaches no further than it did.
        let here = ctl.origin.clone().without_anonymous();
        let room = max.saturating_sub(ctl.bytes.len() + PACK_FRAMING);
        let (data_url, name) = match grads_data_file(here.url(), &ctl.bytes, public, room, rustgis_data::raster::max_samples()) {
            Ok(next) => next,
            Err(e) => return done(Err(e)),
        };
        let from = crate::service_logins::fetch_url(anonymous, &data_url);
        let on_data: cache::FetchedDone = Box::new(move |r| {
            done(match r {
                Ok(data) if is_html_page(&data.bytes) => Err(grads_data_page(&data_url, &name)),
                Ok(data) => pack(data.bytes, &ctl.bytes).map_err(|e| grads_failed(&url, e.to_string())),
                Err(e) => Err(grads_data_failed(&data_url, &name, e)),
            })
        });
        cache::download_limited_reaching_with_origin(&from, room, None, here.reach(), on_data);
    });
    let limit = usize::try_from(MAX_DESCRIPTOR_BYTES).unwrap_or(usize::MAX).min(max);
    let ceiling = if public { Reach::Public } else { Reach::Local };
    cache::download_limited_reaching_with_origin(&first, limit, None, ceiling, on_ctl);
}

/// Downloads a file the user named by its address off the frame, as `cache::download_limited`
/// does, for the app to add when it lands: a Shapefile's `.shp` address brings its `.dbf`, `.shx`,
/// `.prj` and `.cpg` too, one after another, and `done` gets them zipped (#1238), within `max`
/// bytes together.
pub fn download_data(url: &str, max: usize, done: crate::render::rustgis_tiles::cache::Done) {
    download_data_from(url, false, max, done);
}

/// Like [`download_data`], restricting network connections to public internet addresses when `public`
/// is `true` (an address named by a web document rather than directly by the user).
pub fn download_data_from(url: &str, public: bool, max: usize, done: crate::render::rustgis_tiles::cache::Done) {
    download_data_picking(url, public, None, max, done);
}

/// Like [`download_data_from`], for Add Data From URL's `"layer"` (`layer`): of a zip, only the
/// members it picks are fetched, by range, where the server answers ranges (#5084), and `done`
/// gets them zipped; elsewhere the whole archive, as before.
pub fn download_data_picking(url: &str, public: bool, layer: Option<&str>, max: usize, done: crate::render::rustgis_tiles::cache::Done) {
    use crate::render::rustgis_tiles::cache;
    if let Some(want) = super::zip_range::wanted(url, layer, false) {
        let ceiling =
            if public { crate::render::rustgis_tiles::address::Reach::Public } else { crate::render::rustgis_tiles::address::Reach::Local };
        // Each request counts into the download's progress, as its first does.
        let progress = cache::current_progress();
        let counted = progress.clone();
        let get: super::zip_range::Get = std::sync::Arc::new(move |u: &str, max: usize, done: cache::FetchedDone| {
            cache::with_progress(counted.clone(), || cache::download_limited_reaching_with_origin(u, max, None, ceiling, done))
        });
        let at = url.to_string();
        let whole: super::zip_range::Whole = Box::new(move |done: cache::Done| {
            cache::with_progress(progress, || {
                if public { cache::download_public_limited(&at, max, done) } else { cache::download_limited(&at, max, done) }
            })
        });
        return super::zip_range::fetch(url.to_string(), want.to_string(), max, get, whole, done);
    }
    // Downloaded whole: what a read by range of it left out is no longer so.
    super::zip_range::forget_left_out(url);
    if is_grads_address(url) {
        return download_grads(url, public, max, done);
    }
    if rustgis_data::io::shapefile_part_urls(url).is_none() {
        return if public { cache::download_public_limited(url, max, done) } else { cache::download_limited(url, max, done) };
    }
    let shp_url = url.to_string();
    // An address given as read anonymously (marked so) asks for its parts the same way.
    let (plain, anonymous) = crate::render::rustgis_tiles::s3::split_anonymous(url);
    let plain = plain.to_string();
    let on_shp: cache::FetchedDone = Box::new(move |r| match r.and_then(|f| url_file_name(&shp_url, &f.bytes).map(|name| (name, f))) {
        // Already zipped: as it is.
        Ok((_, f)) if is_zip(&f.bytes) => done(Ok(f.bytes)),
        Ok((_, f)) if is_web_page(&f.bytes) => done(Err("a web page answered, not a .shp".into())),
        Ok((name, f)) => {
            let here = f.origin.without_anonymous();
            let after = match shapefile_parts_after(&plain, &here, public) {
                Ok(after) => after,
                Err(e) => return done(Err(e)),
            };
            let parts: Vec<_> = after.parts.into_iter().map(|(ext, u)| (ext, crate::service_logins::fetch_url(anonymous, &u))).collect();
            let left = max.saturating_sub(f.bytes.len());
            let public_parts = after.reach == crate::render::rustgis_tiles::address::Reach::Public;
            download_parts(name, f.bytes, parts.into_iter(), Vec::new(), left, public_parts, done);
        }
        // Name the complete known address before the app or session redacts this again.
        Err(e) => {
            let why = status_hint(&shp_url, &e);
            done(Err(format!("{}{why}", crate::sources::message_with_address(&shp_url, &e))))
        }
    });
    let ceiling =
        if public { crate::render::rustgis_tiles::address::Reach::Public } else { crate::render::rustgis_tiles::address::Reach::Local };
    cache::download_limited_reaching_with_origin(url, max, None, ceiling, on_shp);
}

/// A Shapefile's parts zipped, within the budget they were downloaded in (`left` being what is
/// still free): the archive's own records count too. It runs where the last part lands: on the
/// download thread natively, on the page's event loop in the web app (as the web app's loose
/// Shapefiles picked or dropped are zipped, #426).
fn zipped_within(name: &str, shp: Vec<u8>, got: Vec<(&'static str, Vec<u8>)>, left: usize) -> Result<Vec<u8>, String> {
    let max = got.iter().fold(shp.len().saturating_add(left), |n, (_, b)| n.saturating_add(b.len()));
    let zip = rustgis_data::io::zip_shapefile_parts(name, shp, got)?;
    if zip.len() > max {
        return Err(format!("larger than {max} bytes, zipped"));
    }
    Ok(zip)
}

/// The next of a Shapefile's parts for [`download_data`], then the zip once they are all in: the
/// steps of `download_shapefile_blocking_with` as callbacks, sharing its rules (`part_not_there`,
/// `part_failed`, `zipped_within`), so a change to one goes in both.
fn download_parts(
    name: String,
    shp: Vec<u8>,
    mut parts: std::vec::IntoIter<(&'static str, String)>,
    mut got: Vec<(&'static str, Vec<u8>)>,
    left: usize,
    public: bool,
    done: crate::render::rustgis_tiles::cache::Done,
) {
    let Some((ext, url)) = parts.next() else {
        done(zipped_within(&name, shp, got, left));
        return;
    };
    let next = url.clone();
    let omit = part_absences(ext, &url);
    let step: crate::render::rustgis_tiles::cache::Done = Box::new(move |r| match r.and_then(|b| page_part(ext, b)) {
        Ok(None) => download_parts(name, shp, parts, got, left, public, done),
        Ok(Some(b)) => {
            let left = left.saturating_sub(b.len());
            got.push((ext, b));
            download_parts(name, shp, parts, got, left, public, done);
        }
        Err(e) if part_not_there(ext, &url, &e) => download_parts(name, shp, parts, got, left, public, done),
        Err(e) => done(Err(part_failed(&url, over_shared_limit(e)))),
    });
    if public {
        crate::render::rustgis_tiles::cache::download_public_limited_omitting(&next, left, omit, step);
    } else {
        crate::render::rustgis_tiles::cache::download_limited_omitting(&next, left, omit, step);
    }
}

/// Why a file at `url` couldn't be opened to read in place, named by its address. A failure the
/// network gave (a time limit, a connection that couldn't be made) keeps its code first (#4972).
fn remote_open_failed(url: &str, e: &rustgis_data::DataError) -> String {
    let text = e.to_string();
    let text = if text.starts_with(url) { text } else { format!("{url}: {text}") };
    match e {
        rustgis_data::DataError::Network(cause, _) => cause.code().message(text),
        _ => text,
    }
}

/// Adds a FlatGeobuf or GeoParquet by its address as a layer read in place: a view's features at
/// a time, by range. The project keeps the address.
fn add_remote(s: &mut Session, p: &Value, url: &str, src: Box<dyn rustgis_data::source::FeatureSource>) -> CmdResult {
    // A layer read in place reads all its columns: "fields" is for a Parquet table (#3539).
    if fields_given(p).is_some() {
        return Err(format!("{}: {ONLY_PARQUET_TABLES}", crate::sources::address_in_message(url)));
    }
    let mut src = src;
    let parquet_crs = said_parquet_crs(s, p, url)?;
    read_in_given(src.as_mut(), parquet_crs).map_err(|e| format!("{}: {e}", crate::sources::address_in_message(url)))?;
    let columns = chosen_columns(p)?;
    read_chosen_columns(src.as_mut(), columns.as_deref()).map_err(|e| format!("{}: {e}", crate::sources::address_in_message(url)))?;
    let info = src.info().clone();
    // Read in place in longitude/latitude, where a local engineering drawing has no place (#1971).
    if src.coord_crs() == rustgis_data::raster::Crs::Engineering || rustgis_data::raster::Crs::names_engineering(&info.crs) {
        return Err(format!(
            "{}: a local engineering drawing, with no place on the globe, which an address is read from only in place; download it and add the file",
            crate::sources::address_in_message(url)
        ));
    }
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| info.name.clone());
    // Never on a drawing's map; framed on a map made for it.
    let moved = super::navigate::map_for_system(s, rustgis_data::raster::Crs::LonLat, &name);
    let empty_before = moved || super::map_is_empty(s);
    let mut layer = rustgis_map::source::SourceLayer::from_path(url.to_string(), None, src);
    layer.columns = columns.unwrap_or_default();
    layer.parquet_crs = parquet_crs;
    let unique = unique_name(s, &name);
    if info.format == "GeoParquet" && ps(p, "layer").is_some_and(|l| !l.trim().is_empty()) {
        parquet_url_layer_ignored(s, &unique);
    }
    for n in &info.notes {
        s.say(n.clone().prefixed(&unique));
    }
    let id = s.map_mut().add_streamed(unique.clone(), layer);
    if let Some(l) = s.map_mut().layer_mut(id) {
        l.dataset.zm_dropped = info.zm_dropped;
        l.dataset.crs_block = info.crs_block.clone();
    }
    s.active_layer = Some(id);
    let count = info.count.map(|c| c.to_string()).unwrap_or_else(|| "many".into());
    s.notify(format!("{unique}: {count} features, read in place by range from its address, a view at a time"), false);
    // Framed when it is the map's first layer, unless told to keep the view (a catalog's data for
    // the view, such as Overture's).
    if b(p, "zoom").unwrap_or(empty_before) && !info.extent.is_empty() {
        s.zoom_to(&info.extent);
    }
    Ok(json!({"layer": id, "layers": [id], "features": info.count, "streamed": true, "inPlace": true}))
}

/// The name of the layer the map's terrain takes its heights from, when it has one.
fn terrain_dem(s: &Session) -> Option<String> {
    match &s.map().view.terrain {
        Some(rustgis_map::view::Terrain { source: rustgis_map::view::TerrainSource::Layer(n), .. }) => Some(n.clone()),
        _ => None,
    }
}

/// Points the map's terrain at the layer called `name`.
fn set_terrain_dem(s: &mut Session, name: String) {
    if let Some(rustgis_map::view::Terrain { source: rustgis_map::view::TerrainSource::Layer(n), .. }) = &mut s.map_mut().view.terrain {
        *n = name;
    }
}

/// How many layers are called `name` (as layers are looked up, ignoring case).
fn named_layers(s: &Session, name: &str) -> usize {
    s.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).count()
}

/// Whether a web address names a GeoTIFF (by its path's extension).
pub fn is_tiff_url(url: &str) -> bool {
    let url = rustgis_data::s3_address::inner(crate::render::rustgis_tiles::logins::inner(url));
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".tif") || path.ends_with(".tiff")
}

/// Whether a web address's last path segment has no extension (an API answering with a file,
/// such as Vantor's `…/geotiff?…`): its first bytes tell whether it is a GeoTIFF to read in place.
pub fn is_unnamed_url(url: &str) -> bool {
    let url = rustgis_data::s3_address::inner(crate::render::rustgis_tiles::logins::inner(url));
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let Some((_, rest)) = path.split_once("://") else { return false };
    let Some((_, path)) = rest.split_once('/') else { return false };
    path.rsplit('/').find(|p| !p.is_empty()).is_some_and(|last| !last.contains('.'))
}

/// Adds a cloud-optimised GeoTIFF by its address as a layer read in place (its tiles by range,
/// as the view needs them), framed when its header is in and it is the first content on the map
/// (`"zoom"` says otherwise: `true` frames it, `false` keeps the view). `probed`: its header was
/// just read (natively), so it is waited for if something emptied the tile cache since (a login
/// ended): the layer would go unframed. One not read yet isn't waited for (a project opening its
/// files).
pub(crate) fn add_cog(s: &mut Session, p: &Value, url: &str, probed: bool) -> CmdResult {
    add_cog_with(s, p, url, true, probed)
}

/// [`add_cog`], a GeoTIFF that can't be read now added all the same (unless `strict`), showing
/// why: a project being imported keeps its layers.
pub(crate) fn add_cog_with(s: &mut Session, p: &Value, url: &str, strict: bool, probed: bool) -> CmdResult {
    let stem = cog_name(url);
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&stem);
    let empty_before = super::map_is_empty(s);
    // A GeoTIFF is a raster layer like a file's, read in place; a dated series, a data cube's file
    // (which follow the time slider) and AlphaEarth's quantised embeddings (which raster styles
    // don't dequantise) are tile layers.
    let (file, mut look) = crate::render::rustgis_tiles::cog::split(url);
    // A key given as `null` (a script's unused one) asks for nothing.
    let given = |k: &str| p.get(k).filter(|v| !v.is_null());
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    // A header not read first (a plugin's command in the app, a data cube's file) whose connection
    // dropped is read again by what draws the layer now, as a probed one is (#2886).
    if !probed {
        crate::render::rustgis_tiles::cog::forget_dropped(&crate::service_logins::fetch_url(anonymous, file));
    }
    // A data cube's file stays a tile layer, its project opened again too: its address says so.
    look.cube |= b(p, "cube") == Some(true);
    let dated = rustgis_data::time::is_template(file) || ["start", "end", "unit", "interval", "dates"].iter().any(|k| given(k).is_some());
    if !dated && !look.aef && !look.cube {
        // Read in place, it takes its system from its header: a `"crs"` given isn't applied, said,
        // and a refusal for want of one points to a download, which takes it (#4500).
        let crs_given = ps(p, "crs").is_some_and(|c| !c.trim().is_empty());
        if crs_given {
            s.notify(
                format!("{name}: the \"crs\" given isn't applied: a GeoTIFF read in place at a web address takes its coordinate system from its header; add it with \"whole\": true to download it, which takes the \"crs\""),
                false,
            );
        }
        return add_in_place(s, name, file, &look, strict, b(p, "zoom"), probed, anonymous, scaled(p)).map_err(|e| {
            let ways = format!("{}{}", rustgis_data::raster::geotiff::GIVE_CRS, rustgis_data::raster::geotiff::OR_SCAN);
            if crs_given && e.contains(&ways) {
                e.replace(&ways, "add it with \"whole\": true and the \"crs\" given (read in place, a web address takes none), or open it with \"as\": \"scan\"")
            } else {
                e
            }
        });
    }
    // A tile layer's values are drawn as stored unless `"scaled": true` asks for physical units
    // (#3955), its stretch and a range it is given then in those units; said either way
    // ([`cog_tile_losses`]). Embeddings are dequantised from their stored values.
    if look.aef {
        scaled_ignored(s, p, "scaled was ignored because embeddings are dequantised from their stored values");
    } else if let Some(scaled) = b(p, "scaled") {
        look.scaled = scaled;
    }
    let url = crate::render::rustgis_tiles::cog::with_look(url, &look);
    let mut q = json!({"url": url, "kind": "cog", "name": name, "top": true});
    // A dated address's span and steps (see map.addTiles).
    for k in ["start", "end", "unit", "interval", "dates", "connection", "anonymous"] {
        if let Some(v) = given(k) {
            q[k] = v.clone();
        }
    }
    let mut r = super::tiles::add(s, &q)?;
    // A plugin's command in the app doesn't wait (it runs on the frame), as in the browser.
    let probed = probed && !s.leave_downloads;
    // A dated address is framed on the file of the date it shows; why its file couldn't be read.
    let (url, probed, mut why) = if r.get("dated").and_then(Value::as_bool) == Some(true) {
        // The public answer is redacted; metadata uses the installed tile's exact address.
        let index =
            r.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok()).ok_or("added GeoTIFF has no tile index")?;
        let dated = s.map().tiles.get(index).ok_or("added GeoTIFF tile is missing")?.url.clone();
        // Its header read now (natively) as an undated address's is before it is added.
        #[cfg(not(target_arch = "wasm32"))]
        // Not probed off the frame: the file shown (not the template) is read again by the map's
        // draw if its connection dropped (#2886).
        let probe = if s.leave_downloads {
            crate::render::rustgis_tiles::cog::forget_dropped(&crate::service_logins::fetch_url(anonymous, &dated));
            Ok(false)
        } else {
            let fetch_dated = crate::service_logins::fetch_url(anonymous, &dated);
            crate::render::rustgis_tiles::cog::probe_blocking(&fetch_dated)
        };
        #[cfg(target_arch = "wasm32")]
        let probe: Result<bool, String> = {
            let _ = anonymous;
            Ok(false)
        };
        (dated, probe == Ok(true), probe.err())
    } else {
        (url.to_string(), probed, None)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let info = {
        let fetch_url = crate::service_logins::fetch_url(anonymous, &url);
        if probed {
            crate::render::rustgis_tiles::cog::info_blocking(&fetch_url).map(Some)
        } else {
            crate::render::rustgis_tiles::cog::info(&fetch_url)
        }
    };
    #[cfg(target_arch = "wasm32")]
    let info = crate::render::rustgis_tiles::cog::info(&crate::service_logins::fetch_url(anonymous, &url));
    let info = match info {
        Ok(info) => info,
        Err(e) => {
            why.get_or_insert(e);
            None
        }
    };
    if let Some(info) = info {
        let [w, so, e, n] = info.bounds;
        // A cloud-optimised GeoTIFF read in place is framed when it is the first content on the
        // map, as other data is; `"zoom"` says otherwise (`true`, or `false` to keep the view).
        if b(p, "zoom").unwrap_or(empty_before) {
            s.zoom_to(&rustgis_geom::Extent::new(w, so, e, n));
        }
        r["bounds"] = json!(info.bounds);
        // A tile layer's own name, as added (and a dated series' file); its header's losses said
        // now, and not again as the map draws (see `Session::notice_landed_rasters`).
        let index = r.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
        let mut shown = r.get("name").and_then(Value::as_str).unwrap_or(name).to_string();
        if let Some(t) = index.and_then(|i| s.map_mut().tiles.get_mut(i)) {
            shown = cog_tile_where(t, &t.url);
            let file = crate::render::rustgis_tiles::cog::split(&t.url).0.to_string();
            if !t.headers_said.contains(&file) {
                t.headers_said.push(file);
            }
        }
        super::raster::say_losses(s, cog_tile_losses(&info, &look).into_iter().map(|line| (shown.clone(), line)).collect());
    } else if probed || why.is_some() || r.get("dated").is_some() {
        // Added, but its (first date's) file couldn't be read: the view stays where it was.
        r["warning"] = json!(match why {
            Some(e) => crate::sources::message_with_address(&url, &format!("couldn't be read ({e}), so the map wasn't moved to it"),),
            None => crate::sources::message_with_address(&url, "couldn't be read yet, so the map wasn't moved to it"),
        });
    }
    r["inPlace"] = json!(true);
    Ok(r)
}

/// Where a cloud-optimised GeoTIFF tile layer's header losses are said: its name, and for a dated
/// series the file of `address`, one of its dates' (the last part of its path: the host, a login
/// wrapper, the query and the fragment stay out of what is said).
pub(crate) fn cog_tile_where(t: &rustgis_map::tiles::TileLayer, address: &str) -> String {
    if t.time_url.is_none() && t.time_urls.is_empty() {
        return t.name.clone();
    }
    let inner = rustgis_data::login_address::inner(rustgis_data::s3_address::inner(address));
    let address = inner.split(['?', '#']).next().unwrap_or(inner);
    // The path after the host (an address without a scheme is a path already); one without a
    // path names no file.
    let path = match address.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => address,
    };
    let whole = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut file: String = whole.chars().take(80).collect();
    if whole.chars().nth(80).is_some() {
        file.push('…');
    }
    if file.is_empty() { t.name.clone() } else { format!("{} ({file})", t.name) }
}

/// What a cloud-optimised GeoTIFF drawn as a tile layer leaves out of its header, a line each:
/// drawn in place, its tiles are drawn as values (a palette image's by its colour table), so what
/// the header holds beside them (band and class names, wavelengths) comes only with a window. Said
/// as the layer is added, or once its header lands ([`Session::notice_landed_rasters`]). Drawn in
/// physical units (its `look`'s `scaled`), what scales it applies and leaves as stored.
pub(crate) fn cog_tile_losses(
    info: &crate::render::rustgis_tiles::cog::Info,
    look: &crate::render::rustgis_tiles::cog::Look,
) -> Vec<rustgis_data::loss::Note> {
    let l = &info.layout;
    let mut said: Vec<rustgis_data::loss::Note> = l.lost.to_vec();
    said.extend(l.pam_colour_loss.clone());
    said.extend(l.described.iter().flat_map(|d| d.lost.iter().map(|x| x.clone().prefixed(rustgis_data::raster::pam::GDAL_METADATA))));
    // Drawn as stored, a band scale its header or its sidecar gives isn't applied.
    if look.scaled && !look.aef {
        said.extend(rustgis_data::raster::cog::scales_applied(l));
    } else {
        said.extend(rustgis_data::raster::cog::scales_not_applied(l));
    }
    if l.has_tile_band_metadata() {
        said.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedTileBandMetadata,
            "drawn in place without its band names, class names, wavelengths or RGB interpretations: a window (\"bbox\") reads them",
        ));
    }
    if let Some(described) = &l.described {
        said.extend(described.unapplied_colours(&l.color, l.palette.is_some(), l.bands, rustgis_data::raster::pam::GDAL_METADATA));
    }
    said
}

/// Adds a cloud-optimised GeoTIFF as a raster layer read in place: its overview held (read now
/// where the session waits for reads in place, failing the command when it can't be; landing as
/// the map draws on the desktop and in the browser, see [`Session::in_place_wait`]), the part in
/// view read as the map draws. A look at the address's end (`#bands=…&range=…`) is its style.
/// `zoom` is the adding command's `"zoom"`:
/// `Some(true)` frames it, `Some(false)` keeps the view, `None` frames it only as the first content
/// on an empty map. `probed` is [`add_cog`]'s. `scaled` puts its values in physical units
/// ([`RasterLayer::scaled`](rustgis_map::raster::RasterLayer::scaled)).
#[expect(clippy::too_many_arguments, reason = "in-place COG helper mirrors add_cog_with options")]
fn add_in_place(
    s: &mut Session,
    name: &str,
    file: &str,
    look: &crate::render::rustgis_tiles::cog::Look,
    strict: bool,
    zoom: Option<bool>,
    probed: bool,
    anonymous: bool,
    scaled: bool,
) -> CmdResult {
    use crate::render::rustgis_tiles::cog;
    // Judged as an address a project keeps is (a host, no spaces, not too long) before it is read.
    rustgis_map::tiles::check_url(file)?;
    let empty_before = super::map_is_empty(s);
    // Strict, where the session waits: read now, failing when it can't be. Strict on the desktop:
    // added now, its overview landing as the map draws (and failing there, said), so a slow host
    // doesn't hold the window. Otherwise read with the other layers added with it (see
    // `project::read_in_place`); in the browser, landing later.
    #[cfg(not(target_arch = "wasm32"))]
    let fetch_file = crate::service_logins::fetch_url(anonymous, file);
    #[cfg(not(target_arch = "wasm32"))]
    let layer = if strict && s.in_place_wait {
        let mut overview = cog::raster::overview_blocking(&fetch_file)?;
        rustgis_map::raster::physical_units(&mut overview, scaled);
        rustgis_map::raster::RasterLayer::in_place(overview, file).with_anonymous(anonymous).with_scaled(scaled)
    } else if strict {
        let mut layer = rustgis_map::raster::RasterLayer::unread_in_place(file).with_anonymous(anonymous).with_scaled(scaled);
        let _ = layer.begin_reload();
        layer
    } else {
        rustgis_map::raster::RasterLayer::unread_in_place(file).with_anonymous(anonymous).with_scaled(scaled)
    };
    #[cfg(target_arch = "wasm32")]
    let layer = {
        let _ = strict;
        let mut layer = rustgis_map::raster::RasterLayer::unread_in_place(file).with_anonymous(anonymous).with_scaled(scaled);
        let _ = layer.begin_reload();
        layer
    };
    let layer = layer.with_look(super::tiles::address_look(look));
    let landed = layer.data.is_some();
    let mut r = super::raster::add_file_raster(s, name, layer, zoom, None)?;
    if anonymous
        && let Some(id) = s.active_layer
        && let Some(l) = s.map_mut().layer_mut(id)
    {
        l.anonymous = true;
    }
    // A header just read (natively) is waited for if something emptied the tile cache since (a
    // login ended): the layer would go unframed. A plugin's command in the app doesn't wait (it
    // runs on the frame), as in the browser.
    #[cfg(not(target_arch = "wasm32"))]
    let info = if probed && !s.leave_downloads { cog::info_blocking(&fetch_file).map(Some) } else { cog::info(&fetch_file) };
    #[cfg(target_arch = "wasm32")]
    let info = {
        let _ = probed;
        cog::info(&crate::service_logins::fetch_url(anonymous, file))
    };
    // Its header couldn't be read (a failure recorded and not tried again yet, or now): the view
    // stays where it was, and the answer says why (the layer says so too, once its read fails).
    if let Err(e) = &info {
        r["warning"] =
            json!(crate::sources::message_with_address(file, &format!("couldn't be read ({e}), so the map wasn't moved to it"),));
    }
    if let Ok(Some(info)) = info {
        let [w, so, e, n] = info.bounds;
        // Framed on the file's bounds when it is the first content on the map, as other data is,
        // or when asked to.
        if zoom.unwrap_or(empty_before) {
            s.zoom_to(&rustgis_geom::Extent::new(w, so, e, n));
        }
        r["bounds"] = json!(info.bounds);
        // Added before its overview is in: sized by the header as the answer would be once the
        // overview had landed (the level the layer holds, every band, and the full size when the
        // level isn't it).
        if !landed && let Some(level) = cog::raster::overview_level(&info) {
            let levels = &info.layout.levels;
            if let Some(l) = levels.get(level) {
                r["width"] = json!(l.width);
                r["height"] = json!(l.height);
                r["bands"] = json!(info.layout.bands);
            }
            if let Some(full) = levels.first().filter(|_| level > 0) {
                r["overviewOf"] = json!([full.width, full.height]);
            }
        }
    }
    if !landed {
        // Its overview is still being read (it lands as the map draws): a size the answer can't
        // give yet (the header not in, or no level small enough to hold) is null, not 0.
        r["reading"] = json!(true);
        if r["width"].as_u64() == Some(0) {
            for key in ["width", "height", "bands"] {
                r[key] = Value::Null;
            }
        }
    }
    r["inPlace"] = json!(true);
    r["kind"] = json!("raster");
    let added = r["layer"].as_u64().and_then(|id| u32::try_from(id).ok()).and_then(|id| s.map().layer(id));
    r["name"] = json!(added.map(|l| l.name.clone()));
    Ok(r)
}

/// The most values a window of a cloud-optimised GeoTIFF holds, all its bands together: one read's
/// most (256 MB of 32-bit values). Under test, 300,000, so the refusal is tried on a small file.
const MAX_WINDOW_VALUES: u64 = if cfg!(test) { 300_000 } else { crate::render::rustgis_tiles::cog::MAX_VALUES_READ };

/// The most bands a window reads, [`WINDOW_BATCH`] a read (8 under test, whose examples
/// have 16 bands at most).
const MAX_WINDOW_BANDS: usize = if cfg!(test) { 8 } else { 256 };

/// How long a window's bands are read for, all together: past it, no band more is asked for.
#[cfg(not(target_arch = "wasm32"))]
const WINDOW_WAIT: std::time::Duration = std::time::Duration::from_secs(300);

/// The bands of a window read together, at most: their tiles asked for at once.
pub(crate) const WINDOW_BATCH: usize = 16;

/// How long a window's band may be waited for: a batch of bands has this much a band.
#[cfg(not(target_arch = "wasm32"))]
const BAND_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// The extension an address's file name has (lowercase, without the dot), if it has one: the
/// query and fragment aside.
pub(crate) fn address_extension(url: &str) -> Option<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    // The host isn't a file name (`https://data.example.com`): only what follows it is.
    let after_host = path.split_once("://").map_or(path, |(_, rest)| rest).split_once('/')?.1;
    let file = after_host.rsplit('/').next().filter(|f| !f.is_empty())?;
    let (stem, ext) = file.rsplit_once('.')?;
    (!stem.is_empty() && !ext.is_empty() && ext.len() <= 10 && ext.bytes().all(|c| c.is_ascii_alphanumeric()))
        .then(|| ext.to_ascii_lowercase())
}

/// `layer.addUrl` keys for other kinds of address, which a window (`"bbox"`) doesn't read.
const WINDOW_UNREAD: [&str; 17] = [
    "layer",
    "x",
    "y",
    "wkt",
    "crs",
    "delimiter",
    "paperSpace",
    "blocks",
    "stream",
    "start",
    "end",
    "unit",
    "interval",
    "dates",
    "service",
    "coverage",
    "bounds",
];

/// Metres in a degree, to compare a cell size in metres with a longitude/latitude file's pixels.
const METRES_PER_DEGREE: f64 = 111_320.0;

/// A web address's lowercase form (the address it wraps when read through a saved connection), or
/// why it isn't one.
fn web_address(url: &str) -> Result<String, String> {
    let lower = rustgis_data::s3_address::inner(crate::render::rustgis_tiles::logins::inner(url)).to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("s3://")) {
        return Err(format!("{url}: give an http://, https:// or s3:// address (Add Data opens files)"));
    }
    Ok(lower)
}

/// Refuses a GeoLibre project's download state, which only the app's import sets.
fn no_geolibre_state(p: &Value) -> Result<(), String> {
    if ["geolibreProject", "geolibreLayer", "geolibreZarr"].iter().any(|key| p.get(key).is_some()) {
        return Err("GeoLibre download state is internal; use project.importGeolibre".into());
    }
    Ok(())
}

/// A box for one GeoParquet or FlatGeobuf address, in the coordinates stored in the file.
pub fn vector_url_extent(p: &Value, url: &str) -> Result<Option<Extent>, String> {
    let bbox = p.get("bbox").filter(|v| !v.is_null() && v.as_bool() != Some(false));
    let filter = match p.get("where") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().ok_or("\"where\" needs a definition-query expression")?.trim()),
    };
    let vector = rustgis_data::source::is_remote_name(url) && b(p, "cog") != Some(true);
    let Some(bbox) = bbox.filter(|_| vector) else {
        if filter.is_some_and(|f| !f.is_empty()) {
            return Err("\"where\" needs a GeoParquet or FlatGeobuf address with \"bbox\"".into());
        }
        return Ok(None);
    };
    no_geolibre_state(p)?;
    let invalid = || "\"bbox\" needs four finite numbers [min x, min y, max x, max y] in the file's coordinate system".to_string();
    let Some([min_x, min_y, max_x, max_y]) = bbox.as_array().map(Vec::as_slice) else { return Err(invalid()) };
    let number = |v: &Value| v.as_f64().filter(|n| n.is_finite()).ok_or_else(invalid);
    let (min_x, min_y, max_x, max_y) = (number(min_x)?, number(min_y)?, number(max_x)?, number(max_y)?);
    if min_x >= max_x || min_y >= max_y {
        return Err(invalid());
    }
    for key in WINDOW_UNREAD.into_iter().chain(["whole", "as", "cellSize", "cube", "fields", "bytes", "format"]) {
        // A GeoParquet's box is read in the system "crs" gives it, and given in it.
        if key == "crs" && parquet_crs_text(p, url).is_some() {
            continue;
        }
        if p.get(key).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false)) {
            return Err(format!("a vector area read does not use \"{key}\": leave it out"));
        }
    }
    Ok(Some(Extent::new(min_x, min_y, max_x, max_y)))
}

/// Headless callers and ordered automation need the finished layer before the next command
/// runs. A task on the live session waits here because its next step may use the new layer.
/// A caller's cancellation probe stops the wait and the underlying read. Interactive app
/// requests run on a worker and land as downloads.
#[cfg(not(target_arch = "wasm32"))]
fn wait_for_vector_url_extent(
    url: &str,
    extent: Extent,
    filter: Option<String>,
    columns: Vec<String>,
    crs: Option<rustgis_data::raster::Crs>,
) -> Result<(Dataset, rustgis_data::ReadReport), String> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;
    let live = Arc::new(AtomicBool::new(true));
    let wanted = live.clone();
    let progress = rustgis_data::progress::current();
    let check = progress.clone();
    let (send, receive) = std::sync::mpsc::channel();
    rustgis_data::source::remote::with_still(
        Arc::new(move || wanted.load(Ordering::Relaxed) && check.as_ref().is_none_or(|p| !p.cancelled())),
        || {
            read_vector_url_extent(
                url,
                extent,
                filter,
                columns,
                crs,
                Box::new(move |result| {
                    let _ = send.send(result);
                }),
            );
        },
    );
    let deadline = web_time::Instant::now() + Duration::from_secs(120);
    let result = loop {
        if progress.as_ref().is_some_and(|p| p.cancelled()) {
            break Err("the area read was cancelled".into());
        }
        let left = deadline.saturating_duration_since(web_time::Instant::now());
        if left.is_zero() {
            break Err("no answer in two minutes".into());
        }
        let wait = if progress.is_some() { left.min(Duration::from_millis(100)) } else { left };
        match receive.recv_timeout(wait) {
            Ok(result) => break result,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Err("the area read ended without a result".into()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    live.store(false, Ordering::Relaxed);
    result
}

/// Reads the vector area by range, or downloads a small file whole if it cannot be read by range,
/// with the nested `columns` of a GeoParquet as fields too, its coordinates read in `crs` when given
/// ([`given_parquet_crs`]).
pub fn read_vector_url_extent(
    url: &str,
    extent: Extent,
    filter: Option<String>,
    columns: Vec<String>,
    crs: Option<rustgis_data::raster::Crs>,
    done: Box<dyn FnOnce(Result<(Dataset, rustgis_data::ReadReport), String>) + Send>,
) {
    use rustgis_data::source::{self, parquet, read_budget, remote};
    let address = url.to_string();
    let progress = rustgis_data::progress::current();
    let fallback_filter = filter.clone();
    let fallback_columns = columns.clone();
    source::read_url_extent(
        url,
        extent,
        filter,
        columns,
        crs,
        Box::new(move |result| match result {
            Err(e) if remote::reads_whole(&e.to_string()) && !remote::own_words(&e.to_string()).contains(parquet::TABLE_BY_ADDRESS) => {
                // Leave room in the whole-read budget for decoding the features in the box.
                let max = usize::try_from(read_budget::bytes() / 4).unwrap_or(usize::MAX).min(128 << 20);
                let saved = address.clone();
                crate::render::rustgis_tiles::cache::download_limited(
                    &address,
                    max,
                    Box::new(move |r| {
                        let _progress = rustgis_data::progress::install(progress);
                        done(r.and_then(|bytes| {
                            source::read_downloaded_extent(&saved, bytes, extent, fallback_filter.as_deref(), &fallback_columns, crs)
                                .map_err(|e| e.to_string())
                        }));
                    }),
                );
            }
            result => done(result.map_err(|e| e.to_string())),
        }),
    );
}

/// The GeoTIFF in a zip a window reads (#5084): `"layer"` naming one, of an address of a `.zip`
/// (not one of its byte ranges, nor with `"whole": true`). Its octets are read from the archive's
/// when it is stored as it is ([`cog::member_address`]).
///
/// [`cog::member_address`]: crate::render::rustgis_tiles::cog::member_address
fn member_window<'a>(p: &'a Value, url: &str) -> Option<&'a str> {
    super::zip_range::wanted(url, ps(p, "layer"), b(p, "whole") == Some(true)).filter(|l| rustgis_data::io::is_zip_geotiff_layer(l))
}

/// The address a window's messages quote: without its anonymous mark, and for a GeoTIFF in a zip
/// ([`cog::MEMBER`]) its archive's, the address the command was given.
///
/// [`cog::MEMBER`]: crate::render::rustgis_tiles::cog::MEMBER
fn window_shown(url: &str) -> &str {
    let plain = crate::render::rustgis_tiles::s3::split_anonymous(url).0;
    plain.split_once(crate::render::rustgis_tiles::cog::MEMBER).map_or(plain, |(archive, _)| archive)
}

/// Default layer name for a GeoTIFF member path in a zip: its leaf filename without its extension,
/// preserving literal `?` and `#` characters that URL naming (`cog_name`) strips.
fn member_name(member: &str) -> String {
    let file = member.rsplit('/').next().filter(|f| !f.is_empty()).unwrap_or("GeoTIFF");
    file.rsplit_once('.').map(|(stem, _)| stem).filter(|s| !s.is_empty()).unwrap_or(file).to_string()
}

/// Refuses what can't be a window of `url`, before anything is fetched.
fn window_checks(p: &Value, url: &str, scan: bool) -> Result<(), String> {
    no_geolibre_state(p)?;
    if scan || b(p, "whole") == Some(true) || rustgis_data::time::is_template(url) {
        return Err(format!(
            "{url}: \"bbox\" reads a window of one cloud-optimised GeoTIFF with its coordinates: leave out \"as\" and \"whole\", and give a single file's address"
        ));
    }
    // An address naming another kind of file is refused before anything is fetched (one
    // with no extension, or a GeoTIFF's, is read; `"cog": true` says it is one), but for a zip
    // whose GeoTIFF `"layer"` names.
    let member = member_window(p, url);
    if b(p, "cog") != Some(true)
        && member.is_none()
        && let Some(ext) =
            address_extension(rustgis_data::s3_address::inner(url)).filter(|e| !matches!(e.as_str(), "tif" | "tiff" | "geotiff"))
    {
        return Err(format!(
            "{url}: \"bbox\" reads a window of a cloud-optimised GeoTIFF, and this address names a .{ext} file: leave out \"bbox\" (or give \"cog\": true for a GeoTIFF by another name)"
        ));
    }
    // What a window doesn't read is refused, not dropped: it keeps the file's coordinate system.
    // A data cube's file is a tile layer that follows the time slider, and a window is a raster:
    // `"cube": false` asks for nothing.
    let cube = (b(p, "cube") == Some(true)).then_some("cube");
    let unread: Vec<&str> = WINDOW_UNREAD
        .iter()
        .copied()
        .filter(|k| p.get(*k).is_some_and(|v| !v.is_null()) && !(*k == "layer" && member.is_some()))
        .chain(cube)
        .collect();
    if !unread.is_empty() {
        return Err(format!("{url}: a window (\"bbox\") doesn't read {}: leave it out", unread.join(", ")));
    }
    Ok(())
}

/// A window asked for, with its box settled (`"view"` is the view when it was asked for): what
/// [`read_cog_window`] needs, on any thread.
pub struct WindowAsked {
    url: String,
    bbox: [f64; 4],
    cell: Option<f64>,
    name: Option<String>,
    /// The bands the file must have, when the caller needs a number of them (checked from its
    /// header, before anything else is read).
    bands: Option<usize>,
    /// Whether `cell` was worked out by the caller (not asked for by the user): a window whose full
    /// image has finer cells than it is the intended read, not something to say.
    auto_cell: bool,
    /// The rows of a box of a GRIB record's range instead (`"bytes"` with `"bbox"`, #3055).
    rows: Option<RowsAsked>,
    /// The rows of a box of a GrADS grid by its `.ctl` address instead (#3888).
    grads: Option<GradsBox>,
    /// Whether the bands' scales and offsets are applied (`"scaled"`, [`scaled`]); a window read
    /// for a caller that scales them itself (a STAC stack's `raster:bands`) keeps them as stored.
    scaled: bool,
}

/// A GRIB record's range whose rows of a box are read ([`read_grib_rows_until`]).
#[cfg_attr(target_arch = "wasm32", expect(dead_code, reason = "a GRIB record's rows are read on the desktop and the command line only"))]
struct RowsAsked {
    range: (u64, u64),
    /// Whether its requests may reach only the internet (a plugin's).
    public: bool,
    /// Whether its requests go without any saved login or implicit credentials.
    anonymous: bool,
}

/// A GrADS grid by its `.ctl` address whose rows of a box are read ([`read_grads_box_until`]).
#[derive(Clone, Copy)]
struct GradsBox {
    /// Whether its requests may reach only the internet (a plugin's).
    public: bool,
    /// Whether its requests go without any saved login or implicit credentials.
    anonymous: bool,
    /// Whether cells equal to `UNDEF` are no data ([`super::raster::grads_undef`]).
    undef: bool,
}

#[cfg(any(target_arch = "wasm32", test))]
impl WindowAsked {
    /// The address read, which its reach is taken from ([`read_cog_window_async`]'s `ceiling`).
    pub fn address(&self) -> &str {
        &self.url
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowAsked {
    /// A window of the file at `url` over `bbox` (west, south, east, north in degrees), with the
    /// coarsest level whose cells are at most `cell` (the full image without), as `layer.addUrl`
    /// with that box and `"cellSize"` reads it; a file without `bands` bands is refused from its
    /// header.
    pub(crate) fn of(url: &str, bbox: [f64; 4], cell: Option<f64>, bands: usize) -> WindowAsked {
        WindowAsked {
            url: url.to_string(),
            bbox,
            cell,
            name: None,
            bands: Some(bands),
            auto_cell: false,
            rows: None,
            grads: None,
            scaled: false,
        }
    }
    /// The cell size is the caller's own choice, not the user's: a full image finer than it is
    /// read without saying so.
    pub(crate) fn automatic(mut self) -> WindowAsked {
        self.auto_cell = true;
        self
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl WindowAsked {
    pub(crate) fn bbox(&self) -> [f64; 4] {
        self.bbox
    }
}

/// A window read by [`read_cog_window`], waiting to be added to the project: its raster made and
/// its GeoTIFF written, so that adding it holds no frame for long.
pub struct CogWindow {
    name: String,
    layer: rustgis_map::RasterLayer,
    /// What to say of it, once the layer has its name.
    notes: Vec<crate::notice_text::NoticeText>,
    /// What the command answers of the read (`"window"`): a cloud-optimised GeoTIFF's columns,
    /// rows, level and cell size; none for a GRIB record's rows, which the notes say.
    answer: Option<Value>,
}

/// `p`'s box and cell size, read on the frame, which holds the view.
fn window_settled(s: &Session, p: &Value, url: &str, seen: Option<[f64; 4]>) -> Result<WindowAsked, String> {
    let named = |e: String| if e.starts_with(url) { e } else { format!("{url}: {e}") };
    let bbox = window_box(s, p, seen).map_err(named)?;
    let cell = match p.get("cellSize").filter(|v| !v.is_null()) {
        None => None,
        Some(v) => Some(v.as_f64().filter(|c| c.is_finite() && *c > 0.0).ok_or_else(|| named("cellSize is a size above 0".into()))?),
    };
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(String::from);
    // Read without a saved login or implicit credentials when asked: here, so a window the app
    // reads off the frame (a plugin's, queued with `"anonymous": true`) is as anonymous as one read
    // while the command runs.
    let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
    let fetch = crate::service_logins::fetch_url(anonymous, url);
    // A GeoTIFF in a zip: read at its own address, and named for itself unless a name is given.
    let (url, name) = match member_window(p, url) {
        Some(member) => (crate::render::rustgis_tiles::cog::member_address(&fetch, member), name.or_else(|| Some(member_name(member)))),
        None => (fetch, name),
    };
    Ok(WindowAsked { url, bbox, cell, name, bands: None, auto_cell: false, rows: None, grads: None, scaled: scaled(p) })
}

/// A window the app reads off the frame: `p`, a `layer.addUrl` with `"bbox"` and its address bound
/// to its login, checked as the command checks it; with `"bytes"`, the rows of a box of a GRIB
/// record ([`rows_settled`]). Errors quote the address without its keys.
pub fn window_asked(s: &Session, p: &Value) -> Result<WindowAsked, String> {
    window_asked_in(s, p, None)
}

/// [`window_asked`], `"bbox": "view"` being `seen` when given: the box the view was when a request
/// was queued ([`crate::UrlRequest::view_asked`]).
pub fn window_asked_in(s: &Session, p: &Value, seen: Option<[f64; 4]>) -> Result<WindowAsked, String> {
    let url = ps(p, "url").map(str::trim).filter(|u| !u.is_empty()).ok_or("url is required")?;
    if asks_grads_box(p) {
        let checked =
            web_address(url).and_then(|_| request_origin_for(s, p)).and_then(|(_, public)| grads_box_settled(s, p, url, seen, public));
        return checked.map_err(|e| crate::sources::message_with_address(url, &e));
    }
    if asks_rows(p) {
        let checked = web_address(url).and_then(|_| request_origin_for(s, p)).and_then(|(_, public)| rows_settled(s, p, url, seen, public));
        return checked.map_err(|e| crate::sources::message_with_address(url, &e));
    }
    let checked = web_address(url)
        .and_then(|_| super::raster::as_scan(p))
        .and_then(|scan| window_checks(p, url, scan))
        .and_then(|()| window_settled(s, p, url, seen));
    checked.map_err(|e| crate::sources::message_with_address(url, &e))
}

/// `layer.addUrl` with `"bbox"`, for those that wait: read here and added.
#[cfg(not(target_arch = "wasm32"))]
fn add_cog_window(s: &mut Session, p: &Value, url: &str) -> CmdResult {
    let asked = window_settled(s, p, url, None)?;
    let read = read_cog_window(&asked)?;
    add_window(s, p, read)
}

/// `layer.addUrl` with `"bbox"` (opengeos/RustGIS#1204): a window of a cloud-optimised GeoTIFF,
/// read by range as a raster layer. The box (longitude/latitude, or the view) is turned into the
/// file's coordinate system and snapped outwards onto the pixels of the level read: the full image,
/// or with `"cellSize"` the coarsest overview whose cells are no larger. Only the tiles the window
/// takes are read, with the reader the data cubes use. The raster keeps the file's coordinate
/// system, no-data, colour table and band and class names, and is kept in the project (as a
/// GeoTIFF of the window), not read again from the address.
///
/// This waits for the file, and needs no [`Session`]: the app runs it on a thread and adds what it
/// reads when it lands (`layer.addDownload`, [`Session::download_landed_window`]; #1330). Errors
/// quote the address without its keys.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_cog_window(asked: &WindowAsked) -> Result<CogWindow, String> {
    read_cog_window_until(asked, &std::sync::atomic::AtomicBool::new(false))
}

/// The cell size to say is finer than the file's own: the one asked, when no level has cells that
/// small (`fits` false) and the user asked it (not `auto`, a size the caller worked out).
pub(crate) fn finer_than_file(cell: Option<f64>, fits: bool, auto: bool) -> Option<f64> {
    cell.filter(|_| !fits && !auto)
}

/// A window placed in a file from its header ([`plan_window`]): the level read, its columns and
/// rows, the step a file in strips takes, and what the finished window says of its placement.
pub(crate) struct WindowPlan {
    info: std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
    level: usize,
    columns: (u32, u32),
    rows: (u32, u32),
    step: u32,
    /// The file's bands, all read.
    count: usize,
    /// Stored bottom-up: the rows are turned over once read.
    bottom_up: bool,
    /// The cells' unit, as said.
    unit: &'static str,
    /// The level's cell size (its longer side, in metres for a longitude/latitude file).
    level_size: f64,
    /// The cell size asked, when it is finer than the file's finest ([`finer_than_file`]).
    finer: Option<f64>,
    /// The sides of the box past the file's edges, which the window is cut at.
    cut: Vec<&'static str>,
    /// Bent pieces of the box's edges not followed, and points of them unplaced, of `points`.
    unrefined: usize,
    unplaced: usize,
    points: usize,
}

/// Where a window of `asked` lies in the file whose header is `info`, and whether it may be read:
/// the box placed in the file's coordinates, the level its cell size takes, its columns and rows,
/// its size and bands checked against the limits. Needs no [`Session`], and waits for nothing.
pub(crate) fn plan_window(
    asked: &WindowAsked,
    info: std::sync::Arc<crate::render::rustgis_tiles::cog::Info>,
) -> Result<WindowPlan, String> {
    use rustgis_data::raster::cog::Level;
    let fetch = asked.url.as_str();
    let url = window_shown(fetch);
    let named = |e: String| crate::sources::message_with_address(url, &e);
    let [west, south, east, north] = asked.bbox;
    let cell = asked.cell;
    let layout = &info.layout;
    let (pw, ph) = (layout.transform.pixel_width, layout.transform.pixel_height);
    if !(pw.is_finite() && ph.is_finite() && pw != 0.0 && ph != 0.0) {
        return Err(named("its header gives no pixel size, so no window can be placed in it".into()));
    }
    if pw < 0.0 {
        return Err(named("it is stored east to west, which a window doesn't read yet".into()));
    }
    // Stored bottom-up (AlphaEarth's files): the rows are read south first, and turned over once
    // read, so the window is north up as any other.
    let bottom_up = ph > 0.0;
    // The box in the file's coordinates: its edges at 32 points each, and each piece halved until
    // it is straight in the file to within a quarter of its pixel. A projected file bends them (a
    // parallel in a conic projection is an arc whose lowest point can fall between two points).
    let tr = layout.crs.transformer().map_err(named)?;
    let place = |lon: f64, lat: f64| tr.from_lonlat(rustgis_geom::Coord::new(lon, lat));
    let tolerance = layout.transform.pixel_width.abs().min(layout.transform.pixel_height.abs()) / 4.0;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    // Edge points the file's coordinate system has no place for, said once the window is in.
    let (mut points, mut unplaced) = (0usize, 0usize);
    // Bent pieces the depth or point limit left unhalved: said, as the window may then fall short
    // of a bent edge.
    let mut unrefined = 0usize;
    let mut pieces = Vec::new();
    for k in 0..32 {
        let (t, u) = (f64::from(k) / 32.0, f64::from(k + 1) / 32.0);
        let (lon, lat) = (|t: f64| west + (east - west) * t, |t: f64| south + (north - south) * t);
        pieces.extend([
            ((lon(t), south), (lon(u), south), 0u32),
            ((lon(t), north), (lon(u), north), 0),
            ((west, lat(t)), (west, lat(u)), 0),
            ((east, lat(t)), (east, lat(u)), 0),
        ]);
    }
    // The pieces' ends, 33 an edge.
    for k in 0..=32 {
        let t = f64::from(k) / 32.0;
        let (lon, lat) = (west + (east - west) * t, south + (north - south) * t);
        for (x, y) in [(lon, south), (lon, north), (west, lat), (east, lat)] {
            points += 1;
            match place(x, y) {
                Some(c) => (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y)),
                None => unplaced += 1,
            }
        }
    }
    // Each piece's middle is placed, and the piece halved while the middle strays from the
    // straight line between its ends, or toward where the file's system stops placing points
    // (the edge of its projection's domain, between a point it places and one it doesn't).
    while let Some((a, b, depth)) = pieces.pop() {
        let m = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        points += 1;
        let c = place(m.0, m.1);
        match c {
            Some(c) => (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y)),
            None => unplaced += 1,
        }
        // Bent: all three placed and the middle off the line. Toward a domain's edge (some placed,
        // some not) the halving stops at the depth limit by design, and the points unplaced are said.
        let (halve, bent) = match (place(a.0, a.1), place(b.0, b.1), c) {
            (Some(pa), Some(pb), Some(c)) => {
                let off = (c.x - (pa.x + pb.x) / 2.0).hypot(c.y - (pa.y + pb.y) / 2.0) > tolerance;
                (off, off)
            }
            (None, None, None) => (false, false),
            _ => (true, false),
        };
        if halve && depth < 12 && points < 200_000 {
            pieces.extend([(a, m, depth + 1), (m, b, depth + 1)]);
        } else if bent {
            unrefined += 1;
        }
    }
    if !(x0 < x1 && y0 < y1) {
        return Err(named("the box is outside the file's coordinate system".into()));
    }
    // A level's cell size, its longer side, in metres for a longitude/latitude file.
    let geographic = layout.crs.is_geographic();
    // A longitude/latitude file stored 0° to 360° (a climate grid) takes the box in its range.
    if geographic && let Some(full) = layout.levels.first() {
        let (fx0, pw) = (layout.transform.origin_x, layout.transform.pixel_width);
        (x0, x1) = box_in_file_longitudes(x0, x1, fx0, fx0 + f64::from(full.width) * pw).map_err(named)?;
    }
    let size_of = |l: &Level| {
        let lt = layout.transform_of(l);
        let px = lt.pixel_width.abs().max(lt.pixel_height.abs());
        if geographic { px * METRES_PER_DEGREE } else { px }
    };
    // A level's window: its columns and rows, snapped outwards and kept within the file.
    let window = |l: &Level| {
        let lt = layout.transform_of(l);
        let at = |v: f64, most: u32| v.clamp(0.0, f64::from(most)) as u32;
        let (c0, c1) =
            (at(((x0 - lt.origin_x) / lt.pixel_width).floor(), l.width), at(((x1 - lt.origin_x) / lt.pixel_width).ceil(), l.width));
        // The file's first row is its northern edge, or its southern one when stored bottom-up.
        let (first, last) = if bottom_up { (y0, y1) } else { (y1, y0) };
        let (r0, r1) = (
            at(((first - lt.origin_y) / lt.pixel_height).floor(), l.height),
            at(((last - lt.origin_y) / lt.pixel_height).ceil(), l.height),
        );
        (c0, c1, r0, r1)
    };
    // A level's window's values, taking every `step`-th column and row.
    let values = |l: &Level, step: u32| {
        let (c0, c1, r0, r1) = window(l);
        u64::from((c1 - c0).div_ceil(step)).saturating_mul(u64::from((r1 - r0).div_ceil(step))).saturating_mul(layout.bands.max(1) as u64)
    };
    // The full image, or the coarsest overview whose cells are no larger than the size asked. A
    // size finer than the full image's cells reads the full image, and says so.
    let fits =
        cell.and_then(|c| (0..layout.levels.len()).rev().find(|i| layout.levels.get(*i).is_some_and(|l| size_of(l) <= c * (1.0 + 1e-9))));
    let level = fits.unwrap_or(0);
    let finer = finer_than_file(cell, fits.is_some(), asked.auto_cell);
    let lv = layout.levels.get(level).ok_or_else(|| named("the file has no image".into()))?;
    let (c0, c1, r0, r1) = window(lv);
    if c1 <= c0 || r1 <= r0 {
        return Err(named("the box is outside the file".into()));
    }
    // A file in strips takes a cellSize coarser than the level read's cells by stepping over its
    // strips and columns on that level, as GDAL does (its overviews, when it has some, are chosen
    // as a tiled file's are; #2592).
    let step = match cell {
        Some(c) if layout.strips => (c * (1.0 + 1e-9) / size_of(lv)).floor().clamp(1.0, f64::from(u32::MAX)) as u32,
        _ => 1,
    };
    // The sides of the box past the file's edges, which the window is cut at (snapping outwards
    // onto the pixels isn't a cut).
    let cut: Vec<&str> = {
        let lt = layout.transform_of(lv);
        let (fx1, fy) = (lt.origin_x + f64::from(lv.width) * lt.pixel_width, lt.origin_y + f64::from(lv.height) * lt.pixel_height);
        let (south, north) = (fy.min(lt.origin_y), fy.max(lt.origin_y));
        [
            ("west", x0 < lt.origin_x - tolerance),
            ("east", x1 > fx1 + tolerance),
            ("south", y0 < south - tolerance),
            ("north", y1 > north + tolerance),
        ]
        .into_iter()
        .filter_map(|(side, past)| past.then_some(side))
        .collect()
    };
    let unit = if geographic { " m" } else { " (the file's units)" };
    if values(lv, step) > MAX_WINDOW_VALUES {
        // The finest overview the window fits in, offered, never read unasked; for a file in
        // strips, the finest step.
        let fitting = if layout.strips {
            let least = (values(lv, 1) as f64 / MAX_WINDOW_VALUES as f64).sqrt() as u32;
            (least.max(step + 1)..=c1.max(r1)).find(|s| values(lv, *s) <= MAX_WINDOW_VALUES).map(|s| size_of(lv) * f64::from(s))
        } else {
            layout.levels.iter().skip(level).find(|l| values(l, 1) <= MAX_WINDOW_VALUES).map(size_of)
        };
        let take = match fitting {
            Some(size) => format!("take \"cellSize\": {} or more, or a smaller box", size.ceil()),
            None => "take a smaller box".into(),
        };
        return Err(named(format!(
            "the window is {} × {} cells of {:.1}{unit}, {} band(s); a window holds {MAX_WINDOW_VALUES} values at most: {take}",
            c1 - c0,
            r1 - r0,
            size_of(lv),
            layout.bands.max(1)
        )));
    }
    let count = layout.bands.max(1);
    if let Some(want) = asked.bands.filter(|n| *n != count) {
        return Err(named(format!("it has {count} band(s), where {want} are needed")));
    }
    if count > MAX_WINDOW_BANDS {
        return Err(named(format!("the file has {count} bands; a window reads {MAX_WINDOW_BANDS} at most")));
    }
    let level_size = size_of(lv);
    let (columns, rows) = ((c0, c1), (r0, r1));
    Ok(WindowPlan {
        info: info.clone(),
        level,
        columns,
        rows,
        step,
        count,
        bottom_up,
        unit,
        level_size,
        finer,
        cut,
        unrefined,
        unplaced,
        points,
    })
}

/// The window `plan` places, made a raster from its bands' values (`bands`, with the counts a band
/// of values `f32` rounded and those past its range, `overflowed`), with what to say of the read.
/// Waits for nothing.
pub(crate) fn finish_window(
    asked: &WindowAsked,
    plan: &WindowPlan,
    mut bands: Vec<Vec<f32>>,
    rounded: Vec<u64>,
    overflowed: u64,
) -> Result<WindowRaster, String> {
    let url = window_shown(&asked.url);
    let named = |e: String| crate::sources::message_with_address(url, &e);
    let WindowPlan {
        info,
        level,
        columns: (c0, c1),
        rows: (r0, r1),
        step,
        bottom_up,
        unit,
        level_size,
        finer,
        cut,
        unrefined,
        unplaced,
        points,
        ..
    } = plan;
    let (level, c0, c1, r0, r1, step, bottom_up, unit) = (*level, *c0, *c1, *r0, *r1, *step, *bottom_up, *unit);
    let (unrefined, unplaced, points) = (*unrefined, *unplaced, *points);
    let layout = &info.layout;
    let lv = layout.levels.get(level).ok_or_else(|| named("the file has no image".into()))?;
    let lt = layout.transform_of(lv);
    // Each value a block of `step × step` cells, the last ones cut by the window's edge.
    let (width, height) = ((c1 - c0).div_ceil(step), (r1 - r0).div_ceil(step));
    let mut transform = rustgis_data::raster::GeoTransform {
        origin_x: lt.origin_x + f64::from(c0) * lt.pixel_width,
        origin_y: lt.origin_y + f64::from(r0) * lt.pixel_height,
        pixel_width: lt.pixel_width * f64::from(step),
        pixel_height: lt.pixel_height * f64::from(step),
    };
    if bottom_up {
        for band in &mut bands {
            let rows: Vec<f32> = band.chunks((width as usize).max(1)).rev().flatten().copied().collect();
            *band = rows;
        }
        transform.origin_y = lt.origin_y + (f64::from(r0) + f64::from(height) * f64::from(step)) * lt.pixel_height;
        transform.pixel_height = -transform.pixel_height;
    }
    let color = match &layout.palette {
        Some(table) if bands.len() == 1 => rustgis_data::raster::ColorHint::Palette(table.clone()),
        _ => layout.color.clone(),
    };
    // A colour table is one band's: a window of more bands comes in without it, and says so.
    let palette_lost = (layout.palette.is_some() && bands.len() != 1)
        .then(|| format!("its colour table is left out: the window has {} bands, a palette has one", bands.len()));
    let name = asked.name.clone().unwrap_or_else(|| cog_name(url));
    let mut r =
        rustgis_data::raster::Raster::new(&name, width, height, bands, transform, layout.crs, layout.nodata, color, layout.data_type)
            .map_err(|e| named(e.to_string()))?;
    r.white_is_zero = layout.white_is_zero;
    r.sample_bits = layout.sample_bits;
    // Its credit, as when the file is read whole.
    r.copyright.clone_from(&layout.copyright);
    if rounded.iter().any(|n| *n > 0) {
        r.rounded = rounded;
    }
    if overflowed > 0 {
        r.lost.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedValue,
            format!("{overflowed} value(s) past the range of 32-bit floats left out: those cells have no value"),
        ));
    }
    // What the header holds but isn't read (a colour table, names): said when the layer is added.
    r.lost.extend(layout.lost.iter().cloned());
    r.lost.extend(palette_lost);
    layout.apply_band_metadata(&mut r);
    // In physical units unless asked otherwise: here, off the frame, where the window is read.
    rustgis_map::raster::physical_units(&mut r, asked.scaled);
    let size = level_size * f64::from(step);
    let of = if level == 0 { "the full image".to_string() } else { format!("overview {level} of {}", layout.levels.len() - 1) };
    let every = if step > 1 { format!(" (one strip and column in {step})") } else { String::new() };
    let read = format!("a {} × {} window of {of}{every}, cells of {size:.1}{unit}, read by range from its address", r.width, r.height);
    let finer = finer.map(|c| format!("cellSize {c} is finer than the file's finest cells ({size:.1}{unit}): the full image is read"));
    let mut edges = Vec::new();
    if !cut.is_empty() {
        edges.push(format!("the box reaches past the file's {} edge(s): the window is cut to the file", cut.join(", ")));
    }
    if unrefined > 0 {
        edges.push(format!(
            "{unrefined} piece(s) of the box's edges not followed to a quarter of a pixel: the window may fall short of a bent edge"
        ));
    }
    if unplaced > 0 {
        edges.push(format!(
            "{unplaced} of the {points} points tested along the box's edges have no place in the file's coordinate system: the window is placed from the others"
        ));
    }
    Ok(WindowRaster { raster: r, read, finer, edges, columns: [c0, c1], rows: [r0, r1], level, cell_size: size })
}

/// [`read_cog_window`]'s raster, giving up within a moment of `stop` being set (the app's Cancel of
/// the download, or its project closed): in the wait on the header, before each batch of bands
/// and in the wait on their tiles. Making the raster, once the values are in, doesn't look.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_window_raster(asked: &WindowAsked, stop: &std::sync::atomic::AtomicBool) -> Result<WindowRaster, String> {
    read_window_raster_admitted(asked, stop, &|_, _| Ok(()))
}

/// [`read_window_raster`], `admit` asked once the header has placed the window, with its cells and
/// bands, before any value is read: for a caller that holds several windows at once.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_window_raster_admitted(
    asked: &WindowAsked,
    stop: &std::sync::atomic::AtomicBool,
    admit: &dyn Fn(u64, usize) -> Result<(), String>,
) -> Result<WindowRaster, String> {
    use crate::render::rustgis_tiles::cog;
    // The address fetched (wrapped when read anonymously, [`window_settled`]) and the one said.
    let fetch = asked.url.as_str();
    let url = window_shown(fetch);
    let named = |e: String| crate::sources::message_with_address(url, &e);
    // The five minutes count from the header's read.
    let started = std::time::Instant::now();
    // A file in strips too (#2592): a strip is a tile as wide as the image.
    let info = cog::window_info_until(fetch, stop).map_err(named)?;
    let plan = plan_window(asked, info.clone())?;
    let (count, level, (c0, c1), (r0, r1), step) = (plan.count, plan.level, plan.columns, plan.rows, plan.step);
    let side = |a: u32, b: u32| u64::from(b.saturating_sub(a).div_ceil(step.max(1)));
    admit(side(c0, c1).saturating_mul(side(r0, r1)), count)?;
    // One read a batch of bands (their tiles asked for together, so a file of many bands stored
    // apart isn't read one band after another), each waiting up to two minutes a band
    // ([`batch_wait`]); no batch is started once five minutes are up (the header's read counted),
    // and none runs past two minutes more, as the last band started could when they were read
    // one at a time.
    // The values `f32` rounded (32- and 64-bit whole numbers and floats), a count a band, are said
    // when the layer is added, as for a file read whole.
    // Those past its range can't be held: left out (no value), and said apart.
    let (mut bands, mut rounded, mut overflowed) = (Vec::with_capacity(count), Vec::with_capacity(count), 0u64);
    let all: Vec<usize> = (0..count).collect();
    for batch in all.chunks(WINDOW_BATCH) {
        band_in_time(batch.first().copied().unwrap_or(0), count, started.elapsed(), WINDOW_WAIT).map_err(named)?;
        let wait = batch_wait(batch.len(), started.elapsed());
        for (values, changed, past) in
            cog::read_bands_stepped_blocking(&info, fetch, level, batch, (c0, c1), (r0, r1), step, wait, stop).map_err(named)?
        {
            bands.push(values);
            rounded.push(changed);
            overflowed += past;
        }
    }
    finish_window(asked, &plan, bands, rounded, overflowed)
}

/// [`read_cog_window`], giving up within a moment of `stop` being set (the app's Cancel of the
/// download, or its project closed): in the wait on the header, before each batch of bands and in
/// the wait on their tiles. Making the raster, once the values are in, doesn't look; writing its
/// GeoTIFF looks at the progress probe its caller installed. With a GRIB record's range
/// (`"bytes"`), its rows of the box instead ([`read_grib_rows_until`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_cog_window_until(asked: &WindowAsked, stop: &std::sync::atomic::AtomicBool) -> Result<CogWindow, String> {
    if let Some(rows) = &asked.rows {
        return read_grib_rows_until(asked, rows, stop);
    }
    if let Some(g) = &asked.grads {
        return read_grads_box_until(asked, g, stop);
    }
    window_layer(asked, read_window_raster(asked, stop)?)
}

/// A window's raster made the layer the project keeps ([`CogWindow`]): written as a GeoTIFF of the
/// window (a cloud-optimised one, or plain when it can't be), with what to say of it. Waits for
/// nothing.
pub(crate) fn window_layer(asked: &WindowAsked, read: WindowRaster) -> Result<CogWindow, String> {
    let shown = window_shown(&asked.url);
    let named = |e: String| crate::sources::message_with_address(shown, &e);
    let WindowRaster { raster: r, read, finer, edges, columns, rows, level, cell_size } = read;
    let name = asked.name.clone().unwrap_or_else(|| cog_name(shown));
    // A COG is preferred when its writer keeps all the bands. A plain GeoTIFF can carry
    // extra bands as stored, including any the user will select after the project reopens.
    use crate::notice_text::NoticeText;
    use rustgis_data::raster::{cogwrite, geotiff};
    let cog = match cogwrite::bands_written(&r, 0) {
        Ok(bands) if bands.len() == r.band_count() => cogwrite::write(&r, 0).map_err(|why| why.to_string().into()),
        Ok(_) => Err(NoticeText::term("the COG writer cannot keep every band of this window")),
        Err(why) => Err(why.to_string().into()),
    };
    let (bytes, plain) = match cog {
        Ok(bytes) => (bytes, None),
        Err(why) => {
            let bytes = geotiff::write_all(&r).map_err(|e| named(e.to_string()))?;
            let note = if matches!(r.color, rustgis_data::raster::ColorHint::Palette(_)) {
                NoticeText::format(
                    "saved in the project as a plain GeoTIFF without its colour table ({why}): drawn in its colours now, it opens grey once the project is reopened",
                    [("why", why)],
                )
            } else {
                NoticeText::format("saved in the project as a plain GeoTIFF, not a cloud-optimised one ({why})", [("why", why)])
            };
            (bytes, Some(note))
        }
    };
    let layer = if plain.is_some() {
        rustgis_map::RasterLayer::from_written(r, format!("{name}.tif"), bytes)
    } else {
        rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)
    };
    let mut notes = vec![read.into()];
    notes.extend(plain);
    notes.extend(finer.map(NoticeText::from));
    notes.extend(edges.into_iter().map(NoticeText::from));
    let answer = json!({"columns": columns, "rows": rows, "level": level, "cellSize": cell_size});
    Ok(CogWindow { name, layer, notes, answer: Some(answer) })
}

/// What [`read_cog_window_async`] calls, once, with the window read or why it wasn't.
#[cfg(any(target_arch = "wasm32", test))]
pub type WindowDone = Box<dyn FnOnce(Result<CogWindow, String>) + Send>;

/// [`read_grads_box_until`] for a reader that can't wait (the browser): the same requests, each
/// with callbacks, the descriptor reaching no further than `ceiling`, and the box made a layer on a
/// later turn of the host ([`on_turn`]), so a Cancel already waiting is heard before that work, which
/// holds the turn. Once `stop` is set it asks for nothing more and ends with [`cog::STOPPED`].
///
/// [`cog::STOPPED`]: crate::render::rustgis_tiles::cog::STOPPED
#[cfg(any(target_arch = "wasm32", test))]
fn read_grads_box_async(
    asked: WindowAsked,
    g: GradsBox,
    ceiling: crate::render::rustgis_tiles::address::Reach,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: WindowDone,
) {
    use crate::render::rustgis_tiles::{address::Reach, cache};
    let shown = window_shown(&asked.url).to_string();
    let run = WindowRun { asked, scheduler: crate::cooperative::current(), stop, still: cache::current_still(), shown };
    let first = if g.public { Reach::Public } else { ceiling };
    let max = usize::try_from(rustgis_data::raster::grads::MAX_DESCRIPTOR_BYTES).unwrap_or(usize::MAX);
    let url = run.asked.url.clone();
    let get = grads_get(&run, &g);
    get(
        &url,
        max,
        first,
        Box::new(move |r| {
            let ctl = match r {
                Ok(ctl) => ctl,
                Err(e) => return done(Err(grads_failed(&run.asked.url, e))),
            };
            let here = ctl.origin.clone().without_anonymous();
            match grads_box_plan(&run.asked, here.url(), &ctl.bytes, g.public) {
                Ok((data_url, name, d, plan)) => GradsRead { run, g, d, plan, data_url, name, reach: here.reach(), done }.marker(),
                Err(e) => done(Err(e)),
            }
        }),
    );
}

/// How [`read_grads_box_async`] asks for an address: at most so many bytes, reaching no further than
/// given, with the read's own `Still`; nothing once it is stopped.
#[cfg(any(target_arch = "wasm32", test))]
fn grads_get(
    run: &WindowRun,
    g: &GradsBox,
) -> impl Fn(&str, usize, crate::render::rustgis_tiles::address::Reach, crate::render::rustgis_tiles::cache::FetchedDone) + use<> {
    use crate::render::rustgis_tiles::{cache, cog};
    let (still, stop, anonymous) = (run.still.clone(), run.stop.clone(), g.anonymous);
    move |u, max, reach, then| {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return then(Err(cog::STOPPED.to_string()));
        }
        let at = crate::service_logins::fetch_url(anonymous, u);
        cache::with_optional_still(still.clone(), || cache::download_limited_reaching_with_origin(&at, max, None, reach, then));
    }
}

/// A box of a GrADS grid being read by [`read_grads_box_async`], its descriptor in: each step asks
/// for what comes next, as [`read_grads_box_until`] does.
#[cfg(any(target_arch = "wasm32", test))]
struct GradsRead {
    run: WindowRun,
    g: GradsBox,
    d: rustgis_data::raster::grads::Descriptor,
    plan: rustgis_data::raster::grads::BoxRows,
    data_url: String,
    name: String,
    reach: crate::render::rustgis_tiles::address::Reach,
    done: WindowDone,
}

#[cfg(any(target_arch = "wasm32", test))]
impl GradsRead {
    /// A sequential file's record's marker, checked, then the rows.
    fn marker(self) {
        let Some(at) = self.plan.marker else { return self.rows() };
        self.range((at, at + 3), |read, marker| match read.d.check_marker(&marker) {
            Ok(()) => read.rows(),
            Err(e) => {
                let e = grads_failed(&read.run.asked.url, e.to_string());
                (read.done)(Err(e));
            }
        });
    }

    fn rows(self) {
        let rows = (self.plan.first, self.plan.last);
        self.range(rows, |read, run| {
            read.finish(move |read, go_on| {
                let within = 0..run.len();
                grads_box_window(&read.run.asked, &read.g, (&read.d, &read.plan), (run, within), None, go_on)
            });
        });
    }

    /// Asks for a range of the data file, given to `then`; from a server that doesn't answer
    /// ranges, the whole file is asked for instead and cut to the box.
    fn range(self, (first, last): (u64, u64), then: impl FnOnce(Self, Vec<u8>) + Send + 'static) {
        let ranged = ranged_address(&self.data_url, (first, last));
        let len = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
        let get = grads_get(&self.run, &self.g);
        get(
            &ranged.clone(),
            len,
            self.reach,
            Box::new(move |r| match r.map_err(|e| range_failed(&ranged, e)) {
                Ok(f) => then(self, f.bytes),
                Err(e) if e.contains(crate::render::rustgis_tiles::cache::NO_RANGES) => self.whole(),
                Err(e) => {
                    let e = grads_data_failed(&self.data_url, &self.name, e);
                    (self.done)(Err(e));
                }
            }),
        );
    }

    fn whole(self) {
        let get = grads_get(&self.run, &self.g);
        let url = self.data_url.clone();
        get(
            &url,
            crate::render::rustgis_tiles::cache::MAX_DOWNLOAD,
            self.reach,
            Box::new(move |r| match r {
                Ok(whole) => self.finish(move |read, go_on| {
                    let from = (read.data_url.as_str(), read.name.as_str());
                    grads_box_whole(&read.run.asked, &read.g, (&read.d, &read.plan), from, whole.bytes, go_on)
                }),
                Err(e) => {
                    let e = grads_whole_failed(&self.data_url, &self.name, e);
                    (self.done)(Err(e));
                }
            }),
        );
    }

    /// Makes the layer with `make` on a later turn of the host, unless the read was stopped by then.
    fn finish(self, make: impl FnOnce(&Self, &dyn Fn() -> Result<(), String>) -> Result<CogWindow, String> + Send + 'static) {
        let scheduler = self.run.scheduler.clone();
        on_turn(
            scheduler,
            Box::new(move |turn| {
                let made = turn.and_then(|()| make(&self, &|| self.run.go_on()));
                (self.done)(made);
            }),
        );
    }
}

/// [`read_cog_window_until`] for a reader that can't wait (the browser, #3881): the header, then
/// the bands a batch at a time ([`WINDOW_BATCH`]), each read with callbacks
/// ([`cog::read_bands_stepped`]), the window placed and finished on later turns of the host
/// ([`crate::cooperative`]), as a spectral zone's tiles are read. `done` gets the window as the
/// desktop makes it, with the same checks, limits and notes. Once `stop` is set it asks for
/// nothing more and ends with [`cog::STOPPED`]; the request's own `Still` (a download's Cancel)
/// is carried to each read it starts later. It reaches no further than `ceiling`, what the
/// address could reach when the read was asked for ([`cog::window_ceiling`]), however long it
/// waited for its turn. It has no deadline of its own: a request the browser gives up on ends
/// it. A GRIB record's rows (`"bytes"`) are read on the desktop for now.
///
/// [`cog::read_bands_stepped`]: crate::render::rustgis_tiles::cog::read_bands_stepped
/// [`cog::window_ceiling`]: crate::render::rustgis_tiles::cog::window_ceiling
/// [`cog::STOPPED`]: crate::render::rustgis_tiles::cog::STOPPED
#[cfg(any(target_arch = "wasm32", test))]
pub fn read_cog_window_async(
    asked: WindowAsked,
    ceiling: crate::render::rustgis_tiles::address::Reach,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: WindowDone,
) {
    use crate::render::rustgis_tiles::{cache, cog};
    let shown = window_shown(&asked.url).to_string();
    if asked.rows.is_some() {
        return done(Err(crate::sources::message_with_address(
            &shown,
            "the rows of a box of a GRIB record (\"bytes\" with \"bbox\") are read on the desktop and the command line for now",
        )));
    }
    if let Some(g) = asked.grads {
        return read_grads_box_async(asked, g, ceiling, stop, done);
    }
    let scheduler = crate::cooperative::current();
    #[cfg(target_arch = "wasm32")]
    if scheduler.is_none() {
        return done(Err(crate::sources::message_with_address(&shown, "the browser has no scheduler to read a window with")));
    }
    let still = cache::current_still();
    let fetch = asked.url.clone();
    let run = WindowRun { asked, scheduler, stop, still: still.clone(), shown };
    // Cancelled before it starts: nothing asked for.
    if let Err(e) = run.go_on() {
        return done(Err(e));
    }
    cache::with_optional_still(still, || {
        cog::window_info_at(
            &fetch,
            ceiling,
            Box::new(move |info| {
                let scheduler = run.scheduler.clone();
                on_turn(
                    scheduler,
                    Box::new(move |turn| {
                        let planned = turn
                            .and_then(|()| run.go_on())
                            .and_then(|()| info.map_err(|e| run.named(e)))
                            .and_then(|info| plan_window(&run.asked, info));
                        match planned {
                            Ok(plan) => read_window_batches(std::sync::Arc::new((run, plan)), 0, (Vec::new(), Vec::new(), 0), done),
                            Err(e) => done(Err(e)),
                        }
                    }),
                );
            }),
        );
    });
}

/// A window being read by [`read_cog_window_async`].
#[cfg(any(target_arch = "wasm32", test))]
struct WindowRun {
    asked: WindowAsked,
    scheduler: Option<crate::cooperative::Scheduler>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    still: Option<crate::render::rustgis_tiles::cache::Still>,
    /// The address as said, without its keys.
    shown: String,
}

#[cfg(any(target_arch = "wasm32", test))]
impl WindowRun {
    fn named(&self, e: String) -> String {
        crate::sources::message_with_address(&self.shown, &e)
    }
    /// Whether the read may go on: not once `stop` is set, or the request's `Still` is false.
    fn go_on(&self) -> Result<(), String> {
        use crate::render::rustgis_tiles::{cache, cog};
        if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(self.named(cog::STOPPED.into()));
        }
        cache::check_still(&self.still).map_err(|e| self.named(e))
    }
}

/// Runs `then` on a later turn of the host when there is a scheduler (the browser), else now.
#[cfg(any(target_arch = "wasm32", test))]
fn on_turn(scheduler: Option<crate::cooperative::Scheduler>, then: crate::cooperative::Resume) {
    match scheduler {
        Some(scheduler) => scheduler.resume(then),
        None => then(Ok(())),
    }
}

/// The window's bands from `from` on, a batch at a time, added to `got` (each band's values, the
/// counts `f32` rounded, and those past its range); once all are in, the window finished on a
/// later turn and given to `done`.
#[cfg(any(target_arch = "wasm32", test))]
fn read_window_batches(w: std::sync::Arc<(WindowRun, WindowPlan)>, from: usize, mut got: (Vec<Vec<f32>>, Vec<u64>, u64), done: WindowDone) {
    use crate::render::rustgis_tiles::{cache, cog};
    let count = w.1.count;
    if from >= count {
        let scheduler = w.0.scheduler.clone();
        return on_turn(
            scheduler,
            Box::new(move |turn| {
                let (run, plan) = &*w;
                let (bands, rounded, overflowed) = got;
                // The file may have changed in the turns since its last tiles came: a header another
                // read retired meanwhile is said as the read itself would say it.
                done(
                    turn.and_then(|()| run.go_on())
                        .and_then(|()| plan.info.version().check().map_err(|e| run.named(e)))
                        .and_then(|()| finish_window(&run.asked, plan, bands, rounded, overflowed))
                        .and_then(|raster| window_layer(&run.asked, raster)),
                )
            }),
        );
    }
    if let Err(e) = w.0.go_on() {
        return done(Err(e));
    }
    let batch: Vec<usize> = (from..(from + WINDOW_BATCH).min(count)).collect();
    let next = from + batch.len();
    let (run, plan) = &*w;
    let (info, url, stop, still) = (plan.info.clone(), run.asked.url.clone(), run.stop.clone(), run.still.clone());
    let (level, columns, rows, step) = (plan.level, plan.columns, plan.rows, plan.step);
    let reading = w.clone();
    cache::with_optional_still(still, || {
        cog::read_bands_stepped(
            &info,
            &url,
            level,
            &batch,
            columns,
            rows,
            step,
            stop,
            Box::new(move |read| match read {
                Ok(read) => {
                    for (values, changed, past) in read {
                        got.0.push(values);
                        got.1.push(changed);
                        got.2 += past;
                    }
                    read_window_batches(reading, next, got, done);
                }
                Err(e) => done(Err(reading.0.named(e))),
            }),
        );
    });
}

/// A window's raster as [`read_window_raster`] reads it, every band kept, and what to say of the
/// read: its size and level, a cell size finer than the file's, and the box's edges (cut to the
/// file, not followed, unplaced).
pub(crate) struct WindowRaster {
    pub(crate) raster: rustgis_data::raster::Raster,
    read: String,
    finer: Option<String>,
    edges: Vec<String>,
    columns: [u32; 2],
    rows: [u32; 2],
    level: usize,
    cell_size: f64,
}

#[cfg(not(target_arch = "wasm32"))]
impl WindowRaster {
    /// What to say of the read, in order, and what its raster left out (`lost`: what the header
    /// holds but isn't read, values past `f32`'s range), for a caller that makes another raster
    /// from it and so doesn't add this one (whose `lost` the layer would say). The read's own notes
    /// are plain (the box's edges are empty ground, not data left out); `lost` keeps its codes.
    pub(crate) fn notes(&self) -> Vec<rustgis_data::loss::Note> {
        self.read_notes().into_iter().map(rustgis_data::loss::Note::plain).chain(self.raster.lost.iter().cloned()).collect()
    }

    /// What to say of the read alone (its size and level, a cell size finer than the file's, the
    /// box's edges), without what the raster left out: the same for windows of one grid.
    pub(crate) fn read_notes(&self) -> Vec<String> {
        std::iter::once(self.read.clone()).chain(self.finer.clone()).chain(self.edges.iter().cloned()).collect()
    }
}

/// Adds a window read by [`read_cog_window`] and says what it read. `p` is the command adding it
/// (`layer.addUrl`, or `layer.addDownload` when the app read it off the frame).
pub(crate) fn add_window(s: &mut Session, p: &Value, read: CogWindow) -> CmdResult {
    let CogWindow { name, layer, notes, answer } = read;
    let mut out = super::raster::add_file_raster(s, &name, layer, b(p, "zoom"), None)?;
    let added = s.active_layer.and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or(name);
    for note in notes {
        s.notify_text(
            crate::notice_text::NoticeText::format("{name}: {message}", [("name", added.clone().into()), ("message", note)]),
            false,
        );
    }
    if let Some(answer) = answer {
        out["window"] = answer;
    }
    // `"zoom": true` zooms to the window whatever the map held, as for any other address.
    if b(p, "zoom") == Some(true) {
        out["zoomed"] = json!(zoom_to_added(s, &out));
    }
    Ok(out)
}

/// Whether a window's band `band` (of `count`) may still be started, `elapsed` into a wait of
/// `wait` for them all: the first always is.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn band_in_time(band: usize, count: usize, elapsed: std::time::Duration, wait: std::time::Duration) -> Result<(), String> {
    if band > 0 && elapsed > wait {
        let minutes = wait.as_secs() / 60;
        return Err(format!(
            "{band} of {count} bands read in {minutes} minutes, so the window is given up: take a smaller box or a larger cellSize"
        ));
    }
    Ok(())
}

/// How long a batch of `bands` bands of a window may wait for its tiles, `elapsed` into the
/// window's read: two minutes a band, but no later than two minutes past the window's wait (when
/// the last batch may still start), and never less than one band's two minutes.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn batch_wait(bands: usize, elapsed: std::time::Duration) -> std::time::Duration {
    let left = (WINDOW_WAIT + BAND_WAIT).saturating_sub(elapsed).max(BAND_WAIT);
    BAND_WAIT.saturating_mul(u32::try_from(bands.max(1)).unwrap_or(u32::MAX)).min(left)
}

/// A longitude/latitude box's west and east, `x0..x1`, in the range of a file whose columns span
/// `fx0..fx1` degrees: shifted by 360° when that puts more of it over the file (a file stored 0°
/// to 360°, a box given −180° to 180°). A box across the file's seam, which would take columns at
/// both of its ends (one part as given and one shifted), is refused rather than cut at the seam.
/// A box of the whole world takes the world from the file's west edge: all of a 0° to 360° file.
pub(crate) fn box_in_file_longitudes(x0: f64, x1: f64, fx0: f64, fx1: f64) -> Result<(f64, f64), String> {
    if x1 - x0 >= 360.0 - 1e-9 {
        return Ok((fx0, fx0 + 360.0));
    }
    let over = |a: f64, b: f64| (b.min(fx1) - a.max(fx0)).max(0.0);
    // The whole turns that bring the box nearest the file (its columns may start a turn or more
    // away, at 720°), and one either side of them.
    let near = (((fx0 + fx1) - (x0 + x1)) / 720.0).round() * 360.0;
    let turns = [0.0, near - 360.0, near, near + 360.0];
    let mut best = (x0, x1);
    for k in turns {
        if over(x0 + k, x1 + k) > over(best.0, best.1) {
            best = (x0 + k, x1 + k);
        }
    }
    let (a, b) = best;
    let mut on: Vec<f64> = turns.iter().filter(|k| over(x0 + **k, x1 + **k) > 0.0).map(|k| x0 + k).collect();
    on.dedup_by(|p, q| (*p - *q).abs() < 1e-9);
    let both = on.len() > 1;
    if both || (fx1 - fx0 >= 360.0 - 1e-6 && (a < fx0 - 1e-9 || b > fx1 + 1e-9)) {
        let seam = if on.iter().copied().fold(a, f64::min) < fx0 { fx0 } else { fx1 };
        return Err(format!("the box crosses the file's seam at {seam}° of longitude: give one box on each side of it"));
    }
    Ok(best)
}

/// A window's box: `[west, south, east, north]` in degrees, or `"view"`, the map's extent.
fn window_box(s: &Session, p: &Value, seen: Option<[f64; 4]>) -> Result<[f64; 4], String> {
    const NEED: &str = "bbox is [west, south, east, north] in degrees, or \"view\"";
    let [w, so, e, n] = match p.get("bbox") {
        Some(v) if is_view(Some(v)) => match seen {
            // The view a request was asked in ([`crate::UrlRequest::view_asked`]).
            Some(b) => b,
            None => {
                let e = super::workspace::view_extent(s);
                if e.is_empty() {
                    return Err("the map's extent isn't known; give bbox".into());
                }
                // A view past 180° (across the antimeridian, or the world more than once) isn't
                // cut to fit: what it shows past there would be left out.
                if e.min_x < -180.0 || e.max_x > 180.0 {
                    return Err("the view reaches past 180° of longitude; give bbox".into());
                }
                [e.min_x, e.min_y.max(-90.0), e.max_x, e.max_y.min(90.0)]
            }
        },
        Some(Value::Array(a)) => {
            let v: Option<Vec<f64>> = a.iter().map(|x| x.as_f64().filter(|x| x.is_finite())).collect();
            match v.as_deref() {
                Some([w, so, e, n]) => [*w, *so, *e, *n],
                _ => return Err(NEED.into()),
            }
        }
        _ => return Err(NEED.into()),
    };
    if w < e && in_degrees([w, so, e, n]) { Ok([w, so, e, n]) } else { Err(NEED.into()) }
}

/// Whether a box's longitudes are within ±180° and its latitudes within ±90°, south below north.
fn in_degrees([w, so, e, n]: [f64; 4]) -> bool {
    let (lon, lat) = (|x: f64| (-180.0..=180.0).contains(&x), |y: f64| (-90.0..=90.0).contains(&y));
    so < n && lon(w) && lon(e) && lat(so) && lat(n)
}

/// A window's box as `layer.addUrl` settles it from `p`'s `"bbox"` (the view, or a box in degrees),
/// for another command that reads windows.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn window_box_of(s: &Session, p: &Value) -> Result<[f64; 4], String> {
    window_box(s, p, None)
}

/// `"bbox": "view"`, in any case or spacing.
fn is_view(bbox: Option<&Value>) -> bool {
    bbox.and_then(Value::as_str).is_some_and(|v| v.trim().eq_ignore_ascii_case("view"))
}

/// A GeoTIFF's name from its address: the file name without its extension, or for a dated
/// address (`…/landsat/{date:YYYY}.tif`) what is left of it once the dates are taken out, else its
/// folder's name.
fn cog_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or("GeoTIFF");
    let file = file.rsplit_once('.').map(|(a, _)| a).unwrap_or(file);
    if !rustgis_data::time::is_template(file) {
        return file.to_string();
    }
    let mut out = String::new();
    let mut depth = 0;
    for c in file.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = (depth - 1).max(0),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.trim_matches(['_', '-', '.', ' ']).to_string();
    if out.is_empty() { parts.next().filter(|d| !d.is_empty() && !d.contains(':')).unwrap_or("GeoTIFF").to_string() } else { out }
}

/// Keys declared on `layer.addDownload` only so the app can forward GrADS `"ctl"` options
/// without raising an unknown-key warning. Without `"ctl"`, nothing on `add_download` applies them.
const DOWNLOAD_CTL_ONLY: &[&str] = &["cellSize", "start", "end", "unit", "interval", "format"];

/// Says, once, any [`DOWNLOAD_CTL_ONLY`] keys given on a non-`"ctl"` `layer.addDownload` call.
fn download_ctl_only_ignored(s: &mut Session, p: &Value, url: &str) {
    let unread: Vec<String> =
        DOWNLOAD_CTL_ONLY.iter().filter(|k| p.get(**k).is_some_and(|v| !v.is_null())).map(|k| format!("\"{k}\"")).collect();
    if !unread.is_empty() {
        let shown = crate::sources::address_in_message(url);
        let isnt = if unread.len() == 1 { "isn't" } else { "aren't" };
        s.notify(format!("{shown}: {} given {isnt} applied to this download", unread.join(", ")), false);
    }
}

/// Adds a download the app finished (its bytes handed to the session, not passed as text).
fn add_download(s: &mut Session, p: &Value) -> CmdResult {
    // The address may become the layer's source: a login wrapper another session owns is refused,
    // and one given with a connection is bound to that connection.
    let bound = if ps(p, "url").is_some_and(rustgis_data::login_address::is_wrapper) {
        crate::service_logins::request_params(s, p)?
    } else {
        std::borrow::Cow::Borrowed(p)
    };
    let p = bound.as_ref();
    let id = f(p, "id").filter(|v| *v >= 0.0 && v.fract() == 0.0).map(|v| v as u64).ok_or("id is required")?;
    let url = ps(p, "url").unwrap_or("data").to_string();
    // An Esri package downloaded all the same (by a plugin, or an app of another version): refused
    // by its address's file name, its bytes let go (#4159).
    if let Some(refused) = package_address(&url) {
        s.downloaded.retain(|(d, _)| *d != id);
        s.downloaded_reach.retain(|(d, _)| *d != id);
        #[cfg(not(target_arch = "wasm32"))]
        s.landed_pages.retain(|(d, _)| *d != id);
        return Err(
            rustgis_data::error::ErrorCode::UnsupportedPackage.message(format!("{}: {refused}", crate::sources::address_in_message(&url)))
        );
    }
    let encoding = dbf_encoding(p)?;
    let given = grads_given(p, &url)?;
    let has_ctl = given.is_some();
    let result = add_download_ready(s, p, id, &url, encoding.as_deref(), given);
    if result.is_ok() && !has_ctl {
        download_ctl_only_ignored(s, p, &url);
    }
    result
}

fn add_download_ready(s: &mut Session, p: &Value, id: u64, url: &str, encoding: Option<&str>, given: Option<(String, &str)>) -> CmdResult {
    super::raster::grads_undef_for(s, p, is_grads_address(url) || given.is_some())?;
    // Read before the download is taken, so a bad one leaves it to be added again.
    let service = super::b(p, "service").unwrap_or(false);
    let coverage = super::b(p, "coverage").unwrap_or(false);
    if (service || coverage) && ps(p, "url").is_none_or(|url| url.trim().is_empty()) {
        return Err("url is required for a service or coverage download".into());
    }
    // A window the app read off the frame (#1330), in the browser too (#3881).
    if let Some(i) = s.landed_windows.iter().position(|(d, _)| *d == id) {
        dbf_encoding_ignored(s, encoding);
        let (_, read) = s.landed_windows.remove(i);
        let r = add_window(s, p, read)?;
        return added_download(s, p, r, false, url);
    }
    // No window landed for it: a whole file isn't added in a window's place.
    if p.get("window").is_some_and(Value::is_object) {
        let shown = crate::sources::address_in_message(url);
        return Err(format!("{shown}: \"window\" is for a window the app read off the frame: use layer.addUrl with \"bbox\""));
    }
    // A decoded vector area supplies bbox and where as provenance for Recent and task replay.
    // A GrADS read with "ctl" has no area (its "bbox" is refused above): what it doesn't read is said ignored.
    let area = if given.is_some() { None } else { vector_url_extent(p, url)? };
    // The app already decoded these rows off the frame, whether for a vector area or a service
    // that delivered feature pages. Add them without reading the web file again.
    if let Some(i) = s.landed_reads.iter().position(|(d, _)| *d == id) {
        // Rows read off the frame (a Parquet table by range, a service's pages): no nested
        // columns to read, so `"columns"` is refused rather than left unread (#3889). A box's rows
        // were read with them (`area`).
        let columns = chosen_columns(p)?.is_some_and(|c| !c.is_empty()) && area.is_none();
        // Refused, the rows aren't kept for a download that won't land.
        let (_, read) = s.landed_reads.remove(i);
        if columns {
            return Err(format!("{}: {ONLY_GEOPARQUET_COLUMNS}", crate::sources::address_in_message(url)));
        }
        dbf_encoding_ignored(s, encoding);
        let r = add_read(s, p, *read, b(p, "zoom"))?;
        return added_download(s, p, r, service || coverage, url);
    }
    if area.is_some() {
        return Err("no decoded vector area for this download; start its read with layer.addUrl and \"bbox\"".into());
    }
    let bounds = if service { super::service::bounds_of(p.get("bounds"))? } else { None };
    let i = s.downloaded.iter().position(|(d, _)| *d == id).ok_or("no such download (it was dropped when another project opened)")?;
    let (_, bytes) = s.downloaded.remove(i);
    #[cfg(not(target_arch = "wasm32"))]
    let prepared = s.landed_pages.iter().position(|(d, _)| *d == id).map(|i| s.landed_pages.remove(i).1);
    let read_at = s.downloaded_reach.iter().position(|(d, _)| *d == id).map(|i| s.downloaded_reach.remove(i).1);
    if p.get("geolibreProject").and_then(Value::as_bool) == Some(true) {
        dbf_encoding_ignored(s, encoding);
        if bytes.len() > rustgis_map::geolibre::MAX_TEXT {
            return Err("GeoLibre project exceeds 64 MiB".into());
        }
        let text = String::from_utf8(std::sync::Arc::unwrap_or_clone(bytes)).map_err(|_| "GeoLibre project must be UTF-8 JSON")?;
        // Received from where it was read: what it names reaches no wider ([`Session::file_reach`]).
        // The app says where its download connected ([`Session::download_read_at`]; the browser's
        // fetch, by its address's name); one that doesn't say reaches only the internet.
        use crate::render::rustgis_tiles::{address::Reach, cache};
        let reach = read_at.unwrap_or(Reach::Public).narrow(cache::ceiling_for(url));
        let was = s.receiving(Some(reach));
        let r = s.run_part("project.importGeolibre", &json!({"text":text}));
        s.receiving(was);
        return r;
    }
    if p.get("geolibreLayer").is_some() {
        dbf_encoding_ignored(s, encoding);
        let name = if b(p, "geolibreZarr") == Some(true) { "zarr.tif".into() } else { url_file_name(url, &bytes)? };
        return super::geolibre::finish_layer(s, p, name, std::sync::Arc::unwrap_or_clone(bytes));
    }
    // A service's features (Add From Service): its answer's axes (against its layer's bounds) and
    // paging.
    let bytes = if service {
        let label = ps(p, "name").map(str::to_string).unwrap_or_else(|| crate::sources::address_in_message(url));
        // A WFS type asked in its own system answered with an exception report (which may refuse
        // that system): said as `service.add` says it, with how to ask in degrees instead (the app
        // downloaded this answer, so it isn't asked again here).
        if super::service::is_exception_report(&bytes)
            && let Some(lonlat) = rustgis_data::ogc::wfs_lonlat_fallback(url)
        {
            let asked = rustgis_data::ogc::asked_system(url).map(|c| c.label()).unwrap_or_default();
            return Err(format!(
                "{label}: asked in its own system ({asked}), the server answered with an exception report, which may refuse that system; to ask for its features in EPSG:4326 instead, add the same address, its other parameters kept, with SRSNAME=EPSG:4326 ({})",
                crate::sources::address_in_message(&lonlat)
            ));
        }
        std::sync::Arc::new(super::service::features_answer(s, &label, url, std::sync::Arc::unwrap_or_clone(bytes), bounds))
    } else {
        bytes
    };
    // A WCS coverage (Add From Service): a GeoTIFF, or the service's error said as such.
    let name = if coverage {
        let label = ps(p, "name").map(str::to_string).unwrap_or_else(|| crate::sources::address_in_message(url));
        super::service::coverage_check(&label, &bytes)?;
        "coverage.tif".to_string()
    } else if let Some((name, _)) = &given {
        name.clone()
    } else {
        url_file_name(url, &bytes).map_err(|e| crate::sources::message_with_address(url, &e))?
    };
    let left_out = parts_left_out(url, &bytes, p);
    // A coverage is named coverage.tif; a service's features are named from the address too.
    let cut = if coverage { None } else { url_name_cut("Add Downloaded Data", url, p, &bytes) };
    // Reuse the worker's read only when it matches this add.
    #[cfg(not(target_arch = "wasm32"))]
    let drawn = prepared.and_then(|read| read.for_request(&name, p));
    #[cfg(target_arch = "wasm32")]
    let drawn = None;
    let asked = if coverage { super::raster::coverage_system(s, p, url) } else { None };
    // A service's answer said so already ([`features_answer`](super::service::features_answer)).
    let unread = if service || coverage { None } else { unread_pages_note(p, url, &bytes) };
    let (params, layer_ignored) = without_parquet_layer(p, &name);
    let r = super::raster::add_named_bytes_read(
        s,
        params.as_ref(),
        name,
        bytes,
        b(p, "zoom"),
        super::raster::ByteRead { drawn, asked, encoding, fetched: is_grads_address(url), given: given.map(|g| g.1) },
    )?;
    if layer_ignored {
        parquet_url_layer_ignored(s, &crate::sources::address_in_message(url));
    }
    // The members of a zip the app's read by range left out (#5084), said once it is added: an add
    // that failed leaves them to the next.
    let unfetched = super::zip_range::take_left_out(url, ps(p, "layer"));
    super::zip_range::say_left_out(s, unfetched);
    for note in [left_out, cut].into_iter().flatten() {
        s.notify(note, false);
    }
    if let Some(note) = unread {
        s.say(note);
    }
    added_download(s, p, r, service || coverage, url)
}

/// A download added (`r`, the add's result): a service's features or coverage marked as read from
/// its address, and the map zoomed to them when asked.
fn added_download(s: &mut Session, p: &Value, mut r: Value, mark_source: bool, url: &str) -> CmdResult {
    // A service's features or coverage: known by the address it came from (Add From Service).
    if mark_source {
        super::service::mark_service_source(s, &r, url);
        // Drawn as its ArcGIS service draws it, when its description said how (#2080).
        if let Some(drawing) = p.get("drawingInfo").filter(|d| d.is_object()) {
            let name = ps(p, "name").map(str::to_string).unwrap_or_else(|| crate::sources::address_in_message(url));
            super::service::apply_drawing_info(s, &r, &name, drawing);
        }
    }
    // `"zoom": true` zooms to everything added, whatever the map held (a link's data); `zoomed`
    // says whether framing happened now, including the tile archive's own bounds handling. A photo result
    // says itself whether it framed the photos this download added (`zoom_to_added` would frame the
    // whole photo layer, earlier photos included), so one that doesn't wasn't framed.
    if b(p, "zoom") == Some(true) {
        let zoomed = r.get("zoomed").and_then(Value::as_bool).unwrap_or_else(|| r.get("photos").is_none() && zoom_to_added(s, &r));
        if let Some(o) = r.as_object_mut() {
            o.insert("zoomed".into(), json!(zoomed));
        }
    }
    Ok(r)
}

/// Zooms to the layers a command's result names (`layer`, `layers`), all of them together;
/// whether the view framed them (not when none had an extent, or the map's projection doesn't
/// reach it).
fn zoom_to_added(s: &mut Session, r: &Value) -> bool {
    let ids: Vec<u32> = r
        .get("layers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(r.get("layer"))
        .filter_map(Value::as_u64)
        .filter_map(|i| u32::try_from(i).ok())
        .collect();
    s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All).unwrap_or(false)
}

pub(crate) fn add_data_text(s: &mut Session, p: &Value) -> CmdResult {
    add_data_text_after(s, p, None)
}

/// [`add_data_text`], with the adding command's `"zoom"` (layer.addUrl, layer.addDownload).
pub(crate) fn add_data_text_after(s: &mut Session, p: &Value, zoom: Option<bool>) -> CmdResult {
    let raw_name = s_req(p, "fileName")?;
    let name = super::raster::bytes_file_name(raw_name)
        .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("fileName must have a usable file name"))?;
    let text = s_req(p, "text")?;
    // A city model: all its layers, in the coordinate system given or with a layer picked. A DXF
    // drawing too, which takes its coordinate system and whether its blocks are drawn from here.
    // Every other file of several layers too (KML, GPX, GeoRSS, LandXML), as its bytes are read.
    if rustgis_data::dxf::is_dxf_name(name)
        || rustgis_data::io::is_multi_layer_name(name)
        || rustgis_data::cityjson::is_cityjson_name(name)
        || rustgis_data::io::is_citygml(name, text.as_bytes())
        || (["crs", "layer"].iter().any(|k| ps(p, k).is_some_and(|c| !c.trim().is_empty()))
            && rustgis_data::io::is_cityjson(name, text.as_bytes()))
    {
        return add_layers(s, p, name, text.as_bytes(), zoom, false, None);
    }
    // An ASCII grid's text takes its CRS like an upload's bytes do: checked, and kept for replay.
    if rustgis_data::raster::is_ascii_name(name) {
        super::raster::ascii_text_fits(name, text.len())?;
        // Read ahead off the window on the desktop ([`super::raster::add_text_ahead`]).
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(read) = super::raster::take_ascii_text(s, p, name) {
            let (bytes, raster) = read?;
            let drawn = super::raster::ByteRead { drawn: Some(super::raster::DownloadRead::Page(raster)), ..Default::default() };
            return super::raster::add_named_bytes_read(s, p, name.to_string(), bytes, zoom, drawn);
        }
        return super::raster::add_named_bytes_read(s, p, name.to_string(), text.as_bytes().to_vec(), zoom, Default::default());
    }
    if let Some(read) = read_delimited(p, name, || Ok(text.as_bytes().to_vec()))? {
        return add_read(s, p, read, zoom);
    }
    let read =
        rustgis_data::io::read_import(rustgis_data::io::ReadInput::bytes(name, text.as_bytes())).map_err(|e| format!("{name}: {e}"))?;
    add_read(s, p, read, zoom)
}

/// Adds an imported dataset as a layer or table, forwarding reader notices for either result.
pub(crate) fn add_read(
    s: &mut Session,
    p: &Value,
    read: (rustgis_data::Dataset, rustgis_data::ReadReport),
    zoom: Option<bool>,
) -> CmdResult {
    let (mut ds, mut report) = read;
    if let Some(n) = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()) {
        ds.name = n.to_string();
    }
    for m in report.messages {
        s.say(if report.split.is_empty() { m } else { m.prefixed(&ds.name) });
    }
    if !report.split.is_empty() {
        let name = ds.name.clone();
        let mut layers = std::mem::take(&mut report.split);
        layers.push(ds);
        layers.sort_by_key(|ds| stack_rank(ds.geometry_type));
        let empty_before = super::map_is_empty(s);
        let mut ids = Vec::new();
        let mut features = 0usize;
        for mut ds in layers {
            ds.name = rustgis_data::source::split::layer_name(&name, ds.geometry_type);
            features = features.saturating_add(ds.features.len());
            ids.push(add_dataset(s, ds));
            say_missing_codes(s, ids.last().copied());
        }
        if zoom.unwrap_or(empty_before) {
            s.zoom_to_layers(&ids, rustgis_map::ExtentOf::All);
        }
        return Ok(json!({"layer": ids.first(), "layers": ids, "features": features}));
    }
    if ds.geometry_type == GeometryType::None {
        let name = ds.name.clone();
        let id = s.project.add_table(ds);
        if let Some(text) = s.project.table(id).and_then(|t| super::missing_codes::note(&t.name, &t.dataset)) {
            s.notify_text(text, false);
        }
        return Ok(json!({"table": name, "id": id}));
    }
    let n = ds.features.len();
    let empty_before = super::map_is_empty(s);
    let synced = report.synced;
    let id = add_dataset(s, ds);
    if let Some(l) = s.map_mut().layer_mut(id) {
        l.synced = synced;
        if let Some(x) = report.extrusion {
            stand(l, &x);
        }
    }
    say_missing_codes(s, Some(id));
    if zoom.unwrap_or(empty_before) {
        s.zoom_to_layers(&[id], rustgis_map::ExtentOf::All);
    }
    Ok(json!({"layer": id, "features": n}))
}

/// Says what codes for missing values the layer `id` just added holds ([`super::missing_codes`]).
fn say_missing_codes(s: &mut Session, id: Option<u32>) {
    let layer = id.and_then(|id| s.map().layer(id));
    if let Some(text) = layer.and_then(|l| super::missing_codes::note(&l.name, &l.dataset)) {
        s.notify_text(text, false);
    }
}

/// Extrudes a layer just added as its reader suggests (a city model's buildings and bridges): by
/// its height field, on its base field, each only when it is numeric. A layer that isn't of
/// polygons, or has no numeric height field, stays flat; the height where the field holds no number
/// is 0, so an object with none stays flat too.
fn stand(l: &mut rustgis_map::Layer, x: &rustgis_data::SuggestedExtrusion) {
    if l.dataset.geometry_type != GeometryType::Polygon {
        return;
    }
    let numeric = |n: &str| super::effects::numeric_field(&l.dataset, n).ok();
    let Some(field) = numeric(&x.height_field) else { return };
    let base_field = numeric(&x.base_field);
    l.extrusion = Some(rustgis_map::effects::Extrusion { field: Some(field), base_field, ..Default::default() });
}

fn add_sample(s: &mut Session, p: &Value) -> CmdResult {
    use crate::sample::*;
    let name = s_req(p, "name")?.to_ascii_lowercase();
    let (text, title) = match name.as_str() {
        "countries" => (countries(), "Countries"),
        "cities" => (CITIES, "Cities"),
        "rivers" => (RIVERS, "Rivers"),
        "lakes" => (LAKES, "Lakes"),
        _ => return Err(format!("no sample '{name}'")),
    };
    let (ds, _) = rustgis_data::io::read_geojson(text, title).map_err(|e| e.to_string())?;
    let id = add_dataset(s, ds);
    Ok(json!({"layer": id}))
}

/// Gives `old` its new name `new` in a legend's list of layer names, each once, should the new
/// name have been listed already.
fn rename_listed(names: &mut Vec<String>, old: &str, new: &str) {
    names.iter_mut().filter(|x| x.eq_ignore_ascii_case(old)).for_each(|x| *x = new.to_string());
    let mut seen = std::collections::HashSet::new();
    names.retain(|x| seen.insert(x.to_ascii_lowercase()));
}

/// Lists `new` right after `old` in a legend's list of layer names when `old` is there and `new`
/// is not (#4142), unless the list is already at `MAX_LEGEND_EXCLUDED`. Returns whether insertion
/// was skipped for the limit.
fn copy_listed(names: &mut Vec<String>, old: &str, new: &str) -> bool {
    if let Some(i) = names.iter().position(|x| x.eq_ignore_ascii_case(old))
        && !names.iter().any(|x| x.eq_ignore_ascii_case(new))
    {
        if names.len() >= rustgis_map::layout::MAX_LEGEND_EXCLUDED {
            return true;
        }
        names.insert(i + 1, new.to_string());
    }
    false
}

/// What [`headings_follow_layer`] did to one legend's headings.
#[derive(Default)]
struct HeadingsFollowed {
    /// The renamed layer's places under headings were not carried to its new name: another layer
    /// bears it, or a heading names it already.
    dropped: bool,
    /// Copying them would pass [`rustgis_map::layout::MAX_LEGEND_LABELS`] names.
    capped: bool,
    /// Headings left naming nothing, taken off.
    emptied: usize,
}

/// What a legend's headings (#5196) name of layer `old` follows it as its class labels do
/// ([`follow_name`]): moved to the new name, or copied beside `old` while another layer bears it
/// (`copy`), unless the new name is taken — another layer bears it (`shared`) or a heading names
/// it already — when they are dropped (left on `old` when copying), or copying would pass
/// [`rustgis_map::layout::MAX_LEGEND_LABELS`] names; or (`new` is `None`) dropped with the layer.
/// Every spelling of `old` among a heading's class keys goes, its classes together. A heading left
/// naming nothing is taken off.
fn headings_follow_layer(
    list: &mut Vec<rustgis_map::layout::LegendHeading>,
    old: &str,
    new: Option<&str>,
    (copy, shared): (bool, bool),
) -> HeadingsFollowed {
    use rustgis_map::layout::{LegendHeading, MAX_LEGEND_LABELS};
    let names = |h: &LegendHeading, n: &str| {
        h.layers.iter().any(|x| x.eq_ignore_ascii_case(n)) || h.classes.keys().any(|k| k.eq_ignore_ascii_case(n))
    };
    let mut out = HeadingsFollowed::default();
    if !list.iter().any(|h| names(h, old)) {
        return out;
    }
    // A heading's classes of `old`, under every spelling of the name, each once.
    let classes_of = |h: &LegendHeading| {
        let mut all: Vec<String> = Vec::new();
        for c in h.classes.iter().filter(|(k, _)| k.eq_ignore_ascii_case(old)).flat_map(|(_, c)| c) {
            if !all.contains(c) {
                all.push(c.clone());
            }
        }
        all
    };
    let before = list.len();
    let drop_old = |h: &mut LegendHeading| {
        h.layers.retain(|x| !x.eq_ignore_ascii_case(old));
        h.classes.retain(|k, _| !k.eq_ignore_ascii_case(old));
    };
    match new {
        Some(n) if shared || list.iter().any(|h| names(h, n)) => {
            out.dropped = true;
            if !copy {
                list.iter_mut().for_each(drop_old);
            }
        }
        Some(n) if copy => {
            let named: usize = list.iter().map(LegendHeading::names).sum();
            let adds: usize =
                list.iter().map(|h| usize::from(h.layers.iter().any(|x| x.eq_ignore_ascii_case(old))) + classes_of(h).len()).sum();
            if named + adds > MAX_LEGEND_LABELS {
                out.capped = true;
            } else {
                for h in list.iter_mut() {
                    out.capped |= copy_listed(&mut h.layers, old, n);
                    let classes = classes_of(h);
                    if !classes.is_empty() {
                        h.classes.insert(n.to_string(), classes);
                    }
                }
            }
        }
        Some(n) => {
            for h in list.iter_mut() {
                rename_listed(&mut h.layers, old, n);
                let classes = classes_of(h);
                h.classes.retain(|k, _| !k.eq_ignore_ascii_case(old));
                if !classes.is_empty() {
                    h.classes.insert(n.to_string(), classes);
                }
            }
        }
        None => list.iter_mut().for_each(drop_old),
    }
    list.retain(|h| h.names() > 0);
    out.emptied = before - list.len();
    out
}

/// Legends that leave out, order or label layer `old` of the active map, in the frames that show it,
/// follow it: to its new name, or (`None`, the layer deleted) by dropping it, so a later layer of
/// that name isn't left out or labelled unasked. Called once the layer is renamed or gone: while
/// another layer still bears `old` (names may repeat), `old` keeps its settings and a rename copies
/// them to the new name (#4142), except column breaks (which open one column at the first row of a
/// name). Renamed onto the name of another layer a legend lists, the layer is listed with it rather
/// than taking that one out, and under that one's label rather than giving it its own, which is
/// said. A WMS or WMTS layer's name counts as a layer's: legends list those too.
pub(crate) fn legends_follow_layer(s: &mut Session, old: &str, new: Option<&str>) {
    if new.is_some_and(|n| n.eq_ignore_ascii_case(old)) {
        return;
    }
    let named = |s: &Session, n: &str| {
        let m = s.map();
        m.layers.iter().map(|l| &l.name).chain(m.tiles.iter().map(|t| &t.name)).filter(|x| x.eq_ignore_ascii_case(n)).count()
    };
    let copy = named(s, old) > 0;
    if copy && new.is_none() {
        return;
    }
    let shared = new.is_some_and(|n| named(s, n) > 1);
    let map = s.map().name.clone();
    let (mut unlabelled, mut unclassed, mut unhidden, mut unpatched) = (0usize, 0usize, 0usize, 0usize);
    let (mut labels_capped, mut listed_capped, mut class_labels_capped, mut hidden_classes_capped) = (0usize, 0usize, 0usize, 0usize);
    let (mut unheaded, mut headings_capped, mut headings_emptied) = (0usize, 0usize, 0usize);
    let mut patches_capped = 0usize;
    let (mut undetailed, mut details_capped) = (0usize, 0usize);
    for layout in &mut s.project.layouts {
        let frames: Vec<u32> = layout
            .elements
            .iter()
            .filter(|e| matches!(&e.kind, rustgis_map::layout::ElementKind::MapFrame { map: m, .. } if m.eq_ignore_ascii_case(&map)))
            .map(|e| e.id)
            .collect();
        for e in &mut layout.elements {
            if let rustgis_map::layout::ElementKind::Legend {
                frame,
                exclude,
                layer_order,
                column_breaks,
                labels,
                class_labels,
                hidden_classes,
                headings,
                class_details,
                patches,
                ..
            } = &mut e.kind
                && frames.contains(frame)
            {
                // What its headings name (#5196) goes the same way as its order: copied beside the old
                // name, renamed with it, or dropped with the layer.
                let followed = headings_follow_layer(&mut headings.list, old, new, (copy, shared));
                unheaded += usize::from(followed.dropped);
                headings_capped += usize::from(followed.capped);
                headings_emptied += followed.emptied;
                // Its label (#1654), moved off the old name — or copied when another layer still
                // bears it (#4142) — onto the new one unless another layer bears that name, whose
                // label (or none) the renamed layer then shares, or copying would push the legend
                // past its layer-label limit.
                let label = if copy {
                    labels.iter().filter(|(n, _)| n.eq_ignore_ascii_case(old)).map(|(_, l)| l.clone()).next_back()
                } else {
                    let keys: Vec<String> = labels.keys().filter(|n| n.eq_ignore_ascii_case(old)).cloned().collect();
                    keys.iter().filter_map(|k| labels.remove(k)).last()
                };
                match (new, label, shared) {
                    (Some(n), Some(l), false) => {
                        if copy && labels.keys().filter(|x| !x.eq_ignore_ascii_case(n)).count() >= rustgis_map::layout::MAX_LEGEND_LABELS {
                            labels_capped += 1;
                        } else {
                            labels.retain(|x, _| !x.eq_ignore_ascii_case(n));
                            labels.insert(n.to_string(), l);
                        }
                    }
                    (Some(_), Some(_), true) => unlabelled += 1,
                    _ => {}
                }
                // Its classes' labels (#3187) and the classes it leaves out (#3735) go the same way
                // (copied, not moved, while another layer still bears the old name: #4142), unless
                // copying would push the legend past its class-entry limit.
                match follow_name(
                    &mut class_labels.by_layer,
                    old,
                    new,
                    shared,
                    copy,
                    std::collections::BTreeMap::len,
                    rustgis_map::layout::MAX_LEGEND_LABELS,
                ) {
                    FollowClass::Kept => {}
                    FollowClass::Shared => unclassed += 1,
                    FollowClass::AtLimit => class_labels_capped += 1,
                }
                match follow_name(
                    &mut hidden_classes.by_layer,
                    old,
                    new,
                    shared,
                    copy,
                    std::collections::BTreeSet::len,
                    rustgis_map::layout::MAX_LEGEND_LABELS,
                ) {
                    FollowClass::Kept => {}
                    FollowClass::Shared => unhidden += 1,
                    FollowClass::AtLimit => hidden_classes_capped += 1,
                }
                // Its classes' details (#5196), the same way.
                match follow_name(
                    &mut class_details.by_layer,
                    old,
                    new,
                    shared,
                    copy,
                    std::collections::BTreeMap::len,
                    rustgis_map::layout::MAX_LEGEND_LABELS,
                ) {
                    FollowClass::Kept => {}
                    FollowClass::Shared => undetailed += 1,
                    FollowClass::AtLimit => details_capped += 1,
                }
                // Its own patches (#3735), the same way.
                match follow_name(
                    &mut patches.by_layer,
                    old,
                    new,
                    shared,
                    copy,
                    rustgis_map::layout::LayerPatches::count,
                    rustgis_map::layout::MAX_LEGEND_LABELS,
                ) {
                    FollowClass::Kept => {}
                    FollowClass::Shared => unpatched += 1,
                    FollowClass::AtLimit => patches_capped += 1,
                }
                let mut listed_capped_here = false;
                match new {
                    // Another layer the legend lists bears the new name: carrying the exclusion
                    // over would take that one out too, so the renamed layer is listed with it.
                    Some(_) if copy && shared => {}
                    Some(n) if shared && !exclude.iter().any(|x| x.eq_ignore_ascii_case(n)) => {
                        exclude.retain(|x| !x.eq_ignore_ascii_case(old));
                    }
                    Some(n) if copy => listed_capped_here |= copy_listed(exclude, old, n),
                    Some(n) => rename_listed(exclude, old, n),
                    None => exclude.retain(|x| !x.eq_ignore_ascii_case(old)),
                }
                // Its place in the legend's order (#3279) goes with it — next to the old name when
                // copied to a new name (#4142), not when another layer already bears the new name
                // (inserting that name would move the existing layer ahead of unlisted ones). Onto
                // a name already there on a move, the list keeps one entry, where the first of the
                // two was.
                match new {
                    Some(_) if copy && shared => {}
                    Some(n) if copy => listed_capped_here |= copy_listed(layer_order, old, n),
                    Some(n) => rename_listed(layer_order, old, n),
                    None => layer_order.retain(|x| !x.eq_ignore_ascii_case(old)),
                }
                if listed_capped_here {
                    listed_capped += 1;
                }
                // The column it starts (#3445) moves with a sole layer, not on a copy: a name opens
                // only one column at its first row, so copying the break would split the column
                // (#4142).
                if !copy {
                    match new {
                        Some(n) => rename_listed(column_breaks, old, n),
                        None => column_breaks.retain(|x| !x.eq_ignore_ascii_case(old)),
                    }
                }
            }
        }
    }
    if let Some(n) = new.filter(|_| undetailed > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its class details in {count} legend(s): another layer is called '{new}', and a legend gives class details by layer name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", undetailed.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| details_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its class details in {count} legend(s): the legend would pass its limit of {limit} classes with details",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", details_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    if let Some(n) = new.filter(|_| unpatched > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its patches in {count} legend(s): another layer is called '{new}', and a legend gives patches by layer name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", unpatched.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| patches_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its patches in {count} legend(s): the legend would pass its limit of {limit} patches",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", patches_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    if let Some(n) = new.filter(|_| unhidden > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its hidden classes in {count} legend(s): another layer is called '{new}', and a legend leaves classes out by layer name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", unhidden.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| hidden_classes_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its hidden classes in {count} legend(s): the legend would pass its limit of {limit} hidden classes",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", hidden_classes_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    if let Some(n) = new.filter(|_| unclassed > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its class labels in {count} legend(s): another layer is called '{new}', and a legend labels layers by name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", unclassed.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| class_labels_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its class labels in {count} legend(s): the legend would pass its limit of {limit} class labels",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", class_labels_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    // The text given for the layer goes while the layer stays: said. (A removed layer's goes
    // with its row.)
    if let Some(n) = new.filter(|_| unlabelled > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its label in {count} legend(s): another layer is called '{new}', and a legend labels layers by name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", unlabelled.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| labels_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its label in {count} legend(s): the legend would pass its limit of {limit} layer labels",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", labels_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    if let Some(n) = new.filter(|_| listed_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its exclusion or place in the order in {count} legend(s): the legend would pass its limit of {limit} listed layers",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", listed_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_EXCLUDED.to_string().into()),
                ],
            ),
        );
    }
    if let Some(n) = new.filter(|_| unheaded > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', lost its place under its heading in {count} legend(s): another layer is called '{new}' or a heading names it already, and a legend's headings name layers by name",
                [("old", old.to_string().into()), ("new", n.to_string().into()), ("count", unheaded.to_string().into())],
            ),
        );
    }
    if let Some(n) = new.filter(|_| headings_capped > 0) {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedLegendSetting,
            crate::notice_text::NoticeText::format(
                "'{old}', renamed '{new}', did not get its place under a heading in {count} legend(s): the legend's headings would pass their limit of {limit} layers and classes",
                [
                    ("old", old.to_string().into()),
                    ("new", n.to_string().into()),
                    ("count", headings_capped.to_string().into()),
                    ("limit", rustgis_map::layout::MAX_LEGEND_LABELS.to_string().into()),
                ],
            ),
        );
    }
    // A heading the rename or removal left naming nothing is taken off: said.
    if headings_emptied > 0 {
        let (text, mut values) = match new {
            Some(n) => (
                "'{old}', renamed '{new}', left {count} legend heading(s) naming nothing, so they were taken off",
                vec![("new", n.to_string().into())],
            ),
            None => ("'{old}', removed, left {count} legend heading(s) naming nothing, so they were taken off", Vec::new()),
        };
        values.extend([("old", old.to_string().into()), ("count", headings_emptied.to_string().into())]);
        s.notify_loss(rustgis_data::loss::LossCode::DroppedLegendSetting, crate::notice_text::NoticeText::format(text, values));
    }
}

/// What happened to a layer's per-class legend entry on rename or removal.
enum FollowClass {
    /// Moved, copied, removed, or absent.
    Kept,
    /// Not carried onto the new name because another layer bears it.
    Shared,
    /// Not copied onto the new name because the legend would pass its class limit.
    AtLimit,
}

/// The entry of `by_layer` for the layer `old` (any case), taken off it; onto `new` unless another
/// layer bears that name (`shared`). When another layer still bears `old` (`copy`, #4142) the entry
/// is copied instead, leaving that layer's, unless copying it would push the legend's combined
/// entries (measured by `len`) past `limit`.
fn follow_name<V: Clone>(
    by_layer: &mut std::collections::BTreeMap<String, V>,
    old: &str,
    new: Option<&str>,
    shared: bool,
    copy: bool,
    len: impl Fn(&V) -> usize,
    limit: usize,
) -> FollowClass {
    let entry = if copy {
        by_layer.iter().filter(|(n, _)| n.eq_ignore_ascii_case(old)).map(|(_, v)| v.clone()).next_back()
    } else {
        let keys: Vec<String> = by_layer.keys().filter(|n| n.eq_ignore_ascii_case(old)).cloned().collect();
        keys.iter().filter_map(|k| by_layer.remove(k)).last()
    };
    match (new, entry, shared) {
        (Some(n), Some(v), false) => {
            if copy {
                let kept: usize = by_layer.iter().filter(|(x, _)| !x.eq_ignore_ascii_case(n)).map(|(_, c)| len(c)).sum();
                if kept.saturating_add(len(&v)) > limit {
                    return FollowClass::AtLimit;
                }
            }
            by_layer.retain(|x, _| !x.eq_ignore_ascii_case(n));
            by_layer.insert(n.to_string(), v);
            FollowClass::Kept
        }
        (Some(_), Some(_), true) => FollowClass::Shared,
        _ => FollowClass::Kept,
    }
}

/// What a layer rename does to a text's layer statistics (#2853).
enum Renamed {
    /// No statistic names the layer.
    Same,
    /// The text with the new name written in.
    To(String),
    /// The new name would take the text past `limit` characters, which the file would cut.
    TooLong,
    /// The new name holds a brace, which ends a token early.
    Braces,
}

/// `text` with the layer a rename moves (`replace` says the name that takes the old one's place)
/// written into its statistic tokens, held to `limit` characters.
fn renamed_statistics(text: &str, limit: usize, braces: bool, replace: &mut impl FnMut(&mut String)) -> Renamed {
    let renamed = rustgis_map::layout::rename_stat_layers(text, |layer| {
        let mut name = layer.to_string();
        replace(&mut name);
        (name != layer).then_some(name)
    });
    match renamed {
        None => Renamed::Same,
        Some(_) if braces => Renamed::Braces,
        Some(renamed) if renamed.chars().count() <= limit => Renamed::To(renamed),
        Some(_) => Renamed::TooLong,
    }
}

/// The ids of `layout`'s map frames showing the map `map`.
fn frames_showing(layout: &rustgis_map::layout::Layout, map: &str) -> Vec<u32> {
    layout
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            rustgis_map::layout::ElementKind::MapFrame { map: m, .. } if m.eq_ignore_ascii_case(map) => Some(e.id),
            _ => None,
        })
        .collect()
}

/// Carries typed references to a renamed layer along with it. Map-local references and layout
/// frames stay in their map. A name still present there keeps its references, as legends do;
/// project-wide references without a map stay unchanged when another map still has that name.
/// Saved graph inputs keep their spelling if the old name remains, the new name
/// is duplicated, another map has either name, or either can select a table by
/// name or ID. Script text, tool parameters and command history are not rewritten.
fn references_follow_layer(s: &mut Session, old: &str, new: &str) {
    use rustgis_map::design::{Elevation, TopologyRule};
    use rustgis_map::layout::ElementKind;

    let case_only = old.eq_ignore_ascii_case(new);
    let old_present = !case_only && s.map().layers.iter().any(|l| l.name.eq_ignore_ascii_case(old));
    let mut old_left = 0usize;
    let collision = !case_only && s.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(new)).count() > 1;
    let mut collision_left = 0usize;
    let mut destination_refs = 0usize;
    let mut replace = |name: &mut String| {
        if name.eq_ignore_ascii_case(old) {
            if old_present {
                old_left += 1;
            } else if collision {
                collision_left += 1;
            } else {
                *name = new.to_string();
            }
        } else if collision && name.eq_ignore_ascii_case(new) {
            destination_refs += 1;
        }
    };
    for layer in &mut s.map_mut().layers {
        if let Some(mask) = &mut layer.mask {
            replace(mask);
        }
        if let Some(values) = &mut layer.raster_mask {
            replace(&mut values.raster);
        }
        if let Some(mask) = layer.tone.as_mut().and_then(|t| t.mask.as_mut()) {
            replace(&mut mask.layer);
        }
    }
    // A tile layer's mask too (#2530), and its tone's (#5200).
    for tile in &mut s.map_mut().tiles {
        if let Some(mask) = &mut tile.mask {
            replace(mask);
        }
        if let Some(mask) = tile.tone.as_mut().and_then(|t| t.mask.as_mut()) {
            replace(&mut mask.layer);
        }
    }
    // The terrain's water layer (#1915), kept by name as a mask is.
    if let Some(water) = s.map_mut().view.terrain.as_mut().and_then(|t| t.water.as_mut()) {
        replace(&mut water.layer);
    }
    // And its block's walls layer (#1914).
    if let Some(walls) = s.map_mut().view.terrain.as_mut().and_then(|t| t.block.as_mut()).and_then(|b| b.walls_layer.as_mut()) {
        replace(walls);
    }
    // And the layer of its walls' top band (#2607).
    if let Some(top) = s.map_mut().view.terrain.as_mut().and_then(|t| t.block.as_mut()).and_then(|b| b.walls_top.as_mut()) {
        replace(&mut top.layer);
    }
    // And the raster its water's bed is read from (#2434).
    if let Some(bed) =
        s.map_mut().view.terrain.as_mut().and_then(|t| t.block.as_mut()).and_then(|b| b.water.as_mut()).and_then(|w| w.bed.as_mut())
    {
        replace(bed);
    }
    // And the polygons it is cut to (#2318).
    if let Some(rustgis_map::view::BlockShape::Polygon { layer, .. }) =
        s.map_mut().view.terrain.as_mut().and_then(|t| t.block.as_mut()).map(|b| &mut b.shape)
    {
        replace(layer);
    }
    // And the lines point labels are turned square to (#2263), and labels curved along (#2262).
    for layer in &mut s.map_mut().layers {
        for class in std::iter::once(&mut layer.labels.default).chain(layer.labels.classes.iter_mut()) {
            if let Some(to) = &mut class.square_to {
                replace(&mut to.layer);
            }
            if let Some(guide) = &mut class.guide {
                replace(&mut guide.layer);
            }
        }
    }
    // Elevation and Map Series selectors compare spellings exactly, even though lookup does not.
    if case_only {
        if s.map().layers.iter().filter(|l| l.name.eq_ignore_ascii_case(old)).count() == 1 {
            if let Elevation::Surface(layer) = &mut s.map_mut().editing.settings.elevation {
                replace(layer);
            }
            let map_name = s.map().name.clone();
            for layout in &mut s.project.layouts {
                if let Some(series) = &mut layout.series
                    && layout.elements.iter().any(|e| {
                        e.id == series.frame && matches!(&e.kind, ElementKind::MapFrame { map, .. } if map.eq_ignore_ascii_case(&map_name))
                    })
                {
                    replace(&mut series.layer);
                }
            }
        }
        return;
    }
    let map_name = s.map().name.clone();
    let editing = &mut s.map_mut().editing;
    for relation in &mut editing.relationships {
        replace(&mut relation.origin);
        replace(&mut relation.destination);
    }
    for rule in &mut editing.topology {
        match rule {
            TopologyRule::MustNotOverlap { layer }
            | TopologyRule::MustNotHaveGaps { layer }
            | TopologyRule::MustNotSelfIntersect { layer }
            | TopologyRule::MustNotHaveDangles { layer } => replace(layer),
            TopologyRule::MustBeCoveredBy { layer, by } => {
                replace(layer);
                replace(by);
            }
        }
    }
    if let Elevation::Surface(layer) = &mut editing.settings.elevation {
        replace(layer);
    }
    let mut texts_too_long = 0usize;
    let mut texts_with_braces = 0usize;
    // A name with a brace can't be written into a token: the texts keep the old one.
    let braces = new.contains(['{', '}']);
    for layout in &mut s.project.layouts {
        let frames = frames_showing(layout, &map_name);
        // A text's layer statistics (#2853) read the map of the layout's first frame.
        let texts_read_this_map = layout.first_frame().is_some_and(|f| frames.contains(&f));
        for element in &mut layout.elements {
            match &mut element.kind {
                ElementKind::Table { frame, layer, .. } | ElementKind::Chart { frame, layer, .. } if frames.contains(frame) => {
                    replace(layer)
                }
                ElementKind::Colorbar { frame, layer: Some(layer), .. } if frames.contains(frame) => replace(layer),
                ElementKind::Profile(p) if frames.contains(&p.frame) => replace(&mut p.layer),
                ElementKind::Bivariate(key) if frames.contains(&key.frame) => replace(&mut key.layer),
                // A frame of this map shaped by its layer (#3457).
                ElementKind::MapFrame { shape: rustgis_map::layout::FrameShape::Layer { layer, .. }, .. }
                    if frames.contains(&element.id) =>
                {
                    replace(layer)
                }
                ElementKind::Text { text, .. } if texts_read_this_map => {
                    match renamed_statistics(text, rustgis_map::layout::MAX_TEXT_CHARS, braces, &mut replace) {
                        Renamed::To(renamed) => *text = renamed,
                        Renamed::TooLong => texts_too_long += 1,
                        Renamed::Braces => texts_with_braces += 1,
                        Renamed::Same => {}
                    }
                }
                _ => {}
            }
        }
        if let Some(series) = &mut layout.series
            && frames.contains(&series.frame)
        {
            replace(&mut series.layer);
        }
    }
    // A presentation's map page draws its title over its own map, where a layer statistic is filled
    // in (#2853).
    let mut titles_too_long = 0usize;
    let mut titles_with_braces = 0usize;
    for page in s.project.presentations.iter_mut().flat_map(|p| &mut p.pages) {
        if matches!(&page.kind, rustgis_map::presentation::PageKind::Map { map, .. } if map.eq_ignore_ascii_case(&map_name)) {
            match renamed_statistics(&page.title, rustgis_map::presentation::MAX_TITLE, braces, &mut replace) {
                Renamed::To(renamed) => page.title = renamed,
                Renamed::TooLong => titles_too_long += 1,
                Renamed::Braces => titles_with_braces += 1,
                Renamed::Same => {}
            }
        }
    }
    // These items do not record a map; changing an ambiguous name would redirect references
    // used with another map. Keep those spellings until the user chooses their intended layer.
    let shared = s.project.maps.iter().enumerate().any(|(i, map)| {
        i != s.project.active_map
            && map.layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(old) || layer.name.eq_ignore_ascii_case(new))
    });
    let mut left = 0usize;
    let shared_new = s
        .project
        .maps
        .iter()
        .enumerate()
        .any(|(i, map)| i != s.project.active_map && map.layers.iter().any(|layer| layer.name.eq_ignore_ascii_case(new)));
    let mut project_destination_refs = 0usize;
    let mut project_reference = |name: &mut String| {
        if shared_new && name.eq_ignore_ascii_case(new) {
            project_destination_refs += 1;
        } else if shared && name.eq_ignore_ascii_case(old) {
            left += 1;
        } else {
            replace(name);
        }
    };
    for report in &mut s.project.reports {
        project_reference(&mut report.layer);
    }
    let mut saved_inputs = 0;
    // Inputs store only a name. Even on one map a layer can temporarily hide a table.
    let table_conflicts: Vec<_> = crate::model::table_conflicts_on_rename(&s.project, old, new, collision).collect();
    let mut unchecked = 0usize;
    let mut table_inputs = 0usize;
    for model in &mut s.project.models {
        saved_inputs += crate::model::follow_layer_rename(model, old, &mut unchecked, &mut |name| {
            if table_conflicts.iter().any(|n| name.eq_ignore_ascii_case(n)) {
                table_inputs += 1;
            } else {
                project_reference(name);
            }
        });
    }
    for workspace in &mut s.project.workspaces {
        for image in &mut workspace.images {
            project_reference(image);
        }
    }
    // A rename can both hide a table here and duplicate a name on another
    // map. Raster-only ports cannot read tables but still see the duplicate.
    let hides_table = table_conflicts.contains(&new);
    if collision || shared_new || hides_table {
        for model in &s.project.models {
            if collision || shared_new {
                project_destination_refs += crate::model::count_parameter_inputs(model, |name, kind| {
                    name.eq_ignore_ascii_case(new) && (!hides_table || kind == crate::model::PortKind::Raster)
                });
            }
            if hides_table {
                table_inputs += crate::model::count_parameter_inputs(model, |name, kind| {
                    name.eq_ignore_ascii_case(new) && kind != crate::model::PortKind::Raster
                });
            }
        }
    }
    if table_inputs > 0 {
        s.notify_text(
            NoticeText::format(
                "Check {count} saved model input(s) after renaming '{old}' to '{new}'. A name may select a standalone table.",
                [("count", table_inputs.to_string().into()), ("old", old.to_string().into()), ("new", new.to_string().into())],
            ),
            false,
        );
    }
    if unchecked > 0 {
        let key = if unchecked == 1 {
            "{count} saved tool parameter may refer to '{old}'. The tool is unavailable."
        } else {
            "{count} saved tool parameters may refer to '{old}'. Their tools are unavailable."
        };
        s.notify_text(NoticeText::format(key, [("count", unchecked.to_string().into()), ("old", old.to_string().into())]), false);
    }
    if saved_inputs > 0 {
        let key = if saved_inputs == 1 {
            "{count} layer input in saved tool parameters still names '{old}'. Check before running."
        } else {
            "{count} layer inputs in saved tool parameters still name '{old}'. Check before running."
        };
        s.notify_text(NoticeText::format(key, [("count", saved_inputs.to_string().into()), ("old", old.to_string().into())]), false);
    }
    for (count, what) in [(texts_with_braces, "layout text(s)"), (titles_with_braces, "presentation title(s)")] {
        if count > 0 {
            s.notify_text(crate::notice_text::NoticeText::format(
                "{count} {what} keep the old layer name '{old}' in their statistics: the new name has a brace, which a token can't hold",
                [("count", count.to_string().into()), ("what", what.to_string().into()), ("old", old.to_string().into())],
            ), false);
        }
    }
    if titles_too_long > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} presentation title(s) keep the old layer name '{old}' in their statistics: the new name would take them past the {limit} characters a title holds",
            [
                ("count", titles_too_long.to_string().into()),
                ("old", old.to_string().into()),
                ("limit", rustgis_map::presentation::MAX_TITLE.to_string().into()),
            ],
        ), false);
    }
    if texts_too_long > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} layout text(s) keep the old layer name '{old}' in their statistics: the new name would take them past the {limit} characters a text holds",
            [
                ("count", texts_too_long.to_string().into()),
                ("old", old.to_string().into()),
                ("limit", rustgis_map::layout::MAX_TEXT_CHARS.to_string().into()),
            ],
        ), false);
    }
    if left > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} project reference(s) still name '{old}': another map has a layer of the old or new name; choose the intended layer in those items",
            [("count", left.to_string().into()), ("old", old.to_string().into())],
        ), false);
    }
    if old_left > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} layer reference(s) still name '{old}': another layer in this map has that name; choose the intended layer in those items",
            [("count", old_left.to_string().into()), ("old", old.to_string().into())],
        ), false);
    }
    if collision_left > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} layer reference(s) still name '{old}': two layers are now called '{new}'; give the layer a unique name and choose it in those items",
            [("count", collision_left.to_string().into()), ("old", old.to_string().into()), ("new", new.to_string().into())],
        ), false);
    }
    let destination_refs = destination_refs + project_destination_refs;
    if destination_refs > 0 {
        s.notify_text(crate::notice_text::NoticeText::format(
            "{count} layer or project reference(s) already name '{new}': the rename created duplicate layer names and may change which layer they use; give the renamed layer a unique name",
            [("count", destination_refs.to_string().into()), ("new", new.to_string().into())],
        ), false);
    }
}

/// Removes the layers `ids` from the active map, and legends that left them out forget them, as
/// `layer.remove` does. Paths that delete several layers at once go through here.
pub(crate) fn drop_layers(s: &mut Session, ids: &[u32]) {
    drop_layers_before_rename(s, ids, None);
}

/// Only the settings notice looks ahead to a batch output's final name. Mask
/// cleanup must run before the rename, so it cannot bind to the new geometry.
pub(super) fn drop_layers_before_rename(s: &mut Session, ids: &[u32], rename: Option<(u32, &str)>) {
    let settings = settings_before_removal(s, ids, rename);
    let m = s.map_mut();
    let names: Vec<String> = m.layers.iter().filter(|l| ids.contains(&l.id)).map(|l| l.name.clone()).collect();
    let removed_masks = masks_before_removal(m, ids);
    let outgoing_rasters: Vec<rustgis_map::RasterLayer> =
        m.layers.iter_mut().filter(|l| ids.contains(&l.id)).filter_map(|l| l.raster.take()).collect();
    // The tile layers drawn over them and any empty-group outline anchors keep their place.
    m.remove_layers(ids);
    for old in outgoing_rasters {
        s.settle_replaced_raster(old, "removed before it landed");
    }
    follow_removal(s, &names, &removed_masks, settings);
}

/// What follows the removal of the layers called `names` from the active map.
fn follow_removal(s: &mut Session, names: &[String], removed_masks: &RemovedMasks, settings: Option<NoticeText>) {
    terrain_follows_removal(s, names);
    square_labels_follow_removal(s, names);
    layouts_follow_removal(s, names);
    pages_follow_removal(s, names);
    if let Some(notice) = settings {
        s.notify_text(notice, false);
    }
    masks_follow_removal(s, names, removed_masks);
    // A legend that left it out forgets it.
    for n in names {
        legends_follow_layer(s, n, None);
    }
}

/// Run before removing layers so the first match before and after removal can be compared.
/// Count each setting once even if both ends of a relationship or a rule were removed.
/// A report can still find the name on another map, so the notice describes retained names only.
fn settings_before_removal(s: &Session, ids: &[u32], rename: Option<(u32, &str)>) -> Option<NoticeText> {
    use rustgis_map::design::{Elevation, TopologyRule};
    use std::collections::{BTreeSet, HashMap, HashSet};

    // Batch cleanup runs per file. Skip the layer index when nothing can refer to it.
    let editing = &s.map().editing;
    if editing.relationships.is_empty()
        && editing.topology.is_empty()
        && !matches!(editing.settings.elevation, Elevation::Surface(_))
        && s.project.reports.is_empty()
        && s.project.models.is_empty()
        && s.project.workspaces.is_empty()
    {
        return None;
    }
    let removed: HashSet<_> = ids.iter().copied().collect();
    // Both the elevation surface and workspace images take the first match and need
    // it to be a raster. A vector taking its place cannot supply the pixels.
    let mut sources = HashMap::new();
    for l in &s.map().layers {
        let (_, next) = sources.entry(l.name.to_ascii_lowercase()).or_insert((l, None));
        if next.is_none() && !removed.contains(&l.id) {
            *next = Some(l);
        }
    }
    if let Some((id, name)) = rename
        && let Some((_, next)) = sources.get_mut(&name.to_ascii_lowercase())
        && next.is_none()
    {
        *next = s.map().layer(id);
    }
    let mut named = BTreeSet::new();
    let mut affects = |name: &str, raster: bool| {
        let key = name.to_ascii_lowercase();
        if let Some(&(l, next)) = sources.get(&key)
            && (!raster || l.is_raster())
            && next.is_none_or(|layer| raster && !layer.is_raster())
        {
            named.insert(l.name.as_str());
            true
        } else {
            false
        }
    };
    // Visit both names even when the first matched, to include both in the notice.
    let relations = editing.relationships.iter().filter(|r| affects(&r.origin, false) | affects(&r.destination, false)).count();
    let rules = editing
        .topology
        .iter()
        .filter(|rule| {
            let layer = affects(rule.layer(), false);
            if let TopologyRule::MustBeCoveredBy { by, .. } = rule {
                return affects(by, false) || layer;
            }
            layer
        })
        .count();
    let surface = matches!(&editing.settings.elevation, Elevation::Surface(n) if affects(n, true));
    let reports = s.project.reports.iter().filter(|r| affects(&r.layer, false)).count();
    let inputs: usize = s.project.models.iter().map(|model| crate::model::count_layer_inputs(model, |name| affects(name, false))).sum();
    let images = s.project.workspaces.iter().flat_map(|w| &w.images).filter(|name| affects(name, true)).count();
    if named.is_empty() {
        return None;
    }
    let counts = [
        (relations, "{count} relationship", "{count} relationships"),
        (rules, "{count} topology rule", "{count} topology rules"),
        (usize::from(surface), "{count} elevation surface", "{count} elevation surfaces"),
        (reports, "{count} report", "{count} reports"),
        (inputs, "{count} model input", "{count} model inputs"),
        (images, "{count} workspace image", "{count} workspace images"),
    ];
    let settings = NoticeText::list(
        counts
            .into_iter()
            .filter(|(n, _, _)| *n > 0)
            .map(|(n, one, many)| NoticeText::format(if n == 1 { one } else { many }, [("count", n.to_string().into())])),
    );
    let layers = NoticeText::list_capped(named.into_iter().map(|n| format!("'{n}'").into()).collect());
    Some(NoticeText::format(
        "These settings still refer to removed layers ({layers}) — {settings}.",
        [("layers", layers), ("settings", settings)],
    ))
}

/// Surviving layers whose resolved polygon or raster mask source is in the removed set.
#[derive(Default)]
struct RemovedMasks {
    polygon_targets: std::collections::HashSet<u32>,
    raster_targets: std::collections::HashSet<u32>,
}

/// Indexes, by lowercase name, the first polygon layer id and the first two raster layer ids in
/// `map`, matching the renderer's polygon-mask and value-mask lookup order in one pass.
fn mask_source_index(
    map: &rustgis_map::Map,
) -> (std::collections::HashMap<String, u32>, std::collections::HashMap<String, (u32, Option<u32>)>) {
    let mut first_polygon: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut first_rasters: std::collections::HashMap<String, (u32, Option<u32>)> = std::collections::HashMap::new();
    for layer in &map.layers {
        if layer.geometry_type() == GeometryType::Polygon {
            first_polygon.entry(layer.name.to_ascii_lowercase()).or_insert(layer.id);
        }
        if layer.is_raster() {
            first_rasters
                .entry(layer.name.to_ascii_lowercase())
                .and_modify(|(_, second)| {
                    if second.is_none() {
                        *second = Some(layer.id);
                    }
                })
                .or_insert((layer.id, None));
        }
    }
    (first_polygon, first_rasters)
}

/// Finds surviving layers whose active polygon or raster mask source is among `ids`, before those
/// layers are removed.
fn masks_before_removal(map: &rustgis_map::Map, ids: &[u32]) -> RemovedMasks {
    let removed: std::collections::HashSet<u32> = ids.iter().copied().collect();
    let has_masked = map.layers.iter().any(|layer| !removed.contains(&layer.id) && (layer.mask.is_some() || layer.raster_mask.is_some()));
    if !has_masked {
        return RemovedMasks::default();
    }
    let (first_polygon, first_rasters) = mask_source_index(map);
    let mut polygon_targets = std::collections::HashSet::new();
    let mut raster_targets = std::collections::HashSet::new();
    for layer in &map.layers {
        if removed.contains(&layer.id) {
            continue;
        }
        if let Some(mask_name) = layer.mask.as_deref()
            && let Some(&source_id) = first_polygon.get(&mask_name.to_ascii_lowercase())
            && source_id != layer.id
            && removed.contains(&source_id)
        {
            polygon_targets.insert(layer.id);
        }
        if let Some(value_mask) = layer.raster_mask.as_ref()
            && let Some(&(first_id, second_id)) = first_rasters.get(&value_mask.raster.to_ascii_lowercase())
        {
            let source_id = if first_id != layer.id { Some(first_id) } else { second_id };
            if source_id.is_some_and(|id| removed.contains(&id)) {
                raster_targets.insert(layer.id);
            }
        }
    }
    RemovedMasks { polygon_targets, raster_targets }
}

/// After layers called `names` are removed: clears polygon and raster masks on surviving map
/// layers and tile layers whose mask source was removed with no compatible layer left, and
/// publishes one `DroppedMask` notice covering all affected layers; Undo restores the removed
/// layers and masks together.
fn masks_follow_removal(s: &mut Session, names: &[String], removed_masks: &RemovedMasks) {
    let notices = [layers_follow_removal(s, names, removed_masks), tiles_follow_removal(s, names), tones_follow_removal(s, names)];
    let joined = |a, b| crate::notice_text::NoticeText::format("{layers}; {tiles}", [("layers", a), ("tiles", b)]);
    if let Some(notice) = notices.into_iter().flatten().reduce(joined) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedMask, notice);
    }
}

/// The notice that `count` items name the removed layers `named`, in the first of `keys` for one
/// name and the second for more. `None` when no item does.
fn removed_notice(keys: [&'static str; 2], count: usize, named: &[&str]) -> Option<crate::notice_text::NoticeText> {
    if count == 0 {
        return None;
    }
    let [one, more] = keys;
    let key = if named.len() == 1 { one } else { more };
    let names = named.iter().map(|n| format!("'{n}'")).collect::<Vec<_>>().join(", ");
    Some(crate::notice_text::NoticeText::format(key, [("count", count.to_string().into()), ("names", names.into())]))
}

/// After layers called `names` are removed: a feature or raster layer whose mask source was
/// removed, with no compatible layer of that name left, loses that mask, so it isn't masked unseen
/// by a layer of that name added later. Returns one notice text for all such layers.
fn layers_follow_removal(s: &mut Session, names: &[String], removed_masks: &RemovedMasks) -> Option<crate::notice_text::NoticeText> {
    if removed_masks.polygon_targets.is_empty() && removed_masks.raster_targets.is_empty() {
        return None;
    }
    let (first_polygon, first_rasters) = mask_source_index(s.map());
    let removed: Vec<&String> = names.iter().collect();
    let mut named: Vec<&str> = Vec::new();
    let mut affected = Vec::new();
    let mut still_masked = 0usize;
    for layer in &mut s.map_mut().layers {
        let polygon_gone = removed_masks.polygon_targets.contains(&layer.id)
            && layer.mask.as_deref().is_some_and(|mask_name| {
                let has_other = first_polygon.get(&mask_name.to_ascii_lowercase()).is_some_and(|&source_id| source_id != layer.id);
                !has_other && reads_removed(&[mask_name], &removed, &mut named)
            });
        let raster_gone = removed_masks.raster_targets.contains(&layer.id)
            && layer.raster_mask.as_ref().is_some_and(|value_mask| {
                let has_other = first_rasters
                    .get(&value_mask.raster.to_ascii_lowercase())
                    .is_some_and(|&(first_id, second_id)| first_id != layer.id || second_id.is_some());
                !has_other && reads_removed(&[&value_mask.raster], &removed, &mut named)
            });
        if polygon_gone {
            layer.mask = None;
        }
        if raster_gone {
            layer.raster_mask = None;
        }
        if polygon_gone || raster_gone {
            let has_remaining_mask = layer.mask.as_deref().is_some_and(|mask_name| {
                first_polygon.get(&mask_name.to_ascii_lowercase()).is_some_and(|&source_id| source_id != layer.id)
            }) || layer.raster_mask.as_ref().is_some_and(|value_mask| {
                first_rasters
                    .get(&value_mask.raster.to_ascii_lowercase())
                    .is_some_and(|&(first_id, second_id)| first_id != layer.id || second_id.is_some())
            });
            if has_remaining_mask {
                still_masked += 1;
            }
            affected.push(crate::notice_text::NoticeText::format("'{name}'", [("name", layer.name.clone().into())]));
        }
    }
    let count = affected.len();
    if count == 0 {
        return None;
    }
    let keys = if still_masked == 0 {
        [
            "{count} feature or raster layer(s) lost their mask when layer {names} was removed: {layers}; they draw whole",
            "{count} feature or raster layer(s) lost their mask when layers {names} were removed: {layers}; they draw whole",
        ]
    } else if still_masked == count {
        [
            "{count} feature or raster layer(s) lost a mask when layer {names} was removed: {layers}; their remaining mask still applies",
            "{count} feature or raster layer(s) lost a mask when layers {names} were removed: {layers}; their remaining mask still applies",
        ]
    } else {
        [
            "{count} feature or raster layer(s) lost a mask when layer {names} was removed: {layers}; layers with no mask left draw whole",
            "{count} feature or raster layer(s) lost a mask when layers {names} were removed: {layers}; layers with no mask left draw whole",
        ]
    };
    let key = if named.len() == 1 { keys[0] } else { keys[1] };
    let removed_names = named.iter().map(|name| format!("'{name}'")).collect::<Vec<_>>().join(", ");
    Some(crate::notice_text::NoticeText::format(
        key,
        [
            ("count", count.to_string().into()),
            ("names", removed_names.into()),
            ("layers", crate::notice_text::NoticeText::list_capped(affected)),
        ],
    ))
}

/// After layers called `names` are removed: a table's, chart's, colorbar's, profile's or bivariate
/// key's layer, and a text's layer statistics (#2853), keep the name, so a layer of that name brings
/// them back, and are drawn without it meanwhile: how many elements, said once. Which elements read
/// the active map is as for a rename (`references_follow_layer`).
fn layouts_follow_removal(s: &mut Session, names: &[String]) {
    use rustgis_map::layout::ElementKind;

    let gone: Vec<&String> = names.iter().filter(|n| named_layers(s, n) == 0).collect();
    let map_name = &s.map().name;
    // The removed names some element reads, each once.
    let mut named: Vec<&str> = Vec::new();
    let mut count = 0usize;
    for layout in &s.project.layouts {
        let frames = frames_showing(layout, map_name);
        let texts_read_this_map = layout.first_frame().is_some_and(|f| frames.contains(&f));
        for element in &layout.elements {
            let reads: Vec<&str> = match &element.kind {
                ElementKind::Table { frame, layer, .. } | ElementKind::Chart { frame, layer, .. } if frames.contains(frame) => {
                    vec![layer]
                }
                ElementKind::Colorbar { frame, layer: Some(layer), .. } if frames.contains(frame) => vec![layer],
                ElementKind::Profile(p) if frames.contains(&p.frame) => vec![&p.layer],
                ElementKind::Bivariate(key) if frames.contains(&key.frame) => vec![&key.layer],
                ElementKind::Text { text, .. } if texts_read_this_map => {
                    rustgis_map::layout::stat_tokens(text).iter().map(|t| t.layer).collect()
                }
                // A frame shaped by its polygons (#3457), drawn as its rectangle without them.
                ElementKind::MapFrame { shape: rustgis_map::layout::FrameShape::Layer { layer, .. }, .. }
                    if frames.contains(&element.id) =>
                {
                    vec![layer]
                }
                _ => continue,
            };
            count += usize::from(reads_removed(&reads, &gone, &mut named));
        }
    }
    let keys = [
        "{count} layout element(s) name the removed layer {names}: they are drawn without it until a layer of that name comes back",
        "{count} layout element(s) name the removed layers {names}: they are drawn without it until a layer of that name comes back",
    ];
    if let Some(notice) = removed_notice(keys, count, &named) {
        s.notify_text(notice, false);
    }
}

/// After layers called `names` are removed: a tile layer masked by one of them (#2530), with no
/// polygon layer of that name left, loses its mask, so it draws whole as it is shown and saved,
/// and isn't masked unseen by a layer of that name added later: how many tile layers, said once.
/// Undo brings the mask back with the layer.
fn tiles_follow_removal(s: &mut Session, names: &[String]) -> Option<crate::notice_text::NoticeText> {
    let gone: Vec<&String> = names.iter().filter(|n| s.map().mask_polygon_layer(n).is_none()).collect();
    let mut named: Vec<&str> = Vec::new();
    let mut count = 0usize;
    for t in &mut s.map_mut().tiles {
        if t.mask.as_deref().is_some_and(|m| reads_removed(&[m], &gone, &mut named)) {
            t.mask = None;
            count += 1;
        }
    }
    let keys = [
        "{count} tile layer(s) were masked by the removed layer {names}: their mask is taken off, so they draw whole",
        "{count} tile layer(s) were masked by the removed layers {names}: their mask is taken off, so they draw whole",
    ];
    removed_notice(keys, count, &named)
}

/// As [`tiles_follow_removal`], for the raster and tile layers whose tone (#5200) one of them
/// masked: the tone covers them whole.
fn tones_follow_removal(s: &mut Session, names: &[String]) -> Option<crate::notice_text::NoticeText> {
    let gone: Vec<&String> = names.iter().filter(|n| s.map().mask_polygon_layer(n).is_none()).collect();
    let mut named: Vec<&str> = Vec::new();
    let mut count = 0usize;
    let m = s.map_mut();
    for tone in m.layers.iter_mut().map(|l| &mut l.tone).chain(m.tiles.iter_mut().map(|t| &mut t.tone)).flatten() {
        if tone.mask.as_ref().is_some_and(|m| reads_removed(&[&m.layer], &gone, &mut named)) {
            tone.mask = None;
            count += 1;
        }
    }
    let keys = [
        "{count} layer(s) had their tone masked by the removed layer {names}: the mask is taken off, so the tone covers them whole",
        "{count} layer(s) had their tone masked by the removed layers {names}: the mask is taken off, so the tone covers them whole",
    ];
    removed_notice(keys, count, &named)
}

/// Whether `reads`, the layer names one item reads, hold a removed one: each of `gone` it reads
/// joins `named`, once.
fn reads_removed<'a>(reads: &[&str], gone: &[&'a String], named: &mut Vec<&'a str>) -> bool {
    let mut lost = false;
    for name in gone.iter().filter(|n| reads.iter().any(|r| r.eq_ignore_ascii_case(n))) {
        lost = true;
        if !named.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            named.push(name.as_str());
        }
    }
    lost
}

/// After layers called `names` are removed: a map series' index layer, and the layer statistics
/// (#2853) in a presentation map page's title, keep the name, so a layer of that name brings them
/// back: how many series and titles, said once (#3075). Which of them read the active map is as for
/// a rename (`references_follow_layer`).
fn pages_follow_removal(s: &mut Session, names: &[String]) {
    use rustgis_map::presentation::PageKind;

    let gone: Vec<&String> = names.iter().filter(|n| named_layers(s, n) == 0).collect();
    let map_name = &s.map().name;
    let mut named: Vec<&str> = Vec::new();
    let mut count = 0usize;
    for layout in &s.project.layouts {
        if let Some(series) = &layout.series
            && frames_showing(layout, map_name).contains(&series.frame)
        {
            count += usize::from(reads_removed(&[&series.layer], &gone, &mut named));
        }
    }
    for page in s.project.presentations.iter().flat_map(|p| &p.pages) {
        if matches!(&page.kind, PageKind::Map { map, .. } if map.eq_ignore_ascii_case(map_name)) {
            let reads: Vec<&str> = rustgis_map::layout::stat_tokens(&page.title).iter().map(|t| t.layer).collect();
            count += usize::from(reads_removed(&reads, &gone, &mut named));
        }
    }
    let keys = [
        "{count} map series or presentation title(s) name the removed layer {names}: a series exports only its current page, and a title shows the figure as written, until a layer of that name comes back",
        "{count} map series or presentation title(s) name the removed layers {names}: a series exports only its current page, and a title shows the figure as written, until a layer of that name comes back",
    ];
    if let Some(notice) = removed_notice(keys, count, &named) {
        s.notify_text(notice, false);
    }
}

/// After layers called `names` are removed: point labels turned square to one of them (#2263),
/// and labels curved along one (#2262), keep its name, so a layer of that name brings their line
/// back, and are placed as auto, or as without a guide, meanwhile: said once a kind, naming the
/// layers, as for the terrain's water.
fn square_labels_follow_removal(s: &mut Session, names: &[String]) {
    let (mut squared, mut guided) = (Vec::new(), Vec::new());
    for n in names.iter().filter(|n| named_layers(s, n) == 0) {
        let classes = || s.map().layers.iter().flat_map(|l| l.labels.in_order());
        let squares = |c: &rustgis_map::LabelClass| {
            c.placement == rustgis_map::LabelPlacement::Perpendicular
                && c.square_to.as_ref().is_some_and(|t| t.layer.eq_ignore_ascii_case(n))
        };
        if classes().any(squares) {
            squared.push(format!("'{n}'"));
        }
        if classes().any(|c| c.guide.as_ref().is_some_and(|g| g.layer.eq_ignore_ascii_case(n))) {
            guided.push(format!("'{n}'"));
        }
    }
    if !squared.is_empty() {
        let (count, names) = (squared.len(), squared.join(", "));
        let said = if count == 1 {
            format!(
                "Labels: the line layer {names} that perpendicular labels are square to was removed, so their labels are placed as auto until a layer of that name comes back"
            )
        } else {
            format!(
                "Labels: {count} line layers {names} that perpendicular labels are square to were removed, so their labels are placed as auto until a layer of that name comes back"
            )
        };
        s.notify(said, false);
    }
    if !guided.is_empty() {
        let (count, names) = (guided.len(), guided.join(", "));
        let said = if count == 1 {
            format!(
                "Labels: the guide layer {names} was removed, so the labels it guided are placed as without it until a layer of that name comes back"
            )
        } else {
            format!(
                "Labels: {count} guide layers {names} were removed, so the labels they guided are placed as without them until a layer of that name comes back"
            )
        };
        s.notify(said, false);
    }
}

/// What brings back a block's walls layer or top band after its layer is gone: a layer
/// `rustgis_render::terrain::walls_layer` takes.
fn back_as_walls_layer() -> &'static str {
    "a polygon layer of that name comes back, the only layer so named and not one read a view at a time"
}

/// After layers called `names` are removed: a terrain drawn from one of them would lose its
/// relief, or take another layer's heights by that name, so it is turned off, and said. Its water
/// layer removed (#1915), the water keeps the name, so a layer of that name brings it back, and
/// its lakes lie on the ground meanwhile: said. So for its block's walls layer (#1914), the walls
/// one colour meanwhile.
fn terrain_follows_removal(s: &mut Session, names: &[String]) {
    let water = s.map().view.terrain.as_ref().and_then(|t| t.water.as_ref()).map(|w| w.layer.clone());
    if let Some(w) = water.filter(|w| names.iter().any(|n| n.eq_ignore_ascii_case(w)) && named_layers(s, w) == 0) {
        s.notify(
            format!("Water: its layer '{w}' was removed, so its lakes lie on the ground until a layer of that name comes back"),
            false,
        );
    }
    let dem = terrain_dem(s).filter(|d| names.iter().any(|n| n.eq_ignore_ascii_case(d)));
    // So does the block's walls layer (#1914): its walls are their own colour meanwhile. Not when
    // the DEM goes too: the terrain, its block with it, is turned off below. Said whenever no layer
    // of that name is left that the walls can be drawn from (`walls_layer`): none, or only one that
    // isn't of polygons, or several sharing the name.
    let drawable = |s: &Session, name: &str| rustgis_render::terrain::walls_layer(s.map(), name).is_some();
    let walls = s.map().view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| b.walls_layer.clone());
    if let Some(w) = walls.filter(|w| dem.is_none() && names.iter().any(|n| n.eq_ignore_ascii_case(w)) && !drawable(s, w)) {
        s.notify(
            format!("Terrain: the block's walls layer '{w}' was removed, so the walls are one colour until {}", back_as_walls_layer()),
            false,
        );
    }
    // And its walls' top band's (#2607): no band meanwhile.
    let top = s.map().view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| b.walls_top.as_ref()).map(|t| t.layer.clone());
    if let Some(l) = top.filter(|l| dem.is_none() && names.iter().any(|n| n.eq_ignore_ascii_case(l)) && !drawable(s, l)) {
        s.notify(
            format!(
                "Terrain: the block's walls' top layer '{l}' was removed, so the walls have no top band until {}",
                back_as_walls_layer()
            ),
            false,
        );
    }
    // And the raster its water's bed is read from (#2434): the walls fall back to the water's
    // depth or field meanwhile.
    let bed = s
        .map()
        .view
        .terrain
        .as_ref()
        .and_then(|t| t.block.as_ref())
        .and_then(|b| b.water.as_ref())
        .map(|w| (w.bed.clone(), w.depth.is_some() || w.field.is_some()));
    if let Some((Some(bed), fallback)) = bed.filter(|(b, _)| {
        dem.is_none() && b.as_ref().is_some_and(|b| names.iter().any(|n| n.eq_ignore_ascii_case(b)) && named_layers(s, b) == 0)
    }) {
        let shows = if fallback { "show the water down to its depth or field" } else { "show no water" };
        s.notify(
            format!("Terrain: the block's water bed '{bed}' was removed, so the walls {shows} until a layer of that name comes back"),
            false,
        );
    }
    // And the layer of the polygons it is cut to (#2318): no block is drawn meanwhile.
    let cut = s.map().view.terrain.as_ref().and_then(|t| t.block.as_ref()).and_then(|b| match &b.shape {
        rustgis_map::view::BlockShape::Polygon { layer, .. } => Some(layer.clone()),
        _ => None,
    });
    if let Some(c) = cut.filter(|c| dem.is_none() && names.iter().any(|n| n.eq_ignore_ascii_case(c)) && named_layers(s, c) == 0) {
        s.notify(
            format!("Terrain: the layer '{c}' the block is cut to was removed, so no block is drawn until a layer of that name comes back"),
            false,
        );
        super::terrain_blocks::said_removed(s, &c);
    }
    let Some(dem) = dem else { return };
    s.map_mut().view.terrain = None;
    let said = if named_layers(s, &dem) > 0 {
        format!(
            "Terrain turned off: one of the layers called '{dem}' was removed, so which one gives the heights can't be told; turn Terrain on again"
        )
    } else {
        format!("Terrain turned off: its DEM '{dem}' was removed")
    };
    s.notify(said, false);
}

fn remove(s: &mut Session, p: &Value) -> CmdResult {
    let ids = layer_ids(s, p)?;
    let settings = settings_before_removal(s, &ids, None);
    let m = s.map_mut();
    // The layer that takes the place of the topmost one removed becomes the active layer.
    let at = ids.iter().filter_map(|id| m.layer_index(*id)).min().ok_or("no such layer")?;
    let names: Vec<String> = ids.iter().filter_map(|id| m.layer(*id).map(|l| l.name.clone())).collect();
    let removed_masks = masks_before_removal(m, &ids);
    let outgoing_rasters: Vec<rustgis_map::RasterLayer> =
        m.layers.iter_mut().filter(|l| ids.contains(&l.id)).filter_map(|l| l.raster.take()).collect();
    // The tile layers drawn over them and any empty-group outline anchors keep their place.
    m.remove_layers(&ids);
    let next = m.layers.get(at.min(m.layers.len().saturating_sub(1))).map(|l| l.id);
    for old in outgoing_rasters {
        s.settle_replaced_raster(old, "removed before it landed");
    }
    s.set_layer_selection(next.into_iter().collect(), next);
    follow_removal(s, &names, &removed_masks, settings);
    Ok(Value::Null)
}

/// The most layers one command takes in a list.
const MAX_LAYER_LIST: usize = 10_000;

/// The layers a command acts on: `layer` as a name or id, or a list of them; else the layer
/// selection (the active layer alone when nothing else is picked).
pub(crate) fn layer_ids(input: &impl super::InputSource, p: &Value) -> Result<Vec<u32>, String> {
    let context = input.input_context();
    let s = &context;
    match p.get("layer") {
        Some(Value::Array(list)) => {
            if list.is_empty() {
                return Err("name at least one layer (\"layer\")".into());
            }
            if list.len() > MAX_LAYER_LIST {
                return Err(format!("at most {MAX_LAYER_LIST} layers at a time"));
            }
            let mut ids = Vec::new();
            for v in list {
                if !(v.is_number() || v.is_string()) {
                    return Err("each layer is a name or an id".into());
                }
                let id = s.layer_id(&json!({"layer": v}))?;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            Ok(ids)
        }
        Some(_) => Ok(vec![s.layer_id(p)?]),
        None => {
            let ids = s.selected_layers();
            if ids.is_empty() { Err(rustgis_data::error::ErrorCode::NoActiveLayer.message(super::NO_ACTIVE_LAYER)) } else { Ok(ids) }
        }
    }
}

/// `layer.select`: the layers picked in the Layers pane, replaced, toggled or extended.
fn select(s: &mut Session, p: &Value) -> CmdResult {
    let ids = match p.get("layer") {
        Some(Value::Array(_)) => layer_ids(s, p)?,
        _ => vec![s.layer_id(p)?],
    };
    match ps(p, "mode").unwrap_or("replace") {
        "replace" => s.set_layer_selection(ids, None),
        "extend" => {
            let mut picked = s.selected_layers();
            picked.extend(ids.iter().copied());
            s.set_layer_selection(picked, ids.last().copied());
        }
        "toggle" => {
            let mut picked = s.selected_layers();
            let mut active = s.active_layer;
            for id in ids {
                if let Some(at) = picked.iter().position(|x| *x == id) {
                    picked.remove(at);
                    if active == Some(id) {
                        active = picked.last().copied();
                    }
                } else {
                    picked.push(id);
                    active = Some(id);
                }
            }
            s.set_layer_selection(picked, active);
        }
        other => return Err(format!("unknown mode '{other}' (replace, toggle or extend)")),
    }
    Ok(Value::Null)
}

fn move_layer(s: &mut Session, p: &Value, d: i32) -> CmdResult {
    let id = s.layer_id(p)?;
    let m = s.map_mut();
    let i = m.layer_index(id).ok_or("no such layer")?;
    let j = i as i64 + d as i64;
    if j < 0 || j as usize >= m.layers.len() {
        return Err("the layer can't move further".into());
    }
    m.move_layer(i, j as usize)?;
    Ok(Value::Null)
}

/// Moves a layer to a position in the drawing order: 0 is the top, anything past the end the
/// bottom. One command (and one undo step) however far the layer travels; none when the layers
/// are already where they were asked to go, which a script setting the order can't know beforehand.
fn move_to(s: &mut Session, p: &Value) -> CmdResult {
    let ids = layer_ids(s, p)?;
    let to = uint(p, "to").ok_or("to is required: the position in the drawing order, 0 at the top")?;
    let before = s.map().layer_mark();
    move_layers(s, ids, to)?;
    // The order is compared, not each layer's index: a move within a group can end where it
    // started, and a layer already in place leaves the order as it was.
    if s.map().layer_mark() == before {
        s.request_only = true;
    }
    Ok(Value::Null)
}

fn move_layers(s: &mut Session, ids: Vec<u32>, to: u64) -> Result<(), String> {
    if let [id] = ids[..] {
        let m = s.map_mut();
        let to = usize::try_from(to).unwrap_or(usize::MAX).min(m.layers.len().saturating_sub(1));
        return move_to_index(m, id, to);
    }
    // Several: to the top or the bottom, keeping their order among themselves. A layer in a group
    // stays in it, going to the top or the bottom of its group.
    let m = s.map_mut();
    let len = m.layers.len();
    let to = usize::try_from(to).unwrap_or(usize::MAX);
    let top = match to {
        0 => true,
        t if t >= len.saturating_sub(ids.len()) => false,
        _ => return Err("several layers move only to the top (to 0) or the bottom".into()),
    };
    let mut ids = ids;
    ids.sort_by_key(|id| m.layer_index(*id));
    if !top {
        ids.reverse();
    }
    // The layers out of groups first: moving those within a group shifts no other layer.
    let (loose, grouped): (Vec<u32>, Vec<u32>) = ids.into_iter().partition(|id| m.group_of(*id).is_none());
    for (k, id) in loose.iter().enumerate() {
        let t = if top { k } else { len.saturating_sub(1 + k) };
        move_to_index(m, *id, t)?;
    }
    let mut placed: Vec<(u32, usize)> = Vec::new();
    for id in grouped {
        let Some(g) = m.group_of(id).map(|g| g.id) else { continue };
        let members = m.group_layers(g);
        let run: Vec<usize> = m.layers.iter().enumerate().filter(|(_, l)| members.contains(&l.id)).map(|(i, _)| i).collect();
        let (Some(&lo), Some(&hi)) = (run.first(), run.last()) else { continue };
        let k = placed.iter().filter(|(x, _)| *x == g).count();
        placed.push((g, k));
        let t = if top { lo + k } else { hi.saturating_sub(k) };
        move_to_index(m, id, t)?;
    }
    Ok(())
}

/// Moves a layer to index `t` of the drawing order, if it isn't there already.
fn move_to_index(m: &mut rustgis_map::Map, id: u32, t: usize) -> Result<(), String> {
    let i = m.layer_index(id).ok_or("no such layer")?;
    if i != t {
        m.move_layer(i, t)?;
    }
    Ok(())
}

/// The classing method of `layer.symbology` and `raster.symbology`, with the manual bounds as typed
/// (`breaks`): bounds alone mean manual, and bounds with a method that works them out are refused.
/// So is a method RustGIS doesn't know, or one that isn't text, when the renderer is `classed`
/// (Graduated Colors, Classify); another renderer, which doesn't class, takes the names it knows
/// and leaves any other alone, as before.
pub(crate) fn class_method(p: &Value, classed: bool) -> Result<(ClassMethod, Option<Vec<f64>>), String> {
    let typed = match p.get("breaks") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(a.iter().map(|v| v.as_f64().ok_or("breaks are numbers")).collect::<Result<Vec<f64>, _>>()?),
        Some(_) => return Err("breaks are a list of numbers".into()),
    };
    // A method named is one RustGIS knows, or refused: a misspelt one isn't taken as another.
    let named = match p.get("method") {
        None | Some(Value::Null) => None,
        // As before, a renderer that doesn't class reads only the names it knows.
        Some(Value::String(name)) if !classed => ClassMethod::from_name(name),
        Some(_) if !classed => None,
        Some(Value::String(name)) if name.trim().is_empty() => None,
        Some(Value::String(name)) => Some(ClassMethod::from_name(name).ok_or_else(|| {
            format!(
                "unknown method '{name}': use naturalBreaks, equalInterval, quantile, geometricInterval, standardDeviation, arithmeticProgression, headTailBreaks or manual"
            )
        })?),
        Some(_) => return Err("method is text, such as \"quantile\"".into()),
    };
    let method = match named {
        Some(m) if m != ClassMethod::Manual && typed.is_some() => {
            return Err(format!("breaks go with the manual method, not {}", m.label()));
        }
        Some(m) => m,
        None if typed.is_some() => ClassMethod::Manual,
        None => ClassMethod::default(),
    };
    Ok((method, typed))
}

/// The count an automatic Graduated Colors method takes. Manual bounds set their own count.
fn automatic_graduated_class_count(p: &Value) -> Result<usize, String> {
    match p.get("classes") {
        None | Some(Value::Null) => Ok(5),
        Some(v) => uint(p, "classes")
            .filter(|n| (1..=12).contains(n))
            .map(|n| n as usize)
            .ok_or_else(|| format!("classes {v}: Graduated Colors takes a whole number of classes from 1 to 12")),
    }
}

/// `layer.symbology`. It runs on the UI thread: it reads the features already in memory once (the
/// classes' values, or a graduated field's) and replaces the renderer, with no file read or
/// download, so it has no background path yet (#1562). That one pass grows with the layer.
fn symbology(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    // Checked before anything else, whichever symbology reads it.
    let given_field = field_param(p, "field")?;
    let kind = ps(p, "type").unwrap_or("single").to_ascii_lowercase();
    // The layer's own ramp: kept when no other is named and the type stays, and found by name even
    // after a custom ramp has been deleted from the project.
    let current = s.map().layer(id).and_then(|l| match (&l.renderer, kind.as_str()) {
        (Renderer::Graduated { ramp, .. }, "graduated" | "graduatedcolors")
        | (Renderer::Unique { ramp, .. }, "unique" | "uniquevalues") => Some(ramp.clone()),
        _ => None,
    });
    let ramp = match ps(p, "ramp") {
        Some(n) => Some(s.ramp(n).or_else(|e| current.filter(|r| r.name().eq_ignore_ascii_case(n.trim())).ok_or(e))?),
        None => current,
    };
    let (method, typed) = class_method(p, matches!(kind.as_str(), "graduated" | "graduatedcolors"))?;
    // The sizes and the values they stand for, which only Proportional Symbols read.
    let sizes = ProportionalSizes::read(p)?;
    // Said once the symbology is applied.
    let unread: Vec<&str> = SIZE_KEYS
        .into_iter()
        .filter(|k| !matches!(kind.as_str(), "proportional" | "proportionalsymbols") && p.get(*k).is_some_and(|v| !v.is_null()))
        .collect();
    let l = s.map().layer(id).ok_or("no such layer")?;
    let g = l.geometry_type();
    // A new symbology after No Fill draws fills again (#1301).
    let hidden = l.no_fill;
    let base = l.renderer.shared_symbol(rustgis_map::Symbol::default_for(g, id), g);
    let base = match hidden {
        Some(NoFill::Symbols) if base.fill.a() == 0 => rustgis_map::Symbol { fill: base.fill.with_alpha(shown_fill_alpha()), ..base },
        _ => base,
    };
    // The field it classes by, or classed by before an expression (kept to come back to).
    let last_field = match &l.renderer {
        Renderer::Unique { field, .. } => Some(field.as_str()),
        r => r.field(),
    }
    .filter(|f| l.dataset.field_index(f).is_some());
    let field = |numeric_only: bool| -> Result<String, String> {
        if let Some(x) = given_field {
            return Ok(x.to_string());
        }
        last_field
            .filter(|name| {
                !numeric_only || l.dataset.field_index(name).and_then(|i| l.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric())
            })
            .map(str::to_string)
            .or_else(|| l.dataset.fields.iter().find(|f| !numeric_only || f.ty.is_numeric()).map(|f| f.name.clone()))
            .ok_or_else(|| {
                if numeric_only {
                    "no numeric field is available for this symbology".into()
                } else {
                    "no field is available for this symbology".into()
                }
            })
    };
    // Classes and sizes describe the rows the definition query lets through, taken once: changing
    // the query later keeps them until the symbology is applied again.
    let rows = || -> Result<Vec<bool>, String> {
        let rows = l.visible_rows();
        if !rows.is_empty() && !rows.contains(&true) {
            return Err("no feature passes the definition query".into());
        }
        Ok(rows)
    };
    // Unique Values by expression: the one given, or with no field given, the layer's own.
    let expression = match p.get("expression") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) if t.trim().is_empty() => None,
        Some(Value::String(t)) => Some(t.trim().to_string()),
        Some(_) => return Err("expression is text".into()),
    };
    if expression.is_some() && given_field.is_some() {
        return Err("give a field or an expression, not both".into());
    }
    if expression.is_some() && !matches!(kind.as_str(), "unique" | "uniquevalues") {
        return Err("only Unique Values class by an expression".into());
    }
    let max_classes = max_classes(p)?;
    if max_classes.is_some() && !matches!(kind.as_str(), "unique" | "uniquevalues") {
        return Err("maxClasses goes with Unique Values (type unique)".into());
    }
    // As many classes as asked, else the first MAX_UNIQUE values; applied again by the layer's own
    // expression, as many classes as it has (an imported rule style's, or those maxClasses
    // asked for, may pass the first MAX_UNIQUE values), up to the most a command asks for.
    let mut keep = max_classes.unwrap_or(rustgis_map::symbology::MAX_UNIQUE);
    let expression = match (p.get("expression"), p.get("field")) {
        (None, None) => {
            if let (Renderer::Unique { classes, expression: Some(_), .. }, None) = (&l.renderer, max_classes) {
                keep = keep.max(classes.len()).min(rustgis_map::symbology::MAX_UNIQUE_CLASSES);
            }
            l.renderer.expression().map(str::to_string)
        }
        _ => expression,
    };
    // Features past the first values an expression's classes keep.
    let mut rest = rustgis_data::value::PastClasses::default();
    // On a layer read in place, classes worked out from the features of the view read so far
    // (#2497), and what becomes of the values elsewhere in the layer.
    let mut from_view: Option<&str> = None;
    // Graduated Colors classed by manual bounds, given or kept: they make the classes, so a number
    // of classes asked for that they don't make is said, as Classify says it of a raster.
    let mut manual_bounds = false;
    // The file's largest value, when it closes Manual classes.
    let mut closed_at = None;
    let mut r = match kind.as_str() {
        "single" | "singlesymbol" => Renderer::Single(base),
        "unique" | "uniquevalues" => {
            from_view = Some("values not among them are drawn as <all other values>");
            match &expression {
                Some(e) => {
                    let (mut r, n) = Renderer::unique_by_up_to(&l.dataset, &rows()?, e, ramp.unwrap_or(Ramp::Harbour), base, keep)?;
                    rest = n;
                    // (Clearing the expression goes back to the field it had.)
                    if let (Renderer::Unique { field, .. }, Some(last)) = (&mut r, last_field) {
                        *field = last.to_string();
                    }
                    r
                }
                None => {
                    let (r, n) = Renderer::unique_up_to(&l.dataset, &rows()?, &field(false)?, ramp.unwrap_or(Ramp::Harbour), base, keep)?;
                    rest = n;
                    r
                }
            }
        }
        "graduated" | "graduatedcolors" => {
            let (field, ramp) = (field(true)?, ramp.unwrap_or(Ramp::Ember));
            // The field's range across the whole layer, when its file states it (GeoParquet
            // column statistics): it closes manual classes on a layer read in place.
            // The field as the layer spells it, which a name in another case finds.
            let range =
                l.dataset.field_index(&field).and_then(|i| l.dataset.fields.get(i)).and_then(|f| l.source.as_ref()?.field_range(&f.name));
            // Manual with no bounds keeps the layer's current ones on the same field, so switching
            // to it changes nothing.
            let kept = match &l.renderer {
                Renderer::Graduated { field: f, breaks, .. } if *f == field => {
                    let mut b = breaks.clone();
                    // On a layer read in place, the last bound closed the classes at the largest
                    // value read, or at the file's: the open class takes its place, so the classes
                    // keep their number. A bound past the file's largest value is one of its own.
                    let open = rustgis_map::symbology::OPEN_ABOVE;
                    if l.is_streamed() && b.last().is_some_and(|v| *v < open && range.is_none_or(|(_, hi)| *v <= hi)) {
                        b.pop();
                        if b.is_empty() {
                            b.push(open);
                        }
                    }
                    Some(b)
                }
                _ => None,
            };
            let bounds = typed.or(kept);
            manual_bounds = method == ClassMethod::Manual && bounds.is_some();
            match (method, bounds) {
                // A layer read in place holds only the features of the last view read, so its
                // range is unknown: the classes take every value up to the first bound and past
                // the last.
                (ClassMethod::Manual, Some(b)) if l.is_streamed() => match range {
                    Some(range) => {
                        closed_at = Some(range.1);
                        Renderer::graduated_manual_within(&l.dataset, &field, &b, range, ramp, base)?
                    }
                    None => Renderer::graduated_manual_open(&l.dataset, &field, &b, ramp, base)?,
                },
                (ClassMethod::Manual, Some(b)) => Renderer::graduated_manual(&l.dataset, &rows()?, &field, &b, ramp, base)?,
                // Manual with nothing to keep starts from the view's classes, open at both ends.
                (ClassMethod::Manual, None) if l.is_streamed() => {
                    let classes = automatic_graduated_class_count(p)?;
                    let r = Renderer::graduated(&l.dataset, &rows()?, &field, classes, method, ramp.clone(), base).map_err(|e| {
                        // The file has values; the view read so far holds none.
                        if e == format!("'{field}' has no numeric values") {
                            format!("'{field}' has no values in the view read so far: give manual breaks, or read a view where it has some")
                        } else {
                            e
                        }
                    })?;
                    from_view = Some("the first and last classes take every value below and above them");
                    let r = r.opened().unwrap_or(r);
                    match (&r, range) {
                        (Renderer::Graduated { breaks, .. }, Some(range)) => {
                            from_view = Some("the file's smallest and largest values close the first and last classes");
                            Renderer::graduated_manual_within(&l.dataset, &field, breaks, range, ramp, base)?
                        }
                        _ => r,
                    }
                }
                _ => {
                    from_view = Some("values below or above them are drawn in the first or last class");
                    let classes = automatic_graduated_class_count(p)?;
                    Renderer::graduated(&l.dataset, &rows()?, &field, classes, method, ramp, base)?
                }
            }
        }
        "proportional" | "proportionalsymbols" => {
            if g != GeometryType::Point {
                return Err("Proportional Symbols needs a point layer".into());
            }
            let (field, rows) = (field(true)?, rows()?);
            // Applied again on the same field, the values and marker sizes stay as they were set,
            // as Manual classes keep their bounds (#3387).
            let kept = match &l.renderer {
                Renderer::Proportional { field: was, min, max, min_size, max_size, .. }
                    if l.dataset.field_index(was).is_some() && l.dataset.field_index(was) == l.dataset.field_index(&field) =>
                {
                    Some((*min, *max, *min_size, *max_size))
                }
                _ => None,
            };
            // With both values known, the rows needn't hold one: those of a layer read in place may not.
            let mut r = match (sizes.min.or(kept.map(|k| k.0)), sizes.max.or(kept.map(|k| k.1))) {
                (Some(lo), Some(hi)) => Renderer::proportional_over(&l.dataset, &field, base, (lo, hi))?,
                _ => {
                    from_view = Some("the symbol sizes are scaled to their values");
                    Renderer::proportional(&l.dataset, &rows, &field, base)?
                }
            };
            set_proportional(&mut r, &sizes, kept.map(|k| (k.2, k.3)))?;
            r
        }
        other => return Err(format!("unknown symbology '{other}'")),
    };
    // Applied again on the same field, the classes keep the labels set by hand, and the colours
    // and outlines set by hand too while the colour scheme stays (#314). Closed classes made open
    // on a layer read in place class every feature as before, so their edits carry over too; so do
    // those of the view's classes closed at the file's range.
    let opened = match &r {
        Renderer::Graduated { breaks, .. } if l.is_streamed() && breaks.last() == Some(&rustgis_map::symbology::OPEN_ABOVE) => {
            l.renderer.opened()
        }
        _ => closed_at.and_then(|hi| l.renderer.with_ends_of(&r, hi)),
    };
    r.carry_edits_from(opened.as_ref().unwrap_or(&l.renderer), g);
    // The same field and scheme again carry the classes' alpha, which No Fill made 0.
    if hidden == Some(NoFill::Symbols) {
        r.map_symbols(show_fill);
    }
    let name = l.name.clone();
    // Classes are the values given with no map scale: one given only at some scales never is.
    let by_scale = r.expression().is_some_and(rustgis_map::qgis::reads_scale);
    // Where the values past the classes come from, and in which order the first are kept.
    let values = match &r {
        Renderer::Unique { expression: Some(_), .. } => "the expression gives".to_string(),
        Renderer::Unique { field, .. } => format!("of {field}"),
        _ => String::new(),
    };
    let order = if rest.by_number { "by number" } else { "in text order" };
    // A view that holds the whole source says nothing. Asked only when there is something to say
    // (a GeoPackage's kept count steps through rows to tell).
    let part = from_view.is_some() && l.source.as_ref().is_some_and(|src| !src.holds_only(l.dataset.features.len() as u64));
    let from_view = from_view.filter(|_| part).map(|then| (l.dataset.kept_features(&l.visible_rows()).count(), then));
    let mut dropped = None;
    let out = with(s, p, |l| {
        l.renderer = r;
        dropped = dropped_by_no_fill(l);
        take_no_fill(l);
    })?;
    notify_dropped(s, dropped);
    if !unread.is_empty() {
        s.warn(format!(
            "layer.symbology ignores {}: they set Proportional Symbols' sizes and the values they stand for (layer.sizeBy sizes other symbologies' markers)",
            rustgis_analysis::quoted_keys(unread)
        ));
    }
    if rest.features > 0 {
        let rest = rest.features;
        let most = rustgis_map::symbology::MAX_UNIQUE_CLASSES;
        let more = if keep < most { format!("; maxClasses up to {most} keeps more") } else { String::new() };
        s.notify(
            format!(
                "{name}: {rest} features whose value is past the first {keep} values {values} ({order}) are drawn as <all other values>{more}"
            ),
            false,
        );
    }
    if manual_bounds
        && let Some(asked) = f(p, "classes")
        && let Some(made) = s.map().layer(id).and_then(|l| match &l.renderer {
            Renderer::Graduated { breaks, .. } => Some(breaks.len()),
            _ => None,
        })
        && asked != made as f64
    {
        s.notify(format!("{name}: classes ignored, the manual breaks make {made} classes"), false);
    }
    if let Some((n, then)) = from_view {
        s.notify(
            format!(
                "{name}: its symbology is worked out from the {n} feature{} of the view read so far, not the whole layer read in place; {then}",
                if n == 1 { "" } else { "s" }
            ),
            false,
        );
    }
    if by_scale {
        s.notify(
            format!(
                "{name}: its classes are the values the expression gives without a map scale; values it gives only at some scales, if any, are drawn as <all other values>"
            ),
            false,
        );
    }
    Ok(out)
}

/// `layer.symbology`'s `maxClasses`: how many values Unique Values keep as classes, or `None`
/// when it isn't given (or is null). A whole number as the other whole-number parameters read
/// one ([`uint`]: `128`, `128.0` or `"128"`).
fn max_classes(p: &Value) -> Result<Option<usize>, String> {
    let most = rustgis_map::symbology::MAX_UNIQUE_CLASSES;
    match p.get("maxClasses") {
        None | Some(Value::Null) => Ok(None),
        Some(_) => uint(p, "maxClasses")
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (1..=most).contains(n))
            .map(Some)
            .ok_or_else(|| format!("maxClasses is a whole number from 1 to {most}")),
    }
}

/// A Unique Values class's key, as a command's parameter names it.
fn class_value(v: &Value) -> Result<String, String> {
    Ok(match v {
        Value::String(t) => t.clone(),
        // As the data prints it (the classes' own keys): `1000.0` is the class "1000".
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => rustgis_data::Value::Int(i).to_string(),
            (None, Some(x)) => rustgis_data::Value::Float(x).to_string(),
            _ => n.to_string(),
        },
        _ => return Err("value must be a text or a number".into()),
    })
}

/// The class `value`, `index` or `other: true` name in a command's parameters, or `None` when
/// none does.
fn class_ref(p: &Value) -> Result<Option<ClassRef>, String> {
    let other = b(p, "other").unwrap_or(false);
    let index = match p.get("index") {
        Some(_) => Some(uint(p, "index").ok_or("index must be a whole number from 0")?),
        None => None,
    };
    Ok(Some(match (p.get("value"), index, other) {
        (None, None, false) => return Ok(None),
        (Some(v), None, false) => ClassRef::Value(class_value(v)?),
        (None, Some(i), false) => ClassRef::Index(usize::try_from(i).map_err(|_| "index is too large")?),
        (None, None, true) => ClassRef::Other,
        _ => return Err("name one class: value (Unique Values), index (Graduated Colors) or other: true".into()),
    }))
}

/// Append one category without scanning features or regenerating existing symbols. Work is
/// bounded by the 64-class automatic palette and 72 candidate colours, on the UI thread.
pub(super) fn ensure_unique_class(l: &mut rustgis_map::Layer, field: &str, value: &str) -> Result<(), String> {
    use rustgis_map::symbology::MAX_UNIQUE;
    rustgis_map::symbology::validate_class_name(value)?;
    let fi = l
        .dataset
        .field_index(field)
        .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{field}'")))?;
    let field = l.dataset.fields.get(fi).map(|f| f.name.clone()).ok_or("no such field")?;
    let g = l.geometry_type();
    let single = match &l.renderer {
        Renderer::Single(symbol) => Some(*symbol),
        Renderer::Unique { field: existing, expression: None, classes, .. } if *existing == field => {
            if classes.iter().any(|(v, _)| v == value) {
                return Ok(());
            }
            if classes.len() >= MAX_UNIQUE {
                return Err(format!("at most {MAX_UNIQUE} automatically coloured classes; edit the existing classes in Symbology"));
            }
            None
        }
        Renderer::Unique { expression: Some(_), .. } => {
            return Err(format!(
                "turn off expression-based classification and choose the '{field}' field in Unique Values before adding a class"
            ));
        }
        _ => return Err(format!("choose Unique Values on the '{field}' field in Class colours before adding a class")),
    };
    if let Some(other) = single {
        l.renderer = Renderer::Unique {
            field,
            classes: Vec::new(),
            other,
            ramp: Ramp::Harbour,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
        };
    }
    let Renderer::Unique { classes, other, .. } = &mut l.renderer else { return Err("no Unique Values renderer".into()) };
    // Maximise the nearest RGB distance, ignoring opacity. Existing custom colours participate
    // too, so an appended category does not reuse a manually chosen colour.
    let distance = |a: Rgba, b: Rgba| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2) as u32;
        d(a.r(), b.r()) + d(a.g(), b.g()) + d(a.b(), b.b())
    };
    let colour = (0..8)
        .map(|i| Ramp::Harbour.pick(i, 8))
        .chain((0..64).map(|i| Ramp::Turbo.pick(i, 64)))
        .max_by_key(|candidate| {
            classes.iter().map(|(_, s)| s.fill).chain(std::iter::once(other.fill)).map(|used| distance(*candidate, used)).min().unwrap_or(0)
        })
        .ok_or("no class colours available")?;
    let mut symbol = other.with_fill(colour.with_alpha(other.fill.a()), g);
    if g == GeometryType::Polygon {
        symbol.fill = colour.with_alpha(other.fill.a());
        symbol.stroke = colour.shade(0.6).with_alpha(other.stroke.a());
    }
    let at = classes.len();
    classes.push((value.into(), symbol));
    // Symbols are stored as classes followed by 'other'. Keep No Fill's saved alpha vector
    // aligned so Restore Fill still restores every pre-existing symbol exactly.
    if let Some(hidden) = &mut l.hidden_fills
        && hidden.alphas.len() == at + 1
    {
        let alpha = hidden.alphas.last().copied().unwrap_or(symbol.fill.a());
        hidden.alphas.insert(at, alpha);
    }
    Ok(())
}

/// `layer.classStyle`: one class's colour, outline colour and legend label (#314, #889).
fn class_style(s: &mut Session, p: &Value) -> CmdResult {
    let class = class_ref(p)?.ok_or("name one class: value (Unique Values/Colormap), index (Graduated Colors/Classify) or other: true")?;
    let label = match p.get("label") {
        None => None,
        Some(Value::String(t)) => Some(t.clone()),
        Some(_) => return Err("label must be a text (an empty one goes back to the value or range)".into()),
    };
    // A colour given as something other than text is refused, not taken as absent.
    for k in ["color", "outline"] {
        if p.get(k).is_some_and(|v| !v.is_string()) {
            return Err(format!("{k} must be #RRGGBB or #RRGGBBAA"));
        }
    }
    let preserve_fill_alpha = ps(p, "color").is_some_and(|hex| hex.trim().trim_start_matches('#').len() == 6);
    let style = ClassStyle { color: s.get_color(p, "color")?, outline: s.get_color(p, "outline")?, label, preserve_fill_alpha };
    let create = match p.get("create") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(create)) => *create,
        Some(_) => return Err("create must be true or false".into()),
    };
    let id = s.layer_id(p)?;
    if s.map().layer(id).is_some_and(rustgis_map::Layer::is_raster) {
        if create || p.get("field").is_some_and(|v| !v.is_null()) {
            return Err("create and field are for feature layers, not rasters".into());
        }
        if style.outline.is_some() {
            return Err("outline is for feature layers, not rasters".into());
        }
        if style.color.is_none() && style.label.is_none() {
            return Err("nothing to change: give a color or a label".into());
        }
        let raster_class = match (&class, p.get("value")) {
            (ClassRef::Value(_), Some(Value::Number(n))) => ClassRef::Value(
                n.as_i64()
                    .map(|i| i.to_string())
                    .or_else(|| n.as_f64().filter(|x| x.is_finite()).map(rustgis_map::RasterRenderer::exact_value_key))
                    .unwrap_or_else(|| n.to_string()),
            ),
            _ => class,
        };
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        let rl = l.raster.as_mut().ok_or("not a raster layer")?;
        let (color, label) = rl.set_class_style(&raster_class, style.color, style.label.as_deref())?;
        return Ok(json!({"label": label, "color": color.hex()}));
    }
    if p.get("field").is_some_and(|v| !v.is_null()) && !create {
        return Err("field requires create: true; ordinary class styling uses the renderer's existing field".into());
    }
    if style == ClassStyle::default() && !create {
        return Err("nothing to change: give a color, an outline or a label".into());
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let g = l.geometry_type();
    if create {
        let ClassRef::Value(value) = &class else { return Err("create requires a class value".into()) };
        let field = ps(p, "field").ok_or("create requires a field")?;
        ensure_unique_class(l, field, value)?;
    }
    let e = l.renderer.set_class_style(&class, &style, g)?;
    // A fill colour chosen while No Fill hides the fills is the one Restore Fill shows. The saved
    // opacities are only this class's while they still match the symbols, as Restore Fill needs.
    let at = symbol_position(&l.renderer, &class).filter(|_| style.color.is_some());
    let mut now = 0;
    l.renderer.map_symbols(|_| now += 1);
    if let Some(a) = at.and_then(|i| l.hidden_fills.as_mut().filter(|h| h.alphas.len() == now)?.alphas.get_mut(i)) {
        *a = e.symbol.fill.a();
    }
    Ok(json!({"label": e.label, "color": e.symbol.fill.hex(), "outline": e.symbol.stroke.hex()}))
}

/// `layer.groupClasses`: several Unique Values classes listed as one legend entry (#3308).
fn group_classes(s: &mut Session, p: &Value) -> CmdResult {
    let values = p.get("values").and_then(Value::as_array).ok_or("values is a list of two or more Unique Values classes")?;
    let values = values.iter().map(class_value).collect::<Result<Vec<_>, _>>()?;
    let label = match p.get("label") {
        None => None,
        Some(Value::String(t)) => Some(t.as_str()),
        Some(_) => return Err("label must be a text (an empty one joins the values)".into()),
    };
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let mut group = l.renderer.group_classes(&values, label)?;
    // What No Fill hid follows the group too, or Restore Fill would set the classes apart.
    let first = ClassRef::Value(group.first.clone());
    let at = symbol_position(&l.renderer, &first);
    let mut now = 0;
    l.renderer.map_symbols(|_| now += 1);
    if let Some(hidden) = &mut l.hidden_fills {
        let others: std::collections::HashSet<&str> = group.values.iter().filter(|v| **v != group.first).map(String::as_str).collect();
        let fills = hidden.class_fills.iter().find(|(c, _)| *c == first).map(|(_, f)| f.clone());
        for (c, own) in &hidden.class_fills {
            if let ClassRef::Value(v) = c
                && others.contains(v.as_str())
                && Some(own) != fills.as_ref()
            {
                group.replaced.insert(v.clone());
            }
        }
        hidden.class_fills.retain(|(c, _)| !matches!(c, ClassRef::Value(v) if others.contains(v.as_str())));
        if let Some(fills) = fills {
            let copies = group.values.iter().filter(|v| others.contains(v.as_str()));
            hidden.class_fills.extend(copies.map(|v| (ClassRef::Value(v.clone()), fills.clone())));
        }
        // The saved opacities are by symbol, while they still match them, as Restore Fill needs.
        if let (Renderer::Unique { classes, .. }, true) = (&l.renderer, hidden.alphas.len() == now)
            && let Some(a) = at.and_then(|i| hidden.alphas.get(i).copied())
        {
            for ((k, _), alpha) in classes.iter().zip(&mut hidden.alphas) {
                // Every entry of a repeated value, the first one's too.
                if others.contains(k.as_str()) || *k == group.first {
                    if *alpha != a {
                        group.restyled.insert(k.clone());
                    }
                    *alpha = a;
                }
            }
        }
    }
    if !group.replaced.is_empty() {
        s.notify(
            format!(
                "{} class(es) lost the strokes or fills they had of their own, to match '{}'; Undo brings them back",
                group.replaced.len(),
                group.first
            ),
            false,
        );
    }
    if !group.restyled.is_empty() {
        s.notify(
            format!(
                "{} class(es) took the symbol of '{}' (colour, outline, size, marker or the opacity No Fill hid); Undo brings theirs back",
                group.restyled.len(),
                group.first
            ),
            false,
        );
    }
    if group.cut > 0 {
        s.notify(format!("The group's label was cut to at most {MAX_LABEL} characters; {} characters were left out", group.cut), false);
    }
    if group.relabelled > 0 {
        s.notify(
            format!("{} class(es) had a legend label of their own, replaced by '{}'; Undo brings them back", group.relabelled, group.label),
            false,
        );
    }
    Ok(json!({"label": group.label, "values": group.values}))
}

/// `layer.orderClasses`: Unique Values classes kept in the order given (#3319), or sorted again.
fn order_classes(s: &mut Session, p: &Value) -> CmdResult {
    let values = match (p.get("values"), p.get("by")) {
        (Some(_), Some(_)) => return Err("give values or by, not both".into()),
        (None, Some(by)) if by.as_str() == Some("name") => None,
        (Some(Value::Array(v)), None) if !v.is_empty() => Some(v.iter().map(class_value).collect::<Result<Vec<_>, _>>()?),
        _ => return Err("values is a list of Unique Values classes, or by is \"name\"".into()),
    };
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let (missing, moved) = l.renderer.order_classes(values.as_deref())?;
    // The opacities No Fill saved are by symbol, while they still match them: they move too.
    if let Some(h) = l.hidden_fills.as_mut().filter(|h| h.alphas.len() == moved.len() + 1) {
        let mut alphas: Vec<u8> = moved.iter().filter_map(|&i| h.alphas.get(i).copied()).collect();
        alphas.extend(h.alphas.last().copied());
        h.alphas = alphas;
    }
    let listed = match &l.renderer {
        Renderer::Unique { classes, .. } => {
            l.renderer.class_order().into_iter().filter_map(|i| classes.get(i).map(|c| c.0.clone())).collect()
        }
        _ => Vec::new(),
    };
    if !missing.is_empty() {
        // Counted, the first five named: a long list of values says how many, not all of them.
        let mut named = missing.iter().take(5).map(|v| format!("'{v}'")).collect::<Vec<_>>().join(", ");
        if missing.len() > 5 {
            named.push_str(&format!(" and {} more", missing.len() - 5));
        }
        s.notify(format!("{} value(s) with no class skipped: {named}", missing.len()), false);
    }
    Ok(json!({"classes": listed, "skipped": missing}))
}

/// These loaders interpret `layer` inside an external file/database, never as a map layer.
/// The selector remains frozen with its path/address, including the loader's empty default.
pub(crate) fn external_dataset_selector(command: &str) -> bool {
    matches!(
        command,
        "layer.addData"
            | "layer.addDataBytes"
            | "layer.addDatabase"
            | "info.fileColumns"
            | "layer.addUrl"
            | "layer.addDownload"
            | "layer.addDataText"
            | "service.add"
            | "service.coverage"
            | "identify.featureInfo"
    )
}

#[cfg(test)]
mod tests {
    use crate::Session;
    use serde_json::json;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_data_lands_zarr_by_contents_before_its_vector_suffix() {
        let dir = std::env::temp_dir().join(format!("rustgis-add-data-zarr-suffix-{}", std::process::id()));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Cleanup(dir);
        let mut prepared = Vec::new();
        for name in ["dem.zarr", "dem.parquet", "dem.fgb", "dem.geojson", "dem.vpc"] {
            let path = dir.0.join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join(".zarray"), br#"{"zarr_format":2,"shape":[2,2],"chunks":[2,2],"dtype":"<f4","compressor":null,"fill_value":0,"order":"C","filters":null}"#).unwrap();
            std::fs::write(path.join(".zattrs"), br#"{"_ARRAY_DIMENSIONS":["y","x"],"spatial:dimensions":["y","x"],"spatial:transform":[1.0,0.0,0.0,0.0,-1.0,2.0],"spatial:shape":[2,2]}"#).unwrap();
            std::fs::write(path.join("0.0"), [0; 16]).unwrap();
            let params = json!({"path":path,"stream":true,"crs":"EPSG:4326","qgisStyle":false});
            let mut s = Session::new(crate::Project::default());
            let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &params).unwrap();
            if ahead.reads() {
                prepared.push(name);
            }
            assert!(s.run("layer.addData", &params).is_ok(), "{name}");
        }
        assert!(prepared.is_empty(), "used a suffix-based reader for Zarr stores: {prepared:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn empty_database_losses_keep_dropped_features_and_suppress_assumed_crs() {
        use rustgis_data::loss::{LossCode, Note, Notes};
        let mut notes = Notes::new();
        notes.push(Note::loss(LossCode::AssumedCrs, "the geometry doesn't say its coordinate system; read as longitude/latitude"));
        notes.push(Note::loss(
            LossCode::DroppedFeature,
            "the column doesn't fix a coordinate system: 2 rows were left out because their SRID isn't EPSG:4326",
        ));
        notes.push("plain unchecked note");

        let kept = super::retained_empty_losses(&notes, "Parcels");
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0].loss, Some(LossCode::DroppedFeature));
        assert!(kept[0].text.starts_with("Parcels:") && kept[0].text.contains("2 rows were left out"), "{}", kept[0].text);

        // An empty unconstrained table with only an AssumedCrs note stays silent.
        let mut assumed_only = Notes::new();
        assumed_only.push(Note::loss(LossCode::AssumedCrs, "assumed lon/lat"));
        assert!(super::retained_empty_losses(&assumed_only, "Empty").is_empty());

        // A clean empty table emits nothing.
        assert!(super::retained_empty_losses(&Notes::new(), "Clean").is_empty());
    }

    /// An unconstrained PostGIS column whose first row is a point in EPSG:4326 and second is a
    /// polygon in EPSG:3857 reaches `layer.addDatabase` as two one-row layers. Each family's SRID
    /// is inferred from that family, rather than silently leaving out the polygon.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
    fn add_database_keeps_mixed_families_with_different_srids() {
        struct Cleanup(String, String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Ok(mut db) = postgres::Client::connect(&self.0, postgres::NoTls) {
                    let _ = db.batch_execute(&format!("DROP TABLE IF EXISTS public.{}", self.1));
                }
            }
        }

        let Ok(address) = std::env::var("RUSTGIS_TEST_POSTGIS") else { return };
        let direct = address.trim_start_matches("postgres:").to_string();
        let mut db = postgres::Client::connect(&direct, postgres::NoTls).unwrap_or_else(|e| panic!("{e}"));
        let table = format!("rustgis_add_mixed_srid_{}", std::process::id());
        let _cleanup = Cleanup(direct, table.clone());
        db.batch_execute(&format!(
            "CREATE TABLE public.{table} (id integer PRIMARY KEY, geom geometry); \
             INSERT INTO public.{table} VALUES \
             (1, ST_SetSRID(ST_Point(1, 2), 4326)), \
             (2, ST_SetSRID(ST_MakeEnvelope(0, 0, 1000, 1000), 3857))"
        ))
        .unwrap_or_else(|e| panic!("{e}"));

        let mut session = Session::new(crate::Project::default());
        let mark = session.notice_mark();
        let result = session
            .run("layer.addDatabase", &json!({"database": address, "layer": format!("public.{table}")}))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(result["features"].as_u64(), Some(2), "{result}");
        let mut layers: Vec<_> = session.map().layers.iter().map(|layer| (layer.dataset.geometry_type, layer.feature_count())).collect();
        layers.sort_by_key(|(geometry, _)| *geometry as u8);
        assert_eq!(layers.len(), 2, "{layers:?}");
        assert!(layers.contains(&(rustgis_data::GeometryType::Point, Some(1))), "{layers:?}");
        assert!(layers.contains(&(rustgis_data::GeometryType::Polygon, Some(1))), "{layers:?}");
        assert!(
            session.notices_since(mark).iter().all(|notice| notice.loss() != Some(rustgis_data::loss::LossCode::DroppedFeature)),
            "{:?}",
            session.notices_since(mark)
        );
    }

    /// A Shapefile's or GrADS descriptor's parts share one wait: run out before a part is asked
    /// for, it is the download's own deadline, a network timeout said with the large-file hint, its
    /// part's address after the code (#4972). Time left is given as it is.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_shared_wait_run_out_is_a_network_timeout() {
        use rustgis_data::error::ErrorCode;
        let e = super::shared_wait_left(std::time::Instant::now()).unwrap_err();
        assert_eq!(ErrorCode::from_message(&e), Some(ErrorCode::NetworkTimeout), "{e}");
        assert!(e.starts_with("[error.network-timeout] timed out (a large file: "), "{e}");
        let part = super::part_failed("https://x.test/roads.dbf", e.clone());
        assert!(part.starts_with("[error.network-timeout] https://x.test/roads.dbf: timed out (a large file: "), "{part}");
        let ahead = std::time::Instant::now() + std::time::Duration::from_secs(60);
        assert!(super::shared_wait_left(ahead).is_ok_and(|w| !w.is_zero()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn failed_gdal_fallback_preserves_causes_and_known_codes() {
        use rustgis_data::{DataError, error::ErrorCode as C};
        use std::io::{Error, ErrorKind};
        let native = DataError::Io(Error::new(ErrorKind::PermissionDenied, "native detail"));
        let final_io = DataError::Io(Error::new(ErrorKind::NotFound, "fallback detail"));
        let path = "[error.storage-full] roads.gdb";
        let final_message = final_io.with_context(path);
        let combined = super::gdal_fallback_error(path, &native, &final_message);
        assert_eq!(C::from_message(&combined), Some(C::FileNotFound));
        assert!(combined.contains(path) && combined.contains("native detail") && combined.contains("fallback detail"), "{combined}");
        let unknown = DataError::Format("unclassified fallback".into());
        let combined = super::gdal_fallback_error(path, &native, &unknown.with_context(path));
        assert_eq!(C::from_message(&combined), Some(C::PermissionDenied));
        assert!(combined.contains("native detail") && combined.contains("unclassified fallback"), "{combined}");
        let unclassified = DataError::Format("[error.read-only] native text".into());
        let combined = super::gdal_fallback_error(path, &unclassified, &unknown.with_context(path));
        assert_eq!(C::from_message(&combined), None, "{combined}");
        let combined = super::gdal_fallback_error(path, &unclassified, &final_message);
        assert_eq!(C::from_message(&combined), Some(C::FileNotFound));
        let other = DataError::Io(Error::other("other system failure"));
        let combined = super::gdal_fallback_error(path, &other, &unknown.with_context(path));
        assert_eq!(C::from_message(&combined), None, "{combined}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn geodatabase_failure_aggregation_keeps_only_a_shared_code() {
        use rustgis_data::error::ErrorCode as C;
        let missing = C::FileNotFound.message("missing table");
        let denied = C::PermissionDenied.message("unreadable raster");
        let path = "[error.storage-full] roads.gdb";
        for failures in
            [vec![missing.clone(), denied.clone()], vec![denied.clone(), missing.clone()], vec![missing.clone(), "plain failure".into()]]
        {
            let error = super::gdb_failed_error(path, &failures);
            assert_eq!(C::from_message(&error), None, "{error}");
            for failure in failures {
                assert!(error.contains(&failure), "{error}");
            }
        }
        let error = super::gdb_failed_error(path, &[missing.clone(), C::FileNotFound.message("missing raster")]);
        assert_eq!(C::from_message(&error), Some(C::FileNotFound));
        assert_eq!(super::gdb_failed_error(path, std::slice::from_ref(&missing)), missing);
        assert_eq!(C::from_message(&super::gdb_failed_error(path, &[])), None);
        // GDAL's version-check failure names the absolute source before its untyped error.
        let source = std::path::absolute(path).unwrap();
        let fallback = rustgis_data::DataError::Format(format!("{}: unsupported GDAL version", source.display()));
        let native = rustgis_data::DataError::Format("unclassified native failure".into());
        let error = super::gdal_fallback_error(path, &native, &fallback.with_context(path));
        assert_eq!(C::from_message(&error), None, "{error}");
    }

    /// A read made ahead is keyed without the address's password, and still by its address.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_database_reads_key_holds_no_password() {
        let key = |d: &str| super::database_key(&json!({"database": d, "layer": "roads"}));
        let one = key("postgresql://user:hunter2secret@db.example/gis");
        assert!(!one.contains("hunter2secret"), "{one}");
        assert!(one.contains("db.example"), "{one}");
        assert_eq!(one, key("postgresql://user:hunter2secret@db.example/gis"));
        assert_ne!(one, key("postgresql://user:another@db.example/gis"));
    }

    /// An Arc/Info grid's files, listed for the policy by its folder or its `hdr.adf`: the grid's own `.adf` files in
    /// its folder, so a guarded caller that can't be asked still adds it, and a folder too large to list is asked about.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_arc_info_grids_files_are_its_adf_files_by_either_spelling() {
        use crate::cmd::InputSource;
        let dir = std::env::temp_dir().join(format!("rustgis-grid-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let grid = dir.join("koppen");
        std::fs::create_dir_all(&grid).unwrap();
        for name in ["hdr.adf", "dblbnd.adf", "w001001.adf", "w001001x.adf", "prj.adf", "notes.txt"] {
            std::fs::write(grid.join(name), "x").unwrap();
        }
        let s = Session::new(crate::Project::default());
        let places = |p: serde_json::Value| super::add_data_inputs(&s.input_context(), &p).unwrap();
        // The folder itself, bound with them, then its `.adf` files: by either spelling.
        let all = [
            grid.clone(),
            grid.join("dblbnd.adf"),
            grid.join("hdr.adf"),
            grid.join("prj.adf"),
            grid.join("w001001.adf"),
            grid.join("w001001x.adf"),
        ];
        assert_eq!(places(json!({"path": grid})).file_places, Some(all.to_vec()));
        assert_eq!(places(json!({"path": grid, "qgisStyle": false})).file_places, Some(all.to_vec()));
        let header = grid.join("hdr.adf");
        assert_eq!(places(json!({"path": header, "qgisStyle": false})).file_places, Some(all.to_vec()));
        // The header, as any raster file, may have a style beside it: listed with the files unless that is turned off.
        let mut with_style = all.to_vec();
        with_style.push(super::super::qgis::style_path(&header));
        assert_eq!(places(json!({"path": header})).file_places, Some(with_style));
        // Folders of more than the limit are not looked through.
        for i in 0..super::FOLDER_LISTED {
            std::fs::create_dir(grid.join(format!("d{i}"))).unwrap();
        }
        assert_eq!(places(json!({"path": grid})).unlisted, crate::cmd::Unlisted::LargeFolder(grid.clone()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder holding an Arc/Info grid is read as one whatever its name ends in: Add Data prepares the raster's read,
    /// not the Parquet file its name suggests.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_grid_folder_named_like_parquet_is_prepared_as_a_raster() {
        let root = std::env::temp_dir().join(format!("rustgis-grid-ahead-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Names that send a file to the Parquet, photo or PDF reading.
        for name in ["elevation.parquet", "x.jpg", "x.png", "x.pdf"] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("hdr.adf"), "x").unwrap();
            let path = dir.display().to_string();
            let work = super::add_data_ahead(&json!({"path": path, "layer": "1"}), false).expect("a read is prepared");
            assert_eq!(work.key(), super::super::raster::read_key(&path, None, false, true, false, None), "{name}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder holding an Arc/Info grid is not an Esri package or a table beside a Shapefile, whatever its name ends in, and
    /// the folder and its `hdr.adf` are sent the same way: ordinary packages and DBF files keep their routes (#4633).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_grid_folder_named_like_a_package_or_a_dbf_table_is_prepared_as_a_raster() {
        let root = std::env::temp_dir().join(format!("rustgis-grid-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for name in ["rain.lpk", "x.LPKX", "x.ppkx", "x.dbf"] {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("hdr.adf"), "x").unwrap();
            // A Shapefile beside the folder, as a table of the same name has.
            std::fs::write(root.join("x.shp"), "x").unwrap();
            let folder = dir.display().to_string();
            let header = dir.join("hdr.adf").display().to_string();
            for path in [&folder, &header] {
                assert!(!super::super::packages::is_package(path), "{name}: {path}");
            }
            let key = super::super::raster::read_key(&folder, None, false, true, false, None);
            for path in [&folder, &header] {
                let work = super::add_data_ahead(&json!({"path": path}), false).expect("a read is prepared");
                assert_eq!(work.key(), key, "{name}: {path}");
            }
        }
        // A package by its name is still one, and a table beside a Shapefile still opens it.
        let package = root.join("real.lpk");
        std::fs::write(&package, "x").unwrap();
        assert!(super::super::packages::is_package(&package.display().to_string()));
        let table = root.join("x2.dbf");
        std::fs::write(&table, "x").unwrap();
        std::fs::write(root.join("x2.shp"), "x").unwrap();
        // The table's read is the Shapefile's: nothing is prepared as a raster, and a grid check doesn't take it.
        assert!(!rustgis_data::raster::aig::is_grid_path(&table.display().to_string()));
        assert!(rustgis_data::io::shapefile_for_dbf(&table).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An Arc/Info grid takes no coordinate system, so a `"crs"` given changes neither the key of the read made before the
    /// command nor the one the command looks it up by, whichever spelling of the grid is named (a folder called `x.asc`
    /// is an ASCII grid's name too) (#4633).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_crs_given_for_a_grid_is_left_out_of_its_read_key_for_both_spellings() {
        let root = std::env::temp_dir().join(format!("rustgis-grid-crs-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("elevation.asc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hdr.adf"), "x").unwrap();
        let folder = dir.display().to_string();
        let header = dir.join("hdr.adf").display().to_string();
        let key = super::super::raster::read_key(&folder, None, false, true, false, None);
        for path in [&folder, &header] {
            let p = json!({"path": path, "crs": "EPSG:4326"});
            assert_eq!(super::super::raster::given_crs_of_path(&p, path, false), Ok(None), "{path}");
            let work = super::add_data_ahead(&p, false).expect("a read is prepared");
            assert_eq!(work.key(), key, "{path}");
        }
        // Bytes have only a name: an upload called like a grid folder that is here keeps its crs, TIFF or ASCII.
        let p = json!({"crs": "EPSG:4326"});
        assert_eq!(super::super::raster::given_crs(&p, &folder, false), Ok(Some("EPSG:4326")));
        assert_eq!(super::super::raster::given_crs(&p, "dem.tif", false), Ok(Some("EPSG:4326")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A native raster's files are it and the files of its base name beside it, each once, in any
    /// case; a folder past the limit leaves them unlisted, so the call asks (#3985).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_rasters_files_are_it_and_its_sidecars() {
        let dir = std::env::temp_dir().join(format!("rustgis-raster-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tif = dir.join("dem.tif");
        for name in ["dem.tif", "DEM.TFW", "Dem.tif.aux.xml", "dem2.tif", "other.prj"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        // Sorted by name, not in the folder's order (NTFS lists `dem.tif` before `Dem.tif.aux.xml`).
        let expected = [dir.join("DEM.TFW"), dir.join("Dem.tif.aux.xml"), dir.join("dem.tif")];
        assert_eq!(super::raster_file_places(&tif, 10).unwrap(), expected);
        // Five entries: past a limit of four, nothing is listed, and the folder is the reason.
        assert_eq!(super::raster_file_places(&tif, 4), Err(crate::cmd::Unlisted::LargeFolder(dir.clone())));
        // A folder that can't be read keeps the generic reason.
        assert_eq!(super::raster_file_places(&dir.join("absent").join("dem.tif"), 10), Err(crate::cmd::Unlisted::Unknown));
        assert!(super::native_raster(&tif) && !super::native_raster(&dir.join("map.pdf")));
        // A final capital sigma lowers the same in the raster's name and its sidecar's.
        let greek = dir.join("ΟΣ.png");
        std::fs::write(&greek, "x").unwrap();
        std::fs::write(dir.join("ΟΣ.pgw"), "x").unwrap();
        assert!(super::raster_file_places(&greek, 10).unwrap().contains(&dir.join("ΟΣ.pgw")));
        // A GrADS descriptor's data file may have any name: its files aren't listed, so it asks.
        let ctl = dir.join("rain.CTL");
        std::fs::write(&ctl, "DSET ^other.bin").unwrap();
        std::fs::write(dir.join("rain.bin"), "x").unwrap();
        assert!(super::native_raster(&ctl));
        assert_eq!(super::read_file_places(&ctl), Err(crate::cmd::Unlisted::Unknown));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A raster named with no folder (`dem.tif`) is listed once, though the folder gives it as
    /// `./dem.tif`. Run in its own process, which changes the working folder.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_raster_with_no_folder_is_listed_once() {
        if crate::tests::isolate_process_test("cmd::layer::tests::a_raster_with_no_folder_is_listed_once") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-raster-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dem.tif"), "x").unwrap();
        std::fs::write(dir.join("dem.tfw"), "x").unwrap();
        std::env::set_current_dir(&dir).unwrap();
        let mut names: Vec<_> = super::raster_file_places(std::path::Path::new("dem.tif"), 10)
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["dem.tfw", "dem.tif"]);
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Add Data lists the style beside a file with the file's own files, whether or not one is
    /// there, since one may be written after the add is approved; with the style turned off it
    /// lists the file's own alone.
    #[test]
    fn add_datas_files_list_the_style_beside_the_file() {
        use crate::cmd::InputSource;
        let dir = std::env::temp_dir().join(format!("rustgis-style-beside-places-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sites.geojson");
        std::fs::write(&file, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let s = Session::new(crate::Project::default());
        let path = file.display().to_string();
        let places = |p: serde_json::Value| super::add_data_inputs(&s.input_context(), &p).unwrap().file_places;
        let with_style = Some(vec![file.clone(), dir.join("sites.qml")]);
        // No style yet: still listed, as one may be written before the read.
        assert_eq!(places(json!({"path": path})), with_style);
        std::fs::write(dir.join("sites.qml"), "<qgis/>").unwrap();
        assert_eq!(places(json!({"path": path})), with_style);
        assert_eq!(places(json!({"path": path, "qgisStyle": false})), Some(vec![file.clone()]));
        std::fs::remove_file(dir.join("sites.qml")).unwrap();
        assert_eq!(places(json!({"path": path, "qgisStyle": false})), Some(vec![file.clone()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A raster in a folder too large to list keeps that reason over the QGIS style's: leaving the
    /// style unread wouldn't let its files be listed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_large_folder_is_add_datas_reason_over_a_style() {
        use crate::cmd::InputSource;
        let dir = std::env::temp_dir().join(format!("rustgis-large-folder-style-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tif = dir.join("dem.tif");
        std::fs::write(&tif, "x").unwrap();
        std::fs::write(dir.join("dem.qml"), "<qgis/>").unwrap();
        // Folders, not files: the entries count, and folders are quicker to make.
        for i in 0..super::FOLDER_LISTED {
            std::fs::create_dir(dir.join(format!("d{i}"))).unwrap();
        }
        let s = Session::new(crate::Project::default());
        let inputs = super::add_data_inputs(&s.input_context(), &json!({"path": tif})).unwrap();
        assert_eq!(inputs.unlisted, crate::cmd::Unlisted::LargeFolder(dir.clone()));
        // A Shapefile's parts in such a folder aren't listed either, for the same reason.
        let shp = dir.join("roads.shp");
        std::fs::write(&shp, "x").unwrap();
        assert_eq!(super::read_file_places(&shp), Err(crate::cmd::Unlisted::LargeFolder(dir.clone())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A GDAL conversion's parts say their Z or M values once for each kind: a part alone in a
    /// fresh conversion's words, several counted together; parts without any say nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_conversion_says_its_parts_z_and_m_once_for_each_kind() {
        let part = |name: &str, zm_dropped: u64, zm_unknown: bool| rustgis_data::source::gdal::Converted {
            path: std::path::PathBuf::new(),
            name: name.into(),
            layer: "roads".into(),
            family: None,
            unprojected: false,
            in_lonlat: false,
            zm_dropped,
            zm_unknown,
            zm_declared: false,
        };
        let (lost, unknown) = super::zm_notices("f.kml", &[part("roads (Point)", 2, false), part("roads (Line)", 3, false)]);
        assert_eq!(
            lost.as_deref(),
            Some(
                "f.kml: GDAL: 2 layers ('roads (Point)', 'roads (Line)') contain Z or M coordinates on 5 source feature(s); conversion keeps only XY coordinates"
            )
        );
        assert_eq!(unknown, None);
        let (lost, unknown) =
            super::zm_notices("f.kml", &[part("a", 1, false), part("b", 0, true), part("c", 0, true), part("d", 0, false)]);
        assert!(lost.is_some_and(|t| t.starts_with("f.kml: GDAL: 'a' contains Z or M coordinates on 1 source feature(s)")));
        assert!(unknown.is_some_and(|t| t.starts_with("f.kml: GDAL: 2 layers ('b', 'c'): an unknown number")));
        assert_eq!(super::zm_notices("f.kml", &[part("d", 0, false)]), (None, None));
        // A part whose count failed is taken as having lost them when its layer declares them.
        let declared = rustgis_data::source::gdal::Converted { zm_declared: true, ..part("e", 0, true) };
        let parts = super::gdal_parts(vec![declared, part("f", 0, true), part("g", 4, false)], "f.kml", None);
        assert_eq!(parts.iter().map(|p| p.zm_dropped).collect::<Vec<_>>(), [true, false, true]);
    }

    /// A payload can start beyond the sniff budget; only root keys decide the route.
    #[test]
    fn json_head_stops_before_payloads() {
        for head in [
            br#"{"type":"FeatureCollection","features":["#.as_slice(),
            br#"{"metadata":{"type":"CityJSON","CityObjects":{}},"type":"FeatureCollection""#,
        ] {
            assert!(!super::json_city_model_head(head));
        }
        for head in [
            br#"{"type":"CityJSON","CityObjects":{"#.as_slice(),
            br#"{"CityObjects":{"#,
            br#"{"features":["#,
            br#"{"metadata":{"description":"unfinished"#,
        ] {
            assert!(super::json_city_model_head(head));
        }
    }

    /// A CityJSON extension named features cannot decide the format before its root type.
    #[test]
    fn json_head_preserves_cityjson_extension_members() {
        let text = r#"{"features":[],"type":"CityJSON","CityObjects":{},"version":"2.0","vertices":[]}"#;
        assert!(rustgis_data::cityjson::looks_like_cityjson(text));
        assert!(super::json_city_model_head(text.as_bytes()));
        let large_extension = format!("{{\"features\":[\"{}", "x".repeat(64 << 10));
        assert!(super::json_city_model_head(large_extension.as_bytes().get(..64 << 10).unwrap()));
    }

    /// Listing GeoJSON never reads its full payload merely to rule out a city model.
    #[test]
    fn listing_json_layers_only_reads_the_head() {
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-json-head-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("points.json");
        let mut bytes = br#"{"type":"FeatureCollection","features":[]}"#.to_vec();
        bytes.resize(128 << 10, b' ');
        std::fs::write(&path, bytes).unwrap();
        let capture = rustgis_data::provenance::Capture::start();
        let mut s = crate::Session::new(Default::default());
        let out = s.run("info.fileLayers", &serde_json::json!({"path":path})).unwrap();
        assert_eq!(out["layers"], serde_json::json!(["points"]));
        let inputs = capture.inputs();
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0].sha256.is_none(), "a whole-file read was captured");
    }

    /// File-wide OSM omissions survive selecting polygons, inline, uploaded or read ahead.
    #[test]
    fn named_osm_layers_keep_omission_notices() {
        use base64::Engine;
        use rustgis_data::GeometryType;
        struct Dir(std::path::PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-osm-picked-notices-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("named.osm.pbf");
        for (bytes, lossy) in [
            (&include_bytes!("../../testdata/reading-losses/hole-clean-with-point.osm.pbf")[..], false),
            (&include_bytes!("../../testdata/reading-losses/hole-missing-member-with-point.osm.pbf")[..], true),
        ] {
            let native = rustgis_data::osm::read("named.osm.pbf", bytes).unwrap();
            assert_eq!(native.len(), 2);
            let expected = &native[1].0;
            assert_eq!(expected.geometry_type, GeometryType::Polygon);
            std::fs::write(&path, bytes).unwrap();
            for picked in [false, true] {
                for route in ["ahead", "path", "bytes"] {
                    let mut s = Session::new(crate::Project::default());
                    let mark = s.notice_mark();
                    let mut params = if route == "bytes" {
                        json!({"fileName": "named.osm.pbf", "data": base64::engine::general_purpose::STANDARD.encode(bytes)})
                    } else {
                        json!({"path": path})
                    };
                    if picked {
                        params["layer"] = json!(expected.name);
                    }
                    match route {
                        "ahead" => {
                            let ahead = crate::cmd::reads::read_ahead(&mut s, "layer.addData", &params).unwrap();
                            assert!(ahead.reads());
                            let read = ahead.run(&rustgis_analysis::control::Control::new()).unwrap();
                            crate::cmd::reads::read_land(&mut s, read).unwrap();
                        }
                        "path" => {
                            s.run("layer.addData", &params).unwrap();
                        }
                        _ => {
                            s.run("layer.addDataBytes", &params).unwrap();
                        }
                    }
                    assert_eq!(s.map().layers.len(), if picked { 1 } else { 2 });
                    let actual = &s.map().layers.iter().find(|l| l.dataset.geometry_type == GeometryType::Polygon).unwrap().dataset;
                    assert_eq!(actual.fields, expected.fields);
                    assert_eq!(actual.features.iter().collect::<Vec<_>>(), expected.features.iter().collect::<Vec<_>>());
                    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
                    let expected_notice =
                        if lossy { vec!["1 OSM relation member way was omitted because it is unavailable"] } else { vec![] };
                    assert_eq!(said, expected_notice, "route={route}, picked={picked}");
                }
            }
        }
    }

    /// A KML read ahead lands only when its file is still the one read, and one not read ahead
    /// that is now past the size read whole isn't read on the window's thread.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_large_kml_read_ahead_lands_only_unchanged() {
        let dir = std::env::temp_dir().join(format!("rustgis-kml-landing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.kml");
        let placemark = "<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>";
        let kml = |n: usize| format!(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>{}</Document></kml>"#, placemark.repeat(n));
        std::fs::write(&path, kml(1)).unwrap();
        let path_s = path.to_str().unwrap();
        let p = json!({"path": path_s});
        rustgis_data::kml::with_reads_from_file_above(0, || {
            let mut s = Session::new(crate::Project::default());
            let land = |s: &mut Session, read| crate::cmd::reads::taking(s, &super::kml_key(path_s), read, |s| s.run("layer.addData", &p));
            land(&mut s, super::read_kml_file(&p, path_s)).unwrap();
            let read = super::read_kml_file(&p, path_s);
            std::fs::write(&path, kml(2)).unwrap();
            let e = land(&mut s, read).unwrap_err();
            assert!(e.ends_with("it changed while it was read; add it again"), "{e}");
            s.statistics_need_read_ahead(true);
            let e = s.run("layer.addData", &p).unwrap_err();
            assert!(e.ends_with("too large to read on the window thread; add it again"), "{e}");
            s.statistics_need_read_ahead(false);
            s.run("layer.addData", &p).unwrap();
            assert_eq!(s.map().layers.len(), 2);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Overlays left out for their pictures' size are said, with the budget; none, nothing said.
    #[test]
    fn overlays_left_out_for_their_pictures_are_said_and_none_otherwise() {
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        assert!(super::overlays_drawn(&mut s, "a.kmz", (Vec::new(), 0, 0), false).unwrap().is_empty());
        assert!(s.notices_since(mark).is_empty(), "nothing left out, nothing said");
        let mark = s.notice_mark();
        super::overlays_drawn(&mut s, "a.kmz", (Vec::new(), 0, 2), false).unwrap();
        assert_eq!(s.notices_since(mark)[0].loss(), Some(rustgis_data::loss::LossCode::DroppedFeature));
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, ["a.kmz: 2 ground overlays left out: their pictures don't fit in the memory left to read them"]);
        // Picking a layer or failing to read overlays reports DroppedFeature too.
        let mark = s.notice_mark();
        super::overlays_left_out(&mut s, "a.kmz", Ok((Vec::new(), 1, 0)));
        super::overlays_left_out(&mut s, "a.kmz", Err("bad archive".into()));
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)));
    }

    /// Pictures drawn within the room a read from the file leaves: one that fits is drawn and
    /// takes from the room; one whose decoded size (including an anisotropic rotated grid) or
    /// file doesn't fit is left out, counted in the one notice, and the others are drawn all the
    /// same.
    #[test]
    fn overlays_are_drawn_within_the_room_left() {
        let mut red = tiny_skia::Pixmap::new(64, 64).unwrap();
        red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
        let png = red.encode_png().unwrap();
        let overlay = |name: &str| rustgis_data::kml::GroundOverlay {
            name: name.into(),
            href: "red.png".into(),
            bbox: [10.0, 40.0, 11.0, 41.0],
            rotation: 0.0,
        };
        let found = || (vec![(overlay("A"), Some(png.clone())), (overlay("B"), Some(png.clone()))], 0, 0);
        // Room for both, for one, and for none (KMZ bytes were already deducted by `Doc::pictures`).
        let decoded = 64 * 64 * (4 + 16);
        let kept = 64 * 64 * 4 * 4;
        for (room, drawn) in [(Some(usize::MAX), 2), (None, 2), (Some(decoded + kept - 1), 1), (Some(decoded - 1), 0)] {
            let (out, note) = super::draw_overlays("big.kmz", found(), false, room).unwrap();
            assert_eq!(out.len(), drawn, "{room:?}");
            match 2 - drawn {
                0 => assert_eq!(note, None, "{room:?}"),
                n => assert_eq!(
                    note.as_deref(),
                    Some(
                        format!("big.kmz: {n} ground overlays left out: their pictures don't fit in the memory left to read them").as_str()
                    )
                ),
            }
        }
        // A rotated anisotropic overlay whose output grid exceeds 2x input pixels is budgeted by
        // its actual rotated grid (64x64 on a 10:1 box at 45 deg -> ~50x498 = ~24,900 cells).
        let turned =
            rustgis_data::kml::GroundOverlay { name: "Turned".into(), href: "red.png".into(), bbox: [0.0, 0.0, 10.0, 1.0], rotation: 45.0 };
        let (out, note) = super::draw_overlays("big.kmz", (vec![(turned, Some(png.clone()))], 0, 0), false, Some(64 * 64 * 36)).unwrap();
        assert!(out.is_empty() && note.is_some_and(|n| n.contains("1 ground overlays left out")));
        // A plain KML's picture beside it, sized by its file before it is read.
        let dir = std::env::temp_dir().join(format!("rustgis-overlay-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("red.png"), &png).unwrap();
        let kml = dir.join("big.kml").display().to_string();
        let beside = || (vec![(overlay("A"), None)], 0, 0);
        assert_eq!(super::draw_overlays(&kml, beside(), true, Some(usize::MAX)).unwrap().0.len(), 1);
        let (out, note) = super::draw_overlays(&kml, beside(), true, Some(png.len() - 1)).unwrap();
        assert!(out.is_empty() && note.is_some_and(|n| n.contains("1 ground overlays left out")));
        // Cancel stops the drawing, said as a cancel, not as a picture that couldn't be read.
        let _stopped = rustgis_data::progress::also_stop_when(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        assert!(matches!(super::draw_overlays("big.kmz", found(), false, None), Err(rustgis_data::DataError::Cancelled)));
        let mut s = Session::new(crate::Project::default());
        assert!(super::overlays_drawn(&mut s, "big.kmz", found(), false).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Refuses a sparse KML past the floor when listing its layers, before reading its bytes.
    #[test]
    fn oversized_kml_reports_limit_and_alternatives() {
        let dir = std::env::temp_dir().join(format!("rustgis-kml-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("permits.kml");
        // A KML is read as it is added, on the UI thread: within the floor, whatever the memory.
        let limit = rustgis_data::io::BYTES_FLOOR;
        std::fs::File::create(&path).unwrap().set_len(crate::cmd::raster::MAX_UPLOAD_BYTES as u64 + 1).unwrap();
        let params = json!({"path": path});
        let path = path.to_str().unwrap();
        let mut session = Session::new(crate::Project::default());
        let check = |error: String| {
            let limit = (limit >> 20).to_string();
            assert_eq!(
                rustgis_data::io::file_size_error_args(&error),
                Some((path, limit.as_str(), rustgis_data::io::FileSizeAdvice::Vector)),
                "{error}"
            );
            assert!(error.contains("Split it into smaller files") && error.contains("FlatGeobuf"), "{error}");
        };
        // Add Data on the desktop reads a KML past the floor from its file, so this one, all NULs,
        // is refused for its one run of text; listing its layers still reads it whole.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let e = session.run("layer.addData", &params).unwrap_err();
            assert!(e.contains("the whole-read budget leaves for it") && rustgis_data::io::file_size_error_args(&e).is_none(), "{e}");
        }
        #[cfg(target_arch = "wasm32")]
        check(session.run("layer.addData", &params).unwrap_err());
        check(session.run("info.fileLayers", &params).unwrap_err());
        #[cfg(not(target_arch = "wasm32"))]
        check(super::read_layers_file(&params, path).err().unwrap());
        assert!(session.map().layers.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The desktop reads a zip ahead, off the UI thread, with the columns given as Add Data does (#3062).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_read_ahead_of_a_zip_gives_its_tables_the_columns_given() {
        let dir = std::env::temp_dir().join(format!("rustgis-read-ahead-zip-columns-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.zip");
        let zip = rustgis_data::zip::write(&[
            ("a.csv".into(), b"id,LongitudeOR,LatitudeOR\n1,10,20\n2,11,21\n".to_vec()),
            ("notes.csv".into(), b"id,name\n5,x\n".to_vec()),
        ])
        .unwrap();
        std::fs::write(&path, zip).unwrap();
        let path = path.display().to_string();
        let (_, reads) = super::read_layers_file(&json!({"path": path, "x": "LongitudeOR", "y": "LatitudeOR"}), &path).unwrap();
        let points: Vec<(String, usize)> = reads
            .iter()
            .filter(|r| r.dataset.geometry_type == rustgis_data::GeometryType::Point)
            .map(|r| (r.dataset.name.clone(), r.dataset.features.len()))
            .collect();
        assert_eq!(points, [("a".to_string(), 2)]);
        assert!(
            reads
                .iter()
                .flat_map(|r| r.report.messages.iter())
                .any(|m| m.as_str().contains("used by 1 of 2 tables") && m.as_str().contains("notes.csv")),
            "the notice stays"
        );
        // With a coordinate system too, and without any option, a zip reads as before.
        let (_, with_crs) =
            super::read_layers_file(&json!({"path": path, "x": "LongitudeOR", "y": "LatitudeOR", "crs": "EPSG:4326"}), &path).unwrap();
        assert!(with_crs.iter().any(|r| r.dataset.geometry_type == rustgis_data::GeometryType::Point));
        let (_, plain) = super::read_layers_file(&json!({"path": path}), &path).unwrap();
        assert!(plain.iter().all(|r| r.dataset.geometry_type == rustgis_data::GeometryType::None));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn zip_and_dxf_crs_refusals_match_inline_reads() {
        let dir = std::env::temp_dir().join(format!("rustgis-ahead-crs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = rustgis_data::zip::write(&[("points.csv".into(), b"x,y\n1,2\n".to_vec())]).unwrap();
        for (name, bytes) in [("points.zip", zip), ("drawing.dxf", b"0\nEOF\n".to_vec())] {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let path = path.to_str().unwrap();
            let params = json!({"path": path, "crs": "EPSG:bogus"});
            let mut session = Session::new(crate::Project::default());
            let inline = session.run("layer.addData", &params).unwrap_err();
            let ahead = if name.ends_with(".zip") { super::read_layers_file(&params, path) } else { super::read_dxf_file(&params, path) }
                .err()
                .unwrap();
            assert_eq!(rustgis_data::error::ErrorCode::from_message(&ahead), Some(rustgis_data::error::ErrorCode::InvalidCrs));
            assert_eq!(ahead, inline, "{name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A URL a web document restricted to public addresses stays restricted when a later request
    /// comes from a local origin: its blocking download goes through the public agent, which
    /// refuses a local address before connecting (#2055).
    #[test]
    fn a_public_restriction_holds_for_a_blocking_download_from_a_local_origin() {
        let url = "http://127.0.0.1:1/rustgis-restricted-download.dat";
        crate::render::rustgis_tiles::cache::restrict_to_public(url);
        let mut s = Session::new(crate::sample::world_project());
        let e = s
            .run("layer.addUrl", &json!({"url": url, "from": "http://127.0.0.1:9/doc", "fromDocument": false}))
            .expect_err("a public restriction must refuse the local address");
        assert!(e.contains("local network"), "{e}");
    }
    #[test]
    fn false_document_flag_cannot_widen_a_public_origin() {
        let params = json!({"from": "https://catalog.example/item", "fromDocument": false});
        let (origin, public) = super::request_origin(&params).unwrap();
        assert!(public);
        assert_eq!(super::origin_ceiling(origin, public), crate::render::rustgis_tiles::address::Reach::Public);
    }
    #[test]
    fn observed_local_asset_reach_cannot_be_granted_by_json() {
        use crate::render::rustgis_tiles::address::{Origin, Reach};
        let mut s = Session::new(crate::Project::default());
        let from = "https://catalog.corp.example/item.json";
        let asset = "http://10.0.0.5/scene.geojson";
        let p = json!({"url":asset,"from":from,"fromDocument":false});
        assert!(super::request_origin_for(&s, &p).unwrap().1);
        let origin = Origin::connected(from, "10.0.0.5".parse().unwrap()).unwrap();
        s.remember_document_asset(asset, origin).unwrap();
        let (origin, public) = super::request_origin_for(&s, &p).unwrap();
        assert!(!public);
        assert_eq!(super::origin_ceiling(origin, public), Reach::Local);
        let other = json!({"url":"http://10.0.0.6/other.geojson","from":from,"fromDocument":false});
        assert!(super::request_origin_for(&s, &other).unwrap().1);
        let public = json!({"url":asset,"from":from,"fromDocument":true});
        assert!(super::request_origin_for(&s, &public).unwrap().1);
    }
    #[test]
    fn observed_asset_allowances_do_not_cross_project_generations() {
        use crate::render::rustgis_tiles::address::Origin;
        let mut s = Session::new(crate::Project::default());
        let from = "https://project-scoped.corp.example/item.json";
        let asset = "http://10.0.0.5/project-scoped.geojson";
        let p = json!({"url":asset,"from":from,"fromDocument":false});
        let origin = Origin::connected(from, "10.0.0.5".parse().unwrap()).unwrap();
        s.remember_document_asset(asset, origin.clone()).unwrap();
        s.remember_document_asset("http://10.0.0.5/another.geojson", origin.clone()).unwrap();
        assert!(!super::request_origin_for(&s, &p).unwrap().1);
        s.run("project.new", &json!({})).unwrap();
        assert!(super::request_origin_for(&s, &p).unwrap().1);
        let normalized = super::asset_request_params(&mut s, &p).unwrap().into_owned();
        assert!(normalized.get("anonymous").is_none(), "stale registrations must not change normalization");
        assert!(s.run_leaving_downloads("layer.addUrl", &p).unwrap_err().contains("local network"));
        assert!(s.take_url_requests().is_empty());
        s.remember_document_asset(asset, origin).unwrap();
        assert_eq!(s.document_assets.0, s.opened);
        assert_eq!(s.document_assets.1.len(), 1, "a new project's registration releases the previous project's table and budget");
        assert!(!super::request_origin_for(&s, &p).unwrap().1);
    }

    #[test]
    fn registered_assets_accept_only_an_explicit_live_native_login() {
        use crate::render::rustgis_tiles::address::Origin;
        let mut s = Session::new(crate::Project::default());
        let from = "https://catalog.example/item.json";
        let asset = "https://assets.example/scene.geojson";
        s.remember_document_asset(asset, Origin::named(from)).unwrap();
        let spaced = json!({"url":format!("  {asset}  "),"from":from});
        assert!(super::request_origin_for(&s, &spaced).is_ok());
        let connection = s
            .run("connection.new", &json!({"kind":"ogcapi","address":"https://assets.example","auth":"header","keyName":"X-Key"}))
            .unwrap();
        s.run("connection.login", &json!({"id":connection["id"],"apiKey":"synthetic-registered-asset"})).unwrap();
        let plain = json!({"url":asset,"from":from,"connection":connection["id"]});
        assert!(super::request_origin_for(&s, &plain).is_ok());
        let mut implicit = plain.clone();
        implicit.as_object_mut().unwrap().remove("connection");
        assert!(super::request_origin_for(&s, &implicit).is_ok());
        let anonymous = super::asset_request_params(&mut s, &implicit).unwrap().into_owned();
        assert_eq!(anonymous["url"], implicit["url"], "normalization cannot invent a login selection");
        assert!(anonymous.get("connection").is_none());
        assert!(super::request_origin_for(&s, &anonymous).is_ok());
        let bound = super::asset_request_params(&mut s, &plain).unwrap().into_owned();
        assert_ne!(bound["url"], plain["url"]);
        assert!(super::request_origin_for(&s, &bound).is_ok());
        let mut unselected = bound.clone();
        unselected.as_object_mut().unwrap().remove("connection");
        assert!(super::request_origin_for(&s, &unselected).is_err());
        unselected["connection"] = json!("another-connection");
        assert!(super::request_origin_for(&s, &unselected).is_err());
        s.run("connection.logout", &json!({"id":connection["id"]})).unwrap();
        assert!(super::request_origin_for(&s, &bound).is_err());
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod geodatabase_tests {
    use super::LiveTable;

    /// A folder removed when dropped. Kept here rather than in each test, so the CI script that
    /// finds `test_runs()` callers sees each test function as the caller.
    #[cfg(not(target_arch = "wasm32"))]
    struct Dir(std::path::PathBuf);

    #[cfg(not(target_arch = "wasm32"))]
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    use rustgis_data::source::geodatabase::{Item, ItemKind, Versioning};
    use rustgis_data::source::sqlserver::{GdbListing, Table};

    fn class(name: &str, shape: Option<&str>) -> Item {
        Item {
            name: format!("utility.gis.{name}"),
            schema: "gis".into(),
            table: name.to_uppercase(),
            kind: ItemKind::FeatureClass,
            dataset: None,
            alias: Some(format!("{name} (alias)")),
            shape_column: shape.map(str::to_string),
            field_aliases: Vec::new(),
            versioning: Versioning::Unversioned,
            definition_ok: true,
            family: None,
            archived: false,
            rowid_column: None,
            srid: None,
        }
    }

    fn spatial(table: &str, column: &str, several: bool) -> Table {
        Table {
            schema: "gis".into(),
            name: table.into(),
            column: column.into(),
            kind: "geometry".into(),
            current: false,
            several,
            alias: None,
            dataset: None,
            short: None,
        }
    }

    /// A class named with its column, as a table of several is labelled, is still the class.
    #[test]
    fn a_class_named_with_its_column_keeps_its_alias() {
        assert_eq!(super::split_column("gis.MAINS:SHAPE"), ("gis.MAINS", Some("SHAPE")));
        assert_eq!(super::split_column("gis.MAINS"), ("gis.MAINS", None));
        assert_eq!(super::split_column("gis.MAINS:"), ("gis.MAINS:", None));
        let item = class("Mains", Some("SHAPE"));
        let tables = [spatial("MAINS", "EXTRA", true), spatial("MAINS", "SHAPE", true)];
        for (column, expected) in [("shape", "SHAPE"), ("EXTRA", "EXTRA")] {
            let t = super::class_table(&item, &tables, Some(column)).unwrap();
            assert_eq!((t.column.as_str(), t.alias.as_deref(), t.short.as_deref()), (expected, Some("Mains (alias)"), Some("Mains")));
        }
        let e = super::class_table(&item, &tables, Some("NOPE")).unwrap_err().to_string();
        assert!(e.contains("utility.gis.Mains has no geometry or geography column 'NOPE'"), "{e}");
    }

    /// A class read from a column other than its registered shape column says so; one read from
    /// its shape column, or that registers none, says nothing.
    #[test]
    fn a_class_read_from_another_column_says_so() {
        let item = class("Mains", Some("SHAPE"));
        let t = super::class_table(&item, &[spatial("MAINS", "EXTRA", false)], None).unwrap();
        assert_eq!(t.column, "EXTRA");
        let entry = super::fallback(&item, &t);
        assert_eq!(entry.as_deref(), Some("utility.gis.Mains (EXTRA, not SHAPE)"));
        assert_eq!(super::fallback(&item, &spatial("MAINS", "shape", false)), None);
        assert_eq!(super::fallback(&class("Mains", None), &spatial("MAINS", "EXTRA", false)), None);
        // One notice for all of them, with a count, naming the first few.
        assert_eq!(super::fallbacks_note(&[]), None);
        assert_eq!(
            super::fallbacks_note(&entry.into_iter().collect::<Vec<_>>()).as_deref(),
            Some(
                "1 feature class is read from a spatial column other than the shape column it registers, which isn't a geometry or geography column: utility.gis.Mains (EXTRA, not SHAPE)"
            )
        );
        let many: Vec<String> = (0..7).map(|n| format!("C{n} (EXTRA, not SHAPE)")).collect();
        let note = super::fallbacks_note(&many).unwrap();
        assert!(note.starts_with("7 feature classes are read from a spatial column other than the shape column they register"), "{note}");
        assert!(note.ends_with(": C0 (EXTRA, not SHAPE), C1 (EXTRA, not SHAPE), C2 (EXTRA, not SHAPE), C3 (EXTRA, not SHAPE), C4 (EXTRA, not SHAPE) and 2 more"), "{note}");
    }

    /// What a geodatabase add leaves is part of the error when the add fails (a failed command's
    /// notices are withdrawn), and an error with nothing left is unchanged.
    #[test]
    fn a_failed_geodatabase_add_still_says_what_it_left() {
        assert_eq!(super::with_left("db: no tables with a geometry column".into(), &[]), "db: no tables with a geometry column");
        let left = [super::unadded_note(3), "1 feature class was left out: SDEBINARY: Orphans".to_string()];
        assert_eq!(
            super::with_left("db: no tables with a geometry column".into(), &left),
            "db: no tables with a geometry column; 3 tables not added; add one by name with \"layer\"; 1 feature class was left out: SDEBINARY: Orphans"
        );
    }

    /// A column asked for by name is the one wanted: only the class's own choice of another
    /// column than its shape column is said.
    #[test]
    fn a_column_asked_for_by_name_is_not_called_a_fallback() {
        let item = class("Mains", Some("SHAPE"));
        let extra = spatial("MAINS", "EXTRA", true);
        assert_eq!(super::named_fallback("gis.MAINS:EXTRA", &item, &extra), None);
        assert_eq!(super::named_fallback("Mains", &item, &extra).as_deref(), Some("utility.gis.Mains (EXTRA, not SHAPE)"));
        assert_eq!(super::named_fallback("Mains", &item, &spatial("MAINS", "SHAPE", true)), None);
    }

    /// A registered table added says how many rows it read, not none.
    #[test]
    fn a_registered_table_added_says_its_rows() {
        let result = super::table_result(&serde_json::json!(7), 50_000);
        assert_eq!(result["features"], 50_000);
        assert_eq!(result["tables"], serde_json::json!([7]));
        assert!(result["layer"].is_null() && result["layers"].as_array().is_some_and(Vec::is_empty));
    }

    /// A registered table's row limit is sized for the memory there is, within its bounds.
    #[test]
    fn a_registered_table_is_read_within_a_planned_row_limit() {
        let rows = super::table_rows();
        assert!((super::TABLE_ROWS_FLOOR..=rustgis_data::source::sqlserver::MAX_EDITABLE).contains(&rows), "{rows}");
    }

    /// Adding a whole geodatabase adds its readable classes and other spatial tables, counts its
    /// registered tables and names the classes it can't read; a clean one names none.
    #[test]
    fn a_whole_geodatabase_names_the_classes_it_leaves_out() {
        let table = Item { kind: ItemKind::Table, ..class("Readings", None) };
        let listing = GdbListing {
            datasets: Vec::new(),
            classes: vec![
                (class("Mains", Some("SHAPE")), Some(spatial("MAINS", "SHAPE", false))),
                (class("Orphans", Some("SHAPE")), None),
                (class("Valves", Some("SHAPE")), Some(spatial("VALVES", "EXTRA", false))),
            ],
            tables: vec![table],
            other: vec![spatial("PARCELS", "geom", false)],
            cut: false,
        };
        let (tables, left) = super::geodatabase_layers(listing);
        assert_eq!(tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["MAINS", "VALVES", "PARCELS"]);
        assert_eq!(left.tables, 1);
        assert_eq!(left.unread, ["utility.gis.Orphans"]);
        assert_eq!(left.fallbacks.len(), 1);
        assert_eq!(
            super::unread_note(&left.unread, false).as_deref(),
            Some(
                "1 feature class was left out: stored in a format RustGIS doesn't read (SDEBINARY or another non-native storage): utility.gis.Orphans"
            )
        );
        let many: Vec<String> = (0..7).map(|n| format!("C{n}")).collect();
        let note = super::unread_note(&many, false).unwrap();
        assert!(note.starts_with("7 feature classes were left out") && note.ends_with(": C0, C1, C2, C3, C4 and 2 more"), "{note}");

        let clean = GdbListing {
            datasets: Vec::new(),
            classes: vec![(class("Mains", Some("SHAPE")), Some(spatial("MAINS", "SHAPE", false)))],
            tables: Vec::new(),
            other: Vec::new(),
            cut: false,
        };
        let (tables, left) = super::geodatabase_layers(clean);
        assert_eq!(tables.len(), 1);
        assert!(left.unread.is_empty() && left.fallbacks.is_empty() && left.tables == 0 && left.cut.is_none());
        assert_eq!(super::unread_note(&left.unread, false), None);
    }

    /// When the database's list of spatial columns was cut, a class without one isn't called
    /// unreadable storage: the cut is said, by a whole add and by an add by name.
    #[test]
    fn a_cut_list_of_spatial_columns_is_said_not_taken_for_storage() {
        let listing = GdbListing {
            datasets: Vec::new(),
            classes: vec![(class("Orphans", Some("SHAPE")), None)],
            tables: Vec::new(),
            other: Vec::new(),
            cut: true,
        };
        let (_, left) = super::geodatabase_layers(listing);
        let cut = left.cut.clone().unwrap_or_default();
        assert!(cut.contains("only the first 10000 were read"), "{cut}");
        let note = super::unread_note(&left.unread, left.cut.is_some()).unwrap();
        assert!(!note.contains("SDEBINARY") && note.contains("no spatial column was found for it among those read"), "{note}");

        let mut full: Vec<Table> = (0..10_000).map(|n| spatial(&format!("T{n}"), "geom", false)).collect();
        let e = super::class_table(&class("Mains", Some("SHAPE")), &full, None).unwrap_err().to_string();
        assert!(!e.contains("SDEBINARY") && e.contains("only the first 10000 were read"), "{e}");
        // The cut may fall between the table's columns: another column isn't read in place of a
        // shape column that may be past the cut. One asked for by name still is, and a class
        // that registers no shape column still reads its table's first.
        full.push(spatial("MAINS", "EXTRA", false));
        let e = super::class_table(&class("Mains", Some("SHAPE")), &full, None).unwrap_err().to_string();
        assert!(e.contains("only the first 10000 were read"), "{e}");
        assert_eq!(super::class_table(&class("Mains", Some("SHAPE")), &full, Some("EXTRA")).unwrap().column, "EXTRA");
        assert_eq!(super::class_table(&class("Mains", None), &full, None).unwrap().column, "EXTRA");
    }

    /// A geodatabase class names its layer by its alias, else by its short name; a table the
    /// catalog doesn't register, by its label.
    #[test]
    fn geodatabase_class_layer_name_is_its_alias() {
        let table = |alias: Option<&str>, short: Option<&str>| Table {
            schema: "gis".into(),
            name: "MAINS".into(),
            column: "SHAPE".into(),
            kind: "geometry".into(),
            current: false,
            several: false,
            alias: alias.map(str::to_string),
            dataset: None,
            short: short.map(str::to_string),
        };
        assert_eq!(LiveTable::Sqlserver(table(Some("Water Mains"), Some("Mains"))).display(), "Water Mains");
        assert_eq!(LiveTable::Sqlserver(table(None, Some("Mains"))).display(), "Mains");
        assert_eq!(LiveTable::Sqlserver(table(None, None)).display(), "gis.MAINS");
    }

    /// A registered class reads its shape column, named as the catalog names it; one whose table
    /// has no native spatial column is refused, naming the storage.
    #[test]
    fn a_class_without_a_native_column_is_refused_by_its_storage() {
        use rustgis_data::source::geodatabase::{Item, ItemKind, Versioning};
        let item = Item {
            name: "utility.gis.Mains".into(),
            schema: "gis".into(),
            table: "MAINS".into(),
            kind: ItemKind::FeatureClass,
            dataset: Some("Water".into()),
            alias: None,
            shape_column: Some("SHAPE".into()),
            field_aliases: Vec::new(),
            versioning: Versioning::Unversioned,
            definition_ok: true,
            family: None,
            archived: false,
            rowid_column: None,
            srid: None,
        };
        let column = |column: &str| Table {
            schema: "gis".into(),
            name: "MAINS".into(),
            column: column.into(),
            kind: "geometry".into(),
            current: false,
            several: true,
            alias: None,
            dataset: None,
            short: None,
        };
        let t = super::class_table(&item, &[column("EXTRA"), column("SHAPE")], None).unwrap();
        assert_eq!((t.column.as_str(), t.short.as_deref(), t.dataset.as_deref()), ("SHAPE", Some("Mains"), Some("Water")));
        assert_eq!(LiveTable::Sqlserver(t).display(), "Mains");
        let e = super::class_table(&item, &[], None).unwrap_err().to_string();
        assert!(e.contains("utility.gis.Mains is stored in a format RustGIS doesn't read (SDEBINARY"), "{e}");
    }

    /// Add Data's question (#2350) is asked about the six formats read in place, in any case; not
    /// about a `.json`, LiDAR, files read whole, no extension, a folder or a path with spaces.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn asks_link_names_the_formats_read_in_place() {
        for ext in ["geojson", "shp", "gpkg", "parquet", "geoparquet", "fgb"] {
            for path in [format!("a.{ext}"), format!("A.{}", ext.to_ascii_uppercase())] {
                assert!(super::asks_link(&path), "{path:?} asks");
            }
        }
        for path in ["a.json", "a.las", "a.laz", "a.LAZ", "a.vpc", "a.csv", "a.kml", "a.tif", "a", "", "data.parquet/", "a.gpkg "] {
            assert!(!super::asks_link(path), "{path:?} doesn't ask");
        }
    }

    /// The current windowed formats other than LiDAR offer the link-or-copy choice.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn asks_link_follows_the_source_extensions() {
        for ext in rustgis_data::source::EXTENSIONS.iter().filter(|e| !matches!(**e, "las" | "laz" | "vpc")) {
            assert!(super::asks_link(&format!("a.{ext}")), "{ext}");
        }
    }

    /// `link_choice` makes no question for a path `asks_link` says no to, and one for a `.geojson`
    /// file or Shapefile it says yes to.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn link_choice_asks_where_asks_link_does() {
        for path in ["a.json", "a.las", "a.laz", "a.csv", "a.kml", "a.tif", "a", "", "data.parquet/"] {
            assert!(!super::asks_link(path) && super::link_choice(path, &[]).is_none(), "{path:?}");
        }
        for path in ["a.geojson", "A.SHP"] {
            assert!(super::asks_link(path) && super::link_choice(path, &[]).is_some(), "{path:?}");
        }
    }

    /// A Parquet file with no geometry column is a table, always read whole (#3539): Add Data asks
    /// nothing about it, however many rows it has, as an answer of Link would go unheard.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn link_choice_asks_nothing_about_a_parquet_table() {
        use rustgis_data::{Dataset, Feature, Field, FieldType, GeometryType, Value};
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        let rows = rustgis_map::source::STREAM_ABOVE + 1;
        ds.features = (1..=rows).map(|id| Feature::new(id, None, vec![Value::Int(id as i64)])).collect();
        let dir = std::env::temp_dir().join(format!("rustgis-link-parquet-table-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.parquet");
        std::fs::write(&path, rustgis_data::source::parquet::write(&ds).unwrap()).unwrap();
        let path = path.to_str().unwrap();
        // The tables as Add Data's listing gives them: the file's one layer.
        let tables = ["t".to_string()];
        assert!(super::asks_link(path) && super::link_choice(path, &tables).is_none(), "{:?}", super::link_choice(path, &tables));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a minimal File Geodatabase folder (version 3 tables) for engine tests without GDAL.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_test_gdb(dir: &std::path::Path, entries: &[(&str, TestGdbTable)]) -> std::io::Result<()> {
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let varuint = |mut v: u64| -> Vec<u8> {
            let mut out = Vec::new();
            loop {
                let b = (v & 0x7F) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    return out;
                }
                out.push(b | 0x80);
            }
        };
        let push_name = |f: &mut Vec<u8>, n: &str| {
            f.push(n.encode_utf16().count() as u8);
            f.extend(utf16(n));
            f.push(0);
        };
        let finish_table = |layer_flags: u32, fields_count: i16, field_bytes: &[u8], rows: &[Vec<u8>]| -> (Vec<u8>, Vec<u8>) {
            let mut f = Vec::new();
            f.extend(4i32.to_le_bytes());
            f.extend((layer_flags | 0x100).to_le_bytes());
            f.extend(fields_count.to_le_bytes());
            f.extend(field_bytes);
            let mut t = vec![0u8; 40];
            t.extend((f.len() as i32).to_le_bytes());
            t.extend(&f);
            let mut offsets = Vec::new();
            for row in rows {
                offsets.push(t.len() as u32);
                t.extend((row.len() as i32).to_le_bytes());
                t.extend(row);
            }
            let size = t.len() as i64;
            t[0..4].copy_from_slice(&3i32.to_le_bytes());
            t[4..8].copy_from_slice(&(rows.len() as i32).to_le_bytes());
            t[12..16].copy_from_slice(&5i32.to_le_bytes());
            t[24..32].copy_from_slice(&size.to_le_bytes());
            t[32..40].copy_from_slice(&40i64.to_le_bytes());
            let mut x = Vec::new();
            for v in [3i32, 1, rows.len() as i32, 4] {
                x.extend(v.to_le_bytes());
            }
            for i in 0..1024 {
                x.extend(offsets.get(i).copied().unwrap_or(0).to_le_bytes());
            }
            x.extend([0u8; 16]);
            (t, x)
        };
        let build = |kind: &TestGdbTable| -> (Vec<u8>, Vec<u8>) {
            let mut f = Vec::new();
            push_name(&mut f, "OBJECTID");
            f.extend([6, 4, 2]);
            match kind {
                TestGdbTable::Items(items) => {
                    for field in ["Name", "Path", "Type", "Definition"] {
                        push_name(&mut f, field);
                        f.push(4);
                        f.extend(255i32.to_le_bytes());
                        f.extend([5, 0]);
                    }
                    let rows: Vec<Vec<u8>> = items
                        .iter()
                        .map(|item| {
                            let mut row = vec![0u8]; // 4 nullable fields, none null
                            for value in item {
                                row.extend(varuint(value.len() as u64));
                                row.extend(value.as_bytes());
                            }
                            row
                        })
                        .collect();
                    finish_table(0, 5, &f, &rows)
                }
                TestGdbTable::RasterField => {
                    push_name(&mut f, "RASTER");
                    f.push(9);
                    finish_table(0, 2, &f, &[])
                }
                TestGdbTable::Blob(col) => {
                    push_name(&mut f, col);
                    f.extend([8, 0, 5]);
                    let mut row = vec![0u8]; // 1 nullable field, not null
                    row.extend(varuint(3));
                    row.extend([1u8, 2, 3]);
                    finish_table(0, 2, &f, &[row])
                }
                TestGdbTable::Text(col, val) => {
                    push_name(&mut f, col);
                    f.push(4);
                    f.extend(255i32.to_le_bytes());
                    f.extend([5, 0]);
                    let mut row = vec![0u8];
                    row.extend(varuint(val.len() as u64));
                    row.extend(val.as_bytes());
                    finish_table(0, 2, &f, &[row])
                }
                TestGdbTable::Point(lon, lat) | TestGdbTable::LocalPoint(lon, lat) => {
                    const LOCAL: &str = r#"LOCAL_CS["Site grid",UNIT["metre",1.0]]"#;
                    const WKT: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
                    push_name(&mut f, "SHAPE");
                    f.extend([7, 0, 7]);
                    let w = utf16(if matches!(kind, TestGdbTable::LocalPoint(..)) { LOCAL } else { WKT });
                    f.extend((w.len() as i16).to_le_bytes());
                    f.extend(w);
                    f.push(1);
                    for v in [0.0f64, 0.0, 1000.0, 0.001, 0.0, 0.0, 100.0, 100.0] {
                        f.extend(v.to_le_bytes());
                    }
                    f.push(0);
                    f.extend(1u32.to_le_bytes());
                    f.extend(10.0f64.to_le_bytes());
                    push_name(&mut f, "name");
                    f.push(4);
                    f.extend(255i32.to_le_bytes());
                    f.extend([5, 0]);
                    // Point blob: type 1, vx = lon * 1000 + 1, vy = lat * 1000 + 1.
                    let mut geom = varuint(1);
                    geom.extend(varuint((*lon * 1000.0).round() as u64 + 1));
                    geom.extend(varuint((*lat * 1000.0).round() as u64 + 1));
                    let mut row = vec![0u8]; // 2 nullable fields, neither null
                    row.extend(varuint(geom.len() as u64));
                    row.extend(geom);
                    row.extend(varuint(4));
                    row.extend(b"Main");
                    finish_table(1, 3, &f, &[row])
                }
            }
        };
        // Catalog table: OBJECTID, Name, FileFormat.
        let mut cat_fields = Vec::new();
        push_name(&mut cat_fields, "OBJECTID");
        cat_fields.extend([6, 4, 2]);
        push_name(&mut cat_fields, "Name");
        cat_fields.push(4);
        cat_fields.extend(255i32.to_le_bytes());
        cat_fields.extend([5, 0]);
        push_name(&mut cat_fields, "FileFormat");
        cat_fields.extend([1, 4, 5, 0]);
        let cat_rows: Vec<Vec<u8>> = std::iter::once("GDB_SystemCatalog")
            .chain(entries.iter().map(|(n, _)| *n))
            .map(|n| {
                let mut row = vec![0u8];
                row.extend(varuint(n.len() as u64));
                row.extend(n.as_bytes());
                row.extend(0i32.to_le_bytes());
                row
            })
            .collect();
        let (ct, cx) = finish_table(0, 3, &cat_fields, &cat_rows);
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("a00000001.gdbtable"), ct)?;
        std::fs::write(dir.join("a00000001.gdbtablx"), cx)?;
        for (i, (_, kind)) in entries.iter().enumerate() {
            let (t, x) = build(kind);
            std::fs::write(dir.join(format!("a{:08x}.gdbtable", i + 2)), t)?;
            std::fs::write(dir.join(format!("a{:08x}.gdbtablx", i + 2)), x)?;
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    enum TestGdbTable {
        RasterField,
        Blob(&'static str),
        Text(&'static str, &'static str),
        Point(f64, f64),
        /// A point of a local engineering drawing, in metres.
        LocalPoint(f64, f64),
        /// `GDB_Items`' rows: each item's name, path, type and definition.
        Items(&'static [[&'static str; 4]]),
    }

    /// A File Geodatabase added whole puts each feature dataset's layers in a group named after
    /// it, and leaves a network dataset's internal tables out with a notice; `info.fileLayers` says
    /// each item's kind, dataset and path, and a table left out still opens by name (#4514).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_feature_datasets_become_groups_and_network_tables_are_left_out() {
        use crate::Session;
        use serde_json::json;
        const ITEMS: &[[&str; 4]] = &[
            ["Transport", "\\Transport", "", "<DEFeatureDataset/>"],
            ["root_points", "\\root_points", "", "<DEFeatureClassInfo/>"],
            ["inside_points", "\\Transport\\inside_points", "", "<DEFeatureClassInfo/>"],
            ["Streets_ND", "\\Transport\\Streets_ND", "{7771FC7D-A38B-4FD3-8225-639D17E9A131}", "<DENetworkDataset/>"],
            ["ND_1_DirtyObjects", "\\Transport\\ND_1_DirtyObjects", "", "<DETableInfo/>"],
        ];
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-datasets-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("fd.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("GDB_Items", TestGdbTable::Items(ITEMS)),
                ("root_points", TestGdbTable::Point(8.5, 47.4)),
                ("inside_points", TestGdbTable::Point(8.6, 47.5)),
                ("N_1_Desc", TestGdbTable::Text("note", "row")),
                ("ND_1_DirtyObjects", TestGdbTable::Text("note", "row")),
            ],
        )
        .unwrap();
        let path = gdb.display().to_string();
        let mut s = Session::new(crate::Project::default());

        let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
        assert_eq!(listed["layers"], json!(["root_points", "inside_points"]), "{listed}");
        assert_eq!(
            listed["items"],
            json!([
                {"name": "Transport", "kind": "featureDataset", "dataset": null, "path": "\\Transport"},
                {"name": "root_points", "kind": "featureClass", "dataset": null, "path": "\\root_points"},
                {"name": "inside_points", "kind": "featureClass", "dataset": "Transport", "path": "\\Transport\\inside_points"},
                {"name": "Streets_ND", "kind": "networkDataset", "dataset": "Transport", "path": "\\Transport\\Streets_ND"},
            ]),
            "{listed}"
        );

        let mark = s.notice_mark();
        let out = s.run("layer.addData", &json!({"path": path})).unwrap();
        let id = |s: &Session, name: &str| s.map().layer_by_name(name).map(|l| l.id).unwrap();
        let (root, inside) = (id(&s, "root_points"), id(&s, "inside_points"));
        let groups: Vec<_> = s.map().groups.iter().map(|g| (g.name.as_str(), g.children.clone())).collect();
        assert_eq!(groups, [("Transport", vec![inside])], "{out}");
        assert!(s.map().group_of(root).is_none());
        assert_eq!(out["groups"], json!([s.map().groups[0].id]), "{out}");
        assert!(s.project.tables.is_empty());
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        let said = "fd: 2 internal tables of its network datasets aren't added; open one by its name with \"layer\"";
        assert_eq!(notices, [(said.to_string(), None)]);
        // One Undo step takes the layers and their group.
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.map().layers.is_empty() && s.map().groups.is_empty());

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "layer": "N_1_Desc"})).unwrap();
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["N_1_Desc"]);
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(notices, ["fd: N_1_Desc is an internal table of a network dataset"]);
        // A class named by "layer" isn't grouped: only the whole geodatabase is.
        s.run("layer.addData", &json!({"path": path, "layer": "inside_points"})).unwrap();
        assert!(s.map().groups.is_empty());

        // In a package too, a table left out of its listing opens by name.
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        let mut entry = |name: &str, bytes: Vec<u8>| {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes))).unwrap();
        };
        entry("esriinfo/item.pkinfo", b"<pkinfo><name>F</name><version>3.1</version><type>Map Package</type></pkinfo>".to_vec());
        for file in std::fs::read_dir(&gdb).unwrap().flatten() {
            entry(&format!("p30/fd.gdb/{}", file.file_name().to_string_lossy()), std::fs::read(file.path()).unwrap());
        }
        let package = dir.0.join("F.mpkx");
        std::fs::write(&package, w.finish().unwrap().into_inner()).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.0.join("Packages")));
        s.run("layer.addData", &json!({"path": package.display().to_string(), "layer": "p30/fd.gdb/N_1_Desc"})).unwrap();
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["N_1_Desc"]);
        // Added whole (no "layer" or "layers", or "layer" naming the geodatabase itself), the
        // package's geodatabase is grouped.
        s.run("layer.addData", &json!({"path": package.display().to_string()})).unwrap();
        assert_eq!(s.map().groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Transport"]);
        s.run("layer.addData", &json!({"path": package.display().to_string(), "layer": "p30/fd.gdb"})).unwrap();
        assert_eq!(s.map().groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Transport", "Transport"]);
    }

    /// Layer ids are each map's: when a geodatabase's feature datasets and root classes land on
    /// maps of their own (a local engineering drawing beside classes with a place on the globe,
    /// #1971), `layers` holds the ids on the map in view and `onOtherMaps` names the rest (#4514).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_layers_landed_on_other_maps_are_named_by_map() {
        use crate::Session;
        use serde_json::json;
        // The names of the layers `out` says were added, sorted: each id of `layers` found on the
        // map in view, each of `onOtherMaps` on the other map it names.
        let landed_names = |s: &Session, out: &serde_json::Value| {
            let name = |m: &rustgis_map::Map, id: &serde_json::Value| {
                let id = u32::try_from(id.as_u64().unwrap()).unwrap();
                m.layer(id).map(|l| l.name.clone()).unwrap_or_else(|| panic!("no layer {id} on '{}': {out}", m.name))
            };
            let mut names: Vec<String> = out["layers"].as_array().unwrap().iter().map(|id| name(s.map(), id)).collect();
            for e in out["onOtherMaps"].as_array().unwrap_or_else(|| panic!("nothing on other maps: {out}")) {
                let map = s.project.maps.iter().find(|m| e["map"] == m.name.as_str()).unwrap();
                assert_ne!(map.name, s.map().name, "{out}");
                names.push(name(map, &e["layer"]));
            }
            names.sort();
            names
        };
        const ITEMS: &[[&str; 4]] = &[
            ["Site", "\\Site", "", "<DEFeatureDataset/>"],
            ["pipes", "\\Site\\pipes", "", "<DEFeatureClassInfo/>"],
            ["roads", "\\roads", "", "<DEFeatureClassInfo/>"],
            ["yard", "\\yard", "", "<DEFeatureClassInfo/>"],
        ];
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-maps-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("site.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("GDB_Items", TestGdbTable::Items(ITEMS)),
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("yard", TestGdbTable::LocalPoint(10.0, 20.0)),
                ("pipes", TestGdbTable::LocalPoint(30.0, 40.0)),
            ],
        )
        .unwrap();
        let mut s = Session::new(crate::Project::default());
        let out = s.run("layer.addData", &json!({"path": gdb.display().to_string()})).unwrap();
        assert_eq!(landed_names(&s, &out), ["pipes", "roads", "yard"], "{out}");
        // The dataset's group is on the map its layer landed on.
        let grouped: Vec<Vec<&str>> = s
            .project
            .maps
            .iter()
            .flat_map(|m| m.groups.iter().map(|g| g.children.iter().filter_map(|id| m.layer(*id).map(|l| l.name.as_str())).collect()))
            .collect();
        assert_eq!(grouped, [["pipes"]], "{out}");

        // A package says the same of the geodatabase it holds, and of a dataset added after it.
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        let mut entry = |name: &str, bytes: Vec<u8>| {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes))).unwrap();
        };
        entry("esriinfo/item.pkinfo", b"<pkinfo><name>S</name><version>3.1</version><type>Map Package</type></pkinfo>".to_vec());
        for file in std::fs::read_dir(&gdb).unwrap().flatten() {
            entry(&format!("p30/site.gdb/{}", file.file_name().to_string_lossy()), std::fs::read(file.path()).unwrap());
        }
        let wells = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8.5,47.4]}}]}"#;
        entry("p30/wells.geojson", wells.to_vec());
        let package = dir.0.join("S.mpkx");
        std::fs::write(&package, w.finish().unwrap().into_inner()).unwrap();
        for p in [
            json!({"path": package.display().to_string()}),
            json!({"path": package.display().to_string(), "layers": ["p30/site.gdb", "p30/wells.geojson"]}),
        ] {
            let mut s = Session::new(crate::Project::default());
            s.set_packages_folder(Some(dir.0.join("Packages")));
            let out = s.run("layer.addData", &p).unwrap();
            assert_eq!(landed_names(&s, &out), ["pipes", "roads", "wells", "yard"], "{out}");
            assert_eq!(out["layer"], out["layers"][0], "{out}");
        }
    }

    /// A project file can hold two maps of one name: a feature dataset's group still goes on the
    /// map its layers landed on, not on the first of that name (#4514).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_groups_go_on_the_map_landed_on_among_maps_of_one_name() {
        use crate::Session;
        use serde_json::json;
        const ITEMS: &[[&str; 4]] = &[
            ["Mixed", "\\Mixed", "", "<DEFeatureDataset/>"],
            ["roads", "\\Mixed\\roads", "", "<DEFeatureClassInfo/>"],
            ["yard", "\\Mixed\\yard", "", "<DEFeatureClassInfo/>"],
        ];
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-twins-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("twins.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("GDB_Items", TestGdbTable::Items(ITEMS)),
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("yard", TestGdbTable::LocalPoint(10.0, 20.0)),
            ],
        )
        .unwrap();
        let mut s = Session::new(crate::Project::default());
        let twin = rustgis_map::Map::new(s.map().name.clone());
        s.project.maps.push(twin);
        s.project.active_map = 1;
        let out = s.run("layer.addData", &json!({"path": gdb.display().to_string()})).unwrap();
        let grouped: Vec<(usize, Vec<&str>)> = s
            .project
            .maps
            .iter()
            .enumerate()
            .flat_map(|(i, m)| {
                m.groups.iter().map(move |g| (i, g.children.iter().filter_map(|id| m.layer(*id).map(|l| l.name.as_str())).collect()))
            })
            .collect();
        assert_eq!(grouped, [(1, vec!["roads"]), (2, vec!["yard"])], "{out}");
    }

    /// A feature dataset's group past the map's limit, and a dataset name too long for a group,
    /// are said; one with standalone tables alone gets no group and nothing is said of it (#4514).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_feature_dataset_groups_say_what_they_leave_out_or_cut() {
        use crate::Session;
        use rustgis_data::loss::LossCode;
        let layers = |s: &mut Session| {
            s.run("project.sample", &serde_json::json!({})).unwrap();
            s.map_mut().groups.clear();
            s.map().layers.iter().take(2).map(|l| l.id).collect::<Vec<_>>()
        };
        let mut s = Session::new(crate::Project::default());
        let ids = layers(&mut s);
        let mark = s.notice_mark();
        let grouped = vec![("Tables".to_string(), 0, Vec::new()), ("x".repeat(201), 0, ids.clone())];
        assert_eq!(super::group_feature_datasets(&mut s, "g.gdb", grouped).len(), 1);
        assert_eq!(s.map().groups[0].name.chars().count(), super::MAX_LAYER_NAME);
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [("g.gdb: 1 group or layer name cut to 200 characters".to_string(), Some(LossCode::ChangedCut))]);

        while s.map().groups.len() < rustgis_map::MAX_GROUPS {
            s.map_mut().add_group(rustgis_map::LayerGroup::new("full"));
        }
        let mark = s.notice_mark();
        assert!(super::group_feature_datasets(&mut s, "g.gdb", vec![("Transport".into(), 0, ids)]).is_empty());
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [("g.gdb: 1 feature dataset added without a group: a map holds at most 2000 groups".to_string(), None)]);
    }

    /// A File Geodatabase past the 512-table limit: `info.fileLayers` counts those left out in
    /// `"leftOut"` and `layer.addData` adds the first 512, each saying the rest in one
    /// `dropped.over-limit` notice; a table named in `"layer"` past the limit is added. Failed before
    /// the change: 512 listed and added without a word, and "no layer 't515'" (#4585).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_past_the_table_limit_is_said_and_a_table_named_past_it_is_added() {
        use crate::Session;
        use rustgis_data::loss::LossCode;
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-many-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("many.gdb");
        let names: Vec<String> = (0..520).map(|i| format!("t{i:03}")).collect();
        let entries: Vec<(&str, TestGdbTable)> = names.iter().map(|n| (n.as_str(), TestGdbTable::Text("note", "row"))).collect();
        write_test_gdb(&gdb, &entries).unwrap();
        let path = gdb.display().to_string();
        let over = "many: 8 datasets past the first 512 aren't";
        let rest = "t512, t513, t514, t515, t516 and 3 more";

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
        assert_eq!((listed["count"].clone(), listed["leftOut"].clone()), (json!(512), json!(8)), "{listed}");
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [(format!("{over} listed: {rest}"), Some(LossCode::DroppedOverLimit))]);

        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path})).unwrap();
        assert_eq!(s.project.tables.len(), 512);
        // The losses said; the session log's own note on its 1,000-odd inputs isn't one.
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(notices, [(format!("{over} read: {rest}"), Some(LossCode::DroppedOverLimit))]);

        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "layer": "t515"})).unwrap();
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["t515"]);
        assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    }

    /// A table whose file isn't a regular file is said and not offered to GDAL, whose open would
    /// wait on it too, whether the other tables are added or it is asked for alone; a refused
    /// catalog index fails both commands, also without GDAL. Failed before the change: GDAL was
    /// tried when installed, or the words said GDAL would read it (#4585).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_table_file_that_isnt_a_regular_file_is_said_without_gdal() {
        use crate::Session;
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-odd-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("odd.gdb");
        let tables = [
            ("t000", TestGdbTable::Text("note", "row")),
            ("t001", TestGdbTable::Text("note", "row")),
            ("t002", TestGdbTable::Text("note", "row")),
        ];
        write_test_gdb(&gdb, &tables).unwrap();
        for refused in ["a00000002.gdbtable", "a00000004.gdbtable"] {
            std::fs::remove_file(gdb.join(refused)).unwrap();
            std::fs::create_dir(gdb.join(refused)).unwrap();
        }
        let path = gdb.display().to_string();
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path})).unwrap();
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["t001"]);
        // One loss for both, coded, so `--strict` and scripts see the tables left out.
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(
            notices,
            [(
                format!(
                    "{path}: 2 tables not read: t000: its file a00000002.gdbtable isn't a regular file; t002: its file a00000004.gdbtable isn't a regular file"
                ),
                Some(rustgis_data::loss::LossCode::DroppedFeature)
            )]
        );
        // Asked for by name, it fails with the same words: the folder isn't handed to GDAL either.
        let err = s.run("layer.addData", &json!({"path": path, "layer": "t000"})).unwrap_err();
        assert_eq!(err, format!("{path}: t000 not read: its file a00000002.gdbtable isn't a regular file"));
        // A table GDAL would be asked for (here one whose files are gone) isn't, GDAL installed
        // or not: the refused file keeps GDAL from the whole folder.
        for ext in ["gdbtable", "gdbtablx"] {
            std::fs::remove_file(gdb.join(format!("a00000003.{ext}"))).unwrap();
        }
        let err = s.run("layer.addData", &json!({"path": path})).unwrap_err();
        assert!(
            err.contains(&format!(
                "{path}: t001 not read: its files a00000003.gdbtable and a00000003.gdbtablx are missing; GDAL isn't tried: its file a00000002.gdbtable isn't a regular file"
            )),
            "{err}"
        );
        // The catalog's own row index refused: an error, without a GDAL attempt on the folder.
        std::fs::remove_file(gdb.join("a00000001.gdbtablx")).unwrap();
        std::fs::create_dir(gdb.join("a00000001.gdbtablx")).unwrap();
        let err = s.run("layer.addData", &json!({"path": path})).unwrap_err();
        assert_eq!(err, format!("{path}: its file a00000001.gdbtablx isn't a regular file"));
        let err = s.run("info.fileLayers", &json!({"path": path})).unwrap_err();
        assert_eq!(err, format!("{path}: its file a00000001.gdbtablx isn't a regular file"));
        // One table is said alone; past five, the notice counts the rest.
        let one = [("t0".to_string(), "why".to_string())];
        assert_eq!(super::gdb_refused_notice("g", &one).as_deref(), Some("g: t0 not read: why"));
        assert_eq!(super::gdb_refused_notice("g", &[]), None);
        let seven: Vec<_> = (0..7).map(|i| (format!("t{i}"), "why".to_string())).collect();
        assert_eq!(
            super::gdb_refused_notice("g", &seven).as_deref(),
            Some("g: 7 tables not read: t0: why; t1: why; t2: why; t3: why; t4: why; and 2 more")
        );
    }

    /// A raster-only File Geodatabase lists the raster in `info.fileLayers` marked in `"rasters"`
    /// while hiding its `fras_*` storage tables; without GDAL 3.7+ `layer.addData` fails with the
    /// GDAL 3.7+ message (never calling GDAL's vector route or adding `fras_*` tables) (#4251, #4258).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_raster_only_fails_with_raster_message_and_hides_fras_tables() {
        use crate::Session;
        use rustgis_data::raster::gdal::{FileGdbStatus, filegdb_status};
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-only-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("int8.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("fras_aux_int8", TestGdbTable::Blob("object")),
                ("fras_blk_int8", TestGdbTable::Blob("block_data")),
                ("fras_bnd_int8", TestGdbTable::Text("band_id", "1")),
            ],
        )
        .unwrap();
        let path = gdb.display().to_string();
        let mut s = Session::new(crate::Project::default());
        let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
        assert_eq!(listed["count"], json!(1), "{listed}");
        assert_eq!(listed["layers"], json!(["int8"]), "{listed}");
        assert_eq!(listed["rasters"], json!(["int8"]), "{listed}");

        let status = filegdb_status().unwrap();
        let gdal_ready = rustgis_data::raster::gdal::test_runs().unwrap() && status == FileGdbStatus::Ready;
        let err = s.run("layer.addData", &json!({"path": path})).unwrap_err();
        if status != FileGdbStatus::Ready {
            let expected = super::gdb_raster_notice(&path, &["int8".into()], &status).unwrap();
            assert_eq!(err, expected);
            assert!(err.contains("int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later"), "{err}");
            assert!(
                !err.contains("through GDAL") && !err.contains("GDAL 3.8") && !err.contains("a field this reader doesn't know"),
                "{err}"
            );
        } else if gdal_ready {
            // Synthetic fixture has no valid Esri raster blocks, so GDAL fails conversion rather
            // than saying GDAL 3.7+ is missing or refusing the folder as "not a file".
            assert!(
                !err.contains("needs GDAL 3.7") && !err.contains("not a file") && !err.contains("a field this reader doesn't know"),
                "{err}"
            );
        }
        assert!(s.map().layers.is_empty() && s.project.tables.is_empty());

        // Missing, too-old, phone, multi-raster, probe-error and ready notice formatting.
        let missing = super::gdb_raster_notice("int8.gdb", &["int8".into()], &FileGdbStatus::Missing).unwrap();
        assert_eq!(
            missing,
            "int8.gdb: int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo)"
        );
        let old = super::gdb_raster_notice("int8.gdb", &["int8".into()], &FileGdbStatus::TooOld("GDAL 3.6.4".into())).unwrap();
        assert_eq!(
            old,
            "int8.gdb: int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo) (found: GDAL 3.6.4)"
        );
        let phone = super::gdb_raster_notice("int8.gdb", &["int8".into()], &FileGdbStatus::NoPrograms("a phone")).unwrap();
        assert_eq!(
            phone,
            "int8.gdb: int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later, a program a phone can't run (export it to GeoTIFF on a computer and add that)"
        );
        assert!(!phone.contains("gdal_translate") && !phone.contains("gdalinfo"));
        // Several are said in one notice, naming the first 12.
        let names: Vec<String> = (0..14).map(|i| format!("r{i}")).collect();
        let several = super::gdb_raster_notice("x.gdb", &names, &FileGdbStatus::Missing).unwrap();
        assert_eq!(
            several,
            "x.gdb: 14 raster datasets (r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11 and 2 more) weren't read; reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo)"
        );
        assert!(super::gdb_raster_notice("x.gdb", &[], &FileGdbStatus::Missing).is_none());
        assert!(super::gdb_raster_notice("x.gdb", &["int8".into()], &FileGdbStatus::Ready).is_none());

        // Conversion-failure notice formatting: one for all, first 12 + "and N more" + first reason.
        assert!(super::gdb_raster_failed_notice("x.gdb", &[]).is_none());
        let one_fail = super::gdb_raster_failed_notice("x.gdb", &[("int8".into(), "x.gdb: GDAL: bad block".into())]).unwrap();
        assert_eq!(one_fail, "x.gdb: raster dataset int8 couldn't be read; GDAL: bad block");
        let many_fails: Vec<(String, String)> = (0..14).map(|i| (format!("r{i}"), format!("x.gdb: GDAL: err {i}"))).collect();
        let many_fail_notice = super::gdb_raster_failed_notice("x.gdb", &many_fails).unwrap();
        assert_eq!(
            many_fail_notice,
            "x.gdb: 14 raster datasets (r0, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11 and 2 more) couldn't be read; GDAL: err 0"
        );
    }

    /// A File Geodatabase holding both a feature class and a raster dataset lists the raster in
    /// `"rasters"`, adds the feature class (and any ordinary `fras_` user table), skips the
    /// raster's `fras_*` storage tables, and without GDAL 3.7+ notifies once while failing when
    /// only the raster is picked (#4251, #4258).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_mixed_adds_feature_class_and_notifies_raster_once() {
        use crate::Session;
        use rustgis_data::raster::gdal::{FileGdbStatus, filegdb_status};
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-mixed-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("tsunami.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("fras_aux_int8", TestGdbTable::Blob("object")),
                ("fras_blk_int8", TestGdbTable::Blob("block_data")),
                ("fras_bnd_int8", TestGdbTable::Text("band_id", "1")),
                ("fras_notes", TestGdbTable::Text("note", "keep")),
            ],
        )
        .unwrap();
        let path = gdb.display().to_string();
        let mut s = Session::new(crate::Project::default());
        let listed = s.run("info.fileLayers", &json!({"path": path})).unwrap();
        assert_eq!(listed["count"], json!(3), "{listed}");
        assert_eq!(listed["layers"], json!(["roads", "int8", "fras_notes"]), "{listed}");
        assert_eq!(listed["rasters"], json!(["int8"]), "{listed}");

        // A vector-only .gdb keeps existing `info.fileLayers` shape without `"rasters"`.
        let vec_gdb = dir.0.join("vec.gdb");
        write_test_gdb(&vec_gdb, &[("roads", TestGdbTable::Point(8.5, 47.4))]).unwrap();
        let vec_listed = s.run("info.fileLayers", &json!({"path": vec_gdb.display().to_string()})).unwrap();
        assert_eq!(vec_listed["layers"], json!(["roads"]), "{vec_listed}");
        assert!(vec_listed.get("rasters").is_none(), "{vec_listed}");

        let status = filegdb_status().unwrap();
        let gdal_ready = rustgis_data::raster::gdal::test_runs().unwrap() && status == FileGdbStatus::Ready;
        let mark = s.notice_mark();
        let out = s.run("layer.addData", &json!({"path": path})).unwrap();
        assert_eq!(out["features"], json!(1), "{out}");
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layers[0].name, "roads");
        let table_names: Vec<&str> = s.project.tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(table_names, ["fras_notes"]);
        if status != FileGdbStatus::Ready {
            // The raster dataset left out is a loss, with its code, in one notice.
            let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
            let expected = super::gdb_raster_notice(&path, &["int8".into()], &status).unwrap();
            assert_eq!(notices, [(expected.as_str(), Some(rustgis_data::loss::LossCode::DroppedFeature))]);

            // Picking the raster dataset or one of its `fras_*` tables fails with the raster message.
            for picked in ["int8", "fras_ras_int8"] {
                let err = s.run("layer.addData", &json!({"path": path, "layer": picked})).unwrap_err();
                assert_eq!(err, expected, "{picked}");
            }
        } else if gdal_ready {
            // With GDAL 3.7+ ready, the synthetic raster conversion fails and is reported once
            // through LossCode::DroppedFeature while native layers/tables stay added.
            let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert_eq!(notices[0].1, Some(rustgis_data::loss::LossCode::DroppedFeature));
            assert!(notices[0].0.contains("raster dataset int8 couldn't be read"), "{notices:?}");
            assert!(!notices[0].0.contains("needs GDAL 3.7"), "{notices:?}");
            for picked in ["int8", "fras_ras_int8"] {
                let err = s.run("layer.addData", &json!({"path": path, "layer": picked})).unwrap_err();
                assert!(!err.contains("needs GDAL 3.7") && !err.contains("not a file"), "{picked}: {err}");
            }
        }

        // Picking the feature class alone succeeds with no raster notice.
        let mut s2 = Session::new(crate::Project::default());
        let mark = s2.notice_mark();
        s2.run("layer.addData", &json!({"path": path, "layer": "roads"})).unwrap();
        assert_eq!(s2.map().layers.len(), 1);
        assert!(s2.notices_since(mark).is_empty(), "{:?}", s2.notices_since(mark));
    }

    /// A saved project keeps a File Geodatabase raster layer's `.gdb` folder path and dataset
    /// `subdataset`, and reopening routes through the `.gdb` GDAL raster path rather than refusing
    /// the folder as "not a regular file" (#4258).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_raster_saved_project_reopens_through_gdb_subdataset_route() {
        use crate::Session;
        use rustgis_data::raster::gdal::{FileGdbStatus, filegdb_status};
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_map::raster::RasterLayer;
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-reopen-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let gdb = dir.0.join("int8.gdb");
        write_test_gdb(
            &gdb,
            &[
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("fras_aux_int8", TestGdbTable::Blob("object")),
                ("fras_blk_int8", TestGdbTable::Blob("block_data")),
                ("fras_bnd_int8", TestGdbTable::Text("band_id", "1")),
            ],
        )
        .unwrap();
        let gdb_path = std::path::absolute(&gdb).unwrap().display().to_string();
        let sample = Raster::new(
            "int8",
            2,
            2,
            vec![vec![1.0, 2.0, 3.0, 4.0]],
            GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut rl = RasterLayer::from_path(sample, gdb_path.clone());
        rl.subdataset = Some("int8".into());
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_raster("int8", rl);

        let proj_path = dir.0.join("reopen.rgis");
        s.run("project.saveAs", &json!({"path": proj_path.display().to_string()})).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&proj_path).unwrap()).unwrap();
        let saved_raster = &saved["maps"][0]["layers"][0]["raster"];
        assert_eq!(saved_raster["subdataset"], json!("int8"), "{saved_raster}");

        let mut reopened = Session::new(crate::Project::default());
        reopened.run("project.open", &json!({"path": proj_path.display().to_string()})).unwrap();
        let layer = reopened.map().layers.first().unwrap();
        let reopened_rl = layer.raster.as_ref().unwrap();
        assert_eq!(reopened_rl.subdataset.as_deref(), Some("int8"));
        let status = filegdb_status().unwrap();
        let gdal_ready = rustgis_data::raster::gdal::test_runs().unwrap() && status == FileGdbStatus::Ready;
        if status != FileGdbStatus::Ready {
            let expected = rustgis_data::raster::gdal::filegdb_unavailable_message("int8", &status).unwrap();
            assert_eq!(reopened_rl.error.as_deref(), Some(expected.as_str()));
        } else if gdal_ready {
            let err = reopened_rl.error.as_deref().expect("synthetic gdb raster fails GDAL conversion");
            assert!(!err.contains("not a file") && !err.contains("needs GDAL 3.7"), "{err}");
        }
    }

    /// Conversion failures and GDAL probe failures in a File Geodatabase keep readable native
    /// content and report once with `LossCode::DroppedFeature`; clean prepared raster conversions
    /// land with no loss notice; raster-only geodatabases still fail when nothing can be added.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_raster_failures_and_probe_errors_report_once_with_loss_code() {
        use crate::Session;
        use rustgis_data::loss::LossCode;
        use rustgis_data::raster::gdal::Converted;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use serde_json::json;
        use std::collections::HashMap;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-loss-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let mixed = dir.0.join("mixed.gdb");
        write_test_gdb(
            &mixed,
            &[
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("dem", TestGdbTable::RasterField),
                ("fras_bnd_dem", TestGdbTable::Text("band_id", "1")),
                ("fras_notes", TestGdbTable::Text("note", "keep")),
            ],
        )
        .unwrap();
        let mixed_path = mixed.display().to_string();
        let key = super::gdb_rasters_key(&mixed_path, true, None);
        let params = json!({"path": mixed_path});

        // 1. Multiple conversion failures on a mixed .gdb: native layers/tables stay, one DroppedFeature notice.
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let mut failed_map = HashMap::new();
        failed_map.insert("int8".into(), Err(format!("{mixed_path}: GDAL: invalid raster block")));
        failed_map.insert("dem".into(), Err(format!("{mixed_path}: GDAL: missing band")));
        let out = super::super::reads::taking(&mut s, &key, super::GdbRastersRead::Ready(failed_map), |s| {
            super::add_geodatabase(s, &params, &mixed_path)
        })
        .unwrap();
        assert_eq!(out["features"], json!(1), "{out}");
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layers[0].name, "roads");
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["fras_notes"]);
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
        assert_eq!(
            notices,
            [(
                format!("{mixed_path}: 2 raster datasets (int8, dem) couldn't be read; GDAL: invalid raster block").as_str(),
                Some(LossCode::DroppedFeature),
            )]
        );

        // 2. Clean prepared conversions on a mixed .gdb: feature class + both rasters land, zero loss notices.
        let make_raster = |name: &str, origin_x: f64| -> (Converted, Raster) {
            let r = Raster::new(
                name,
                2,
                2,
                vec![vec![1.0, 2.0, 3.0, 4.0]],
                GeoTransform { origin_x, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 },
                Crs::LonLat,
                None,
                ColorHint::Gray,
                "Float32",
            )
            .unwrap();
            let c = Converted {
                path: dir.0.join(format!("{name}.tif")),
                subdataset: Some(name.into()),
                others: Vec::new(),
                assumed_lonlat: false,
            };
            (c, r)
        };
        let mut s_ok = Session::new(crate::Project::default());
        let mark = s_ok.notice_mark();
        let mut ok_map = HashMap::new();
        ok_map.insert("int8".into(), Ok(make_raster("int8", 10.0)));
        ok_map.insert("dem".into(), Ok(make_raster("dem", 20.0)));
        let out = super::super::reads::taking(&mut s_ok, &key, super::GdbRastersRead::Ready(ok_map), |s| {
            super::add_geodatabase(s, &params, &mixed_path)
        })
        .unwrap();
        assert_eq!(out["layers"].as_array().map(Vec::len), Some(3), "{out}");
        let layer_names: Vec<&str> = s_ok.map().layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(layer_names, ["dem", "int8", "roads"]);
        let int8 = s_ok.map().layers.iter().find(|l| l.name == "int8").unwrap();
        assert_eq!(int8.raster.as_ref().and_then(|r| r.subdataset.as_deref()), Some("int8"));
        assert!(s_ok.notices_since(mark).is_empty(), "{:?}", s_ok.notices_since(mark));

        // 3. GDAL probe error on a mixed .gdb: native layers/tables are kept, one DroppedFeature notice.
        let mut s_probe = Session::new(crate::Project::default());
        let mark = s_probe.notice_mark();
        super::super::reads::taking(
            &mut s_probe,
            &key,
            super::GdbRastersRead::ProbeError("gdalinfo --version failed: missing libproj".into()),
            |s| super::add_geodatabase(s, &params, &mixed_path),
        )
        .unwrap();
        assert_eq!(s_probe.map().layers.len(), 1);
        assert_eq!(s_probe.map().layers[0].name, "roads");
        assert_eq!(s_probe.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["fras_notes"]);
        let notices: Vec<_> = s_probe.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
        assert_eq!(
            notices,
            [(
                format!("{mixed_path}: 2 raster datasets (int8, dem) weren't read; gdalinfo --version failed: missing libproj").as_str(),
                Some(LossCode::DroppedFeature),
            )]
        );

        // 4. Multi-raster-only .gdb: when all conversions fail or the GDAL probe fails, command returns Err.
        let rasters_only = dir.0.join("only.gdb");
        write_test_gdb(
            &rasters_only,
            &[
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("dem", TestGdbTable::RasterField),
                ("fras_bnd_dem", TestGdbTable::Text("band_id", "1")),
            ],
        )
        .unwrap();
        let only_path = rasters_only.display().to_string();
        let only_key = super::gdb_rasters_key(&only_path, true, None);
        let only_params = json!({"path": only_path});

        let mut s_fail = Session::new(crate::Project::default());
        let mut only_failed = HashMap::new();
        only_failed.insert("int8".into(), Err(format!("{only_path}: GDAL: fail 1")));
        only_failed.insert("dem".into(), Err(format!("{only_path}: GDAL: fail 2")));
        let err = super::super::reads::taking(&mut s_fail, &only_key, super::GdbRastersRead::Ready(only_failed), |s| {
            super::add_geodatabase(s, &only_params, &only_path)
        })
        .unwrap_err();
        assert!(err.contains("GDAL: fail 1") && err.contains("GDAL: fail 2"), "{err}");
        assert!(s_fail.map().layers.is_empty());

        let mut s_only_probe = Session::new(crate::Project::default());
        let err = super::super::reads::taking(
            &mut s_only_probe,
            &only_key,
            super::GdbRastersRead::ProbeError("gdalinfo --version failed: bad binary".into()),
            |s| super::add_geodatabase(s, &only_params, &only_path),
        )
        .unwrap_err();
        assert!(err.contains("gdalinfo --version failed: bad binary"), "{err}");
        assert!(s_only_probe.map().layers.is_empty());
    }

    /// A `.gdb` with several rasters, or rasters beside feature classes/tables and no `"layer"`,
    /// prepares the raster work off the window thread via `add_data_ahead` and stops on Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_multi_raster_and_mixed_prepare_off_frame_and_cancel() {
        use crate::Session;
        use rustgis_analysis::control::Control;
        use serde_json::json;
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-ahead-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);

        let mixed = dir.0.join("mixed.gdb");
        write_test_gdb(
            &mixed,
            &[
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("fras_notes", TestGdbTable::Text("note", "keep")),
            ],
        )
        .unwrap();
        let multi = dir.0.join("multi.gdb");
        write_test_gdb(
            &multi,
            &[
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("dem", TestGdbTable::RasterField),
                ("fras_bnd_dem", TestGdbTable::Text("band_id", "1")),
            ],
        )
        .unwrap();
        let vector_only = dir.0.join("vec.gdb");
        write_test_gdb(&vector_only, &[("roads", TestGdbTable::Point(8.5, 47.4))]).unwrap();

        // Mixed .gdb and multi-raster .gdb both prepare off-frame work; vector-only keeps none.
        for gdb in [&mixed, &multi] {
            let path = gdb.display().to_string();
            let mut s = Session::new(crate::Project::default());
            let ahead = super::super::reads::read_ahead(&mut s, "layer.addData", &json!({"path": path})).unwrap();
            assert!(ahead.reads(), "{path}: expected off-frame raster read-ahead");

            // Cancellation stops the prepared read before landing.
            let cancelled = Control::cancelled_once_started();
            let err = ahead.run(&cancelled).err().expect("cancelled read must not finish");
            assert!(err.contains("cancelled"), "{path}: {err}");
            assert!(cancelled.looked() > 0, "{path}: read-ahead never checked Cancel");
            assert!(s.map().layers.is_empty());

            // Running to completion produces a prepared `GdbRastersRead`.
            let ahead = super::super::reads::read_ahead(&mut s, "layer.addData", &json!({"path": path})).unwrap();
            let done = ahead.run(&Control::new()).unwrap();
            assert!(super::super::reads::prepared::<super::GdbRastersRead>(&done).is_some(), "{path}: expected GdbRastersRead");
            if gdb == &mixed {
                let mark = s.notice_mark();
                super::super::reads::read_land(&mut s, done).unwrap();
                assert_eq!(s.map().layers.len(), 1);
                assert_eq!(s.map().layers[0].name, "roads");
                assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["fras_notes"]);
                let notices = s.notices_since(mark);
                assert_eq!(notices.len(), 1, "{notices:?}");
                assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::DroppedFeature));
            } else {
                // Multi-raster synthetic fixture fails landing (either unavailable or GDAL error) and adds nothing.
                assert!(super::super::reads::read_land(&mut s, done).is_err());
                assert!(s.map().layers.is_empty());
            }
        }

        let mut s_vec = Session::new(crate::Project::default());
        let vec_ahead =
            super::super::reads::read_ahead(&mut s_vec, "layer.addData", &json!({"path": vector_only.display().to_string()})).unwrap();
        assert!(!vec_ahead.reads(), "vector-only .gdb should not prepare raster work");

        // A sole visible raster beside an omitted network internal table produces a note during
        // landing, so preparation must use `GdbRastersRead` (batch key) rather than the sole-raster
        // key so landing consumes the prepared result instead of re-reading on the UI thread.
        const NET_ITEMS: &[[&str; 4]] =
            &[["Streets_ND", "\\Transport\\Streets_ND", "{7771FC7D-A38B-4FD3-8225-639D17E9A131}", "<DENetworkDataset/>"]];
        let raster_with_internal = dir.0.join("raster_net.gdb");
        write_test_gdb(
            &raster_with_internal,
            &[
                ("GDB_Items", TestGdbTable::Items(NET_ITEMS)),
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("N_1_Desc", TestGdbTable::Text("note", "row")),
            ],
        )
        .unwrap();
        let mut s_net = Session::new(crate::Project::default());
        let net_ahead =
            super::super::reads::read_ahead(&mut s_net, "layer.addData", &json!({"path": raster_with_internal.display().to_string()}))
                .unwrap();
        assert!(net_ahead.reads(), "sole raster with internal network table should prepare off-frame work");
        let net_done = net_ahead.run(&Control::new()).unwrap();
        assert!(
            super::super::reads::prepared::<super::GdbRastersRead>(&net_done).is_some(),
            "sole raster with internal network table must prepare GdbRastersRead to match landing"
        );
    }

    /// With GDAL 3.7+ installed (`raster::gdal::test_runs()`), a mixed `.gdb`'s feature class is
    /// added and failed synthetic raster conversions are reported once through
    /// `LossCode::DroppedFeature` both inline and through off-frame `read_ahead`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn filegdb_raster_ready_path_when_gdal_is_installed() {
        if !rustgis_data::raster::gdal::test_runs().unwrap() {
            return;
        }
        use crate::Session;
        use rustgis_analysis::control::Control;
        use rustgis_data::loss::LossCode;
        use rustgis_data::raster::gdal::{FileGdbStatus, filegdb_status};
        use serde_json::json;
        let status = filegdb_status().unwrap();
        if status != FileGdbStatus::Ready {
            // Only a missing GDAL skips: with RUSTGIS_REQUIRE_GDAL set, one older than 3.7 fails.
            assert!(std::env::var_os("RUSTGIS_REQUIRE_GDAL").is_none(), "GDAL 3.7+ is required: {status:?}");
            return;
        }
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-gdb-raster-ready-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        let mixed = dir.0.join("mixed.gdb");
        write_test_gdb(
            &mixed,
            &[
                ("roads", TestGdbTable::Point(8.5, 47.4)),
                ("int8", TestGdbTable::RasterField),
                ("fras_ras_int8", TestGdbTable::Blob("storage_def")),
                ("dem", TestGdbTable::RasterField),
                ("fras_bnd_dem", TestGdbTable::Text("band_id", "1")),
                ("fras_notes", TestGdbTable::Text("note", "keep")),
            ],
        )
        .unwrap();
        let path = mixed.display().to_string();

        // Inline command path.
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let out = s.run("layer.addData", &json!({"path": path})).unwrap();
        assert_eq!(out["features"], json!(1), "{out}");
        assert_eq!(s.map().layers.len(), 1);
        assert_eq!(s.map().layers[0].name, "roads");
        assert_eq!(s.project.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["fras_notes"]);
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].1, Some(LossCode::DroppedFeature));
        assert!(notices[0].0.contains("2 raster datasets (int8, dem) couldn't be read"), "{notices:?}");
        assert!(!notices[0].0.contains("needs GDAL 3.7"), "{notices:?}");

        // Off-frame read-ahead path produces the same result.
        let mut s2 = Session::new(crate::Project::default());
        let mark = s2.notice_mark();
        let ahead = super::super::reads::read_ahead(&mut s2, "layer.addData", &json!({"path": path})).unwrap();
        assert!(ahead.reads());
        let done = ahead.run(&Control::new()).unwrap();
        assert!(matches!(super::super::reads::prepared::<super::GdbRastersRead>(&done), Some(super::GdbRastersRead::Ready(_))));
        super::super::reads::read_land(&mut s2, done).unwrap();
        assert_eq!(s2.map().layers.len(), 1);
        assert_eq!(s2.map().layers[0].name, "roads");
        let notices2: Vec<_> = s2.notices_since(mark).iter().map(|n| (n.text.as_str(), n.loss())).collect();
        assert_eq!(notices2.len(), 1, "{notices2:?}");
        assert_eq!(notices2[0].1, Some(LossCode::DroppedFeature));
        assert!(notices2[0].0.contains("2 raster datasets (int8, dem) couldn't be read"), "{notices2:?}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn wal_geopackage_read_ahead_keeps_matching_stamp() {
        use rustgis_analysis::control::Control;
        use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let dir = std::env::temp_dir().join(format!("rustgis-wal-stamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wal_sites.gpkg");
        let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 1.0))), vec![V::Int(10)]);
        rustgis_data::io::write_path(&ds, &path).unwrap();
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0)).unwrap();
            assert_eq!(mode.to_ascii_lowercase(), "wal");
        }
        let path_str = path.display().to_string();
        let mut s = crate::Session::new(crate::Project::default());
        let ahead = super::super::reads::read_ahead(&mut s, "layer.addData", &serde_json::json!({"path": path_str})).unwrap();
        assert!(ahead.reads());
        let done = ahead.run(&Control::new()).unwrap();
        let prepared = super::super::reads::prepared::<super::GpkgAhead>(&done).expect("GpkgAhead prepared");
        assert!(prepared.stamp.is_some());
        assert_eq!(prepared.stamp, super::gpkg_stamp(&path_str), "WAL open sidecars must not invalidate stamp");
        assert_eq!(prepared.features.len(), 1);
        drop(done);

        // Through a symlink in another directory, a WAL commit beside the resolved target must
        // invalidate the stamp so landing rereads the committed value.
        #[cfg(unix)]
        {
            let link_dir = dir.join("links");
            std::fs::create_dir_all(&link_dir).unwrap();
            let link = link_dir.join("linked.gpkg");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let link_str = link.display().to_string();
            let mut s_link = crate::Session::new(crate::Project::default());
            let ahead_link = super::super::reads::read_ahead(&mut s_link, "layer.addData", &serde_json::json!({"path": link_str})).unwrap();
            let done_link = ahead_link.run(&Control::new()).unwrap();
            let prep_link = super::super::reads::prepared::<super::GpkgAhead>(&done_link).expect("linked GpkgAhead");
            assert_eq!(prep_link.stamp, super::gpkg_stamp(&link_str));
            let writer = rusqlite::Connection::open(&path).unwrap();
            let triggers: Vec<String> = writer
                .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            for t in triggers {
                writer.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
            }
            writer.execute("UPDATE sites SET n = 88", []).unwrap();
            assert_ne!(prep_link.stamp, super::gpkg_stamp(&link_str), "target WAL commit must invalidate symlink stamp");
            super::super::reads::read_land(&mut s_link, done_link).unwrap();
            let n_col = s_link.map().layers[0].dataset.fields.iter().position(|f| f.name == "n").unwrap();
            assert_eq!(s_link.map().layers[0].dataset.features.value(0, n_col), &V::Int(88));
            drop(writer);
        }

        let _ = std::fs::remove_dir_all(&dir);
        // A non-empty `-wal` appearing during the read must invalidate the stamp.
        let before = vec![(std::ffi::OsString::from("wal_sites.gpkg"), 4096, None)];
        let after_dirty =
            vec![(std::ffi::OsString::from("wal_sites.gpkg"), 4096, None), (std::ffi::OsString::from("wal_sites.gpkg-wal"), 4152, None)];
        assert!(super::gpkg_read_stamp(Some(before), Some(after_dirty)).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_photos_uses_prepared_result_and_reports_landing_cap_loss() {
        use rustgis_analysis::control::Control;
        use rustgis_data::{loss::LossCode, photo};

        let dir = std::env::temp_dir().join(format!("rustgis-add-photos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("a.jpg");
        let p2 = dir.join("b.jpg");
        std::fs::write(&p1, photo::example(true, (35.96, "N"), (83.92, "W"))).unwrap();
        std::fs::write(&p2, photo::example(true, (35.97, "N"), (83.93, "W"))).unwrap();

        let mut s = crate::Session::new(crate::Project::default());
        let params = serde_json::json!({"paths": [p1.display().to_string()], "name": "Trip"});
        let ahead = super::super::reads::read_ahead(&mut s, "layer.addPhotos", &params).unwrap();
        let done = ahead.run(&Control::new()).unwrap();
        // Removing the file before landing proves landing consumes the prepared result rather than
        // re-reading from disk on the UI thread.
        std::fs::remove_file(&p1).unwrap();
        let mark = s.notice_mark();
        let out = super::super::reads::read_land(&mut s, done).unwrap();
        assert_eq!(out["photos"], 1);
        assert!(
            s.notices_since(mark).iter().all(|n| n.loss.is_none()),
            "clean add must not emit a loss notice: {:?}",
            s.notices_since(mark)
        );

        // Two prepared reads against the same layer whose combined total exceeds MAX_PHOTOS must
        // report the landing-time drop with DroppedOverLimit.
        std::fs::write(&p1, photo::example(true, (35.96, "N"), (83.92, "W"))).unwrap();
        let both = serde_json::json!({"paths": [p1.display().to_string(), p2.display().to_string()], "name": "Trip"});
        let ahead2 = super::super::reads::read_ahead(&mut s, "layer.addPhotos", &both).unwrap();
        let done2 = ahead2.run(&Control::new()).unwrap();
        // Fill the layer to MAX_PHOTOS - 1 before landing the second prepared read.
        let id = s.map().layers[0].id;
        let l = s.map_mut().layer_mut(id).unwrap();
        let template = l.dataset.features.row(0).unwrap().to_feature();
        while l.dataset.features.len() < photo::MAX_PHOTOS - 1 {
            let (_, geom, attrs) = template.clone().into_parts();
            l.dataset.push(geom, attrs);
        }
        let mark2 = s.notice_mark();
        let out2 = super::super::reads::read_land(&mut s, done2).unwrap();
        assert_eq!(out2["photos"], 1);
        assert_eq!(out2["skipped"], 1);
        assert!(
            s.notices_since(mark2).iter().any(|n| n.loss == Some(LossCode::DroppedOverLimit) && n.text.contains("1 photo")),
            "expected DroppedOverLimit(1), got {:?}",
            s.notices_since(mark2)
        );

        // Shrinking the full layer before landing a prepared read must add all prepared photos
        // against the live room, with no false full-layer loss notice.
        let ahead3 = super::super::reads::read_ahead(&mut s, "layer.addPhotos", &both).unwrap();
        let done3 = ahead3.run(&Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().dataset.features.edit_rows(|rows| rows.truncate(1));
        let mark3 = s.notice_mark();
        let out3 = super::super::reads::read_land(&mut s, done3).unwrap();
        assert_eq!(out3["photos"], 2);
        assert_eq!(out3["skipped"], 0);
        assert!(
            s.notices_since(mark3).iter().all(|n| n.loss.is_none()),
            "shrinking the layer before landing must not emit a loss notice: {:?}",
            s.notices_since(mark3)
        );

        // Non-regular explicit paths (e.g. a directory) are rejected before reading with a loss notice.
        let bad_dir = dir.join("subdir");
        std::fs::create_dir_all(&bad_dir).unwrap();
        let with_dir = serde_json::json!({"paths": [p1.display().to_string(), bad_dir.display().to_string()], "name": "Trip2"});
        let mark4 = s.notice_mark();
        let out4 = s.run("layer.addPhotos", &with_dir).unwrap();
        assert_eq!(out4["photos"], 1);
        assert_eq!(out4["skipped"], 1);
        assert!(
            s.notices_since(mark4).iter().any(|n| n.loss == Some(LossCode::DroppedFeature) && n.text.contains("not a regular file")),
            "expected DroppedFeature for non-regular path, got {:?}",
            s.notices_since(mark4)
        );

        // Folder listing notices: clean folder emits none; truncation emits DroppedOverLimit;
        // unreadable directory entries emit DroppedFeature.
        let clean = super::read_photos_work_with("Clean", Vec::new(), Some(dir.display().to_string()), photo::MAX_PHOTOS, 10).unwrap();
        assert_eq!(clean.ds.features.len(), 2);
        assert!(clean.report.messages.is_empty(), "clean folder must emit no notices: {:?}", clean.report.messages);

        let capped = super::read_photos_work_with("Capped", Vec::new(), Some(dir.display().to_string()), photo::MAX_PHOTOS, 1).unwrap();
        assert_eq!(capped.ds.features.len(), 1);
        assert!(
            capped
                .report
                .messages
                .iter()
                .any(|m| m.loss == Some(LossCode::DroppedOverLimit) && m.text.contains("listing stopped at 1 photos")),
            "expected DroppedOverLimit on folder cap, got {:?}",
            capped.report.messages
        );

        let entries: Vec<std::io::Result<std::path::PathBuf>> =
            vec![Ok(p1.clone()), Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"))];
        let (found, unreadable, truncated) = super::collect_folder_photos(entries.into_iter(), 10).unwrap();
        assert_eq!(found, vec![p1]);
        assert_eq!(unreadable, 1);
        assert!(!truncated);
        let mut rep = rustgis_data::ReadReport::default();
        super::append_folder_listing_notices(&mut rep, "/photos", unreadable, truncated, 10);
        assert_eq!(rep.skipped, 1);
        assert!(
            rep.messages.iter().any(|m| m.loss == Some(LossCode::DroppedFeature) && m.text.contains("1 folder entry couldn't be read")),
            "expected DroppedFeature for unreadable entry, got {:?}",
            rep.messages
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
