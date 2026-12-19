//! "Did you mean": the real ids closest in meaning to one that doesn't exist, for the errors that
//! refuse an unknown command, tool or expression function. A model or a script that guessed a
//! name gets the likely ones in the same reply instead of searching for them.
//!
//! How a suggestion is chosen: each id is split into its namespace (before the first dot) and the
//! words of the rest, at dots, underscores and camelCase humps. The first of those words is the
//! verb when it is one. Words go through a short table of synonym classes ([`CLASSES`]), so
//! `delete` meets `remove` and `properties` meets `info`. A matching verb counts most, then the
//! other words, wherever the candidate has them (its id or its label), then a shared namespace.
//! Spelling only catches a typo of the whole id (`layer.zomTo`, `layer.remvoe`) and breaks ties.
//! A near spelling whose first word is another known verb (`layout.close` for `layout.clone`) is
//! another command, not a typo; a first word that is no known verb (`zom`) may be a misspelt one,
//! so it can still be a typo.
//! A candidate is suggested only when its id shares a word other than the given namespace (a
//! word only its label has adds to the score but isn't enough), or is such
//! a typo, or shares the verb and names nothing the given id doesn't, with either the namespace
//! (`layer.delete` → `layer.remove`) or a label that holds every given word (`tool.run` →
//! `gp.run`, "Run Tool"). One that shares only the namespace (`layer.*`) never is, and when
//! several share only the verb, none is. One wrong suggestion is worse than none.
//!
//! Suggestions are text only: nothing here picks an id to run in place of the one asked for.

/// The most ids a suggestion names.
pub const MAX: usize = 3;

/// How much of a given name and of a candidate's id is read: enough for any real id, and it
/// keeps the comparison cheap however long the given name is. A label is read further
/// ([`LABEL_CLIP`]).
const CLIP: usize = 64;

/// How much of a candidate's label is read.
const LABEL_CLIP: usize = 256;

/// Synonym classes: each word on the right reads as the class's name on the left. Kept to words
/// the command registry, the tool suite and the expression catalog use, and to the words agents
/// have been seen to guess for them (`delete` for `remove`, `properties` for `info`). A class
/// named in [`VERBS`] is a verb; the others are nouns.
const CLASSES: &[(&str, &[&str])] = &[
    ("remove", &["remove", "delete", "drop", "erase", "discard", "destroy", "del", "rm"]),
    ("add", &["add", "create", "new", "insert", "make"]),
    ("set", &["set", "update", "change", "modify", "edit", "put"]),
    ("info", &["info", "properties", "property", "describe", "details", "detail", "inspect", "metadata", "props"]),
    ("run", &["run", "execute", "exec", "start", "launch", "invoke"]),
    ("zoom", &["zoom", "fit", "goto"]),
    ("export", &["export", "write"]),
    ("list", &["list", "get", "fetch", "ls", "enumerate"]),
    ("open", &["open", "load", "read"]),
    ("copy", &["copy", "duplicate", "clone"]),
    ("style", &["style", "symbology", "symbolize", "renderer", "symbol"]),
    ("transparency", &["transparency", "opacity"]),
    ("visibility", &["visibility", "visible"]),
    ("enable", &["enable", "show"]),
    ("string", &["string", "text", "format", "str"]),
];

/// Words that stand for a verb and a noun together: `layer.hide` sets the layer's visibility.
const PAIRS: &[(&str, &str, &str)] =
    &[("hide", "set", "visibility"), ("show", "set", "visibility"), ("toggle", "set", "visibility"), ("unhide", "set", "visibility")];

/// The verbs: a first word of an id's method part that is one of these (after [`CLASSES`]) is its
/// verb. A method part that starts with anything else (`layer.visibility`, `map.basemap`) sets
/// that thing, so it counts as a weaker `set`.
const VERBS: &[&str] = &[
    "remove",
    "add",
    "set",
    "info",
    "run",
    "zoom",
    "export",
    "list",
    "open",
    "copy",
    "save",
    "import",
    "move",
    "rename",
    "search",
    "clear",
    "activate",
    "paste",
    "install",
    "enable",
    "disable",
    "convert",
    "cancel",
    "close",
    "select",
    "apply",
    "reset",
    "refresh",
    "reload",
    "merge",
    "split",
    "download",
    "upload",
    "publish",
    "connect",
    "disconnect",
    "find",
    "calculate",
    "go",
];

