---
name: print-layout
description: Make a printable page layout — map frame, title, legend, north arrow, scale bar — and export it to PDF or PNG. Use when asked for a "layout", "print", "PDF", "poster" or a map "with a legend".
---

# Print layout

1. Get the map right first: symbology, labels and extent. A layout's map frame shows the map's current view.
2. For a finished sheet or a figure for a paper in one step, use `layout.publication` with a `"profile"`
   (a page size alone, `"a4"`, `"letter"`, `"legal"`, `"tabloid"`, `"a5"` to `"a0"`, for a sheet turned to the area's shape, or with its orientation, `"a4-portrait"`, `"letter-landscape"`, … to choose; `"figure-1col"`, `"thesis-full"`, … for a figure), the `"extent"`
   to fit, and the texts: `"title"`, `"subtitle"`, `"sources"`, `"note"`, a `"locator"` (`"globe"`: the visible polygon layers held in the project, not streamed ones, over the basemap; `"inset"`; `["inset", "globe"]`, both, the globe outlining the inset; or `"none"`; when omitted, `"globe"` on a sheet and `"none"` on a figure), and `"decimal": ","` for a map in a language with a decimal comma. A sheet's `"style"` arranges it: `"classic"` (the default), `"banner"`, `"panel"`, `"editorial"`, `"modular"`, `"poster"` (for a poster-like sheet), `"edge"` (the map from side to side of the page; it also takes `"paper"`, the page colour as `"#RRGGBB"`, `"kicker"`, a short line over the title, and `"figures"`, up to three `{"value", "label"}` under the map, whose texts may hold layer statistics such as `{count:Layer}`; `"panel"` takes `"figures"` too, stacked in its panel) or `"mosaic"` (a key map and 1 to 6 detail maps numbered on it, listed in `"panels"` as `[west, south, east, north]` in degrees, or as `{"extent": …}` or `{"bookmark": "name"}` of the map, with a `"label"` on its number and a `"scale"` (1:N) if wanted; without `"extent"` the key map holds them all), with an `"accent"` colour as `"#RRGGBB"`. Its
   surrounds (locator, north arrow, legend, scale bar) start from an `"arrangement"` (`"classic"`, `"mirrored"`, `"legendRight"`, `"legendTop"`, or a corner for each; `"best"`, the default, tries the user's favourite, set with `layout.arrangement`, and the others), and one over the data moves to the freest place in the frame, the largest first (the legend, as a rule); read its `"arrangement"`, `"moved"` and `"warnings"`. It places the frame at a round scale, the
   graticule, legend (a long one in up to three columns: its own choice, though a legend takes up to six), scale bar and north arrow, and wraps the footer. `"grid"`, `"scaleBar"` and `"northArrow"` take `"none"` to leave that part out, or an object of its options (the grid's `"step"` or `"type"`, the bar's `"units"` or `"style"`, the arrow's `"style"`, `"fill"`, `"outline"` and `"show"`). Its result lists every element's id and name
   (`"elements"`), so skip to step 5 to adjust them. Otherwise,
   `layout.new` `{"name": N, "page": "letter"|"a4"|…, "orientation": "landscape"|"portrait"}` creates the layout and
   opens it.
3. `layout.addFrame` for the map frame (`search_commands` "map frame" for its position and size parameters, in
   millimetres from the page's top-left).
4. `layout.addElement` for each element with a `kind`: `"text"` (the title, large and bold, at the top), `"legend"`,
   `"northArrow"`, `"scaleBar"`, and optionally `"dynamicText"` (the date or a source line). Keep a margin of about
   10 mm. The legend and scale bar usually go along the bottom or the right edge. A north arrow takes a `"style"`
   (`"classic"`, `"compass"`, `"triangle"`, `"star"`); a scale bar `"units"` (`"auto"`, `"kilometers"`, `"meters"`,
   `"miles"`, `"feet"`), `"divisions"` and a `"style"` (`"alternating"`, `"stepped"`, `"line"`); it can also take
   `"subdivisions"` (0–10), `"divisionsBeforeZero"` (0–2), `"labelPosition"` (`"above"`, `"below"`), `"unitLabel"`
   (text; `""` for none), `"unitLabelPosition"` (`"afterLabels"`, `"afterBar"`, `"above"`, `"below"`), `"decimals"`
   (`"auto"`, the default, or 0–3 fixed with the thousands set apart, as a chart's), `"textSize"` (4–100 pt, its
   labels' size) and `"fit"` (`"adjustDivisionValue"`, `"adjustDivision"`, `"adjustWidth"`). A `"legend"` can take
   `"columns"` (1–6), `"fit"` (`"manual"`, `"adjustSize"`, `"adjustColumns"`, `"adjustColumnsAndSize"`: shrink its
   text or add columns to fit its box), `"subtitle"` (one line under its title), `"patchWidth"` (4 to 100) and `"patchHeight"` (3 to 100) (points; the size of a line, polygon or raster class row's patch, default 16 and 9), `"patchShape"` (`"rectangle"`, `"rounded"` or `"circle"`: the shape of area patches), `"wrapWidth"` (5 to 2000 mm, 0 for none: a layer name or class label wider than it is broken into lines; a character wider than it keeps a line of its own, and a name that would take more than 200 lines stays on one), `"titleBold"`/`"titleColor"`, `"layerNameBold"`/`"layerNameColor"` and `"labelBold"`/`"labelColor"` (the weight and colour of its title, of its layers' names and of its classes' labels; unset, the title and the names over classes are bold, a one-symbol layer's name and the class labels regular, all in the legend's ink), `"titleSizeFactor"`, `"layerNameSizeFactor"` and `"labelSizeFactor"` (0.5 to 3; how many times its usual size each is drawn at), `"font"` (`"sans"`, the default, `"serif"` or a family's name, kept and drawn in its `"fallback"` where it isn't installed; all the legend's texts), `"sizes": "nested"` (a point layer's marker sizes one inside another on a common base), `"showCounts": true` (each class row ends in its number of features; none for a layer read from a database, over the web or a view at a time from other files),
   `"showLayerNames": false`, `"layerOrder": ["<layer>"]` (those layers first, the map unchanged), `"columnBreaks": ["<layer>"]` (each starts a column; no `"columns"` above 1 beside them), `"oneRow": true` (every entry side by side in one row, however many; no `"columns"` above 1 or `"columnBreaks"` beside it) and `"classLabels"` (`{"<layer>": {"<class label>": "<text>"}}`: its own text for a
   class, the layer keeping its label).
   A `"picture"` takes a `"path"` (a PNG or JPEG file; it remembers the file) or an `"image"` (base64);
   `layout.update` with `"path"` reads it again. A `"text"` or `"dynamicText"` can take
   `"valign"` (`"top"`, `"middle"`, `"bottom"`), `"lineSpacing"` (0.5–3, default 1) and `"case"`
   (`"none"`, `"upper"`, `"lower"`; applied when drawn, the text kept as typed). `"grid"` adds a graticule to the frame
   (`"style": "ticks"` for neatline ticks, `"format": "dms"`, `"edges"`).
5. Adjust with `layout.update` (`{"element": id, "x", "y", "w", "h", "text", "size", "bold", "valign", "lineSpacing", "case", "path", "image"}`). The ids come from the
   results of the earlier calls.
6. `layout.export` `{"path": "<folder>/map.pdf"}`, or `.png` with a `dpi` (300 for print). Exporting writes a file, so the
   user is asked first. Give the path in full (`<folder>` stands for a full folder path, such as `C:/Users/me/Documents` or `/home/me/Documents`); a relative path is read from the working folder. `layout.close` goes back to the map.

Tell the user the page size and what's on it, and where the file is.
