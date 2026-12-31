# Contributing

Contributions are welcome. See [AGENTS.md](https://github.com/opengeos/RustGIS/blob/main/AGENTS.md)
for the conventions.

1. Fork the repository and create a branch.
2. Make your change with tests. [I want to add](#i-want-to-add) says where new code goes. See each
   new or changed test fail: for a fix, run it without the fix and quote the failure in the pull
   request's Testing section;
   for a new check, name a change that breaks what it checks and say the test then fails.
3. Run `cargo xtask ci` and `pre-commit run --all-files`.
4. Open a pull request. Rust CI runs on Linux by default. A maintainer can label it `ci:windows`,
   `ci:macos` or `ci:full` to test those platforms before merging (`ci:windows` tests Windows x64
   and ARM64); pushes to `main` test them all. `ci:full` also builds the release apps. The nightly
   workflow tests and release-builds them all when there are new commits, and opens an issue on
   failure.
5. The docs workflow builds a site preview when a pull request changes the docs, and the web app
   in it too when a maintainer adds the `preview` label. A fork's preview needs a maintainer to
   add `preview` or re-run the workflow, for each new commit. Previews share one origin, so the
   preview app keeps its settings, including AI provider keys, only until the page closes.

Pull requests merge through a merge queue: the queue tests each one merged with `main` and the
pull requests ahead of it, and squash-merges it only if that passes, so two changes that pass apart
but break together never reach `main`. The queue runs CI's Linux jobs; the Python package, Docker
images and the phone apps are tested by the push to `main` after the merge. A maintainer's `automerge` label approves a pull request and
adds it to the queue after its required checks pass. Pushing again removes the label and disables auto-merge; removing the label also
disables it.

A maintainer's `claude-autofix` label has Claude bring a pull request up to date: it merges the base
branch and resolves any conflicts, then fixes the open review comments it agrees with, replies to
each and resolves the ones it fixed or found already fixed, and pushes the commits to the branch (a
fork's too, when edits by maintainers are allowed). The label comes off when it's done; add it again
for another round.

Not every review comment has to be settled before a pull request merges. A quality point (style,
naming, wording, a refactor, an extra test for code that works) can be left for the **release
quality pass**: before each release, maintainers gather these from the merged pull requests and fix
them together. Reply on the comment that it's left for the release quality pass (agents end the
reply with `<!-- quality-sweep -->`), so it can be found. Bugs, crashes, silent data loss and
breaks of the rules in AGENTS.md are fixed in the pull request, even when the problem predates it,
the input that triggers it is rare, the fix needs a wider change or earlier code does the same. A
defect too large for the pull request gets an issue, filed and linked from the reply, instead of
the marker.

The Claude review ends each inline comment with its category (`Category: bug`, security,
performance, quality or agents-md). CI's **Preflight** job (`No defect left for the release quality pass`), which runs on each push and again in the
merge queue, fails when a reply leaves a bug, security or AGENTS.md finding for the release quality
pass. A maintainer can override it for one finding by ending a reply in its thread with
`<!-- deferral-approved -->` and running the check again. The override isn't a reason: it records
that a maintainer accepts the finding for the release quality pass, or judges it misclassified. A maintainer here is the repository's owner, a member of its organization or a
collaborator, and the pull request's author may be that maintainer. Comments from
other reviewers carry no category, so the check lets them through: those reviewers answer the
reply themselves.

The limits in `xtask/row-uses.txt` and `xtask/memory-limits.txt` only go down. CI's **Preflight**
job (`No limit raised`), which runs on each push and again in the merge queue, fails when a pull request raises
or removes one against the base commit; a new memory scenario is fine. A maintainer
approves a deliberate raise (or a removed scenario) by commenting on the pull request, or reviewing
it, with the line the failure prints for it on a line of its own, such as
`<!-- ratchet-raise-approved: xtask/row-uses.txt count=790 -->` (a maintainer as for the deferral
override above), and the check is run again. The line names the limit and its value, so a later
push that raises it further needs a new approval.

Changes to saved or generated output must classify each new owning field: address, executable
parameters, generated text or user data. Use the shared durable-output transaction and keep
credential removal separate from execution and approval identity. Review every writer that
consumes the owner, including packages and peer exchange. Reuse a focused regression that checks
the written output, restoration of live fields on failure, counted notices and clean-input
silence. Opaque data needs an explicit preservation policy; recursive removal by key name can
destroy user data.

## I want to add

The compiler and `cargo xtask ci` name many of the places a new thing must be registered. The last
column lists the ones they don't; an empty cell means we know of none.

| To add | Start in | Easy to miss: no check catches these |
| --- | --- | --- |
| A command | A `CommandSpec` in the `commands()` of a module in `crates/engine/src/cmd/`. A new module also goes in `all()` in `cmd/mod.rs`. Declare its `.effects(…)` and `.roles(…)`, then run `cargo xtask commands` | Its button or menu row, if it has one: `location` doesn't create it, `crates/ui-egui/src/ribbon.rs` does. `ADDS_DATA` in `cmd/project.rs`, if it adds layers from outside Home › Add. `docs/privacy.md`, if it sends anything over the network |
| A UI-only command (`ui.*`) | `UI_COMMANDS` in `crates/ui-egui/src/uicmds.rs`, and `run_ui` in `lib.rs` | `UiCommand::listed` to offer it in Command Search and the shortcut editor. If it is desktop only, `web: false` hides it there, and its handler and any button need their own check |
| A geoprocessing tool | A `ToolSpec` in `TOOLS` in `crates/analysis/src/tools.rs`, with the work in a module in `tools/`. If it writes features made from its input's geometry, `heights::of_tool` says what it does with their heights (Z) and measures (M) | In `crates/analysis/src/lib.rs`: `OWN_SYSTEM_TOOLS`, if it can work in its first input's projected coordinate system; `READ_AREAS_IN_THE_PLANE`, if it reads polygons as areas in the analysis plane rather than measuring them on the ground. In `crates/engine/src/model.rs`, unless it writes a file: `SCRIPT_NAMED`, if its result is a layer it can be told to name, or `SCRIPT_NO_LAYER`, if it makes none; otherwise a model using it can't be written as a script. A case in `long_commands` in `crates/engine/src/tests/cancellation.rs`, if its work grows with its input |
| A vector file format | A `Format` in `FORMATS` in `crates/data/src/formats.rs`, with its reader in `io/vector_read.rs`, its writer in `io/vector_write.rs`, or both. A reader's losses go in the table in `crates/engine/tests/integration/reading_loss_table.rs`. One the browser exports goes in the list the Export Features test in `dialogs.rs` expects | Reading: a clean and a lossy file in `never_silent_reading.rs`, beside that table, which `read_routes.rs` then reads by each route that can carry them, except GDAL and DuckDB: check those yourself. Writing: `dialog_order`, or Export Features doesn't offer it; `table_formats` in `crates/ui-egui/src/dialogs.rs`, if it can't hold a table without geometry; and `FORMATS` in `never_silent_roundtrip.rs`, in the same folder |
| A right-hand pane | A `RightPane` in `crates/ui-egui/src/lib.rs`, and a `ui.pane.*` command to open it | Its button in View › Windows. `PANES` in `layout_reach/desktop.rs`, or its layout isn't tested. If it can have its own window, `PANES` and `for_pane!` in `panewindow.rs`. If it needs no layer, document or service to open, `RIGHT` in `setup.rs`, so that a setup can open it |
| A dialog | `Dialogs::open_for` and `show` in `crates/ui-egui/src/dialogs.rs`; `ui.dialog` opens it by name | A layout test: `DIALOGS` in `layout_reach/desktop.rs` if it opens on the sample project, otherwise a surface of its own there |
| A setting saved in the project | An optional field, whose absence means today's behaviour, on `Project` in `crates/engine/src/project.rs` or the saved type that owns it. Then `cargo xtask schema`, and a fixture in `schema/fixtures/` | If an older RustGIS would lose or misread it: a name in `CAPABILITIES` in `project.rs`, required in `project_capabilities.rs` both where the field is saved and where a saved command sets it, and described in [Maintaining](maintaining.md#saved-files-and-settings) |
| A loss code | `loss_codes!` in `crates/data/src/loss.rs`, and its entry in the [guide](user-guide/loss-codes.md) | |
| An expression function | `Func`, its `Func::spec` and its evaluation in `crates/data/src/query.rs`, and the [guide](user-guide/expressions.md) | |
| An Assistant skill | `crates/assistant/skills/<name>/SKILL.md`, and `built_in` in `skills.rs` | |
| An AI provider | `PRESETS` in `crates/assistant/src/provider.rs` | The [requirements for a preset](https://github.com/opengeos/RustGIS/blob/main/CONTRIBUTING.md#adding-an-ai-provider) |
| An interface language | [Languages](i18n.md) | |

Also add anything a user can see to the [user guide](user-guide/index.md), and read the `AGENTS.md`
in the crate you are changing. Some additions need
[a maintainer's reply first](https://github.com/opengeos/RustGIS/blob/main/CONTRIBUTING.md#pick-freely-or-coordinate-first).

## Developer checks

`cargo xtask ci` runs `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace -q`,
`cargo xtask layers`, `cargo xtask test-hygiene`, `cargo xtask attribution`, `cargo xtask rows`
and `cargo xtask schema --check`. The pre-commit hooks also check TOML, YAML, JSON, whitespace and large files.
CI separately builds `rustgis-web` for `wasm32-unknown-unknown` and runs
`cargo deny --locked check licenses sources` against `deny.toml`, including development
dependencies. The fuzz workflow applies the same source policy using `fuzz/deny.toml`, which
also permits NCSA for libFuzzer. Sources are limited to crates.io; an intentional git source needs an explicit
allowlist entry and a pinned revision. CI also runs `python3 .github/scripts/check-cargo-sources.py`
to reject repository Cargo configuration with `source`, `paths` or `patch` overrides, including
case variants of `.cargo/config` and `.cargo/config.toml` used on case-insensitive filesystems.
Tracked `.cargo` directories must be real directories.
Config `include` directives are also rejected so those checks cannot be bypassed by loading
another file; put intentional dependency patches in `Cargo.toml` for review.
User-level Cargo mirrors are outside this repository check.

CI runs the workspace's tests with [cargo-nextest](https://nexte.st), and `cargo test --doc` for the
doctests it doesn't run (`.config/nextest.toml`, profile `ci`). Nextest runs a test that fails
again, up to twice, and a test that passes on a retry is flaky: it is listed in the job summary,
and on a push to `main` it gets an issue titled `Flaky test: <binary> <test>`. A flaky test is a
bug to fix, not a retry to rely on; the retries are a stopgap for tests that wait on timers
(`cargo xtask test-hygiene`) and go back to zero once those are gone. `cargo xtask ci` still runs
`cargo test` locally.

A pull request's CI runs the tests of the packages it changes and those that depend on them, as
`cargo xtask changed --list` finds them. The whole workspace is tested for a push to `main`, a
`ci:` label, a manual run on every platform, a change to `Cargo.lock`, `rust-toolchain*`, `.github/`
or `.config/`, and a file outside every package that nothing includes. Lint and the wasm build
always run whole; the licence and schema checks run on pull requests and merge groups only when
their watched files change. The `Tests pass` job fails when any other job
does; it is the check to require before merging.

Workflow actions are pinned to full commit SHAs with the previous version or branch in a comment.
Dependabot's existing GitHub Actions updates keep these pins current. When changing an action,
resolve the commit in that action's own repository and keep the version comment in step.

Other workspace tasks:

| Task | Purpose |
| --- | --- |
| `cargo xtask changed [--list] [base]` | Run the `cargo xtask ci` checks on only the packages your branch changes and those that depend on them: a quicker check while you work. A file outside every package that no package includes, such as `Cargo.lock`, checks the whole workspace. `--list` prints the packages without checking them |
| `cargo xtask layers` | Check crate dependency direction (target-specific dependencies included) and keep UI dependencies out of lower layers; a new crate under `crates/` needs a layer in `LAYERS` |
| `cargo xtask test-hygiene` | Check tests for documented timer waits (`// test-wait:`), `#[ignore = "..."]` reasons and tautological assertions |
| `cargo xtask attribution` | Check that every image, font, data and test file has a row in `ATTRIBUTION.md` (its full path, a directory above it or a pattern in backticks; a bare name covers a file at the repository root) |
| `cargo xtask rows [--update]` | Check that direct `Feature` row accesses outside `rustgis-data` stay within `xtask/row-uses.txt`; `--update` writes a lower count |
| `cargo xtask memory` | Measure peak memory of representative CLI workflows against `xtask/memory-limits.txt` (Linux); `--formats` only reports what each file format takes once read, as a multiple of its size on disk |
| `cargo xtask commands` | Refresh `crates/engine/command-surface.txt` after adding, removing or renaming a registered command or parameter |
| `cargo xtask loss-guide [--check]` | Regenerate `docs/user-guide/loss-codes.md` after editing `crates/data/src/loss/codes.rs`, or verify it is up to date (`--check`) |
| `cargo xtask schema [--check]` | Regenerate `schema/project.schema.json` from the saved project types, or verify it is up to date (`--check`) |
| `cargo xtask notices` | Regenerate the shipped `THIRD-PARTY-LICENSES.txt` files after changing dependencies, or after adding code or data from another project to `INCLUDED` in `xtask/src/notices.rs` (with its licence text in `third-party/`); requires `cargo-about` |
| `cargo xtask notices --check` | Check the notices without writing them; stale notices warn in CI but block releases |
| `cargo xtask web-pwa <dir>` | Generate the service worker in a Trunk build output directory, such as `dist/web` |

Interface strings must be translatable: use `tl!("…")` for literals and
`i18n::fmt("… {name} …", &[("name", value)])` for messages with values. New strings can fall back
to English until the catalogs are updated; see [Languages](i18n.md).

### Saved-file compatibility

`crates/engine/src/project.rs::FORMAT` is the saved-document compatibility version that
RustGIS writes, separate from the application release version; `READ_FORMAT` is the newest it
reads. Project, map, layer and style imports check a top-level `format`, and a top-level
`requires` (the capabilities a document needs, `CAPABILITIES` listing those this RustGIS knows),
before interpreting their payloads. Missing metadata remains supported legacy content. A style
file is the bare array of styles unless a style uses a capability; then it is an object holding
`format`, `requires` and the array as `styles`. Current companion writers keep their existing output.
Every project serialization, including templates and packages, writes the current `FORMAT`,
even when the project was loaded from an older supported file.
These reader checks prepare for future writers; they do not protect already released readers
or detect new information in files that omit the required version.

When a future change would cause an older reader to misinterpret or lose meaningful saved
information on resaving, name it in the document's `requires` and add the name to `CAPABILITIES`
where it is read; a format beyond `READ_FORMAT` is for a change a capability can't describe. This
includes additive fields that parse successfully but disappear when an older writer saves. Task,
presentation and notebook (`.rgisnb`) documents follow the same rule (see
[maintaining](maintaining.md#saved-files-and-settings)); a notebook saved as `.ipynb` has no
`requires`, and none is checked when it is read. A style file needing
metadata is written as that object, never as the legacy array, which can't hold it.
A payload or wrapper for such a new format belongs in that future change. Keep existing legacy
readers and test that unsupported versions fail before typed deserialization, normalization or
source reopening, including alternate import and package paths.

### Faster local builds and test runs

All of this is optional and on your side: the repository's profiles stay as they are, and
`cargo xtask ci` is still the check before each commit and pull request.

**Less debug information.** Much of a debug build's size and link time is debug information,
most of it the dependencies'. In your user-level `~/.cargo/config.toml`:

```toml
[profile.dev]
debug = "line-tables-only"   # backtraces keep file:line

[profile.dev.package."*"]
debug = false
```

On Linux, `split-debuginfo = "unpacked"` under `[profile.dev]` also keeps the linker from copying
what is left of it, and [mold](https://github.com/rui314/mold) links faster still than the
`rust-lld` Rust already uses on x86-64 Linux. Install mold first (the link fails without it), then:

```toml
[target.x86_64-unknown-linux-gnu]
rustflags = ["-C", "link-arg=-fuse-ld=mold"]
```

The settings change every build's fingerprint, so the next build is a full one.

**Build only what you're testing.** `cargo test --workspace` builds every crate's library, test
binaries and examples; a change in `ui-egui` alone means its library twice (plain and for its unit
tests), its integration test binaries and the examples. While you work, name what you need:
`cargo test -p rustgis-ui-egui --lib`, `cargo test -p rustgis-engine --test integration project_save::`, or
`cargo clippy -p rustgis-ui-egui --all-targets` to check without linking.

**cargo-nextest.** [cargo-nextest](https://nexte.st) (`cargo install cargo-nextest --locked`, or
`brew install cargo-nextest` for a pre-built one) runs the test binaries side by side, each test in
its own process, and filters tests by expression:

```sh
cargo nextest run --workspace --no-fail-fast -E 'not (package(rustgis-engine) and test(hostile_params_never_panic))'
cargo test --workspace --doc   # nextest doesn't run doctests
```

The engine's `hostile_params_never_panic`, which runs every command with junk parameters, is by far
its slowest test; leaving it out while you iterate keeps a run short. Run it before you push, with
`cargo nextest run -p rustgis-engine -E 'test(hostile_params_never_panic)'` or `cargo xtask ci`.
A test that fails now and then can be retried with `--retries 1`.

**Dev optimization levels.** In `Cargo.toml`, `[profile.dev]` defaults to `opt-level = 0` so UI,
engine, CLI and test binaries compile quickly, while third-party crates and `rustgis-render` build
at `opt-level = 2` and `rustgis-geom`, `rustgis-data`, `rustgis-analysis` and `rustgis-plugins`
build at `opt-level = 1` so geometry, raster, analysis and plugin tests stay fast and reliable.

**rust-analyzer in its own folder.** An editor's rust-analyzer and the terminal share `target/`:
each waits for the other's lock ("Blocking waiting for file lock"), and as they build with
different settings, each undoes the other's work. With `rust-analyzer.cargo.targetDir` set to
`true` it builds in `target/rust-analyzer` instead, at the cost of the disk space.

**On macOS.** No linker setting is needed: mold doesn't run there, Apple's own linker (Xcode 15
and later) is already fast, and `split-debuginfo = "unpacked"` is already the default for debug
builds.

- Leave `target/` out of backups and search, which otherwise go through every file a build
  changes: `tmutil addexclusion target` once it exists, and add the folder to Spotlight's privacy
  list in System Settings.
- macOS checks a program the first time it runs, and each build makes new test binaries. If even
  the simplest tests take more than 0.2 seconds under nextest, run
  `sudo spctl developer-mode enable-terminal`, turn your terminal on under System Settings ›
  Privacy & Security › Developer Tools, and restart it. From then on, nothing that terminal starts
  gets the first-run check, programs you download included, so do it only for a terminal you
  trust; turning its switch off there undoes it. Working inside tmux or zellij, add the
  multiplexer too, since its shells aren't the terminal's children, and add it again after each
  update of a Homebrew build (signed ad hoc, it gets a new identity each time). Measure before
  and after: on some machines it makes no difference (an M1 Max with macOS 15.7, for one).

**`cargo clean` now and then.** `target/` keeps the artifacts of every branch and setting you have
built, and can grow past a hundred gigabytes.

## Ribbon guidelines

These guidelines decide where a ribbon control goes and what kind of control it is. They guide
new features and small, tab-by-tab improvements; they are not a claim that the current ribbon
already follows every rule. Decisions about particular controls live in their issues.

### Start with the task and the tab's purpose

Use the tab's purpose to decide where a feature belongs, rather than putting it wherever there
is space. Agree on that purpose before reorganising a tab.

| Tab | Purpose |
| --- | --- |
| Home | The basics of working with a map: starting a map or layout, adding data, moving around, and selecting and inspecting features. |
| Data | Working with the content and structure of data: looking at records, changing fields and values, connecting tables, and bringing data in and out. Exports here produce data, such as features and rasters. |
| Style | Deciding how a layer looks on the map: how its features are drawn and shown at different scales. |
| Labeling | How the map is labelled: what gets a label, with which text, where, and at which scales, plus the label settings for the whole map. |
| Edit | Creating and changing features and graphics on the map, and managing those edits. |
| Analyze | Turning existing data into new results, from single tools to repeatable workflows, scripts and automation. |
| View | How the map and workspace are displayed: map appearance and view configuration, and which panes and windows are open. Basic navigation stays on Home. |
| Publish | Getting work out to others: printing, exporting or sharing products such as maps, layouts, reports and packages, including on the web. |
| Plugins | Finding, installing and using plugins that extend RustGIS. |
| Settings | Preferences that apply to every project, such as language, appearance and start-up. |
| Help | Learning RustGIS, finding commands and shortcuts, and getting information about the app. |

Keep Data, Style and Labeling fixed, rather than making the tab strip change with the selected
layer. Their target should be explicit: a layer chooser at the left of each layer-dependent tab
(for example, “Styling: Countries ▾”) is planned, with a useful hint when no suitable layer is
selected. Where a class chooser is needed, the layer comes first, then the class.

If a control seems to fit two tabs, or none, clarify its task and destination before placing
it. Home is not a catch-all for anything described as “frequently used”. Data exports data;
Publish exports products. A control kept on a tab its purpose doesn't cover, until another tab
is reorganised, is an interim exception: record it in the issue that tracks the move.

### Keep useful shortcuts, not duplicate destinations

- **One button per destination, not per pane.** Buttons that open the same pane at different
  sections are useful task shortcuts. Merge controls that land in the same place with the same
  context.
- **Keep View › Windows complete.** Every pane must be reachable there. Working tabs may repeat
  the panes their tasks need; do not replace those shortcuts with a generic Panes dropdown just
  to reduce the button count.
- **Keep modes with their tools.** Measurement units belong with Measure because they are chosen
  while measuring. Application-wide preferences such as Dark Mode belong in Settings.
- **One name and icon per thing.** Use the same label and icon for the same command wherever it
  appears: ribbon, panes and Command Search. Do not give one tool different names, or expose
  one setting as two differently named toggles.
- **Labels say what happens.** Name a control for what it does, not for a similar feature
  elsewhere. A coordinates-only action should say “By Coordinates”; the “Locate” menu covers
  both coordinates and place/address search. End a label with “…” when it opens a dialog or
  file picker that asks for input.
- **Keep a route to every feature.** Removing a ribbon control must not remove access to its
  action. Name and check the remaining route, including for UI-only actions.

### Choose controls for the workflow

- Put everyday actions and quick adjustments on the ribbon; keep deeper, less frequent options
  in a pane. A pane holds the full set of settings; its ribbon controls are shortcuts to the
  same settings and selected layer or class, not separate state.
- A pick closes a menu only when the whole menu sets that one thing. If the menu holds other
  settings too, a pick leaves it open, as a check box or slider does, and a click outside closes
  it. A button that runs a command closes the menu in either kind, with `ui.close()`. Say that a
  menu holds several settings where it is opened (`widgets::holds_settings`), and close on a pick
  with `widgets::picked`.
- Mark a menu's current choice by what a pick does. Where picking closes the menu, put a dot
  before the current choice (`widgets::choice_row`) and don't fill its row, so a filled choice
  there means the pointer or the keyboard. Where picking leaves the menu open, use radio buttons.
  A gallery of tiles highlights the current tile. Dropdowns (`ComboBox`) keep their own look.
- Use a split button only when there is a clear everyday default. The main action stays fixed;
  choosing an alternative never changes it to “last used”. The arrow opens related alternatives.
  Without an obvious default, use a plain dropdown. For example, Select's main action is click
  or box selection; Polygon, Lasso and Radius are in its arrow menu.

For split-button implementation and enabled-state handling, see
[Architecture](architecture.md#everything-is-a-command).

### Check workflows before shipping

Improve the ribbon in small pull requests, tab by tab, rather than replacing the whole layout
at once. Clear naming and duplicate-destination fixes can land independently of a larger
reorganisation.

Check everyday workflows such as adding data, selecting by location, buffering, symbolising
and exporting a map. When moving, removing or regrouping controls, record clicks and tab
switches for these before and after; fewer controls is not an improvement if those tasks become
harder. Check the tab at 1366 px wide with the [`ui_shot` example](#documentation) and look at
the image. Keep everyday controls reachable without horizontal scrolling; move deeper options to
their pane rather than packing more controls into the strip.

A pull request that adds a ribbon control should state:

- the task it serves, its tab and group, and how it fits the tab's purpose;
- whether it runs immediately, selects a tool, opens a dialog or opens a pane, including the
  pane section and layer/class context;
- the fixed default and alternatives if it uses a split button;
- a screenshot of the tab at 1366 px wide.

A pull request that moves, removes or regroups controls should also state:

- where each removed control's action remains reachable, and any Command Search location or
  label updates;
- why any repeated destination is useful in its workflow;
- the workflows checked, with their click and tab-switch counts before and after.

Changing ribbon placement does not require changing command ids or parameters: keep CLI,
shortcuts and scripts working.

## Test data

Generate small datasets during tests instead of committing fixture files. The shared generator
in `tests/support/ogc.rs` builds OGC landing pages, collection lists and GeoJSON in memory;
`tests/support/ogc_server.rs` serves them locally for engine and UI tests. The sorting smoke
test similarly generates its KML, KMZ, CSV and GeoJSON inputs. These run automatically with
`cargo test --workspace --locked` and `cargo xtask ci`, without a separate setup step or a
public service. Extend these generators when adding cases.

`crates/engine/tests/integration/workflows.rs` runs everyday jobs from start to finish: join, overlay,
summarise, map, save, reopen and export, and the same saved job twice. Its real-data case,
Shelby County's census tracts checked against the areas the Census Bureau publishes, is
`#[ignore]`d: the nightly build downloads the public-domain files, pinned by checksum, and runs it
with `RUSTGIS_WORKFLOW_DATA` naming their folder (the list of files is in `nightly.yml`). To run
it locally, download the files listed there into one folder, check them with `sha256sum` against
the checksums beside them, and run
`RUSTGIS_WORKFLOW_DATA=<folder> cargo test -p rustgis-engine --test integration workflows:: -- --ignored`.

### Tests that need GDAL or DuckDB

A test that runs GDAL or DuckDB is skipped where the program isn't installed. It starts with
`if !gdal::test_runs().unwrap() { return; }` (or `duckdb::test_runs()`, or `raster::gdal::test_runs()`
for GDAL's raster programs), not with `available()` or `usable()`. CI's `GDAL and DuckDB` step (in
`Test (ubuntu-latest)` or its shards) installs both and sets `RUSTGIS_REQUIRE_GDAL` and `RUSTGIS_REQUIRE_DUCKDB`,
so there a missing program fails the test instead of skipping it. The earlier test step runs before
they are installed, so it keeps covering what a user without them sees. To run them the same way
locally:
`RUSTGIS_REQUIRE_GDAL=1 RUSTGIS_REQUIRE_DUCKDB=1 cargo test -p rustgis-data -p rustgis-engine`.

### Performance regressions

When changing a large-data path, add a work budget to an ordinary test. Count what the operation
does, such as bytes fetched, tiles requested, features decoded or passes over a raster. Use a
small fixture, check the result as well as the count, and explain the budget beside the assertion.
Count at the read or processing boundary so repeated work counts too. For example, the
[GeoTIFF window test](../crates/tiles/src/cog/raster.rs) counts response bytes for a view that
crosses one source tile boundary. Use timed benchmarks to measure processing speed.

### Property tests

A property test checks a rule over generated inputs instead of a few written ones: an export
comes back the same or says what changed (`crates/engine/tests/integration/never_silent_roundtrip.rs`). They
use [proptest](https://docs.rs/proptest) (a dev-dependency) and follow one pattern, so CI runs
them all the same way:

- An integration test (`crates/<crate>/tests/`) seeds its runner from `PROPERTY_SEED` (1 if
  unset) and runs `PROPERTY_CASES` cases, with a default that takes a few seconds, and no
  failure file. A value set that isn't a whole number fails rather than running the defaults.
  A failure panics with `PROPERTY_SEED=<seed>` and the smallest input found.
- Pull requests run the fixed seed with `cargo test`. The nightly runs each property test on a
  new seed with more cases; add a new one to its step in `nightly.yml`.
- What the rule allows (a format's limits, a tolerance) is a list in the test, each entry with
  its reason. A rule about notices is tested both ways: lossy input gives the notice of that
  kind, clean input gives none.

To run a failing seed again, or deeper:
`PROPERTY_SEED=7 PROPERTY_CASES=2000 cargo test -p rustgis-engine --test integration never_silent_roundtrip::`.

## Documentation

The site is built with [Zensical](https://zensical.org):

```sh
pip install -r requirements_docs.txt
zensical serve        # http://localhost:8000
```

Images live in [rustgis-assets](https://github.com/opengeos/rustgis-assets) and are linked by
URL; don't commit images to this repository.

For PR screenshots, GitHub web attachments are fine. The optional
[`gh image` extension](https://github.com/drogers0/gh-image) can automate uploads and return
image links; `gh` itself has no native standalone attachment-upload command.

The screenshots are rendered by the app itself. From the repository root, run
`crates/ui-egui/examples/shots/render.sh`; it needs ImageMagick (`magick`) and network access for
tiles, plugins and the sample DEM. It runs the `ui_shot` scripts beside it and writes WebP files
to `target/shots/`; copy them to `images/` in rustgis-assets. The `assistant` shot asks a real
model, so set `RUSTGIS_ASSISTANT_PROVIDER` and the provider's key first, or it shows an empty
pane (see [AI Assistant](user-guide/assistant.md#choosing-a-model)).

## Releases

1. Handle the review points left for the release quality pass since the last pass, in a few pull
   requests.
2. Bump `version` in the workspace `Cargo.toml` and merge it.
3. Refresh third-party notices if dependencies changed (`cargo xtask notices`).
4. Run the **Release dry run** workflow, which checks the version and builds the desktop/CLI
   packages without publishing anything:
   `gh workflow run release-dry-run.yml -R opengeos/RustGIS --ref main -f version=<version>`
5. When it passes, publish a GitHub release tagged `v<version>` (the tag must match `Cargo.toml`).

The **Release** workflow then builds and attaches the Windows installers, zip and MSIX, the
macOS DMGs, the Linux tarballs, `.deb` and `.rpm` packages and AppImages, the MCP bundles
(`.mcpb`) and `SHA256SUMS`.
The **Docker images** workflow publishes the web app and command line images for the release, then
lists its version in the MCP Registry (**MCP Registry** workflow, from `server.json` plus the
release's MCP bundles, which it waits for; not for pre-releases). Nothing needs doing for that; if
the listing fails, rerun the failed job, or run
`gh workflow run mcp-registry.yml -R opengeos/RustGIS --ref main -f version=<version>`, which
publishes the `server.json` of that release's tag. The listing records each bundle's checksum, so
don't replace a `.mcpb` on a release once it's listed: clients would refuse the new file. Fix it in
a new release instead. To try the packaging locally:

```sh
cargo build --release --locked -p rustgis -p rustgis-cli
packaging/package.sh <version>  # writes dist/ for the host platform
```
