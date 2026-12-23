# The interface (`ui-egui`, `ui-touch`)

Read with the root [AGENTS.md](../../AGENTS.md); these rules add to it for the interface.

- **UI-only commands** (`ui.*`) are declared in `src/uicmds.rs` and handled in `run_ui`. The
  dispatch test `ui_commands_handle_hostile_params` runs them with malformed parameters: for a
  command that touches the machine even with missing parameters, stub the effect or say which
  cases the test skips and why.
- **Interface text**: wrap user-visible literals in `tl!("…")`, use
  `i18n::fmt("… {name} …", &[("name", …)])` for messages, and pass labels to the ribbon widgets
  (they translate). A pull request needn't add new strings to `src/i18n/*.tsv`: a missing entry
  shows in English, and the maintainer translates before each release ([format](../../docs/i18n.md)).
- **Ribbon placement** follows the
  [ribbon guidelines](../../docs/contributing.md#ribbon-guidelines): the tab's purpose, one button
  per destination, labels that say what happens, and what a ribbon pull request states.
- **A menu holds no dropdown or colour button**: egui keeps one popup open, so a `ComboBox` or
  colour button inside any menu (a ribbon menu, a right-click menu, any `Popup::menu`) closes the
  menu as it opens. Put a list in rows in the menu or in a submenu; a list that can outgrow the
  window goes in a ribbon menu's rows (`show_menu` scrolls them) or a submenu drawn with
  `submenu`, `submenu_row` or `long_submenu`, which scroll past about 12 rows (egui's own
  `menu_button` doesn't). Put a colour in a picker drawn in the menu, in a menu that closes only
  on a click outside (`CloseOnClickOutside`, as the `*_form_menu` helpers do), or use a colour
  button in a pane or dialog instead.
- **Every control can be reached**: the `every_control_can_be_reached_*` tests
  (`src/layout_reach/desktop.rs`, and `crates/ui-touch/src/layout_reach.rs` for the phone) see only
  what their lists name. A new pane, dialog, main view or sheet goes in those lists, with how to
  tell it is shown; a control drawn by hand gives itself a role and name (`widget_info`). When they
  fail, let the row wrap, scroll or shrink.

## Looking at the app
- `cargo run --release -p rustgis` opens the World Atlas sample.
- Headless screenshots: `cargo run --release -p rustgis-ui-egui --example ui_shot -- script.jsonl`
  (see the example's header). For UI work, render the changed UI and look at the PNG.
- A visible change includes screenshots in the pull request: before and after for changed UI,
  after only for new UI ([attachments](../../docs/contributing.md#documentation)).
