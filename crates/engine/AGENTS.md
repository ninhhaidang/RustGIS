# Commands and tools (`engine`, `analysis`)

These rules add to the root [AGENTS.md](../../AGENTS.md).

## Declaring a command
- **`.view()` leaves the layers as they are.** A command that adds, removes or reorders layers
  mutates, even when it fails part way; declared `.view()`, it leaves no Undo step. Only Undo, Redo
  (`Effect::History`) and replacing the project (`Effect::Replaces`) are exempt. The declaration
  check catches a wrong one only on the paths the tests run.
- **Ingress**: Assistant, MCP, plugin, imported-item and continuation adapters each carry their named
  policy scope. Scopes inherit or narrow; `with_scope` rejects nested ingress. Peer project text uses
  `open_peer_text`.
- **A parameter that takes an expression says so**: type `sql` or `expression` in a command's params
  (`"where": sql`, `"size"?: expression|null`), `ParamKind::Expression` in a tool's. Describe another
  language (a database's, a service's) in quoted prose.
- Removing or renaming a command or parameter is a
  [coordinate-first change](../../CONTRIBUTING.md#pick-freely-or-coordinate-first).
- A change to how a project is read adds or updates a fixture in `schema/fixtures/`.

## Long work off the UI thread
| Work | Declare |
|---|---|
| background export | `.export(...)` |
| background raster command | `.raster(...)` |
| read-ahead command | `.read_ahead(...)` |
| background table edit | `.table_edit(...)` |
| command whose recorded results replay can take, or that changes only state replay compares by value | `.on_a_copy(...)` |

- Models and scripts go through the copy (`workflows::ahead_on_copy`). Layer edits make their own rows
  on each run; a standalone table edit can run on the copy, because replay takes its
  recorded rows.
- Add a new background raster command or export, or a tool whose work grows with its input, to
  `long_commands` (`src/tests/cancellation.rs`). Passing shows the work looks at Cancel, not that it
  looks often.
- Before applying a background result, check that the project, layer and data it was asked for are
  still the same. If not, fit it to the change where that is safe (`fit_to_changes`) or refuse it
  with an error. If only the recording has ended, keep the result and don't record the step.
- In the browser, GeoLibre tools run asynchronously (`external_start` → `Services::geolibre_run` →
  `gp.finish`), never as a blocking call.

## Tests
- **New tests using only exported engine APIs (e.g., `Session::run`) go in `crates/engine/tests/`**,
  as a child module of an existing target (no new top-level `tests/*.rs`): `layout_suite` (layouts),
  `engine_part1` (layers, selection, labels, styles), `engine_part2` (import, rasters, providers),
  or `integration` (cross-command workflows, persistence). Open sessions via `tests/common/mod.rs`
  (`new_session`; add `#[path = "../common/mod.rs"] mod common;` to `integration/main.rs` first).
- **New internal tests:** put module-private tests in their owning module, or crate-internal tests
  in a submodule under `crates/engine/src/tests/` (declare `mod` in `src/tests.rs`; don't add new
  test bodies to `src/tests.rs`).