/// Words too common to say anything.
const STOP: &[&str] = &["to", "by", "of", "the", "a", "an", "from", "in", "on", "at", "for", "as", "with", "and", "or", "all"];

/// The ids among `candidates` (each an id and a label, or other words that describe it) closest
/// in meaning to `given`, best first, at most `n`, and none below the floor the module describes
/// or far behind the best. Ties keep the candidates' order, so the result is the same on every run.
pub fn closest<'a>(given: &str, candidates: impl IntoIterator<Item = (&'a str, &'a str)>, n: usize) -> Vec<&'a str> {
    if given.trim().is_empty() {
        return Vec::new();
    }
    let given = Name::read(given);
    let mut scored: Vec<(i64, bool, usize, &str)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(at, (id, label))| {
            let (score, guess) = score(&given, &Name::read(id), &label_words(label))?;
            Some((score, guess, at, id))
        })
        .collect();
    // A match on the verb alone is one guess among several when another matches the same way
    // (`layer.create`: `layer.addLayerFile`, `pg.addLayer`, `gpkg.addLayer`), so none is named.
    if scored.iter().filter(|s| s.1).count() > 1 {
        scored.retain(|s| !s.1);
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.2.cmp(&b.2)));
    let top = scored.first().map_or(0, |s| s.0);
    // Within half of the best, whatever its sign: a candidate whose id has many words the given
    // name lacks can score below zero and still be the best.
    let floor = top.saturating_sub(top.saturating_abs() / 2);
    scored.into_iter().take(n).filter(|s| s.0 >= floor).map(|(_, _, _, id)| id).collect()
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

/// The ending for an unknown `kind` (`command`): [`did_you_mean`] the ids, or when there are none,
/// that nothing has a close name and to search by what it does with `search`. Unknown tools keep
/// [`did_you_mean`]: several of their errors go on with a next step of their own.
pub fn did_you_mean_or_search(ids: &[&str], first_extra: &str, kind: &str, search: &str) -> String {
    if ids.is_empty() {
        return format!("; no {kind} has a close name. Search the {kind}s by what they do ({search}).");
    }
    did_you_mean(ids, first_extra)
}

/// An id read for comparing: its namespace words, its verb, the rest of its words (all after
/// [`CLASSES`], without [`STOP`] words) and the whole of it in lower case.
struct Name {
    space: Vec<String>,
    verb: Option<String>,
    nouns: Vec<String>,
    low: String,
}

impl Name {
    fn read(id: &str) -> Name {
        let id: String = id.chars().take(CLIP).collect();
        let (space, method) = id.split_once('.').unwrap_or(("", &id));
        let mut verb = None;
        let mut nouns = Vec::new();
        let words = split(method, CLIP);
        // `layer.hide` sets the visibility, but `layer.showLabels` shows something else, so a
        // [`PAIRS`] word stands for two only when it is the whole method part.
        let alone = words.len() == 1;
        for (at, word) in words.iter().enumerate() {
            let (first, second) = if alone { canon(word) } else { (class_of(word), None) };
            if at == 0 && VERBS.contains(&first.as_str()) {
                verb = Some(first);
            } else {
                nouns.push(first);
            }
            nouns.extend(second);
        }
        let space = split(space, CLIP).iter().flat_map(|w| canon_all(w)).collect();
        Name { space: meaningful(space), verb, nouns: meaningful(nouns), low: id.to_lowercase() }
    }

    /// Every word of the id, its verb among them.
    fn words(&self) -> impl Iterator<Item = &String> {
        self.space.iter().chain(&self.nouns).chain(&self.verb)
    }
}

/// A label's words, after [`CLASSES`].
fn label_words(label: &str) -> Vec<String> {
    meaningful(split(label, LABEL_CLIP).iter().flat_map(|w| canon_all(w)).collect())
}

