# The interface (`ui-egui`, `ui-touch`)

These rules add to the root [AGENTS.md](../../AGENTS.md).

- **UI-only commands** (`ui.*`) are declared in `src/uicmds.rs` and handled in `run_ui`. The test
  `ui_commands_handle_hostile_params` runs them with malformed parameters: stub the effect of one
  that touches the machine, or say which cases the test skips and why.
- **Interface text**: messages take `i18n::fmt("… {name} …", &[("name", …)])`. Ribbon widgets
  translate their own labels. You needn't add strings to `src/i18n/*.tsv`: the maintainer translates
  before each release.
- **Ribbon placement** follows the
  [ribbon guidelines](../../docs/contributing.md#ribbon-guidelines).
- **A menu holds no dropdown or colour button** (`ComboBox`, or a colour button in any
  `Popup::menu`): egui keeps one popup open, so the menu closes.
  - Put a list in the menu's rows or a submenu. One that can outgrow the window goes in a ribbon menu
    (`show_menu`) or `submenu`, `submenu_row` or `long_submenu`, which scroll; egui's `menu_button`
    doesn't.
  - Draw the colour picker itself in a menu that closes only on a click outside (the `*_form_menu`
    helpers), or put a colour button in a pane or dialog.
- **Every control can be reached**: add a new pane, dialog, main view or sheet to the lists in
  `src/layout_reach/desktop.rs` or `crates/ui-touch/src/layout_reach.rs`; the tests see only what
  those name. A control drawn by hand gives itself a role and name (`widget_info`).
- **A UI regression test drives the real app frame** and the widget that does the work, found by
  role and accessible name. It must fail without the fix.

## Looking at the app
- `cargo run --release -p rustgis` opens the World Atlas sample.
- After changing the interface, render it and look at the PNG:
  `cargo run --release -p rustgis-ui-egui --example ui_shot -- script.jsonl` (see the example's
  header).
- A visible change includes screenshots in the pull request: before and after for changed UI, after
  only for new UI
  ([attachments](../../docs/contributing.md#documentation)).
