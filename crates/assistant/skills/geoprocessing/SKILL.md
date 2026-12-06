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
     `featureEnvelopeToPolygon`, `unsplitLine`, `checkGeometry`, `repairGeometry`
   - selection: `selectByLocation`, `selectByAttributes`
   - statistics: `countPoints` (Summarize Within), `summaryStatistics`, `pivotTable`,
     `tabulateIntersection`
   - joins: `spatialJoin` (by location), `joinField` (by a key field)
   - conversion: `exportFeatures`
   - density: `kernelDensity`
2. **Run it:** use `run_tool` with layers named in `params`. The output is usually one new layer,
   and the result names it: use that name as the next step's input. Give `output` a clear name
   when the chain is long. A tool with several outputs (`split`, one layer per split area) lists
   them all among the layers it added: pick the layer the next step needs, or run that step on
   each.
3. **The selection:** tools process only the selected features when a layer has a selection. Clear it
   with `select.clear` first unless the user meant the selection.
4. **Units:** `buffer` distances take `units`. Check `describe_tool` for the default and say which
   you used.
5. **Check:** read the output with `list_layers` (feature count) or `read_features` before going on,
   and report counts and the names of the layers made. Each run is one undo step.

For raster analysis (slope, NDVI, viewshed, suitability), the guided workflows are in
`user-guide/analysis.md` › Analysis workflows. The GeoLibre/Whitebox tools are in
`user-guide/analysis.md` › GeoLibre tools; find them with `search_tools` too.
