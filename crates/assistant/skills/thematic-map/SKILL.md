---
name: thematic-map
description: Style a layer by its data (graduated colours, categories, proportional symbols), label it and export the map. Use for "colour by", "show … by …", a choropleth or proportional symbols.
---

# Thematic map

1. Find the layer and field: `list_layers`, then `read_features` with a small `limit` to see the values. A numeric
   field suits graduated or proportional symbols; text or a few distinct values suit unique values.
2. Style it with `run_command` `layer.symbology`:
   - Numbers: `{"layer": L, "type": "graduated", "field": F, "classes": 5, "method": "naturalBreaks"}`, with an
     optional `"ramp"`. `headTailBreaks` suits a few very large values among many small ones, and `"breaks": [upper
     bounds]` in place of `"method"` sets the classes by hand; `search_commands` lists the other methods.
   - Where the field is yours to choose, shade areas by a rate or a density (per person, per km²), so a big
     area doesn't read as "more"; a field the user names is the one to use. `"field"` takes a field, not an
     expression, so write the rate first: `edit.addField` (`"type": "double"`), then `edit.calculateField`
     (e.g. `"expression": "population / area('km2')"`), and style that field. Name the new field in your
     reply, and ask first when the request doesn't make clear which rate. A count or a size suits `"type":
     "proportional"`, which needs points (for areas, `featureToPoint` first); `"minSize"` and `"maxSize"`
     (points, 4 and 28 by default) set the smallest and largest markers, and `"legendValues"` (1 to 6
     numbers) the values its legend draws, such as round ones. `edit.calculateField` and
     `featureToPoint` work on only the selected features when the layer has a selection: for a map of the
     whole layer, clear that layer's first with `select.rows` `{"layer": L, "rows": [], "mode": "subset"}`
     (the default mode clears every layer's).
   - Categories: `{"layer": L, "type": "unique", "field": F}`. More than about 12 categories is hard to read, so
     suggest grouping first.
   - Colours: `layer.ramp` changes the ramp afterwards (`search_commands` "color scheme" for the names).
     Use sequential ramps for amounts, diverging ones for values around a midpoint.
3. Context: dim other layers with `layer.transparency`, or hide them with `layer.visibility`. `map.basemap` `paper`
   keeps a choropleth readable.
4. Labels, if they help: `labels.field`, then `labels.enable` `{"on": true}`. Keep them sparse with `labels.style`
   (size, halo) or a visibility range.
5. Frame the view with `layer.zoomTo`, then export with `share.exportMap` `{"path": "<folder>/map.png"}`. Exporting writes a
   file, so the user is asked first. Give the path in full (`<folder>` stands for a full folder path, such as `C:/Users/me/Documents` or `/home/me/Documents`); `~` is the home folder, and a relative path is read from the saved project's folder. For a page with a legend and title, load the `print-layout` skill, or `poster-map`, when it is listed, for a striking poster.

Say what you did in a sentence or two: which field, how many classes, which method. Everything can be undone.
