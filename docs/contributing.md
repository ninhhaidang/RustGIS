# Contributing

Contributions are welcome.
[CONTRIBUTING.md](https://github.com/opengeos/RustGIS/blob/main/CONTRIBUTING.md) covers what to work
on and what to propose first; [AGENTS.md](https://github.com/opengeos/RustGIS/blob/main/AGENTS.md)
has the conventions.

1. Fork the repository and create a branch.
2. Make your change with tests. [I want to add](#i-want-to-add) says where new code goes.
3. See each new or changed test fail. For a fix, run the test without the fix and quote the failure
   in the pull request's Testing section. For a new check, name a change that breaks what it checks
   and say the test then fails.
4. Run `cargo xtask ci` and `pre-commit run --all-files`. [Building and testing](building-and-testing.md)
   has faster builds, the ways to run tests, and how RustGIS's tests are written.
5. Open a pull request.

## After you open a pull request

- **CI** runs on Linux. A maintainer can add `ci:windows`, `ci:macos` or `ci:full` to test other
  platforms before merging. [How CI works](building-and-testing.md#how-ci-works) has the details.
- **A docs change** gets a site preview, and the `preview` label adds the web app to it. A fork's
  preview needs a maintainer to add `preview` or re-run the workflow, for each new commit. Previews
  share one origin, so the preview app keeps its settings, including AI provider keys, only until
  the page closes.
- **Review comments** about bugs, crashes, silent data loss and the rules in AGENTS.md are fixed in
  the pull request, even when the problem predates it, the input that triggers it is rare, the fix
  needs a wider change or earlier code does the same. A defect too large for the pull request gets
  an issue, linked from the reply and without the marker below.
  [Review outcomes](maintaining.md#review-outcomes) says how to record what happened to a finding.
- **A quality point** (style, naming, wording, a refactor, an extra test for code that works) can
  wait for the **release quality pass**, when maintainers fix them together before a release. Say so
  in a reply to the comment; agents end that reply with `<!-- quality-sweep -->`.
- **Limits** in `xtask/row-uses.txt` and `xtask/memory-limits.txt` only go down. Raising one needs
  [a maintainer's approval](maintaining.md#labels-and-approvals).
- **Merging** goes through a queue, which tests each pull request with `main` and those ahead of it,
  and squash-merges it if those checks pass. A maintainer
  [puts it there](maintaining.md#labels-and-approvals), and again after a new push.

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
| A setting saved in the project | An optional field, whose absence means today's behaviour, on `Project` in `crates/engine/src/project.rs` or the saved type that owns it. Then `cargo xtask schema`, and a fixture in `schema/fixtures/` | If an older RustGIS would lose or misread it: [a capability](maintaining.md#capabilities) in `project/capability_list.rs`, required in `project_capabilities.rs` both where the field is saved and where a saved command sets it, then `cargo xtask capabilities` |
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
CI adds the web build and the licence checks: see
[How CI works](building-and-testing.md#how-ci-works).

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
| `cargo xtask capabilities` | Refresh [the list of saved-file capabilities](saved-file-capabilities.md) after adding one or changing its description |
| `cargo xtask schema [--check]` | Regenerate `schema/project.schema.json` from the saved project types, or verify it is up to date (`--check`) |
| `cargo xtask notices` | Regenerate the shipped `THIRD-PARTY-LICENSES.txt` files after changing dependencies, or after adding code or data from another project to `INCLUDED` in `xtask/src/notices.rs` (with its licence text in `third-party/`); requires `cargo-about` |
| `cargo xtask notices --check` | Check the notices without writing them; stale notices warn in CI but block releases |
| `cargo xtask web-pwa <dir>` | Generate the service worker in a Trunk build output directory, such as `dist/web` |

Interface strings must be translatable: use `tl!("…")` for literals and
`i18n::fmt("… {name} …", &[("name", value)])` for messages with values. New strings can fall back
to English until the catalogs are updated; see [Languages](i18n.md).

## Ribbon guidelines

See [Ribbon guidelines](ribbon-guidelines.md) for where a command goes and how it is drawn.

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
