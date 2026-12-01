//! What the Format pane sends for what sets a legend's columns: its column breaks (#3445) and its
//! one row (#3487).

use rustgis_engine::map::layout::{LegendFit, MAX_LEGEND_COLUMNS};
use serde_json::{Value, json};

/// The `layout.update` that makes the layer `name` start a column (`on`) or stop. `drawn` are the
/// layers listed, in the order drawn; `breaks` the legend's own, kept for those the map still has.
/// Breaks set the columns, so with any left the same call takes `columns` to 1 and a fit that adds
/// columns to the one that doesn't: the command refuses them together, and one call is one undo.
pub(super) fn break_change(
    drawn: &[String],
    breaks: &[String],
    on_map: impl Fn(&str) -> bool,
    (columns, fit): (usize, LegendFit),
    name: &str,
    on: bool,
) -> Value {
    let mut next: Vec<&String> =
        drawn.iter().filter(|n| if n.eq_ignore_ascii_case(name) { on } else { breaks.iter().any(|b| b.eq_ignore_ascii_case(n)) }).collect();
    next.extend(breaks.iter().filter(|b| on_map(b) && !drawn.iter().any(|n| n.eq_ignore_ascii_case(b))));
    let mut change = json!({"columnBreaks": next});
    if !next.is_empty() {
        if columns > 1 {
            change["columns"] = json!(1);
        }
        if let Some(fit) = adding_none(fit) {
            change["fit"] = json!(fit.code());
        }
    }
    change
}

/// The fit that adds no column in place of `fit`, when it adds them.
fn adding_none(fit: LegendFit) -> Option<LegendFit> {
    match fit.kept() {
        LegendFit::AdjustColumns => Some(LegendFit::Manual),
        LegendFit::AdjustColumnsAndSize => Some(LegendFit::AdjustSize),
        _ => None,
    }
}

/// The `layout.update` that lays a legend in one row (`on`) or stops. One row sets the columns, so
/// the same call takes off what else sets them, which the command refuses beside it.
pub(super) fn one_row_change((columns, fit): (usize, LegendFit), broken: bool, on: bool) -> Value {
    let mut change = json!({"oneRow": on});
    if on {
        if columns > 1 {
            change["columns"] = json!(1);
        }
        if broken {
            change["columnBreaks"] = json!([]);
        }
        if let Some(fit) = adding_none(fit) {
            change["fit"] = json!(fit.code());
        }
    }
    change
}

/// Why a layer's check can't be ticked, if it can't: a layer left out or the first listed starts
/// no column of its own, and `breaks` already set can fill the columns a legend has. A ticked one
/// is never disabled: its break can always come off, which frees Columns and the fits.
pub(super) fn break_mark(listed: bool, first: bool, on: bool, breaks: usize, one_row: bool) -> Option<String> {
    if on {
        None
    } else if one_row {
        Some(tl!("Set by One row").into())
    } else if !listed {
        Some(tl!("Not listed in the legend").into())
    } else if first {
        Some(tl!("The first layer starts the first column").into())
    } else if breaks + 1 >= MAX_LEGEND_COLUMNS {
        Some(crate::i18n::fmt("A legend has at most {max} columns", &[("max", &MAX_LEGEND_COLUMNS.to_string())]))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|n| n.to_string()).collect()
    }

    fn change(breaks: &[&str], set: (usize, LegendFit), name: &str, on: bool) -> Value {
        break_change(&names(&["A", "B", "C"]), &names(breaks), |n| n != "Gone", set, name, on)
    }

    const PLAIN: (usize, LegendFit) = (1, LegendFit::Manual);

    #[test]
    fn a_check_says_why_it_cant_be_ticked() {
        let most = MAX_LEGEND_COLUMNS - 1;
        assert_eq!(break_mark(true, false, false, most - 1, false), None);
        let full = format!("A legend has at most {MAX_LEGEND_COLUMNS} columns");
        assert_eq!(break_mark(true, false, false, most, false), Some(full));
        assert_eq!(break_mark(false, false, false, 0, false).as_deref(), Some("Not listed in the legend"));
        assert_eq!(break_mark(true, true, false, 0, false).as_deref(), Some("The first layer starts the first column"));
        assert_eq!(break_mark(false, true, true, most, false), None, "a ticked one always comes off");
    }

    #[test]
    fn one_row_takes_off_what_else_sets_the_columns() {
        use LegendFit::{AdjustColumnsAndSize, Manual};
        assert_eq!(one_row_change(PLAIN, false, true), json!({"oneRow": true}));
        assert_eq!(
            one_row_change((3, AdjustColumnsAndSize), true, true),
            json!({"oneRow": true, "columns": 1, "columnBreaks": [], "fit": "adjustSize"})
        );
        assert_eq!(one_row_change((1, Manual), false, false), json!({"oneRow": false}));
        assert_eq!(break_mark(true, false, false, 0, true).as_deref(), Some("Set by One row"));
    }

    #[test]
    fn breaks_go_in_the_order_drawn() {
        assert_eq!(change(&[], PLAIN, "B", true), json!({"columnBreaks": ["B"]}));
        assert_eq!(change(&["C"], PLAIN, "B", true), json!({"columnBreaks": ["B", "C"]}));
        assert_eq!(change(&["B", "C"], PLAIN, "B", false), json!({"columnBreaks": ["C"]}));
    }

    #[test]
    fn the_layers_are_matched_by_name_in_any_case() {
        assert_eq!(change(&["b"], PLAIN, "C", true), json!({"columnBreaks": ["B", "C"]}));
    }

    #[test]
    fn a_break_not_listed_is_kept_only_while_the_map_has_it() {
        assert_eq!(change(&["Hidden", "Gone"], PLAIN, "B", true), json!({"columnBreaks": ["B", "Hidden"]}));
    }

    #[test]
    fn a_break_takes_columns_and_the_fit_with_it() {
        use LegendFit::{AdjustColumns, AdjustColumnsAndSize, AdjustSize};
        assert_eq!(change(&[], (3, LegendFit::Manual), "B", true), json!({"columnBreaks": ["B"], "columns": 1}));
        assert_eq!(change(&[], (1, AdjustColumns), "B", true), json!({"columnBreaks": ["B"], "fit": "manual"}));
        assert_eq!(change(&[], (2, AdjustColumnsAndSize), "B", true), json!({"columnBreaks": ["B"], "columns": 1, "fit": "adjustSize"}));
        assert_eq!(change(&[], (1, AdjustSize), "B", true), json!({"columnBreaks": ["B"]}));
    }

    #[test]
    fn taking_the_last_break_off_changes_nothing_else() {
        // A file edited by hand can hold both.
        assert_eq!(change(&["B"], (3, LegendFit::AdjustColumns), "B", false), json!({"columnBreaks": []}));
    }
}
