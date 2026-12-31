# RustGIS — instructions for agents

RustGIS is a GIS in pure Rust for the desktop, the browser and phones: layered crates, everything
is a command, a thin egui front end.

Before picking work, read [ROADMAP.md](ROADMAP.md) (check Underway) and
[CONTRIBUTING.md](CONTRIBUTING.md) (what to coordinate first).

| Before changing | Read |
|---|---|
| the interface (`crates/ui-egui`, `crates/ui-touch`), or anything that changes what the app shows | [`crates/ui-egui/AGENTS.md`](crates/ui-egui/AGENTS.md) |
| commands and tools (`crates/engine`, `crates/analysis`) | [`crates/engine/AGENTS.md`](crates/engine/AGENTS.md) |
| readers, writers, providers, expressions (`crates/data`) | [`crates/data/AGENTS.md`](crates/data/AGENTS.md) |
| the browser app (`apps/rustgis-web`) | [`apps/rustgis-web/AGENTS.md`](apps/rustgis-web/AGENTS.md) |
| a reply to a review comment | [`.agents/skills/review-replies/SKILL.md`](.agents/skills/review-replies/SKILL.md) |

To add a command, tool, format, pane, dialog or saved setting, see
[where each one goes](docs/contributing.md#i-want-to-add).

## Never crash
- No `unwrap()`, `expect()`, `panic!`, `unreachable!`, `todo!` or `unsafe` in non-test code.
- Input from files and command parameters is hostile: `get()` over indexing, clamp sizes, bound
  recursion. The panic catch in `Session::run` and `analysis::run` is a last resort.
- Every crash fix gets a regression test.

## Never silent
- Anything that drops, truncates or approximates data says what, how much and where, once per kind
  with a count. Unusable results are errors.
- Report a loss with a `LossCode` (`Session::notify_loss` or `notify_counted` in the engine,
  `Note::loss` in readers and writers, `ToolResult::losses` in tools), adding a code if none fits.
  Plain `Session::notify` is for what isn't a loss. `eprintln!` alone doesn't count as a notice.
- Test both ways: lossy input gives the notice and its code, clean input none.
- A file or setting from a newer RustGIS is refused or kept unchanged, never saved again without
  what this version couldn't read ([saved files](docs/maintaining.md#saved-files-and-settings)).

## Never hold the window
- On the desktop, work that grows with its input runs off the UI thread on an existing background
  path (tools use `gp::tool_start`), with progress and Cancel.
- It checks Cancel between items of its long loops (`control::check`, `Pace`, `progress::check`).
  Without a measurable total, a busy indicator will do; Cancel is not optional.
- A command that must run on the UI thread, or a long step without a check, says why in a comment.

## Use the threads
- Split independent work over threads where practical, with output identical to one thread. Use one
  thread below a size threshold and in the browser.
- In `analysis`, use `parallel::for_each_row`, `try_map` or `try_map_on`. Elsewhere, take the thread
  count from `rustgis_data::threads`, and spawn with `std::thread::Builder`.
- A thread the OS refuses costs speed, not the run, and ends only the job that needed it
  (`work_off_frame` in `ui-egui`).
- Keep scratch memory within `memory::thread_scratch`.

## Size for real data
- Design for half a million rows of a hundred fields (about 2.5 GB), tens of millions of rows, and
  rasters of a billion cells. Running out of memory counts as a crash.
- An Undo step, version, sync base or cache holds only the changed rows or shares storage. Never add
  a second full copy of a layer or raster.
- Work in pieces that you don't keep, or size the limit with `memory::planned` and refuse past it with a way out.
- A change that stores, copies or compares layer data gives its cost in the pull request as a
  multiple of the layer (`cargo xtask memory`).

## Architecture
| Layer | Crate | Job |
|---|---|---|
| L0 | `geom` | coordinates, extents, projections, geodesic measurement |
| L1 | `data` | features and attributes, file formats, database providers (PostGIS and MySQL through pure-Rust clients, desktop only; GeoPackage in the browser through a pure-Rust `sqlite` reader), queries, rasters; GDAL and DuckDB through their programs |
| L2 | `map`, `analysis`, `tiles`, `keychain` | layers and symbology; geoprocessing tools; web map tiles; the system's secret store |
| L3 | `render`, `plugins`, `geolibre` | map rendering and export; WebAssembly plugins; the GeoLibre tool suite (its program natively, its WASI runner in the browser) |
| L4 | `engine` | `Session`, undo, the command registry, the sample project |
| L5 | `assistant` | the AI Assistant (sans I/O); file, network and plugin commands wait for approval |
| L6 | `ui-egui` | ribbon, panes, map view, attribute table, dialogs |
| L7 | `ui-touch` | the phone interface around `ui-egui`'s map view |
| apps | `rustgis`, `rustgis-cli`, `rustgis-web`, `rustgis-python`, `rustgis-mobile` | desktop, command line, browser, Python package, Android and iOS |

- A crate depends only on lower layers, and nothing below L6 on egui, eframe or rfd.
- **Everything is a command**: a `CommandSpec` in `crates/engine/src/cmd/*.rs`, or a `ui.*` command in
  `crates/ui-egui/src/uicmds.rs`. Commands never open dialogs.
- **Only native user actions are trusted**: every other caller of `Session::run` (Assistant, MCP,
  plugins, imported items, continuations) carries its policy scope. Web message handlers also follow
  the [embedding-page limitations](SECURITY.md#embedding-page-command-boundary).
- **Never break wasm**: use `web_time`, not `std::time`; on the web, files go through `Services`. Put
  desktop-only code behind `#[cfg(not(target_arch = "wasm32"))]`. The local checks don't build it,
  so run
  `RUSTFLAGS='-D warnings' cargo check --locked --target wasm32-unknown-unknown -p rustgis-web`.
- **Interface text is translatable**: `tl!("…")` and `i18n::fmt`, never `format!`. Command ids, data
  and the CLI are never translated.

## Reach every surface
Say in the pull request which of these the change reaches, and why the rest don't apply: desktop,
browser, command line, Python, phone; ribbon, shortcuts, command search; the Assistant and MCP,
including their tool descriptions; plugins; and the way back (undo, remove, reopen).

## Fix the same thing everywhere
Some code does the same job in several places. When you change one, check whether the others need it
too, and say which you checked:
- the ways a format is read: `layer.addData` by path or linked, `layer.addDataBytes`,
  `layer.addDataText`, `layer.addDownload`, a zip, GDAL, DuckDB;
- the overlay tools in `crates/analysis/src/tools.rs`;
- the commands that add data or open a project: `layer.add*`, `service.add`, `project.open*`,
  `project.import*`;
- a `#[cfg(target_arch = "wasm32")]` branch and its desktop twin.

## Provenance
- No third-party vendor icons, images, styles, fonts, help text or code. Icons are drawn in
  `icons.rs`. Every asset file has a row in `ATTRIBUTION.md`; the check covers only images and
  fonts.
- Never copy or translate code from GPL, LGPL or other copyleft projects (GRASS, QGIS, GEOS), by hand
  or with an AI tool. Implement published algorithms and cite them. Name any project whose code you
  followed ([CONTRIBUTING.md](CONTRIBUTING.md#where-code-comes-from)).
- Don't commit screenshots or other images here: the docs' images live in
  [opengeos/rustgis-assets](https://github.com/opengeos/rustgis-assets), linked by URL.

## Checks
Run `cargo xtask changed` while you work and `cargo xtask ci` before every commit. A failing check
says what to do; never loosen a check, its list or its limit to pass.
- A test that needs GDAL or DuckDB skips with `if !gdal::test_runs().unwrap() { return; }`
  (`duckdb::`, `raster::gdal::`), never on `available()` or `usable()`.
- A new dependency needs a licence `deny.toml` allows. After changing dependencies, run
  `cargo xtask notices`.
- Label a pull request that touches platform-specific code, paths or file dialogs `ci:windows`,
  `ci:macos` or `ci:full`; otherwise CI runs only on Linux.

## This file
Only rules for every task. Leave out what a check enforces, unless breaking it means redoing the work
or only CI catches it. A rule for one area goes in that area's `AGENTS.md`, and a procedure is a
skill in `.agents/skills`. Suggest a new rule under "Suggested AGENTS.md additions" in the pull
request; a maintainer decides.