/// Leaves out [`STOP`] words and repeats.
fn meaningful(mut words: Vec<String>) -> Vec<String> {
    words.retain(|w| !STOP.contains(&w.as_str()));
    words.sort();
    words.dedup();
    words
}

/// A word's class ([`CLASSES`]) and, for a word that stands for two ([`PAIRS`]), its second. A
/// plural is read as its singular (`layers` as `layer`).
fn canon(word: &str) -> (String, Option<String>) {
    if let Some((_, verb, noun)) = PAIRS.iter().find(|(w, _, _)| *w == word) {
        return ((*verb).to_string(), Some((*noun).to_string()));
    }
    (class_of(word), None)
}

/// A word's class ([`CLASSES`]), without [`PAIRS`]. A plural is read as its singular.
fn class_of(word: &str) -> String {
    let class = |w: &str| CLASSES.iter().find(|(_, words)| words.contains(&w)).map(|(class, _)| (*class).to_string());
    if let Some(c) = class(word) {
        return c;
    }
    match word.strip_suffix('s').filter(|s| s.chars().count() >= 4 && !s.ends_with('s')) {
        Some(singular) => class(singular).unwrap_or_else(|| singular.to_string()),
        None => word.to_string(),
    }
}

/// [`canon`]'s words as a list.
fn canon_all(word: &str) -> Vec<String> {
    let (first, second) = canon(word);
    std::iter::once(first).chain(second).collect()
}

/// A candidate's score against the given name, or `None` below the floor: it must share a word
/// other than the given namespace, or be a typo of the whole id, or share the verb, name nothing
/// the given id doesn't, and share the namespace or have a label that holds all the given words. With the score, whether it matched on
/// the verb alone (no shared word, no typo), which [`closest`] names only when no other did.
fn score(given: &Name, cand: &Name, label: &[String]) -> Option<(i64, bool)> {
    let in_label = |w: &String| label.iter().any(|l| near(w, l));
    let mut score = 0i64;
    let mut verb = false;
    if let Some(v) = &given.verb {
        if cand.verb.as_ref() == Some(v) {
            score += 100;
            verb = true;
        } else if cand.verb.is_none() && v == "set" {
            // `map.setBasemap` meets `map.basemap`, which sets the basemap.
            score += 50;
        } else if cand.words().any(|w| w == v) || in_label(v) {
            score += 20;
        }
    }
    // Each word pairs with at most one word of the candidate's id, as many pairs as can be made.
    // A namespace word pairs only with the same word or a typo of it, not a longer word it starts
    // (`projection` isn't `project.*`).
    let cand_words: Vec<(&String, bool)> =
        cand.space.iter().map(|w| (w, true)).chain(cand.nouns.iter().chain(&cand.verb).map(|w| (w, false))).collect();
    // A noun that only restates the given namespace (`layer.listLayers`, or misspelt,
    // `layer.listLyaers`) counts as the namespace below, never as a shared word.
    let nouns: Vec<String> = given.nouns.iter().filter(|w| !given.space.iter().any(|s| same(s, w))).cloned().collect();
    let paired = pair(&nouns, &cand_words);
    let mut noun = false;
    for (word, paired) in nouns.iter().zip(&paired) {
        if *paired {
            score += 60;
            noun = true;
        } else if in_label(word) {
            // Counts toward the score, never toward the floor: a label's words are broad
            // ("Set Basemap Style" for `tool.styleLayer`).
            score += 25;
        }
    }
    // The namespace counts toward the score, never toward the floor by itself.
    let mut space = false;
    for word in &given.space {
        if cand.space.iter().chain(&cand.nouns).any(|w| near(word, w)) {
            score += 15;
            space = true;
        } else if in_label(word) {
            score += 5;
        }
    }
    if !given.space.is_empty() && !space {
        score -= 15;
    }
    // Words of the candidate's id that the given name doesn't have: a short id that holds the
    // given words beats a long one that also holds them.
    let given_words: Vec<&String> = given.words().collect();
    let lacks = |w: &&String| !given_words.iter().any(|g| near(g, w));
    let extra = cand.space.iter().chain(&cand.nouns).filter(lacks).count();
    score -= 15 * extra as i64;
    // A method that names something the given id doesn't (`project.exportLog` for
    // `project.export`, `map.removeTiles`, "Remove Tile Layer", for `layer.delete`) is one guess
    // among several when the verb is all they share.
    let names_more = cand.nouns.iter().any(|w| lacks(&w));
    let covered = !given_words.is_empty() && given_words.iter().all(|w| in_label(w));
    let distance = edit_distance(&given.low, &cand.low);
    let longer = given.low.chars().count().max(cand.low.chars().count());
    // One edit in a short id can be another name (`sin` for `sim`), so it takes four letters. A
    // near spelling whose verb means something else (`layout.close` for `layout.clone`) is
    // another command, not a typo. Past one edit, an edit in eight letters: one in four took
    // `layer.expand` for `layer.export` and `layer.fillLayers` for `layer.listLayers`, three
    // edits each. Swapped letters (`layer.remvoe`) are one edit, so they still count.
    let other_verb = matches!((&given.verb, &cand.verb), (Some(a), Some(b)) if a != b);
    let typo = !other_verb && ((distance <= 1 && longer >= 4) || distance * 8 <= longer);
    if typo {
        score += 150;
    }
    if !(typo || noun || (verb && !names_more && (space || covered))) {
        return None;
    }
    Some((score * 100 - distance as i64, !(typo || noun)))
}

