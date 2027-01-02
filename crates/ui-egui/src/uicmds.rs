//! Metadata for the UI commands dispatched by `RustGisApp::run_ui`.

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shortcut {
    /// An existing binding can appear in the editor. Shortcut imports report the id as unknown.
    Unlisted,
    /// Offered by the shortcut editor and recognized by shortcut files.
    Customizable,
    /// Recognized by shortcut files. The editor only lists existing bindings.
    Portable,
    /// Listed in Command Search and recognized by shortcut files. A bare shortcut lacks dialog input.
    NeedsDialog,
}

pub(crate) struct UiCommand {
    pub(crate) id: &'static str,
    /// English label, translated where it is displayed.
    pub(crate) label: Option<&'static str>,
    /// Ribbon location for a Command Search entry.
    pub(crate) search: Option<&'static str>,
    /// Whether the browser permits offering this command in search and shortcut settings.
    pub(crate) web: bool,
    pub(crate) shortcut: Shortcut,
    /// The current id for a command that saved settings may name by its old id.
    pub(crate) alias_of: Option<&'static str>,
}

impl UiCommand {
    const fn new(id: &'static str) -> Self {
        Self { id, label: None, search: None, web: true, shortcut: Shortcut::Unlisted, alias_of: None }
    }

    const fn listed(id: &'static str, label: &'static str, location: &'static str) -> Self {
        Self { label: Some(label), search: Some(location), shortcut: Shortcut::Customizable, ..Self::new(id) }
    }
}

