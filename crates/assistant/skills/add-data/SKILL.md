---
name: add-data
description: Add data to the map with the right coordinate system: files (vector, raster, GRIB, LiDAR), web addresses, DuckDB SQL queries, databases, STAC catalogs and Overture Maps. Use for "open", "load", "add", "import", "show this file/URL".
---

# Adding data

Based on the RustGIS user guide, Data (`read_doc` `{"page": "user-guide/data.md"}`). Every format
and its limits are listed in `user-guide/data-formats.md`.

- **A file on this computer:** `layer.addData` `{"path": P}`. Reading files asks the user first.
  A GeoPackage, GDAL or DuckDB file with several layers takes `"layer"`.
- **CSV / TSV:** points come from `"x"` and `"y"` columns, or a `"wkt"` column. When the
  coordinates aren't longitude/latitude, give their `"crs"` (`"EPSG:2271"`). Without it, projected
  coordinates land in the wrong place. Use `"delimiter"` when it isn't a comma.
- **A web address:** `layer.addUrl` `{"url": U}` for GeoJSON, CSV, GeoParquet, FlatGeobuf,
  GeoPackage, zipped Shapefiles, KML/KMZ, GPX, GeoTIFF, GRIB or a PMTiles archive. This uses the
  network, so the user is asked first. For a FlatGeobuf or GeoParquet, use
  `"bbox": [minX, minY, maxX, maxY]` in the file's coordinate system to read only that area into an
  ordinary vector layer: by range when the file has a spatial index or bbox covering, otherwise
  after a capped whole download. Add `"where"` to apply a definition query before the feature
  limit. A GeoParquet's list, map and struct columns aren't fields: `"columns": ["names.primary",
  "address_levels"]` reads them (a struct's field by its dotted path, a whole list or struct as
  JSON text), with `layer.addData` too.
  One record of a large GRIB file, or a box of it: `"bytes": [first, last]`, the octets its `.inv`
  inventory gives (the record's offset to the next one's, less one, so `last` is its final octet), and
  `"bbox"`, in the GRIB row of `user-guide/data-formats.md`.
- **SQL:** `layer.addSql` `{"sql": "SELECT … FROM read_parquet('…')"}` runs one DuckDB query
  (DuckDB Spatial's `ST_` functions; PostgreSQL through `"database"`). It needs DuckDB installed on
  the desktop.
- **Databases:** `layer.addDatabase` `{"database": D, "password"?: P}` adds the tables with
  geometry of a PostgreSQL/PostGIS connection (`postgres:host=… dbname=…`), a MySQL or MariaDB
  address (`mysql://user@host:3306/database`) or a `.duckdb` file; `info.databaseTables` lists
  them first. Desktop only.
  A SQL Server enterprise geodatabase (a `.sde` file, read with `connection.readSde`) is read-only, with its
  own rules for naming a feature class: `read_doc` `{"page": "user-guide/data.md", "section": "Enterprise geodatabases (SDE)"}`.
- **Catalogs:** STAC, Overture Maps, Source Cooperative, OpenStreetMap and open-data portals are
  described in `user-guide/data.md`; find their commands with `search_commands` ("stac", "overture",
  "openstreetmap").
- **Web tiles:** basemaps and tile services go through `map.addTiles` `{"url": …}`, not
  `layer.addData`.

After adding: `list_layers` confirms the layer, its geometry type, feature count and fields, and
`layer.zoomTo` frames it. If a layer lands in the wrong place, its coordinate system was wrong:
remove it (`layer.remove`) and add it again with the right `"crs"`. Large files may load a
sample first; `layer.loadAll` loads every feature.
