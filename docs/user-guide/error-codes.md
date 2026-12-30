# Error codes

Ordinary errors stop an operation. Each coded error keeps its diagnostic details and starts
with a stable identifier in brackets. The identifier is never translated, renamed or reused.
Use `rustgis-cli explain CODE` for the same explanation offline.

These are separate from [loss codes](loss-codes.md): they do not use `--allow` or turn into
Python data-loss warnings. Not every ordinary error has a code yet.

### `error.unsupported-document-version` { #error.unsupported-document-version }

The saved document uses a format version this RustGIS cannot read.

**What to do:** Update RustGIS to open the document. Keep the original file unchanged until a compatible version can read it.

### `error.unknown-command` { #error.unknown-command }

The command identifier is not registered in this RustGIS session.

**What to do:** Check the command identifier in Command Search or in the list returned by rustgis-cli commands.

### `error.missing-georeferencing` { #error.missing-georeferencing }

This raster has no known position on the map.

**What to do:** Georeference the image first, or choose a raster with known coordinates.

### `error.cog-band-limit` { #error.cog-band-limit }

A cloud-optimised GeoTIFF cannot hold all the bands of this warped layer.

**What to do:** Set "cog" to false to write every band in a plain GeoTIFF.

### `error.incompatible-coordinate-body` { #error.incompatible-coordinate-body }

These coordinates and the map refer to different celestial bodies.

**What to do:** Use coordinates and a coordinate system for the same body as the map.

### `error.coordinate-conversion-failed` { #error.coordinate-conversion-failed }

This position could not be converted using the selected coordinate system.

**What to do:** Check the coordinates and their source coordinate system. Make sure the position is within the supported area.

### `error.layer-not-found` { #error.layer-not-found }

The requested layer is not in the current map.

**What to do:** Check the layer name or id in the current map. Reopen the source or select a layer that still exists.

### `error.wrong-layer-type` { #error.wrong-layer-type }

The target layer is not the feature or raster layer required by the command.

**What to do:** Choose a layer of the type named in the message. If the command specifies a layer, change or remove that layer name or ID before trying again.

### `error.layer-read-in-place` { #error.layer-read-in-place }

This layer is being read directly from its source and is not ready for editing.

**What to do:** Use Load All Features for the named layer, then retry the edit. In a task, put the load step before the edit.

### `error.no-active-layer` { #error.no-active-layer }

The command needs a layer, but no existing layer is selected.

**What to do:** Select a layer in the Layers pane, or give the command a layer name or id.

### `error.file-not-found` { #error.file-not-found }

A requested file, folder or program could not be found.

**What to do:** Check the path and whether the file was moved or removed. Restore it or choose an existing path.

### `error.source-access-denied` { #error.source-access-denied }

A database source requires a login or refused the supplied login.

**What to do:** Check the connection credentials and whether the account is authorized to log in to this database. Reconnect with an authorized account.

### `error.permission-denied` { #error.permission-denied }

The operating system refused access to a file or folder.

**What to do:** Check the file and folder permissions, or choose a location you can read or write.

### `error.project-path-required` { #error.project-path-required }

Choose where to save this project.

**What to do:** Use Save As and choose a file location. For a command, supply a save path.

### `error.editing-disabled` { #error.editing-disabled }

Editing is turned off for the current map.

**What to do:** Turn on editing in the Edit tab, then try again.

### `error.database-not-connected` { #error.database-not-connected }

No database is connected for this operation.

**What to do:** If you meant to disconnect, no further action is needed. To use PostGIS data, use the desktop app: open Home › Add Data › Database and choose Load for editing.

### `error.storage-full` { #error.storage-full }

A write failed because the disk was full or its storage quota was used up.

**What to do:** Free space or quota, or save to another disk. Check the result before relying on an incomplete output.

### `error.read-only` { #error.read-only }

A write targeted a read-only disk or folder.

**What to do:** Choose a writable location, or make the intended disk or folder writable before retrying.

### `error.file-too-large` { #error.file-too-large }

A file exceeded the size the operating system or filesystem permits.

**What to do:** Write the output in smaller pieces, or choose a filesystem that supports larger files.

### `error.memory-budget-exceeded` { #error.memory-budget-exceeded }

This operation needs more memory than its safety limit allows.

**What to do:** Reduce the input or output size, or work on smaller areas. For a grid, try a larger cell size.

### `error.out-of-memory` { #error.out-of-memory }

The operating system reported that an allocation could not be satisfied.

