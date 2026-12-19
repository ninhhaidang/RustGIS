//! "Did you mean": the real ids closest to one that doesn't exist, for the errors that refuse an
//! unknown command, tool or expression function. A model or a script that guessed a name gets the
//! likely ones in the same reply instead of searching for them.
//!
//! Suggestions are text only: nothing here picks an id to run in place of the one asked for.

/// The most ids a suggestion names.
pub const MAX: usize = 3;

/// How much of a given name, and of a candidate's id and label, is compared: enough for any real
/// id, and it keeps the comparison cheap however long the given name is.
const CLIP: usize = 64;

/// The ids among `candidates` (each an id and a label, or other words that describe it) closest
/// to `given`, best first, at most `n`, and none whose id shares no word with it and isn't a typo
/// of it. Closeness is mostly
/// the share of words the two ids have in common, their parts split at dots, underscores and
/// camelCase humps, so `map.zoomToLayer` finds `layer.zoomTo` (all of whose words it has) ahead of
/// `map.zoomToTiles`. A word of the given name found only in the label adds a little; a plain typo
/// of the whole id (`layer.zomTo`, `select.byAttribute`) adds more, and the edit distance breaks
/// the rest. Ties keep the candidates' order, so the result is the same on every run.
pub fn closest<'a>(given: &str, candidates: impl IntoIterator<Item = (&'a str, &'a str)>, n: usize) -> Vec<&'a str> {
    let given_low: String = given.chars().take(CLIP).flat_map(char::to_lowercase).collect();
    if given_low.is_empty() {
        return Vec::new();
    }
    let given_words = words(given);
    let mut scored: Vec<(i64, usize, &str)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(at, (id, label))| {
            let id_low: String = id.chars().take(CLIP).flat_map(char::to_lowercase).collect();
            let score = score(&given_low, &given_words, &id_low, &words(id), &words(label))?;
            Some((score, at, id))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(n).map(|(_, _, id)| id).collect()
}

/// The ids written as a reply's ending: `a {keys}, b or c` (the first with `first_extra` after
/// it, when there is one), or nothing when there are none.
pub fn did_you_mean(ids: &[&str], first_extra: &str) -> String {
    let mut parts: Vec<String> = ids.iter().map(|id| (*id).to_string()).collect();
    if let Some(first) = parts.first_mut()
        && !first_extra.is_empty()
    {
        first.push(' ');
        first.push_str(first_extra);
    }
    match parts.split_last() {
        None => String::new(),
        Some((last, [])) => format!("; did you mean {last}?"),
        Some((last, rest)) => format!("; did you mean {} or {last}?", rest.join(", ")),
    }
}

/// A candidate's score against the given name, or `None` when its id shares no word with it and
/// isn't a typo of it either: a word found only in a label (`number` in a description) is too
/// weak a reason to suggest it.
fn score(given_low: &str, given_words: &[String], id_low: &str, id_words: &[String], label_words: &[String]) -> Option<i64> {
    let matched_given = pair_words(given_words, id_words);
    let (mut matched, mut in_label) = (0i64, 0i64);
    for (g, is_matched) in given_words.iter().zip(matched_given) {
        if is_matched {
            matched += 1;
        } else if label_words.iter().any(|w| w == g || near(g, w)) {
            in_label += 1;
        }
    }
    let distance = edit_distance(given_low, id_low);
    let longer = given_low.chars().count().max(id_low.chars().count());
    let typo = distance * 4 <= longer;
    if matched == 0 && !typo {
        return None;
    }
    let words = (given_words.len() + id_words.len()).max(1) as i64;
    Some(2000 * matched / words + 50 * in_label + if typo { 300 } else { 0 } - distance as i64)
}

/// Pairs as many words of `given_words` as possible with distinct words of `id_words` (exact
/// matches first, then `near` typos), returning which given words were matched.
fn pair_words(given_words: &[String], id_words: &[String]) -> Vec<bool> {
    let mut matched_given = vec![false; given_words.len()];
    let mut owner_of_id: Vec<Option<usize>> = vec![None; id_words.len()];
    for (gi, g) in given_words.iter().enumerate() {
        if let Some(wi) = id_words.iter().position(|w| w == g)
            && let Some(slot) = owner_of_id.get_mut(wi)
            && slot.is_none()
        {
            *slot = Some(gi);
            if let Some(m) = matched_given.get_mut(gi) {
                *m = true;
            }
        }
    }
    let mut queue = std::collections::VecDeque::new();
    for start in 0..given_words.len() {
        if matched_given.get(start).copied().unwrap_or(true) {
            continue;
        }
        queue.clear();
        queue.push_back(start);
        let mut via: Vec<Option<(usize, Option<usize>)>> = vec![None; id_words.len()];
        let mut prev_id_of_given: Vec<Option<usize>> = vec![None; given_words.len()];
        let mut free_id: Option<usize> = None;
        while let Some(gi) = queue.pop_front() {
            let Some(g) = given_words.get(gi) else {
                continue;
            };
            let prev_wi = prev_id_of_given.get(gi).copied().flatten();
            for (wi, w) in id_words.iter().enumerate() {
                if via.get(wi).and_then(|v| *v).is_some() || !(w == g || near(g, w)) {
                    continue;
                }
                if let Some(slot) = via.get_mut(wi) {
                    *slot = Some((gi, prev_wi));
                }
                match owner_of_id.get(wi).copied().flatten() {
                    None => {
                        free_id = Some(wi);
                        break;
                    }
                    Some(next_gi) => {
                        if let Some(slot) = prev_id_of_given.get_mut(next_gi) {
                            *slot = Some(wi);
                        }
                        queue.push_back(next_gi);
                    }
                }
            }
            if free_id.is_some() {
                break;
            }
        }
        let mut cur_wi = free_id;
        while let Some(wi) = cur_wi {
            let Some((gi, prev_wi)) = via.get(wi).copied().flatten() else {
                break;
            };
            if let Some(slot) = owner_of_id.get_mut(wi) {
                *slot = Some(gi);
            }
            cur_wi = prev_wi;
        }
        if free_id.is_some()
            && let Some(m) = matched_given.get_mut(start)
        {
            *m = true;
        }
    }
    matched_given
}

/// Whether two words differ by a typo: one edit apart (both four letters or more), or one the
/// start of the other (three letters or more), as `zoom`/`zom` and `prop`/`properties`.
fn near(a: &str, b: &str) -> bool {
    let (la, lb) = (a.chars().count(), b.chars().count());
    (la.min(lb) >= 4 && edit_distance(a, b) <= 1) || (la.min(lb) >= 3 && (a.starts_with(b) || b.starts_with(a)))
}

/// The lowercase words of a name or label: its parts split at anything not a letter or digit and
/// before an upper-case letter that follows a lower-case one (`zoomToLayer` → zoom, to, layer).
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in text.chars().take(CLIP) {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        current.extend(c.to_lowercase());
    }
    if !current.is_empty() {
        out.push(current);
    }
    out.sort();
    out.dedup();
    out
}

