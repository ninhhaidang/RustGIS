# Building and testing

How to build and test faster, how RustGIS's tests are written, and what CI runs. For the checks a pull request
needs, see [Developer checks](contributing.md#developer-checks).

## Faster local builds and test runs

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
[GeoTIFF window test](https://github.com/opengeos/RustGIS/blob/main/crates/tiles/src/cog/raster.rs) counts response bytes for a view that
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
- Pull requests run the fixed seed. The nightly runs each property test on a
  new seed with more cases; add a new one to its step in `nightly.yml`.
- What the rule allows (a format's limits, a tolerance) is a list in the test, each entry with
  its reason. A rule about notices is tested both ways: lossy input gives the notice of that
  kind, clean input gives none.

To run a failing seed again, or deeper:
`PROPERTY_SEED=7 PROPERTY_CASES=2000 cargo test -p rustgis-engine --test integration never_silent_roundtrip::`.

## How CI works

Pull requests, the merge queue and pushes to `main` test on Linux. The nightly workflow tests and
release-builds every platform, the Python package and the phone apps included, when there are new
commits, and opens an issue on failure. To test another platform before merging, a maintainer adds
a label: `ci:macos` (the iOS app too), `ci:windows` (x64 and ARM64) or `ci:full` (both, the Android
app and the release builds). The Python package, the phone apps and the Docker images are also tested
on a pull request that changes their own files.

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

CI runs the tests with [cargo-nextest](https://nexte.st), and, where it tests the whole workspace,
`cargo test --doc` for the doctests nextest doesn't run (`.config/nextest.toml`, profile `ci`). Nextest runs a test that fails
again, up to twice, and a test that passes on a retry is flaky: it is listed in the job summary,
and on a push to `main` it gets an issue titled `Flaky test: <binary> <test>`. A flaky test is a
bug to fix, not a retry to rely on; the retries are a stopgap for tests that wait on timers
(`cargo xtask test-hygiene`) and go back to zero once those are gone. `cargo xtask ci` still runs
`cargo test` locally.

A pull request's CI runs the tests of the packages it changes and those that depend on them, as
`cargo xtask changed --list` finds them. The whole workspace is tested for a push to `main`, a
`ci:` label, a manual run on every platform, a change to `Cargo.lock`, `rust-toolchain*`, `.github/`
or `.config/`, and a file outside every package that nothing includes. Clippy checks those same packages, and the wasm build runs when `rustgis-web` is one of them. On a pull
request or in the merge queue, the licence and schema checks run only when the files they watch
change, or with `ci:full`. The `Tests pass` job fails when any other job
does; it is the check to require before merging.

Workflow actions are pinned to full commit SHAs with the previous version or branch in a comment.
Dependabot's existing GitHub Actions updates keep these pins current. When changing an action,
resolve the commit in that action's own repository and keep the version comment in step.