**What to do:** Close other programs or work on a smaller part of the data, for example by filtering or clipping first.

### `error.invalid-expression` { #error.invalid-expression }

An expression could not be read because its syntax is invalid.

**What to do:** Check the expression for missing values, quotes, parentheses or keywords and unexpected characters, then try again.

### `error.missing-parameter` { #error.missing-parameter }

A required command parameter was not supplied.

**What to do:** Supply the parameter named in the diagnostic. Check the command description for its accepted inputs.

### `error.invalid-crs` { #error.invalid-crs }

The supplied coordinate system identifier is malformed or ambiguous.

**What to do:** Supply an explicit coordinate system identifier, such as EPSG:4326, or a complete WKT or PROJ definition.

### `error.invalid-parameter` { #error.invalid-parameter }

A supplied command parameter has an unsupported type, value or size.

**What to do:** Correct the parameter named in the diagnostic using the accepted type, range or choices in the command description.

### `error.unsupported-format` { #error.unsupported-format }

RustGIS has no reader for this kind of file.

**What to do:** Check that the file is in one of the formats listed in Data formats and that its extension says which. For a companion file (such as .shx, .prj, .cpg or .mid), add it together with its primary file; otherwise convert the file to a supported format, such as GeoPackage, and add it again.

### `error.unknown-tool` { #error.unknown-tool }

No published geoprocessing tool has this name or identifier.

**What to do:** Check the tool's name in the Geoprocessing pane or with rustgis-cli tools. A tool from an external suite or a plugin is listed only once its suite is located or its plugin loaded.

### `error.nothing-selected` { #error.nothing-selected }

The operation works on the selected features or rows, and none are selected.

**What to do:** Select the features or rows to work on, for example with Select by Attributes or by clicking them on the map, then run it again.

### `error.network-timeout` { #error.network-timeout }

A network request reached its time limit before it finished.

**What to do:** Check the connection and that the service is available, then retry. If the request is large, ask for less data.

### `error.network-unreachable` { #error.network-unreachable }

The request could not connect to or communicate with the remote service.

**What to do:** Check the address, the connection and that the service is available, then retry. If a secure connection was refused because of its certificate, retrying won't help: check the certificate and the computer's date and time.

### `error.field-not-found` { #error.field-not-found }

The requested field is not in the resolved layer or standalone table.

**What to do:** Check the field name in the target data. Choose an existing field or add it before retrying.

### `error.row-not-found` { #error.row-not-found }

The requested row number is not present in the resolved layer or standalone table.

**What to do:** Open the target's current rows and choose an existing row. Command row numbers start at 0 and can change after deletion or reload.

### `error.unsupported-package` { #error.unsupported-package }

RustGIS recognises this project, map or layer package but cannot read its package format.

**What to do:** Unpack the archive with a compatible archive program, then add the data inside. See the diagnostic for the package type and suggested files.

### `error.table-not-found` { #error.table-not-found }

The requested standalone table is not in the current project.

**What to do:** Check the table name or id in the current project. Reopen the source or choose an existing table.

### `error.layout-not-found` { #error.layout-not-found }

The requested layout is not in the current project.

**What to do:** Check the layout name or index. Open an existing layout or create one before retrying.

### `error.no-active-layout` { #error.no-active-layout }

The command needs a layout, but none is open and there is no single layout to use.

**What to do:** Open or create a layout, or supply an existing layout name or index.

### `error.missing-program` { #error.missing-program }

A required external program or its launch dependency could not be found when starting it.

**What to do:** Check that the external program used by this operation and its runtime dependencies are installed. Check its configured program folder and PATH, then retry.

### `error.program-launch-denied` { #error.program-launch-denied }

The operating system refused to start a required external program.

**What to do:** Check execution permissions and security settings for the program, its folder and runtime dependencies. Check the configured program folder and PATH, or reinstall the program, then retry.

### `error.approval-required` { #error.approval-required }

This operation needs your approval, but this call cannot ask for or use it.

**What to do:** Follow the diagnostic's guidance for this caller. Run the operation yourself in RustGIS, or use a caller that can request and consume your approval.

### `error.operation-not-permitted` { #error.operation-not-permitted }

This caller or imported item is not permitted to perform this operation.

**What to do:** Follow the diagnostic's guidance for the caller or imported item. Use a permitted caller or recreate the imported steps as instructed; approval does not remove every restriction.

### `error.operation-cancelled` { #error.operation-cancelled }

The operation was stopped at the caller's request.

**What to do:** Run the operation again when you are ready.
