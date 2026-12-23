# RustGIS — instructions for agents

RustGIS is a fast, free and open-source GIS in pure Rust for mapping, analyzing and sharing
geospatial data, on the desktop and in the browser. Its architecture: layered crates, everything
is a command, a thin egui front end, headless screenshots for UI work.

Before picking work, read [ROADMAP.md](ROADMAP.md) (check Underway) and
[CONTRIBUTING.md](CONTRIBUTING.md) (what to coordinate first).

## Where to read more
Before changing code in one of these areas, read its file: it holds the rules that apply only there.

| Before changing | Read |
|---|---|
| the interface (`crates/ui-egui`, `crates/ui-touch`), or anything that changes what the app shows | [`crates/ui-egui/AGENTS.md`](crates/ui-egui/AGENTS.md) |
| commands and tools (`crates/engine`, `crates/analysis`) | [`crates/engine/AGENTS.md`](crates/engine/AGENTS.md) |
| readers, writers, providers, expressions (`crates/data`) | [`crates/data/AGENTS.md`](crates/data/AGENTS.md) |
| the browser app (`apps/rustgis-web`) | [`apps/rustgis-web/AGENTS.md`](apps/rustgis-web/AGENTS.md) |
| a reply to a review comment | [`.agents/skills/review-replies/SKILL.md`](.agents/skills/review-replies/SKILL.md) |

## Never crash
- No `unwrap()`, `expect()`, `panic!`, `unreachable!`, `todo!` or `unsafe` in non-test code.
- Input from files and command parameters is hostile: `get()` over indexing, clamp sizes,
  bound recursion. `Session::run` and `analysis::run` catch an escaped panic only as a last
  resort, and the hostile-parameter tests fail on one they catch.
- Every crash fix gets a regression test.

## Never silent
- A reader, writer, tool or command that drops, truncates or approximates data says what, how
  much and where: Z values dropped, field names cut, a CRS assumed, features skipped.
- Report a loss with a `LossCode` (`Session::notify_loss` or `notify_counted` in the engine,
  `Note::loss` in readers and writers, `ToolResult::losses` in tools), so `--strict`, Python and
  MCP see it; a loss no code fits gets a new one. Plain `Session::notify` is for what isn't a
  loss, such as an ignored parameter or a "may". One notice per kind with a count; `eprintln!`
  alone doesn't count. Unusable results are errors.
- Test both ways: lossy input gives the notice and its code, clean input none. Existing silent
  losses are bugs.
- A file or setting from a newer RustGIS is refused or kept unchanged, never saved again without
  what this version couldn't read ([saved files](docs/maintaining.md#saved-files-and-settings)).

