//! What a text field of iOS's own does to the text it holds, apart from UIKit (`ios/entry.rs`).

use rustgis_engine::platform::TextKind;

/// Whether `value` is typed in several lines: a `UITextField` loses a value's line breaks. A
/// secret's are kept apart from what its field shows ([`hidden`]).
pub(crate) fn several_lines(kind: TextKind, value: &str) -> bool {
    match kind {
        TextKind::Lines => true,
        TextKind::Plain | TextKind::Verbatim | TextKind::Number => value.contains(line_break),
        TextKind::Secret => false,
    }
}

/// What UIKit may take for the end of a line.
fn line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// What a hidden field is given to show in place of `value`: as long, so a place in it is the same
/// place in the value, with nothing in it the field would take out.
pub(crate) fn hidden(value: &str) -> String {
    value.chars().map(|c| if line_break(c) { ' ' } else { c }).collect()
}

/// Whether a field showing `shown` was changed since it was told to hold `value`. A secret's shows
/// its value in another form ([`hidden`]).
pub(crate) fn changed(secret: bool, value: &str, shown: &str) -> bool {
    if secret { hidden(value) != shown } else { value != shown }
}

/// `value` with the `length` UTF-16 units at `start` (an `NSRange`, of any size) replaced by
/// `with`, and the place after it. A range cutting a character in two takes it whole.
pub(crate) fn replaced(value: &str, start: usize, length: usize, with: &str) -> (String, usize) {
    let end = start.saturating_add(length);
    let (mut before, mut after, mut at) = (String::new(), String::new(), 0usize);
    for c in value.chars() {
        let next = at.saturating_add(c.len_utf16());
        // A change of no length between a character's two units goes before it.
        if next <= start {
            before.push(c);
        } else if at >= end || (length == 0 && next > start) {
            after.push(c);
        }
        at = next;
    }
    let caret = before.encode_utf16().count().saturating_add(with.encode_utf16().count());
    (format!("{before}{with}{after}"), caret)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_changed_at_its_range_and_the_caret_follows() {
        let change = |start, length, with| replaced("saved-key", start, length, with);
        assert_eq!(change(9, 0, "x"), ("saved-keyx".into(), 10));
        assert_eq!(change(2, 0, "XY"), ("saXYved-key".into(), 4));
        assert_eq!(change(0, 0, "p"), ("psaved-key".into(), 1));
        assert_eq!(change(8, 1, ""), ("saved-ke".into(), 8));
        assert_eq!(change(0, 9, "new"), ("new".into(), 3));
        // Past the end, or of any size: nothing is lost that the range doesn't hold.
        assert_eq!(change(50, 3, "x"), ("saved-keyx".into(), 10));
        assert_eq!(change(5, usize::MAX, "!"), ("saved!".into(), 6));
        assert_eq!(replaced("", usize::MAX, usize::MAX, "a"), ("a".into(), 1));
    }

    #[test]
    fn a_range_is_in_utf16_and_takes_a_character_whole() {
        // 😀 is two units: a place after it is 3.
        assert_eq!(replaced("a😀b", 3, 0, "x"), ("a😀xb".into(), 4));
        assert_eq!(replaced("a😀b", 1, 2, ""), ("ab".into(), 1));
        assert_eq!(replaced("a😀b", 1, 1, "x"), ("axb".into(), 2));
        assert_eq!(replaced("a😀b", 2, 1, "x"), ("axb".into(), 2));
        assert_eq!(replaced("a😀b", 2, 0, "x"), ("ax😀b".into(), 2));
    }

    #[test]
    fn a_hidden_value_is_as_long_and_has_no_line_breaks() {
        for value in ["", "key", "a\nb\r\nc", "a\u{2028}b\u{85}", "😀\n"] {
            let shown = hidden(value);
            assert_eq!(shown.encode_utf16().count(), value.encode_utf16().count(), "{value:?}");
            assert!(!shown.contains(line_break), "{value:?}");
        }
        // A key with a line break in it, changed by a character, keeps the line break.
        assert_eq!(replaced("a\nb", 3, 0, "c").0, "a\nbc");
    }

    #[test]
    fn a_field_is_changed_when_it_shows_another_value() {
        assert!(!changed(false, "a", "a") && changed(false, "a", "b"));
        // A secret's stand-in is the value told before, and what it isn't is a change.
        assert!(!changed(true, "a\nb", "a b") && changed(true, "a\nb", "a bc") && changed(true, "key", ""));
        // The same text in a field that isn't a secret is another value.
        assert!(changed(false, "a\nb", "a b"));
    }

    #[test]
    fn a_single_line_with_line_breaks_is_typed_in_several() {
        assert!(several_lines(TextKind::Lines, ""));
        for kind in [TextKind::Plain, TextKind::Verbatim, TextKind::Number] {
            assert!(!several_lines(kind, "1 2"));
            assert!(several_lines(kind, "1\n2") && several_lines(kind, "1\r2"));
        }
        assert!(!several_lines(TextKind::Secret, "a\nb"), "a secret is never shown in several lines");
    }
}
