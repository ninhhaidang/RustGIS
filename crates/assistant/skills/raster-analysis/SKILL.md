---
name: raster-analysis
description: Analyze rasters: spectral indices (NDVI, NDWI, NBR), change between two dates, slope and hillshade, and statistics per polygon. Use for "NDVI of this scene", "water or burn index", "change between 2020 and 2024", "mean per district".
---

# Raster analysis

Based on the RustGIS user guide, Analysis › Imagery (`read_doc` `{"page": "user-guide/analysis.md", "section": "Imagery"}`).

1. **Get the raster.** A file: `layer.addData` `{"path": P}` (the user is asked first; the `add-data` skill has the
   details). A satellite scene: `stac.collections` lists a catalog's collections, `stac.search` `{"collections": ID,
   "bbox": [west, south, east, north], "datetime": "2024-06-01/2024-06-30", "maxCloud": 20, "limit": 5}` finds scenes,
   and `stac.addIndex` `{"item": ITEM, "index": "ndwi", "bbox": [west, south, east, north]}` reads one index of a
   scene (ITEM is one entry of the search's items, given whole). All three use the network, so the user is asked first.
   Without `cellSize` it reads only about 2,048 cells across the `bbox`, so the result is a reduced-resolution view:
   for two dates to compare, give both the same `bbox` and `cellSize` (then compare their coordinate system and cell
   size with `raster.info`: scenes in different UTM zones can still differ).
   Tiles of one grid (the same coordinate system and cell size) join with `raster.mosaic` `{"inputs": [A, B]}`, which
   refuses others; where they overlap the first wins, or `"operator"`: `last`, `mean`, `min` or `max` (say, `mean` for two
   DEMs). For a series of dates use `cube.reduce` or `cube.trend`, described in `user-guide/analysis.md`
   under Trend analysis and Summarising a data cube over time; `stac.addCube` only draws the dates on the time slider.
2. **One grid.** Rasters are compared cell by cell, so put them on one grid first. `raster.change` puts the second
   raster's cells onto the first's by nearest neighbour and says so: when the two differ in coordinate system or
   cell size, or their cells don't line up or cover different areas, first put the later one on the earlier one's grid
   with `raster.project` `{"layer": LATER, "grid": EARLIER, "resampling": "bilinear", "name": N}` (`"nearest"` or
   `"mode"` for classes, `"average"` going to coarser cells).
3. **Compute.** Each command adds a new layer and leaves its input as it was.
   - `raster.index` `{"layer": L, "index": "ndvi", "red": 3, "nir": 4}`: `ndvi` (red, nir), `ndwi` (green, nir),
     `savi` (red, nir), `nbr` (nir, swir), `ndbi` (swir, nir), `evi` (red, nir, blue), `ci` (nir, green), `gemi`
     (red, nir). Bands are numbered from 1 in the file's order; the defaults are blue 1, green 2, red 3, nir 4, swir 5,
     so check the band names with `raster.info` and give the number of each band the index reads.
     `savi`, `evi` and `gemi` assume reflectance from 0 to 1. A file's scale and offset are applied as it is read
     (`layer.addData` with `"scaled": false` keeps the stored values), so values in the thousands mean the file
     carries no scale: tell the user instead of reporting the result.
   - `raster.change` `{"before": A, "after": B, "method": "difference"}`: make the index of each date first, then
     compare the two index layers (`band` is 1-based, default 1). `difference` is after minus before, so a burn shows
     as a drop in `nbr`; `ratio` is after over before and `percent` the change as a percentage of before, and both
     leave a cell where before is 0 without a value, and say how many. A cell of the earlier raster with a value, outside
     the later one, is left without a value too, and counted; a cell either raster draws see-through has no value, not
     counted. With no cell left the command is refused.
   - `raster.function` `{"layer": L, "function": "slope", "units": "degrees"}`: `slope`, `aspect` and `hillshade` of
     an elevation raster, in the unit of its cell size: metres on a geographic one (`zFactor` converts, 0.3048 for feet),
     and slopes come out too low on a Web Mercator one unless `"method": "ground"` is passed (or the DEM is projected first), and `"computeEdges": false` leaves cells beside no-data or the raster's edge empty instead of clamping or centre-filling; `bandMath` takes
     `"expression": "(b4-b3)/(b4+b3)"` over one raster's bands; `remap` and `threshold` make classes.
4. **By zone.** `gp.zonalStats` `{"raster": R, "polygons": Z, "stats": ["mean", "count"], "output": N}` adds a copy of the
   polygons with a field per statistic (`stats` defaults to mean, min, max, sum, count and stddev; `bands` to band 1).
   The polygons need not be in the raster's coordinate system. When `Z` has a selection, only the selected polygons
   are used. If the user wants all polygons, check `list_layers` first. If it reports `"streamed": true`
   for `Z`, stop before clearing or running the tool. Explain that a selection can return on the next
   read even when `"selected": 0`. Ask before using Load All Features (`layer.loadAll`), which loads
   the whole polygon layer into memory and clears its selection.
   If the user wants all polygons in a fully loaded layer, clear only that layer's selection with
   `select.rows` `{"layer": Z, "rows": [], "mode": "subset"}`.
   The default mode clears other layers' selections too. A cell counts when its centre is inside the
   polygon, and a polygon with a count of 0 has empty statistics: it lies off the raster, over cells without a value,
   is too small to hold a cell centre, or its geometry is invalid. For the area of each land-cover class in each zone
   use the `tabulateArea` tool (`describe_tool`, then `run_tool`): the mean of class codes means nothing.
5. **Check and report.** `raster.info` on each result gives its coordinate system, cell size, no-data value and, for each
   band, the minimum, maximum, mean and the number of cells with a value. Only `ci` and `gemi` say how many cells they
   left without a value, so take the count of the others and of `raster.change` from `raster.info` (cells with a value
   against width times height; a large file read in place is described by the overview it holds, which the answer marks
   as an overview of the file, so the count is of that). Report the coordinate system, the value range and that count
   before styling: an index that should stay between -1 and 1 (`ndvi`, `ndwi`, `nbr`, `ndbi`) and doesn't, or a result with no cells, usually
   means a wrong band number or an unscaled file. Style the result with `raster.symbology` (`search_commands` shows
   its parameters).

Say what you ran: the commands, the bands used, the coordinate system and how many cells have no value.
