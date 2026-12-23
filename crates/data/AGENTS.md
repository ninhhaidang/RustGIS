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
