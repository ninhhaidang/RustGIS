# Readers, writers and expressions (`data`)

Read with the root [AGENTS.md](../../AGENTS.md); these rules add to it for data.

- **Reading losses are declared**: for the readers in
  `crates/engine/tests/integration/reading_loss_table.rs`, a loss code their read path names needs
  a row there, with a case in `never_silent_reading.rs`, one GDAL writes in `reading_loss_gdal.rs`,
  or a reason it has none. `UNCHECKED` counts the rows without a case: a new case lowers it, and a
  row added without one raises it (explain why in the pull request; add a case where possible).
- **A reader checks the version it is given**, so a file from a newer RustGIS is refused or kept
  unchanged, as the root's Never silent requires.
- **The expression language has one vocabulary**: a new function, variable or keyword goes in the
  catalogs in `src/query.rs` (`Func::spec`, `VARS`, `Kw`), which the parser reads, and in
  `docs/user-guide/expressions.md`.
- **An export is checked with another program**: reading it back with our own reader can't show a
  column only RustGIS finds, as #3203's KML had. A change to what a vector export writes is checked by
  `src/export/other_programs.rs`, where GDAL or DuckDB reads every format we write; a new format goes
  in its `READ_BY`. `held` takes only a limit of the format that the export or the guide says, or a
  change the other program makes itself, never one our writer could avoid. `src/raster/read_by_gdal.rs`
  does the same for the GeoTIFFs and COGs we write, and `src/publish/other_programs.rs` for the files
  Publish to Source rewrites with writers of its own: one the other program wrote, published to, must
  read as the one it writes with the edits made. A new kind of source to publish to gets a test there.
