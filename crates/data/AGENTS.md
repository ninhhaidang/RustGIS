# Readers, writers and expressions (`data`)

These rules add to the root [AGENTS.md](../../AGENTS.md).

- **Reading losses are declared**: a loss code that a reader in
  `crates/engine/tests/integration/reading_loss_table.rs` can report needs a row there, with a case in `never_silent_reading.rs`
  (`reading_loss_gdal.rs` for a file GDAL writes) or a reason it has none. Add the case where
  possible; explain a higher `UNCHECKED` in the pull request.
- **A reader checks the version it is given**, and refuses or leaves unchanged a file from a newer
  RustGIS.
- **The expression language has one vocabulary**: a new function, variable or keyword goes in the
  catalogs in `src/query.rs` (`Func::spec`, `VARS`, `Kw`) and in `docs/user-guide/expressions.md`.
- **An export is checked with another program**, since our own reader can't show what only RustGIS
  finds:
  - vector formats in `src/export/other_programs.rs` (a new format goes in `READ_BY`);
  - GeoTIFFs and COGs in `src/raster/read_by_gdal.rs`;
  - files Publish to Source rewrites in `src/publish/other_programs.rs` (a new kind of source gets a
    test): a file the other program wrote, once published to, must read as the one that program writes
    with the edits made.

  `held` takes only a limit of the format that the export or the guide states, or a change the other
  program makes itself, never one our writer could avoid.