/// Which of `given` pair with a word of `cand`, the same word or one a typo away, as many pairs
/// as can be made: a word that could pair with either of two leaves the one a later word needs.
fn pair(given: &[String], cand: &[(&String, bool)]) -> Vec<bool> {
    let fits = |g: &String, (w, strict): &(&String, bool)| if *strict { same(g, w) } else { near(g, w) };
    let edges: Vec<Vec<usize>> =
        given.iter().map(|g| cand.iter().enumerate().filter(|(_, w)| fits(g, w)).map(|(i, _)| i).collect()).collect();
    let mut owner: Vec<Option<usize>> = vec![None; cand.len()];
    let mut paired = vec![false; given.len()];
    for (g, p) in paired.iter_mut().enumerate() {
        let mut seen = vec![false; cand.len()];
        *p = augment(g, &edges, &mut owner, &mut seen);
    }
    paired
}

/// Pairs given word `g` with a free candidate word, or frees one by moving its word to another
/// (an augmenting path). Each call marks a candidate word as seen before going deeper, so the
/// depth is at most the number of candidate words.
fn augment(g: usize, edges: &[Vec<usize>], owner: &mut [Option<usize>], seen: &mut [bool]) -> bool {
    for &i in edges.get(g).map_or(&[][..], Vec::as_slice) {
        if seen.get(i).copied().unwrap_or(true) {
            continue;
        }
        if let Some(s) = seen.get_mut(i) {
            *s = true;
        }
        let current = owner.get(i).copied().flatten();
        if current.is_none_or(|other| augment(other, edges, owner, seen)) {
            if let Some(o) = owner.get_mut(i) {
                *o = Some(g);
            }
            return true;
        }
    }
    false
}

/// Whether two words are the same or one edit apart (both four letters or more), not one the
/// start of the other as in [`near`].
fn same(a: &str, b: &str) -> bool {
    a == b || (a.chars().count().min(b.chars().count()) >= 4 && edit_distance(a, b) <= 1)
}

/// Whether two words are the same or differ by a typo: one edit apart, or one the start of the
/// other (both four letters or more), as `zoom`/`zoomm` and `prop`/`properties`.
fn near(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (la, lb) = (a.chars().count(), b.chars().count());
    la.min(lb) >= 4 && (edit_distance(a, b) <= 1 || a.starts_with(b) || b.starts_with(a))
}

