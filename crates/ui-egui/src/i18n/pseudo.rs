//! A stand-in for a long language: English with each word about 40% longer. Layout tests draw the
//! interface in it, so a label that only fits in English fails them without a translation or a
//! font of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    /// The padded text of each string drawn. Leaked, so a label can keep borrowing it.
    static PADDED: RefCell<HashMap<String, &'static str>> = RefCell::default();
}

/// Whether this thread draws English padded.
pub(crate) fn on() -> bool {
    ON.get()
}

/// Turns padding on or off for this thread.
pub(crate) fn set(on: bool) {
    ON.set(on);
}

/// `s` padded: each word grows by 40% of its length. A line with a placeholder is left alone,
/// since what fills it isn't translated.
pub(crate) fn pad(s: &str) -> &'static str {
    PADDED.with_borrow_mut(|seen| {
        if let Some(done) = seen.get(s) {
            return *done;
        }
        // Each word grows, as in a language whose words run long: a label cut to its first word
        // grows too. Each word padded is kept as well, so a row wrapped mid-label is put back a
        // word at a time.
        let mut words: Vec<(String, String)> = Vec::new();
        let mut word = |w: &str| match w.chars().any(char::is_alphabetic) {
            true => {
                let padded = format!("{w}{}", "o".repeat((w.chars().count() * 2).div_ceil(5)));
                words.push((w.to_string(), padded.clone()));
                padded
            }
            false => w.to_string(),
        };
        let line = |l: &str| match l.trim().is_empty() || l.contains('{') {
            true => l.to_string(),
            false => l.split(' ').map(&mut word).collect::<Vec<_>>().join(" "),
        };
        let padded: &'static str = Box::leak(s.split('\n').map(line).collect::<Vec<_>>().join("\n").into_boxed_str());
        seen.insert(s.to_string(), padded);
        for (w, p) in words {
            seen.entry(w).or_insert_with(|| Box::leak(p.into_boxed_str()));
        }
        padded
    })
}

/// `padded` with each padded string in it put back as it was: a whole label, or one built around
/// padded words, such as `▶ Run`.
pub(crate) fn unpadded(padded: &str) -> String {
    // An accessible name joins a label's lines with a space.
    let mut text = padded.replace('\n', " ");
    PADDED.with_borrow(|seen| {
        let mut pairs: Vec<(String, String)> =
            seen.iter().filter(|(s, p)| s.as_str() != **p).map(|(s, p)| (p.replace('\n', " "), s.replace('\n', " "))).collect();
        // The longest first, so a padded phrase isn't undone a word at a time.
        pairs.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        // A whole label first; else the padded words in it, where they aren't part of a longer word
        // (so `Goo` isn't undone inside `Goodbye`).
        if let Some((_, s)) = pairs.iter().find(|(p, _)| *p == text) {
            text = s.clone();
            return;
        }
        for (p, s) in pairs {
            text = replace_words(&text, &p, &s);
        }
    });
    text
}

/// `text` with each `from` that isn't next to a letter or digit replaced by `to`.
fn replace_words(text: &str, from: &str, to: &str) -> String {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let (mut out, mut last) = (String::new(), 0);
    // The letters either side come from the whole text, so a match beside a kept one still sees them.
    for (at, _) in text.match_indices(from) {
        let (before, after) = (text[..at].chars().next_back(), text[at + from.len()..].chars().next());
        out.push_str(&text[last..at]);
        out.push_str(if word(before) || word(after) { from } else { to });
        last = at + from.len();
    }
    out + &text[last..]
}

#[cfg(test)]
mod tests {
    /// A padded word isn't undone inside a longer one.
    #[test]
    fn unpadding_keeps_to_whole_words() {
        let (long, short) = (super::pad("Goodbye"), super::pad("Go"));
        assert_eq!(super::unpadded(long), "Goodbye");
        assert_eq!(super::unpadded(&format!("{short} {long}")), "Go Goodbye");
        assert_eq!(super::replace_words("GooGoo", "Goo", "Go"), "GooGoo");
        // A row of a wrapped label holds some of its words: each is put back.
        let words = super::pad("Single Symbol");
        let first = words.split(' ').next().unwrap_or_default();
        assert_eq!(super::unpadded(first), "Single");
    }
}