/// Command Search keeps the order of the listed entries when results tie.
pub(crate) const UI_COMMANDS: &[UiCommand] = &[
    UiCommand::listed("ui.spectral.clearZone", "Clear Spectral Zone Result", "Imagery › Image Analysis"),
    UiCommand::listed("ui.shortcuts.import", "Import Keyboard Shortcuts…", "Settings › Customize › Keyboard Shortcuts"),
    UiCommand::listed("ui.shortcuts.export", "Export Keyboard Shortcuts…", "Settings › Customize › Keyboard Shortcuts"),
    UiCommand::listed("ui.setup.open", "Open Setup…", "Settings › Setup"),
    UiCommand::listed("ui.setup.save", "Save Setup…", "Settings › Setup"),
    UiCommand::listed("ui.setup.leave", "Leave This Setup", "Settings › Setup"),
    UiCommand::listed("ui.customizeShortcuts", "Keyboard Shortcuts", "Settings › Customize"),
    UiCommand::listed("ui.addData", "Add Data…", "Home › Add"),
    UiCommand::listed("ui.addDelimited", "Add Delimited Text…", "Home › Add › Add Data"),
    UiCommand::listed("ui.addDxf", "Import DXF…", "Home › Add › Add Data"),
    UiCommand::listed("ui.addUrl", "Add Data From URL…", "Home › Add › Add Data"),
    UiCommand::listed("ui.addZarr", "Add Zarr Variable…", "Home › Add › Add Data"),
    UiCommand::listed("ui.addService", "Add From Service…", "Home › Add › Add Data"),
    UiCommand::listed("ui.searchOpenData", "Search Open Data…", "Home › Add › Web Data"),
    UiCommand::listed("ui.stac.planet", "Planet Open Data…", "Home › Add › Web Data"),
    UiCommand::listed("ui.stac.portolan", "Portolan…", "Home › Add › Web Data"),
    UiCommand::listed("ui.stac.sentinel2", "Sentinel-2 Explorer…", "Home › Add › Web Data"),
    UiCommand::listed("ui.stac.vantor", "Vantor…", "Home › Add › Web Data"),
    UiCommand::listed("ui.stac.usgsLidar", "USGS LiDAR…", "Home › Add › Web Data › United States"),
    UiCommand::listed("ui.pane.sources", "Data Sources", "Home › Add"),
    UiCommand::listed("ui.plugins", "Plugin Manager…", "Plugins"),
    UiCommand::listed("ui.extensions", "Extensions…", "Plugins › Extensions"),
    UiCommand { web: false, ..UiCommand::listed("ui.jupyterLab", "Open in JupyterLab", "Analyze › Notebook") },
    UiCommand { web: false, ..UiCommand::listed("ui.mcpRelay", "MCP Relay", "Help › Help") },
    UiCommand::listed("ui.pane.geoprocessing", "Tools Pane", "View › Windows"),
    UiCommand::listed("ui.pane.symbology", "Symbology Pane", "Style › Drawing"),
    UiCommand::listed("ui.pane.annotation", "Annotate", "Analyze › Annotate"),
    UiCommand::listed("ui.pane.labeling", "Labeling Pane", "View › Windows"),
    UiCommand::listed("ui.labelWeights", "Label Weights", "Labeling Pane › Position"),
    UiCommand::listed("ui.scaleRanges", "Visibility Ranges…", "Style › Visibility Range"),
    UiCommand::listed("ui.pane.layerProperties", "Layer Properties Pane", "View › Windows"),
    UiCommand::listed("ui.pane.diagnosticLog", "Messages", "View › Windows"),
    UiCommand::listed("ui.pane.assistant", "AI Assistant", "Analyze › AI"),
    UiCommand::listed("ui.pane.sql", "SQL Pane", "Analyze › Geoprocessing"),
    UiCommand::listed("ui.pane.script", "Script", "Analyze › Geoprocessing"),
    UiCommand::listed("ui.script.window", "Script in Its Own Window", "Analyze › Geoprocessing"),
    UiCommand::listed("ui.table.window", "Attribute Table in Its Own Window", "Data › Table"),
    UiCommand::listed("ui.layout.window", "Layout Window", "Publish › Export"),
    UiCommand::listed("ui.pane.directions", "Directions", "Home › Navigate"),
    UiCommand::listed("ui.pane.bookmarks", "Bookmarks Pane", "Home › Navigate › Bookmarks"),
    UiCommand { web: false, ..UiCommand::listed("ui.pane.geolens", "To GeoLens", "Publish › Share As › Web Layer") },
    UiCommand::listed("ui.theme", "Toggle Dark Mode", "Settings › Theme"),
    UiCommand::listed("ui.themeFile", "Follow the System", "Settings › Theme"),
    UiCommand { web: false, ..UiCommand::listed("ui.themeLoad", "Load a Theme from File…", "Settings › Theme") },
    UiCommand { web: false, ..UiCommand::listed("ui.themeReload", "Reload Themes", "Settings › Theme") },
    UiCommand::listed("ui.scale", "Reset Interface Scale", "Settings › Theme"),
    UiCommand::listed("ui.datumGrids", "Toggle Downloading Datum Grids", "Settings › Datum Grids"),
    UiCommand::listed("ui.sharpTiles", "Toggle Sharp Tiles on HiDPI Displays", "Settings › Map Tiles"),
    UiCommand::listed("ui.map.gpu", "Toggle GPU Rendering", "View"),
    UiCommand {
        shortcut: Shortcut::NeedsDialog,
        ..UiCommand::listed("ui.importShapefile", "Import Shapefile with Projection…", "Home › Add")
    },
    UiCommand::listed("ui.measurementUnits", "Toggle Imperial Measurements", "Home › Inspect › Measure"),
    UiCommand::listed("ui.coordinateFormat", "Next Coordinate Format", "View"),
    UiCommand::listed("ui.moveSharedVertices", "Shared Vertices", "Edit › Features"),
    UiCommand::listed("ui.traceEdges", "Trace", "Edit › Features"),
    UiCommand::listed("ui.exportMap", "Export Map…", "Publish › Output"),
    UiCommand { web: false, ..UiCommand::listed("ui.checkUpdate", "Check for Updates…", "Help › Help") },
    UiCommand::listed("ui.reportProblem", "Report a Problem", "Help › Help"),
    UiCommand::listed("ui.touchInterface", "Use the Touch Interface", "View › Interface"),
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.about") },
    UiCommand::new("ui.addFile"),
    UiCommand::new("ui.addFolder"),
    UiCommand::new("ui.addPicture"),
    UiCommand::new("ui.animationPlay"),
    UiCommand::new("ui.annotationAssignClass"),
    UiCommand::new("ui.annotationCancel"),
    UiCommand::new("ui.annotationClass"),
    UiCommand::new("ui.annotationClassColours"),
    UiCommand::new("ui.annotationClassField"),
    UiCommand::new("ui.annotationCreateClassField"),
    UiCommand::new("ui.annotationExport"),
    UiCommand::new("ui.annotationFilename"),
    UiCommand::new("ui.annotationGrid"),
    UiCommand::new("ui.annotationImage"),
    UiCommand::new("ui.annotationLayer"),
    UiCommand::new("ui.askLayers"),
    UiCommand { web: false, ..UiCommand::new("ui.askPackagesFolder") },
    UiCommand::new("ui.autosave"),
    UiCommand::new("ui.backstage"),
    UiCommand::new("ui.captureLayout"),
    UiCommand::new("ui.captureMap"),
    UiCommand::new("ui.catalogView"),
    UiCommand { label: Some("Command Search"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.commandSearch") },
    UiCommand::new("ui.connection"),
    UiCommand { label: Some("Convert Polygon to Shape…"), ..UiCommand::new("ui.convertShape") },
    UiCommand::new("ui.copy"),
    UiCommand::new("ui.copyPath"),
    UiCommand::new("ui.customizeRibbon"),
    UiCommand::new("ui.cut"),
    UiCommand::new("ui.dialog"),
    UiCommand::new("ui.dynamicText"),
    UiCommand::new("ui.exportAnimation"),
    UiCommand { label: Some("Export Features…"), ..UiCommand::new("ui.exportLayer") },
    UiCommand::new("ui.exportLayout"),
    UiCommand::new("ui.exportOrbit"),
    UiCommand::new("ui.exportPresentation"),
    UiCommand::new("ui.exportRaster"),
    UiCommand::new("ui.exportReport"),
    UiCommand::new("ui.exportTable"),
    UiCommand::new("ui.georeference"),
    UiCommand::new("ui.georeference.redoPoints"),
    UiCommand::new("ui.georeference.undoPoints"),
    UiCommand::new("ui.gp.open"),
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.identify") },
    UiCommand::new("ui.importLayout"),
    UiCommand::new("ui.importModel"),
    UiCommand::new("ui.importService"),
    UiCommand::new("ui.importThumbnail"),
    UiCommand::new("ui.installPlugin"),
    UiCommand::new("ui.itemPopups"),
    UiCommand::new("ui.language"),
    UiCommand::new("ui.layoutPicture"),
    UiCommand::new("ui.layoutSelect"),
    UiCommand::new("ui.layoutTool"),
    UiCommand::listed("ui.layoutPolygonText", "Polygon Text", "Publish"),
    UiCommand::new("ui.learn"),
    UiCommand::new("ui.linkCursors"),
    UiCommand::new("ui.magnifier"),
    UiCommand::new("ui.map.autoRefresh"),
    UiCommand::new("ui.menu"),
    UiCommand { alias_of: Some("ui.modelDesigner"), ..UiCommand::new("ui.modelBuilder") },
    UiCommand { label: Some("Model Designer"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.modelDesigner") },
    UiCommand::new("ui.newNotebook"),
    UiCommand::new("ui.newPresentation"),
    UiCommand::new("ui.newReport"),
    UiCommand { label: Some("Open Project…"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.open") },
    UiCommand::new("ui.openItem"),
    UiCommand::new("ui.openUrl"),
    UiCommand::new("ui.pane.catalog"),
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.pane.contents") },
    UiCommand::new("ui.pane.design"),
    UiCommand::new("ui.pane.details"),
    UiCommand::new("ui.pane.window"),
    UiCommand::new("ui.pane.diagnostics"),
    UiCommand::new("ui.pane.editing"),
    UiCommand::new("ui.pane.format"),
    UiCommand::new("ui.pane.history"),
    UiCommand::new("ui.pane.infographics"),
    UiCommand::new("ui.pane.jobs"),
    UiCommand::new("ui.pane.notebook"),
    UiCommand::new("ui.pane.plugin"),
    UiCommand::new("ui.pane.presentation"),
    UiCommand::new("ui.pane.profile"),
    UiCommand::new("ui.pane.report"),
    UiCommand::new("ui.pane.shares"),
    UiCommand::new("ui.pane.tasks"),
    UiCommand::new("ui.pane.timeSeries"),
    UiCommand::new("ui.pane.webData"),
    UiCommand::new("ui.pane.workflows"),
    UiCommand::new("ui.paneSet"),
    UiCommand::new("ui.pluginForm"),
    UiCommand::new("ui.pointScale"),
    UiCommand::new("ui.presentationPicture"),
    UiCommand::new("ui.presentationVideo"),
    UiCommand::new("ui.previewShapeConversion"),
    UiCommand::new("ui.printLayout"),
    UiCommand::new("ui.printMap"),
    UiCommand::new("ui.quickAccess"),
    UiCommand::new("ui.quit"),
    UiCommand::new("ui.readBudget"),
    UiCommand::new("ui.recover"),
    UiCommand::new("ui.refreshService"),
    UiCommand { web: false, ..UiCommand::new("ui.reloadData") },
    UiCommand::new("ui.reportLayoutFile"),
    UiCommand { label: Some("Collapse or Expand the Ribbon"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.ribbon") },
    UiCommand::new("ui.s3Connections"),
    UiCommand { label: Some("Save Project"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.save") },
    UiCommand { label: Some("Save Project As…"), shortcut: Shortcut::Portable, ..UiCommand::new("ui.saveAs") },
    UiCommand::new("ui.saveItem"),
    UiCommand::new("ui.saveLayout"),
    UiCommand::new("ui.scaleList"),
    UiCommand::new("ui.setup"),
    UiCommand::new("ui.share"),
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.shortcuts") },
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.shortcuts.reset") },
    UiCommand { shortcut: Shortcut::Portable, ..UiCommand::new("ui.shortcuts.set") },
    UiCommand::new("ui.splitView"),
    UiCommand::new("ui.stac"),
    UiCommand::new("ui.stacLink"),
    UiCommand::new("ui.startup"),
    UiCommand::new("ui.tab"),
    UiCommand::new("ui.taskRecord"),
    UiCommand::new("ui.taskShowMe"),
    UiCommand::new("ui.threads"),
    UiCommand::new("ui.timeExport"),
    UiCommand::new("ui.timePlay"),
    UiCommand::new("ui.timeSlider"),
    UiCommand::new("ui.worldview"),
];

/// The ids declared in the UI command registry, including saved aliases.
pub fn ui_command_ids() -> impl Iterator<Item = &'static str> {
    UI_COMMANDS.iter().map(|command| command.id)
}

pub(crate) fn ui_command(id: &str) -> Option<&'static UiCommand> {
    if !id.starts_with("ui.") {
        return None;
    }
    UI_COMMANDS.iter().find(|command| command.id == id)
}

pub(crate) fn search_entries() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    UI_COMMANDS.iter().filter_map(|command| Some((command.id, command.label?, command.search?)))
}
