---
name: geoprocessing
description: Run geoprocessing tools and chain them — buffer, clip, erase, split, dissolve, join attributes, select by location or attributes, summarize within, summary statistics, simplify, export features, kernel density. Use for "within N km of", "inside", "merge by", "count per", "overlay", "join tables", "density surface", or any multi-step analysis.
---

# Geoprocessing

Based on the RustGIS user guide, Analysis › Geoprocessing tools
(`read_doc` `{"page": "user-guide/analysis.md", "section": "Geoprocessing tools"}`).

1. **Find the tool:** `search_tools` with words ("buffer", "overlay", "count points", "density"), then
   `describe_tool` for its parameters, every time: the names below are for finding a tool, not its parameters.
   The built-in tools are:
   - proximity: `buffer`, `near`
   - overlay: `clip`, `erase`, `intersect` (the parts inside each overlay polygon, with both layers'
     attributes), `identity` (the same, plus the parts outside every overlay polygon), `union` (two
     polygon layers: every piece either covers), `symmetricalDifference` (the pieces only one covers),
     `update` (one layer's polygons laid over the other's), `split` (one clipped layer per split polygon, or per
     value of its `field`)
   - generalization: `dissolve`, `simplify`
   - geometry: `convexHull`, `featureToPoint`, `featureVerticesToPoints`, `pointsAlongLines`,
     `xyTableToPoint`, `calculateGeometry`, `polygonToLine`, `splitLineAtVertices`,
     `featureEnvelopeToPolygon`, `unsplitLine`, `checkGeometry`, `repairGeometry`, `compareRepairs`
     (a table of how each `rule` of `repairGeometry` would repair each invalid feature: read it to
     suggest a rule and say what it changes before repairing)
   - selection: `selectByLocation`, `selectByAttributes`
   - statistics: `countPoints` (Summarize Within), `summaryStatistics`, `pivotTable`,
     `tabulateIntersection`, `getisOrdGiStar` (Hot Spot Analysis: where high or low values of a
     numeric field cluster among the points of a point layer; adds a z-score, a p-value and a hot or cold bin to each point; each point is compared with its nearest `neighbors`, or with `neighborhood` `Distance band` every point within `distance` in `units`)
   - joins: `spatialJoin` (by location), `joinField` (by a key field)
   - conversion: `exportFeatures`
   - density: `kernelDensity`
   - terrain: `contour` (contour lines, with `outputType` `Polygons` the bands between levels, or with `Shells` everything at or above each level, of a raster band such as a DEM; by `interval` or a list of `levels`; optionally clipped to a polygon `mask` layer)
2. **Run it:** use `run_tool` with layers named in `params`. The output is usually one new layer,
   and the result names it: use that name as the next step's input. Give `output` a clear name
   when the chain is long. A tool with several outputs (`split`, one layer per split area) lists
   them all among the layers it added: pick the layer the next step needs, or run that step on
   each.
3. **The selection:** clear a selection only if it limits the tool's input and the user wants the
   whole layer or table. For any layer whose selection could limit the features read (including
   the `select` layer below), check `list_layers` first if the user wants all its features.
   If it reports `"streamed": true` for that layer, stop before clearing or running the tool.
   Explain that a selection can return on the next read even when `"selected": 0`. Ask before
   using Load All Features (`layer.loadAll`), which loads the whole layer into memory and clears
   its selection.
   To clear the selection on a fully loaded layer `L` alone, use
   `select.rows` `{"layer": L, "rows": [], "mode": "subset"}`.
   The default mode clears other layers' selections too.
   For a standalone table `T` (for example, the input to `xyTableToPoint`), clear only its selection
   with `select.byAttributes` `{"table": T, "where": "1 = 0", "mode": "subset"}`.
   `selectByAttributes` and the default `new` mode of `selectByLocation` replace the input layer's
   selection and clear selections on other layers. For `selectByLocation` with `add`, `remove` or
   `subset`, keep the input selection so the tool can combine it with the matches.
   If the `select` layer has a selection, `selectByLocation` matches against only those features.
   If the user wants all selecting features, clear that selection with `select.rows` as above
   when the layers differ or the mode is `new`. If both roles share a selection in `add`, `remove`
   or `subset`, clearing it would discard the input selection too. Keep it and ask how to proceed.
4. **Units:** `buffer` distances take `units`. Check `describe_tool` for the default and say which
   you used.
5. **Check:** read the output with `list_layers` (feature count) or `read_features` before going on,
   and report counts and the names of the layers made. Each run is one undo step.

For raster analysis (slope, NDVI, viewshed, suitability), the guided workflows are in
`user-guide/analysis.md` › Analysis workflows. The GeoLibre/Whitebox tools are in
`user-guide/analysis.md` › GeoLibre tools; find them with `search_tools` too.
