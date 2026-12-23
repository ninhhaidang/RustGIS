# Commands and tools (`engine`, `analysis`)

Read with the root [AGENTS.md](../../AGENTS.md); these rules add to it for commands and tools.

## Declaring a command
- **`.view()` leaves the layers as they are**: a command that adds, removes or reorders layers
  mutates, even when it fails part way. Declared `.view()`, it leaves no Undo step when it runs by
  itself. Only Undo, Redo (`Effect::History`) and a project replaced (`Effect::Replaces`) may. The
  declaration check (`invoke` in `src/policy/dispatch.rs`, feature `declaration-check`) fails a
  wrong declaration only on the paths the tests run.
- **Ingress**: root `Session::run` is trusted native User dispatch. Assistant, MCP, plugin,
  imported-item and continuation adapters carry their named opaque policy scope; scopes inherit or
  narrow, and `with_scope` rejects nested ingress. Peer project text uses `open_peer_text`.
- **A parameter that takes an expression says so**: a command's key gives its type as `sql` or
  `expression` in its params (`"where": sql`, `"size"?: expression|null`), and a tool's parameter
  is `ParamKind::Expression`. Another language (a database's, a service's) is described in quoted
  prose instead.
- Removing or renaming a command or parameter is a coordinate-first change
  ([CONTRIBUTING.md](../../CONTRIBUTING.md#pick-freely-or-coordinate-first)).
- A change to how a project is read adds or updates a fixture in `schema/fixtures/`.

## Long work off the UI thread
How the root's "Never hold the window" is declared:
- A background export declares `.export(...)` on its command spec, and a background raster
  command `.raster(...)`. Models and scripts go through the copy (`workflows::ahead_on_copy`).
- Declare `.on_a_copy(...)` when replay can take the command's recorded results or it only
  changes state the replay compares by value. Layer edits make their own rows on each run; a
  standalone table edit can run on the copy because replay takes its recorded rows. Declare a
  read-ahead command with `.read_ahead(...)` and a background table edit with `.table_edit(...)`.
- A new background raster command or export, or a tool whose work grows with its input, goes in
  `long_commands` (`src/tests/cancellation.rs`), which both cancel tests run. Passing shows the
  work looks at Cancel, not that it looks often.
- In the browser, GeoLibre tools run asynchronously (`external_start` →
  `Services::geolibre_run` → `gp.finish`), never as a blocking call.