/// A name's lowercase words, from its first `limit` characters: its parts split at anything not
/// a letter or digit and before an upper-case letter that follows a lower-case one
/// (`zoomToLayer` → zoom, to, layer).
fn split(text: &str, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in text.chars().take(limit) {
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
    out
}

/// The edit distance between two short strings, by characters, with two neighbouring letters
/// swapped counting as one edit (the optimal string alignment distance).
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().take(CLIP).collect();
    let b: Vec<char> = b.chars().take(CLIP).collect();
    let mut before: Vec<usize> = Vec::new();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut next = Vec::with_capacity(b.len() + 1);
        next.push(i);
        for j in 1..=b.len() {
            let same = a.get(i - 1) == b.get(j - 1);
            let replace = row.get(j - 1).map_or(usize::MAX, |d| d + usize::from(!same));
            let remove = row.get(j).map_or(usize::MAX, |d| d + 1);
            let insert = next.get(j - 1).map_or(usize::MAX, |d| d + 1);
            let mut best = replace.min(remove).min(insert);
            let swapped = i > 1 && j > 1 && a.get(i - 1) == b.get(j - 2) && a.get(i - 2) == b.get(j - 1);
            if swapped && let Some(d) = before.get(j - 2) {
                best = best.min(d + 1);
            }
            next.push(best);
        }
        before = std::mem::replace(&mut row, next);
    }
    row.last().copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Words keep their order now, since the first word of the method part is its verb.
    #[test]
    fn words_split_at_humps_and_punctuation() {
        assert_eq!(split("map.zoomToLayer", CLIP), ["map", "zoom", "to", "layer"]);
        assert_eq!(split("format_number", CLIP), ["format", "number"]);
        assert_eq!(split("Zoom to Layer", CLIP), ["zoom", "to", "layer"]);
    }

    #[test]
    fn ids_read_as_namespace_verb_and_nouns() {
        let n = Name::read("layer.deleteAllLayers");
        assert_eq!((n.space, n.verb, n.nouns), (vec!["layer".to_string()], Some("remove".to_string()), vec!["layer".to_string()]));
        let hide = Name::read("layer.hide");
        assert_eq!((hide.verb, hide.nouns), (Some("set".to_string()), vec!["visibility".to_string()]));
        let noun_first = Name::read("map.basemap");
        assert_eq!((noun_first.verb, noun_first.nouns), (None, vec!["basemap".to_string()]));
    }

    #[test]
    fn edit_distance_counts_edits() {
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("same", "same"), 0);
        assert_eq!(edit_distance("remvoe", "remove"), 1, "two letters swapped are one edit");
    }

    /// `show` sets the visibility only as the whole method part, and `frame` is a noun (layouts
    /// add frames), not a way to zoom.
    #[test]
    fn pair_words_stand_alone_and_a_frame_is_a_thing() {
        let candidates = [("layer.visibility", "Visibility"), ("layout.addFrame", "Add Frame"), ("map.zoomTo", "Zoom To")];
        assert_eq!(closest("layer.show", candidates, 3), ["layer.visibility"]);
        assert!(closest("layer.showLabels", candidates, 3).is_empty());
        assert_eq!(closest("layout.insertFrame", candidates, 3), ["layout.addFrame"]);
        assert_eq!(closest("map.insertFrame", candidates, 3), ["layout.addFrame"], "adding a frame isn't zooming");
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
    fn meaning_beats_spelling_and_the_namespace_alone_finds_nothing() {
        let candidates = [("layer.remove", "Remove Layer"), ("layer.select", "Select Layer")];
        assert_eq!(closest("layer.delete", candidates, 3), ["layer.remove"], "never layer.select, a near spelling");
        assert!(closest("layer.properties", candidates, 3).is_empty(), "sharing only the namespace isn't enough");
        let one_guess_of_several = [("project.exportLog", "Export Log")];
        assert!(closest("project.export", one_guess_of_several, 3).is_empty(), "the verb and namespace, but another thing");
    }

    /// A noun that restates the namespace isn't a shared word: listing isn't copying.
    #[test]
    fn a_noun_restating_the_namespace_is_not_a_shared_word() {
        assert!(closest("layer.listLayers", [("layer.copy", "Copy Layers")], 3).is_empty());
        assert!(closest("layer.listLyaers", [("layer.copy", "Copy Layers")], 3).is_empty(), "misspelt, it still restates it");
        assert_eq!(
            closest("project.projection", [("map.projection", "Projection")], 3),
            ["map.projection"],
            "a longer word isn't the namespace"
        );
        assert!(closest("tool.styleLayer", [("map.setTheme", "Set Basemap Style")], 3).is_empty(), "a word only the label has");
    }

    /// The meaning of the verb comes before spelling: `clone` is `copy`, and `close` one letter
    /// away is another command.
    #[test]
    fn a_matching_verb_beats_a_near_spelling() {
        let candidates = [("layout.close", "Close Layout"), ("layout.duplicate", "Duplicate Layout")];
        assert_eq!(closest("layout.clone", candidates, 3), ["layout.duplicate"]);
    }

    /// One edit in an id of three letters can be another name; from four it reads as a typo.
    #[test]
    fn a_short_id_one_edit_away_is_not_a_typo() {
        assert!(closest("sim", [("sin", "")], 3).is_empty());
        assert_eq!(closest("ceil", [("cell", "")], 3), ["cell"]);
    }

    /// One candidate that shares only the verb (and the namespace) is named; two are each a
    /// guess, so neither is.
    #[test]
    fn several_matches_on_the_verb_alone_name_none() {
        assert_eq!(closest("layer.create", [("pg.addLayer", "Add PostGIS Layer")], 3), ["pg.addLayer"]);
        let two = [("pg.addLayer", "Add PostGIS Layer"), ("gpkg.addLayer", "Add GeoPackage Layer")];
        assert!(closest("layer.create", two, 3).is_empty());
        let tiles = [("layer.remove", "Remove"), ("map.removeTiles", "Remove Tile Layer")];
        assert_eq!(closest("layer.delete", tiles, 3), ["layer.remove"], "the label's other word counts too");
    }

    /// The best can score below zero (its id has many words the given name lacks) and is still
    /// named; one far behind it is not.
    #[test]
    fn a_best_score_below_zero_is_still_named() {
        let candidates = [("qq.fooBarBazQux", ""), ("qq.fooBarBazQuxQuux", "")];
        assert_eq!(closest("zz.foo", candidates, 3), ["qq.fooBarBazQux"]);
    }

    /// Words of four letters or more pair by a typo or a prefix; shorter ones (`lay`/`lays`) only
    /// when they are the same, and a namespace match alone suggests nothing, so the competing
    /// pairs are built from longer words. `layer` could take `layers` or `layed`, and `layerz`
    /// needs `layers`: the maximum pairing gives the second candidate both words, where pairing
    /// `layer` first would leave it one and tie it with the first.
    #[test]
    fn competing_word_matches_find_the_maximum_pairing() {
        let given = ["layer".to_string(), "layerz".to_string()];
        let (layers, layed) = ("layers".to_string(), "layed".to_string());
        assert_eq!(pair(&given, &[(&layers, false), (&layed, false)]), [true, true]);
        let candidates = [("qq.layers", ""), ("qq.layersLayed", "")];
        assert_eq!(closest("zz.layerLayerz", candidates, 2).first(), Some(&"qq.layersLayed"));
        let exact_tie = [("qq.layers", ""), ("qq.layer", "")];
        assert_eq!(closest("zz.layer", exact_tie, 2).first(), Some(&"qq.layer"), "the closer spelling breaks the tie");
    }

    #[test]
    fn the_reply_names_the_ids() {
        assert_eq!(did_you_mean(&[], "{a}"), "");
        assert_eq!(did_you_mean(&["a"], ""), "; did you mean a?");
        assert_eq!(did_you_mean(&["a", "b", "c"], "{x?}"), "; did you mean a {x?}, b or c?");
        assert_eq!(
            did_you_mean_or_search(&[], "", "tool", "search_tools"),
            "; no tool has a close name. Search the tools by what they do (search_tools)."
        );
    }
}