/// The Levenshtein distance between two short strings, by characters.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().take(CLIP).collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().take(CLIP).enumerate() {
        let mut diagonal = row.first().copied().unwrap_or(0);
        if let Some(first) = row.first_mut() {
            *first = i + 1;
        }
        for (j, cb) in b.iter().enumerate() {
            let above = row.get(j + 1).copied().unwrap_or(usize::MAX);
            let left = row.get(j).copied().unwrap_or(usize::MAX);
            let next = (diagonal + usize::from(ca != *cb)).min(above.saturating_add(1)).min(left.saturating_add(1));
            diagonal = above;
            if let Some(cell) = row.get_mut(j + 1) {
                *cell = next;
            }
        }
    }
    row.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_split_at_humps_and_punctuation() {
        assert_eq!(words("map.zoomToLayer"), ["layer", "map", "to", "zoom"]);
        assert_eq!(words("format_number"), ["format", "number"]);
        assert_eq!(words("Zoom to Layer"), ["layer", "to", "zoom"]);
    }

    #[test]
    fn edit_distance_counts_edits() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("same", "same"), 0);
    }

    #[test]
    fn shared_words_and_typos_find_the_id() {
        let candidates = [("layer.zoomTo", "Zoom to Layer"), ("map.zoomIn", "Zoom In"), ("layer.remove", "Remove Layer")];
        assert_eq!(closest("map.zoomToLayer", candidates, 3).first(), Some(&"layer.zoomTo"));
        assert_eq!(closest("layer.zomTo", candidates, 1), ["layer.zoomTo"]);
        assert!(closest("qqqq.xxxx", candidates, 3).is_empty(), "nothing close is suggested");
        assert!(closest("view.into", candidates, 3).is_empty(), "a word only a label has isn't enough");
        assert!(closest(&"z".repeat(100_000), candidates, 3).is_empty(), "a long name is compared clipped");
        assert!(
            closest(&format!("{}.buffer", "z".repeat(CLIP)), [("buffer", "Buffer")], 3).is_empty(),
            "text past the 64-character clip does not influence word matching"
        );
        assert!(closest("", [("", "")], 3).is_empty(), "empty input suggests nothing");
    }

    #[test]
    fn competing_word_matches_find_the_maximum_pairing() {
        let candidates = [("lay", ""), ("lay.layers.zo", "")];
        assert_eq!(closest("layer.lays", candidates, 2).first(), Some(&"lay.layers.zo"));
        let exact_tie = [("lay", "Lay"), ("lay.layers", "Lay Layers")];
        assert_eq!(closest("lay.lays", exact_tie, 2).first(), Some(&"lay.layers"));
    }

    #[test]
    fn the_reply_names_the_ids() {
        assert_eq!(did_you_mean(&[], "{a}"), "");
        assert_eq!(did_you_mean(&["a"], ""), "; did you mean a?");
        assert_eq!(did_you_mean(&["a", "b", "c"], "{x?}"), "; did you mean a {x?}, b or c?");
    }
}
