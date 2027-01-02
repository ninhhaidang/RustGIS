# Maintaining RustGIS

This page is for the [maintainers](https://github.com/orgs/opengeos/teams/rustgis-maintainers):
who approves a coordinate-first change, what happens when a proposal gets no reply, and what
reviewers check on saved files and dependencies. Contributors need only
[CONTRIBUTING.md](https://github.com/opengeos/RustGIS/blob/main/CONTRIBUTING.md).

## Who approves a coordinate-first change

CONTRIBUTING.md asks some changes to wait for a maintainer's reply. Who gives it depends on how
hard the change is to undo.

**Any maintainer**, for changes that only add. A maintainer can open the pull request without
proposing first; propose first when you're unsure which kind of change it is, or when the work is
big enough that a "no" would waste it. Say in the pull request which kind it is.

- an optional command parameter, whose default keeps today's behaviour;
- a field in a command's output;
- an optional field in the project file or another saved file, whose absence means today's
  behaviour, and whose loss when an older RustGIS saves the file costs a setting rather than data
  or a different result;
- a feature of an existing dependency, a dev-dependency or an xtask-only crate, unless it brings in
  a large set of new dependencies.

**Two maintainers**, for changes that break something that can still be put right, and for most
new dependencies. A maintainer who proposes the change counts as one of them.

- removing or renaming a command or parameter, or changing what one means, returns or defaults to;
- a new renderer, symbology or layer kind;
- a new project format version for a feature, following [saved files](#saved-files-and-settings);
- an addition to the plugin interface that plugins declare through `minRustgisVersion`;
- any other new dependency, answering the questions under [new dependencies](#new-dependencies).

**The project lead, [@giswqs](https://github.com/giswqs)**, has the final say on:

- the shape of the core types: `Coord`, `Feature`, geometries and field types;
- how a project stores its data;
- a dependency that is a C, C++ or system library, brings in a large tree such as `tokio`, or
  replaces or overlaps code RustGIS already has;
- a new crate in the workspace;
- a plugin ABI change, or removing something from the plugin interface;
- a new top-level ribbon tab;
- _Exploratory_ roadmap items, and anything that changes what RustGIS is for.

The lead also settles a disagreement between maintainers. When you approve, say which kind of
change it is, so the reply can be found later.

## When a proposal gets no reply

A contributor's proposal waits for the approval its kind needs. If a week passes without a reply,
mention @opengeos/rustgis-maintainers on the issue once.

If a maintainer proposes a change any maintainer could approve and nobody objects within a week of
the proposal or its last change, they can go ahead. An objection says what would go wrong, so that
it can be answered or the plan changed. Silence doesn't approve the other two kinds.

For a change the lead decides, ask once, on the issue: the question in a sentence, the options and
your recommendation. Link that comment from other threads rather than asking again.

## Saved files and settings

Projects, map, layer and style files, models, saved connections and sources, plugin state and
preferences outlive the release that wrote them, and people run an older and a newer RustGIS on the
same files. New and changed code follows these rules; not every existing reader does yet.

- A reader checks the version it is given.
- An older RustGIS refuses a file or setting newer than it understands, or keeps it unchanged. It
  doesn't save it again without what it couldn't read.
- A format's version goes up only when a file uses something an older reader would lose or
  misread.
- A key a project file has that this version doesn't read (a hand edit, another program) is left
  out on open and said: one notice per part of the project, with a count and the first few
  places. Keys inside a setting read leniently or flattened into another (a layer's labels) aren't
  seen, so they go unsaid (#2639).
- Where a change allows it, reading a new version ships at least one release before anything
  writes it.
- A project, map or layer file, a model or a web tool lists in `requires` each capability it needs
  that an older reader would lose or misread: a reader refuses one it doesn't know, naming it.
  A style file does too: it stays a bare list of styles unless one uses a capability, and is then
  `{"format", "requires", "styles"}`, which a release reading only the list refuses.
  A task file does too (#2818): `task.save` lists what its steps need, a `model.run` step's inline
  graph included, and `task.import` refuses one it doesn't know. Shortcut files
  (`rustgis_shortcuts` version 1) and saved keymap preferences list `requires` whenever any saved
  binding's `params` need a capability (using an object envelope `{"requires", "bindings"}` in
  preferences so older builds expecting a plain array refuse instead of misinterpreting them), and
  refuse unknown capabilities on load (#2642). A presentation (`.rgispres`) or notebook
  (`.rgisnb`) saved on its own has the header only when it needs a capability; a notebook saved as
  `.ipynb` has none, and none is checked when it is read. Reports, bookmarks, colour ramps and
  locators hold nothing that needs one yet, so they are written without a header, but their readers
  refuse one they don't know. A deep learning package has its version in
  `package.json`. A release reads
  `.rgis` format 2 before any writes it (`READ_FORMAT` and `CAPABILITIES` in
  `crates/engine/src/project.rs`), so what is added to format 2 after that comes with a capability
  name, [added where it is read](#capabilities).
- `schema/project.schema.json` is the JSON Schema of the project file, generated from the types
  it is saved from by `cargo xtask schema`. A pull request that changes what a project saves
  regenerates it and commits it in the same pull request; CI's `cargo xtask schema --check` fails
  otherwise. A pull request that changes how it is read adds or updates a fixture project in
  `schema/fixtures/`, which must open and validate against the schema. A schema change alone
  doesn't raise the format: the rules above say when that happens.
- RustGIS releases, file formats, the plugin ABI and the GeoLibre runner protocol are versioned
  separately.
- A program RustGIS installs from elsewhere, such as the native GeoLibre runner, is pinned to a
  known release and moved forward by a pull request.

### Saved-file compatibility

`crates/engine/src/project.rs::FORMAT` is the saved-document compatibility version that
RustGIS writes, separate from the application release version; `READ_FORMAT` is the newest it
reads. Project, map, layer and style imports check a top-level `format`, and a top-level
`requires` (the capabilities a document needs, `CAPABILITIES` listing those this RustGIS knows),
before interpreting their payloads. Missing metadata remains supported legacy content. Current companion writers keep their existing output.
Every project serialization, including templates and packages, writes the current `FORMAT`,
even when the project was loaded from an older supported file.
These reader checks prepare for future writers; they do not protect already released readers
or detect new information in files that omit the required version.

A change needs a capability even when it only adds a field that an older reader parses without
complaint, if that reader drops the field on saving. A format beyond `READ_FORMAT` is for a change a
capability can't describe, and its payload or wrapper belongs in that change. Keep existing legacy
readers and test that unsupported versions fail before typed deserialization, normalization or
source reopening, including alternate import and package paths.

Changes to saved or generated output must classify each new owning field: address, executable
parameters, generated text or user data. Use the shared durable-output transaction and keep
credential removal separate from execution and approval identity. Review every writer that
consumes the owner, including packages and peer exchange. Reuse a focused regression that checks
the written output, restoration of live fields on failure, counted notices and clean-input
silence. Opaque data needs an explicit preservation policy; recursive removal by key name can
destroy user data.

### Release fixtures

Keep historical projects and preferences in the
[release fixtures](https://github.com/opengeos/RustGIS/blob/main/crates/engine/testdata/releases/README.md). These are the original bytes
written by the release named in each filename: never regenerate, reformat or resave them.
The [Release fixtures workflow](https://github.com/opengeos/RustGIS/blob/main/.github/workflows/release-fixtures.yml) captures a small project
and preferences file from each published release once its Linux archive is available, then opens
a pull request. Actions must be allowed to create pull requests in the repository settings. If
that setting is disabled, open a pull request from the `release-fixtures/<tag>` branch or use the
workflow's artifact to submit the fixtures. Approve the CI runs on the generated pull request.
The `released_projects_and_preferences_still_open` test discovers
the files by version and checks that the current reader still opens them correctly. Record a skip
in the fixtures' README and in the test's `SKIPS` when a release has no such file format.

### Capabilities

New project saves, map/layer exports and layout files write format 2, and their `requires` header
names only features present in the saved payload. [Saved-file Capabilities](saved-file-capabilities.md)
says what needs each capability. That page is generated: describe a new one where it is listed, in
`crates/engine/src/project/capability_list.rs`, and run `cargo xtask capabilities`.

Project requirements include offline map snapshots. Earlier format-2 readers refuse unknown required
capabilities instead of opening and later saving away those settings; legacy format-1 files
still open.

Every capability a saved command can need, except `table-export-order` (no tool node runs
`share.exportTable`), also reads a `model.run` whose `graph` is given inline, in a saved task step,
script line, notebook cell or history entry: each of the graph's tool nodes needs what the same
tool as a step needs.

`report.existingTemplate` imports a layout file as `layout.import` does. Wherever the list says
a saved `layout.import` whose `text` has something requires a capability, so does a saved
`report.existingTemplate` step that passes it as `text` or as base64 `data`. Each step is read as
its command reads it: `layout.import` reads `text`, never `data`; `report.existingTemplate` reads
`data` before `text`, and neither when `layout` names a layout.

The cell that a saved `notebook.addCell` or `notebook.editCell` writes requires what its command
lines would where they are saved themselves (#4602). A cell added as text requires nothing. A cell
whose lines write command lines in another cell isn't followed: it requires every capability, as
created task steps that create steps again do.

## New dependencies

A proposal for a dependency answers:

- Does it build for `wasm32-unknown-unknown`, or does it sit behind a native-only feature?
- Does `deny.toml` allow its licence?
- What does it add to build time and package size, measured, with only the features we need?
- What does it do better than the code we have, shown by tests (accuracy, malformed input, the
  browser)?

## The release quality pass

One maintainer takes the [release quality pass](#releases) for each release and
says so in the version-bump pull request. Each point left for the pass is fixed, filed as an issue,
or dropped with a reply on its comment; none carries into a second release unrecorded.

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

## Labels and approvals

A maintainer's `automerge` label approves a pull request and adds it to the merge queue once its
required checks pass. The labeller needs write access, and can't use it on their own pull request
(unless the workflow runs as them). Pushing again removes the label. Whenever it comes off,
auto-merge is turned off and the approval it gave is dismissed.

A maintainer's `claude-autofix` label has Claude bring a pull request up to date: it merges the base
branch and resolves any conflicts, then fixes the open review comments it agrees with, replies to
each and resolves the ones it fixed or found already fixed, and pushes the commits to the branch (a
fork's too, when edits by maintainers are allowed). The label comes off when it's done; add it again
for another round.

The Claude review ends each inline comment with its category (`Category: bug`, security,
performance, quality or agents-md). CI's **Preflight** job (`No defect left for the release quality pass`), which runs on pull requests and again in the
merge queue, fails when a reply leaves a bug, security or AGENTS.md finding for the release quality
pass, or any finding that someone else has edited. A maintainer can override it for one finding by ending a reply in its thread with
`<!-- deferral-approved -->` and running the check again. The override isn't a reason: it records
that a maintainer accepts the finding for the release quality pass, or judges it misclassified. A maintainer here is the repository's owner, a member of its organization or a
collaborator, and the pull request's author may be that maintainer. Comments from
other reviewers carry no category, so the check lets them through: those reviewers answer the
reply themselves.

The limits in `xtask/row-uses.txt` and `xtask/memory-limits.txt` only go down. CI's **Preflight**
job (`No limit raised`), which runs on pull requests and again in the merge queue, fails when a pull request raises
or removes one against the base commit; a new memory scenario is fine. A maintainer
approves a deliberate raise (or a removed scenario) by commenting on the pull request, or reviewing
it, with the line the failure prints for it on a line of its own, such as
`<!-- ratchet-raise-approved: xtask/row-uses.txt count=790 -->` (a maintainer as for the deferral
override above), and the check is run again. The line names the limit and its value, so a later
push that raises it further needs a new approval.

## Review outcomes

The review-deferral check also reports **advisory** missing outcomes for categorized defects
and human replies deferring a finding (including other reviewers' findings). It does not decide
whether an unclassified suggestion is a defect. A PR author or maintainer records the outcome
on a line of its own in the review thread:

- `Review outcome: fixed <commit or other verification evidence>`
- `Review outcome: rejected <reason the finding does not apply>`
- `Review outcome: tracked https://github.com/opengeos/RustGIS/issues/123`

Resolved threads are checked too: resolving a thread alone does not record its disposition.
The latest explicit outcome is used. Tracked links must name an accessible issue in this
repository; a privately drafted issue is not tracking. Open and closed issues both count, so a
follow-up already fixed stays linked. Fixed/rejected explanations are human evidence, not proof
that CI independently validates. These advisories leave the existing release-quality deferral
rule in force and do not block merging. Categorized security findings are excluded from these advisories; they stay in private
reporting and need no public issue or sensitive explanation. Categorized quality points use the
existing quality marker instead of a defect outcome. The check never creates issues or posts replies.
