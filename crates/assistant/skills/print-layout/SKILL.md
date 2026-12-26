---
name: print-layout
description: Make a printable page layout (map frame, title, legend, north arrow, scale bar) and export it to PDF or PNG. Use when asked for a "layout", "print", "PDF" or a map "with a legend".
---

# Print layout

1. Get the map right first: symbology, labels and extent. A layout's map frame shows the map's current view.
2. For a striking or stylised poster, follow `poster-map` when it is listed; otherwise go on
   here. For a finished sheet or a figure for a paper in one step, use `layout.publication`
   (`search_commands` "publication" for every option). The choices it needs from you:
   - `"profile"`: a page size (`"a4"`, `"letter"`, … `"a0"`, turned to the area's shape), with an
     orientation to choose it (`"a4-portrait"`), or a figure size (`"figure-1col"`, `"thesis-full"`).
   - `"extent"` to fit, and the texts: `"title"`, `"subtitle"`, `"sources"`, `"note"`.
   - `"style"`: `"classic"` (the default), `"banner"`, `"panel"`, `"editorial"`, `"modular"`,
     `"poster"`, `"edge"` (the map from side to side; the only style that takes `"paper"`, the page
     colour, and `"kicker"`, a line over the title), or `"mosaic"` (a key map and 1 to 6 numbered
     detail maps in `"panels"`). `"edge"` and `"panel"` take `"figures"`, up to three
     `{"value", "label"}`, whose texts may hold layer statistics such as `{count:Layer}`.
   - `"locator"`, `"grid"`, `"scaleBar"` and `"northArrow"` take `"none"` to leave that part out.
   It places the frame at a round scale and the surrounds where they cover the least data; read its
   `"moved"` and `"warnings"`. Its result lists every element's id (`"elements"`), so skip to step 5
   to adjust them. Otherwise, `layout.new`
   `{"name": N, "page": "letter"|"a4"|…, "orientation": "landscape"|"portrait"}` creates the layout and
   opens it.
3. `layout.addFrame` for the map frame (`search_commands` "map frame" for its position and size parameters, in
   millimetres from the page's top-left).
4. `layout.addElement` for each element with a `kind`: `"text"` (the title, large and bold, at the top), `"legend"`,
   `"northArrow"`, `"scaleBar"`, and optionally `"dynamicText"` (the date or a source line) or `"picture"`. Keep a
   margin of about 10 mm. The legend and scale bar usually go along the bottom or the right edge. Each kind has many
   options (a legend's columns, fonts and class labels; a scale bar's units and divisions): `search_commands`
   "layout element" lists them, so look before guessing.
5. Adjust with `layout.update` (`{"element": id, "x", "y", "w", "h", "text", "size", "bold", "valign", "lineSpacing", "case", "markup", "path", "image"}`). The ids come from the
   results of the earlier calls.
6. Look at the page (`view_map` with `"layout"`, and `"region"` to read small text). Fix a legend over the
   data, text that overlaps or is cut off, or a frame that leaves the area small, then look again. When the look
   is refused (a frame on web tiles needs the network), tell the user the page went unchecked and go on.
7. `layout.export` `{"path": "<folder>/map.pdf"}`, or `.png` with a `dpi` (300 for print). Exporting writes a file, so the
   user is asked first. Give the path in full (`<folder>` stands for a full folder path, such as `C:/Users/me/Documents` or `/home/me/Documents`); `~` is the home folder, and a relative path is read from the saved project's folder. `layout.close` goes back to the map.

Tell the user the page size and what's on it, and where the file is.
