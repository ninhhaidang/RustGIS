# Error codes

Ordinary errors stop an operation. Each coded error keeps its diagnostic details and starts
with a stable identifier in brackets. The identifier is never translated, renamed or reused.
Use `rustgis-cli explain CODE` for the same explanation offline.

These are separate from [loss codes](loss-codes.md): they do not use `--allow` or turn into
Python data-loss warnings. Not every ordinary error has a code yet.

### `error.unknown-command` { #error.unknown-command }

The command identifier is not registered in this RustGIS session.

**What to do:** Check the identifier with rustgis-cli commands.

### `error.layer-not-found` { #error.layer-not-found }

The requested layer is not in the current map.

**What to do:** Check the layer name or id in the current map. Reopen the source or select a layer that still exists.

### `error.no-active-layer` { #error.no-active-layer }

The command needs a layer, but no existing layer is selected.

**What to do:** Select a layer in the Layers pane, or give the command a layer name or id.