## Never hold the window
On the desktop, a command whose work grows with its input (features, cells, tiles, files,
requests) runs off the UI thread, with progress and Cancel (#1562). The browser has one thread and
is out of scope.
- Use an existing background path (tools go through `gp::tool_start`; the command declarations
  are in [`crates/engine/AGENTS.md`](crates/engine/AGENTS.md)).
- The work looks at Cancel between items of its long loops (`control::check`, `Pace`,
  `progress::check`) and counts its progress. Where progress can't be measured, a busy indicator
  without a count is fine; Cancel is not optional.
- A command that must run on the UI thread says why in its doc comment, and so does a long step
  without a check (one union, one read).

## Use the threads
Work that splits into independent parts runs on several threads where practical:
- the same output as one thread, bit for bit; one thread below a size threshold and in the browser;
- in `analysis`, the shared helpers (`parallel::for_each_row`, `try_map`, `try_map_on`);
  everywhere, the thread count from `rustgis_data::threads` (it follows the user's setting), never a fixed number, and
  scratch memory within `memory::thread_scratch`;
- a thread the OS refuses costs speed, not the run, and ends only the job that needed it
  (`Builder::spawn_scoped`, `Builder::spawn`; `work_off_frame` in `ui-egui`).

## Size for real data
Real data dwarfs the sample project: a parcel layer of half a million rows and a hundred fields
loads at about 2.5 GB, national layers run to tens of millions of rows and more, and a 1 m
elevation model of 1,000 km² is a billion cells. When a change stores, copies or compares layer
data, give in the pull request what it holds as a multiple of the layer, as `cargo xtask memory`
measures.
- Memory follows what an operation changes or produces: an Undo step, a version, a sync base or a
  cache holds only the changed rows or shares storage with the original. New work adds no second
  full copy of a layer or raster; #2431 measured what one costs.
- Work that grows with its input goes in pieces (chunks, tiles, slices) that it doesn't keep, or
  sizes its limit with `memory::planned` and refuses past it with a way out, such as filtering or
  clipping first. Running out of memory partway counts as a crash.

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

A crate depends only on lower layers, and nothing below L6 on egui, eframe or rfd
(`cargo xtask layers`).
- **Everything is a command**: a `CommandSpec` in `crates/engine/src/cmd/*.rs`, or a `ui.*`
  command in `crates/ui-egui/src/uicmds.rs`. The ribbon, shortcuts, command search and CLI dispatch
  by id. Commands never open dialogs.
- **Command ingress**: root `Session::run` is trusted native User dispatch; every other adapter
  (Assistant, MCP, plugins, imported items, continuations) carries its policy scope. See
  [`crates/engine/AGENTS.md`](crates/engine/AGENTS.md) and, for web message handlers, the
  [embedding-page limitations](SECURITY.md#embedding-page-command-boundary).
- **Never break wasm**: everything below `apps/` builds for `wasm32-unknown-unknown`. Use
  `web_time`, not `std::time`; file access goes through `Services` on the web. Put code only the
  desktop calls behind `#[cfg(not(target_arch = "wasm32"))]`, or it is dead code in the browser
  build, which CI builds with warnings as errors:
  `RUSTFLAGS='-D warnings' cargo build --locked --target wasm32-unknown-unknown -p rustgis-web`.
- **Interface text is translatable**: user-visible literals through `tl!("…")` and messages
  through `i18n::fmt`, never `format!`. Command ids, data and the CLI are never translated.

## Reach every surface
A change that works where you tried it is often missing elsewhere. Before calling it done, say in
the pull request which of these it reaches and why the rest don't apply:
- the desktop app, the browser (file access through `Services`), the command line, Python, the
  phone (the touch interface, `ui-touch`);
- the ribbon, shortcuts and command search; the Assistant and MCP (do their tool descriptions
  show the new option?); plugins;
- the way back: what you add can be undone, removed or reopened.

## Assets
- No third-party vendor icons, images, styles, fonts, help text or code. Icons are drawn in
  code (`icons.rs`), and every asset file has a row in `ATTRIBUTION.md`.
- Never copy or translate code from GPL, LGPL or other copyleft projects (such as GRASS, QGIS or
  GEOS) into RustGIS, by hand or with an AI tool. Implementing a published algorithm is fine: cite
  the paper or standard. Name in the pull request any project whose code you followed (see
  [CONTRIBUTING.md](CONTRIBUTING.md#where-code-comes-from)).
- Screenshots and other images are not committed here: they live in
  [opengeos/rustgis-assets](https://github.com/opengeos/rustgis-assets) and docs link to them by URL.

## Checks
Run `cargo xtask changed` while you work (the checks of `cargo xtask ci` on the packages your
branch changes) and `cargo xtask ci` before every commit. A failing check says what to do: do
that, and never loosen the check, its list or its limit to get past it.
- A test that needs GDAL or DuckDB skips with `if !gdal::test_runs().unwrap() { return; }`
  (`duckdb::`, `raster::gdal::`), never on `available()` or `usable()`: CI's GDAL and DuckDB job
  fails a missing program only through `test_runs()`.
- After changing dependencies, run `cargo xtask notices`: the release build, not the pull
  request, fails on stale `THIRD-PARTY-LICENSES.txt` files. A new dependency also needs a licence
  `deny.toml` allows (CI runs `cargo deny check licenses`).
- Pull requests run CI on Linux. Label one that touches platform-specific code, paths or file
  dialogs `ci:windows` or `ci:macos`, or `ci:full` for every platform and the release build.

## This file
A rule here applies to every task, and no check can enforce it. If a check can, write the check
and put the fix in its failure message instead. A rule for one area goes in that area's
`AGENTS.md`, and a procedure for one moment is a skill in `.agents/skills`. A pull request that
adds a check takes out the lines it makes redundant. Any other new rule goes under "Suggested
AGENTS.md additions" in the pull request description, and a maintainer decides.
