# Getting Started

## Open the app

- **In the browser**: open [web.rustgis.app](https://web.rustgis.app). Nothing to install.
- **On the desktop**: [install](installation.md) RustGIS and start it. On first launch it opens
  the World Atlas sample: countries, cities, rivers and lakes from Natural Earth.
- **From source**:

```sh
cargo run --release -p rustgis -- --sample    # always opens the World Atlas sample
cargo run --release -p rustgis -- places.geojson
cargo run --release -p rustgis -- atlas.rgis   # a saved project
cargo run --release -p rustgis -- lesson.rgispkg   # a project package, opened unsaved
```

## Five minutes with the World Atlas

If you already changed the start-up settings, use **Project › New › World Atlas** to open the
sample again. **Settings › Start-up › Start With** chooses what opens next time.

1. **Explore.** Drag to pan, scroll to zoom, and click a country to see its attributes in a
   pop-up. Press ++home++ for the full extent, or pick a place from **Home › Bookmarks**.
2. **Style a layer.** Click *Countries* in the Layers pane, then open **Style › Symbology**.
   In the Symbology pane, choose *Graduated Colors*, set *Field* to `pop_est` and pick a colour
   scheme. *Unique Values* instead colours categories such as `continent`.
3. **Select.** Open **Home › Select By Attributes**, choose *Countries* under *Input Rows*,
   enter `continent = 'Asia'` under *Where*, and press *Apply*. Open the attribute table with
   ++ctrl+t++. Rows and map features stay in sync.
4. **Analyze.** Open **Analyze › Buffer**. Set *Input Features* to *Cities*, *Distance* to
   `300`, *Units* to *Kilometers* and *Dissolve* to *All*, then press *Run*. The result is added
   as a new layer, and the run is listed under **Analyze › History**.
5. **Change the view.** **View › Globe** turns the map into a 3D globe; **View › Projection**
   offers Equal Earth, Robinson and other projections. **Home › Add › Basemap** switches the basemap or
   adds a web tile layer, and its **Celestial Bodies** take the map to the Moon or Mars.
   Right-drag (or ++ctrl++-drag) turns and tilts the map; click the north arrow to reset it.
6. **Share.** **Publish › Export Map** saves a PNG with labels and a scale bar. **Home › New
   Layout** offers page sizes and **Publication Layout** presets for sheets (in one of seven styles) and figures;
   its **Layout Wizard…**, also on **Publish › New**, builds one step by step.
   Choose a page size for a page with a map frame, legend, north arrow and scale bar.
   **Project › Save As** writes a `.rgis` project.

!!! tip "Command search"
    Press ++ctrl+k++ to find any command or geoprocessing tool by name.
    On macOS, use ++cmd++ in place of ++ctrl++ for shortcuts.

## Select and export a list

A second walk-through with the World Atlas: list the cities that lie in Asia and save the list
as a spreadsheet. Press ++ctrl+k++ to find a command or tool by name wherever a step doesn't
say where it is.

1. **Select the countries.** With *Countries* in the Layers pane, open **Home › Select By
   Attributes**, enter `continent = 'Asia'` under *Where* and press *Apply*, as in step 3 above.
2. **Select the cities in them.** Open the tool **Select Layer By Location**. Set *Input
   Features* to *Cities* and *Selecting Features* to *Countries*, leave *Relationship* at
   *Intersects* and *Selection Type* at *new*, then press *Run*. The tool uses only the selected
   countries, so the cities that lie in Asia are selected and draw in cyan. A notice says how many.
3. **Check the list.** Click *Cities* in the Layers pane and press ++ctrl+t++ to open its
   attribute table. The selected rows are highlighted and stay in sync with the map.
4. **Make a layer of them.** Choose **Data › Selection › Make Layer From Selected Features**.
   It adds a new layer made from the selected cities.
5. **Export it.** Click the new layer in the Layers pane, choose **Data › Export › Export
   Features…**, pick CSV as the format and press **Export…** (**Download** in the web app). The
   desktop then asks where to save the file. Open the file in a spreadsheet to see the cities as rows.

For other formats, the same dialog writes GeoJSON, GeoParquet, Shapefile, FlatGeobuf, KML and GPX,
and on the desktop GeoPackage too; see [Supported Data Formats](user-guide/data-formats.md#writing).

## Your own data

**Home › Add › Add Data** opens data files directly; its arrow offers other ways to add data,
including delimited text, URLs and services. Shapefiles work in the browser too: pick or drop
the `.shp` and `.dbf` together, with `.shx` and `.prj` if available, or use a ZIP containing
them. **Home › Add › Data Sources** opens saved data connections and recent sources.

**Project › New › Map** starts a blank project. **Home › Add › Web Data** finds public satellite imagery,
Overture Maps, OpenStreetMap, NASA Earthdata, open-data portals and more
(see [Web Data](user-guide/web-data.md)). Desktop database connections include PostGIS,
MySQL/MariaDB and SQL Server/Azure SQL. See [Data](user-guide/data.md) and
[Supported Data Formats](user-guide/data-formats.md) for format and platform limits.

## Ask the AI Assistant

**Analyze › AI Assistant** opens a chat pane. Choose a model provider (Anthropic, OpenAI,
your ChatGPT account, Gemini, OpenRouter, a local Ollama, or any OpenAI-compatible server) and ask, for example,
"Which 5 countries have the largest GDP?" or "Label the cities and zoom to Tokyo".
On desktop, the default **Project folder** access lets the assistant open supported data and
create new exports in the saved project's folder. A project saved in your home folder or above
it still asks first, and network and plugin operations always ask.
Undo restores project changes, not files already written. See [AI Assistant](user-guide/assistant.md).

## Next steps

- The [User Guide](user-guide/index.md) walks through every part of the app.
- [Command Line](cli.md) shows how to script RustGIS with `rustgis-cli`.
- [Plugins](plugins.md) shows how to add tools from the plugin registry, or write your own.
- [Python](python.md) covers sessions, rendering and the interactive notebook map.
- [MCP](mcp.md) connects external AI agents to RustGIS.
