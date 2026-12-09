//! Finding a coordinate system by name or code in terrio-crs's catalog, for the coordinate system
//! pickers: `lv95`, `switzerland`, `2056`, `EPSG:2056` and `epsg lv95` all find EPSG:2056.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// What a coordinate system found by [`search`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// In degrees of longitude and latitude (EPSG:4326).
    Geographic,
    /// On a map projection, in metres or feet (EPSG:2056).
    Projected,
}

/// A coordinate system of the catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Its code as RustGIS reads it: `EPSG:2056`, `ESRI:102033`.
    pub code: String,
    /// Its name: `CH1903+ / LV95`.
    pub name: String,
    pub kind: Kind,
    /// The name of its area of use: `Liechtenstein; Switzerland.`
    pub area: Option<String>,
    /// Its projection's method, for a projected system: `Transverse Mercator`.
    pub method: Option<String>,
    /// The bounding box of its area of use, in degrees: west, south, east and north (west is
    /// greater than east for an area across the antimeridian, and then it may span almost the
    /// whole world: `World centred on the Americas` runs from 90.01° east to 89.99°). A box, not
    /// the area's outline.
    pub bounds: Option<[f64; 4]>,
}

/// One catalog entry, with what a search compares in lower case.
struct Entry {
    found: Found,
    authority: &'static str,
    number: u32,
    /// The code's digits.
    digits: String,
    /// `epsg:2056`.
    key: String,
    /// The name in lower case.
    search: String,
    /// Its letters and digits alone: `wgs84utmzone32n`, for words typed without the spaces.
    compact: String,
    /// The name's words in lower case: `ch1903`, `lv95` for `CH1903+ / LV95`.
    tokens: Vec<String>,
    /// Those words with a space between and around each: ` ch1903 lv95 `.
    phrase: String,
    /// The area of use's name in lower case.
    area: String,
    /// The places the area of use names first, in lower case: `liechtenstein`, `switzerland` for
    /// `Liechtenstein; Switzerland.`, `usa` for `USA - Indiana - Dearborn, Ohio and Switzerland
    /// counties`.
    places: Vec<String>,
    /// The projection's method in lower case.
    method: String,
}

/// The current EPSG systems in degrees or projected, and the projected ESRI ones (the ESRI codes
/// RustGIS reads), read from the catalog once a run.
fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let mut out = Vec::new();
        for (authority, kinds) in [
            ("EPSG", vec![terrio_crs::CrsKind::Geographic2D, terrio_crs::CrsKind::Projected]),
            ("ESRI", vec![terrio_crs::CrsKind::Projected]),
        ] {
            let query = terrio_crs::CrsQuery { authorities: vec![authority.into()], kinds, ..Default::default() };
            for e in terrio_crs::list_crs(&query) {
                let kind = if e.kind == terrio_crs::CrsKind::Projected { Kind::Projected } else { Kind::Geographic };
                let code = format!("{}:{}", e.authority, e.code);
                let lower = e.name.to_lowercase();
                let tokens = words_of(&lower);
                out.push(Entry {
                    authority: e.authority,
                    number: e.code,
                    digits: e.code.to_string(),
                    key: code.to_ascii_lowercase(),
                    phrase: format!(" {} ", tokens.join(" ")),
                    compact: tokens.concat(),
                    tokens,
                    search: lower,
                    area: e.area_name.as_deref().unwrap_or_default().to_lowercase(),
                    places: places(e.area_name.as_deref().unwrap_or_default()).iter().map(|p| p.to_lowercase()).collect(),
                    method: e.projection_method.as_deref().unwrap_or_default().to_lowercase(),
                    found: Found { code, name: e.name, kind, area: e.area_name, method: e.projection_method, bounds: e.bounds },
                });
            }
        }
        out
    })
}

/// Every system the pickers search, EPSG's then ESRI's, each in terrio-crs's own order, for a
/// browser to list and filter. It holds geographic and projected systems alike: filter by `kind`,
/// and by what a map can draw (the picker's own check) for the ones a map offers.
pub fn catalog() -> impl Iterator<Item = &'static Found> {
    entries().iter().map(|e| &e.found)
}

/// Where each entry is in [`entries`], by its `epsg:2056` key.
fn index() -> &'static HashMap<String, usize> {
    static INDEX: OnceLock<HashMap<String, usize>> = OnceLock::new();
    INDEX.get_or_init(|| entries().iter().enumerate().map(|(i, e)| (e.key.clone(), i)).collect())
}

/// The words of `text`, without the marks between them: `ch1903`, `lv95` for `ch1903+ / lv95`.
fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The parts of `text` between its `sep`, not counting one inside parentheses (`South America
/// (Aruba; Bonaire) between …` is one part of `;`).
fn parts(text: &str, sep: char) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0usize, 0);
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

/// The places an area of use's name lists first: each `;`-separated part up to its first ` - `,
/// until a part goes on with ` - `, whose own `;` list names places within it (`United States
/// (USA) - Indiana - counties of Adams; …; Switzerland; …` is the United States only), as the
/// registry spells them.
fn places(area: &str) -> Vec<String> {
    read_places(area.split(';'), false)
}

/// [`places`] from the parts of an area as the caller cut them: the search cuts at every `;`, the
/// grouping ([`area_places`]) not at one inside parentheses, and neither at a ` - ` inside one
/// (`outside`): the search keeps its own reading of those.
fn read_places<'a>(parts: impl IntoIterator<Item = &'a str>, outside: bool) -> Vec<String> {
    let mut out = Vec::new();
    for part in parts {
        let cut = if outside { dash_outside(part) } else { part.find(" - ") };
        let (place, within) = match cut {
            Some(i) => (&part[..i], true),
            None => (part, false),
        };
        let place = place.trim().trim_end_matches('.').trim().to_string();
        if !place.is_empty() {
            out.push(place);
        }
        if within {
            break;
        }
    }
    out
}

/// Whether `p` is one place's name: no list, degrees, colon or `;` in it, and its parentheses close.
fn is_place(p: &str) -> bool {
    !p.is_empty()
        && parts(p, ',').len() == 1
        && !p.contains(['°', ':', ';'])
        && !p.contains(". ")
        && p.matches('(').count() == p.matches(')').count()
}

/// The place `text` names once its description is cut: `Canada between 66°W and 60°W` is `Canada`.
fn place_of(text: &str) -> Option<String> {
    let head = description_start(text).map_or(text, |at| &text[..at]).trim();
    is_place(head).then(|| head.to_string())
}

/// Where the first ` - ` of `text` is that is not inside parentheses.
fn dash_outside(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ' ' if depth == 0 && text[i..].starts_with(" - ") => return Some(i),
            _ => {}
        }
    }
    None
}

/// Where a system is used, as names to group a catalog by: [`places`] where each is a place, a
/// place cut from a description of it (`Canada between 66°W and 60°W` is `Canada`), or the pieces
/// of a list of places each of which names a place somewhere else in the catalog (`Bahrain,
/// Kuwait and Saudi Arabia`). `World: Afghanistan; Albania; …` is the world: what follows a colon
/// lists parts of it. A band of longitude (`Between 6°E and 12°E, northern hemisphere`) names
/// none, so it is empty: about 500 systems would otherwise fall into groups named like the whole
/// text of their areas. Not every list is split: one with a place that is named only inside lists
/// has no group, so its system is under **Other areas**; and in `Russian Federation onshore and
/// Turkmenistan` what follows `onshore` is read as description.
pub fn area_places(area: &str) -> Vec<String> {
    static KNOWN: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| {
        entries().iter().flat_map(|e| &e.places).map(String::as_str).filter(|p| is_place(p) && description_start(p).is_none()).collect()
    });
    let is_known = |p: &str| known.contains(p.to_lowercase().as_str());
    if let Some((head, _)) = area.split_once(':')
        && !head.contains(';')
        && !head.contains(" - ")
        && let Some(place) = place_of(head)
    {
        return vec![place];
    }
    let mut out = Vec::new();
    for place in read_places(parts(area, ';'), true) {
        if let Some(p) = place_of(&place) {
            // `France and Italy` is two places each named elsewhere: it is under both, not under a third.
            let two: Vec<_> = p.split(" and ").map(|s| place_of(s.trim()).filter(|s| is_known(s))).collect();
            if two.len() == 2 && two.iter().all(Option::is_some) {
                out.extend(two.into_iter().flatten());
            } else {
                out.push(p);
            }
            continue;
        }
        // A list: each comma or sentence piece is a known place, or `X and Y` of two.
        let chunks: Vec<&str> = parts(&place, ',')
            .into_iter()
            .flat_map(|c| c.split(". "))
            .map(|c| c.trim().trim_start_matches("and ").trim())
            .filter(|c| !c.is_empty())
            .collect();
        // A list that begins with a description (`Between 6°E and 12°E, northern hemisphere`) is a band, not places.
        if chunks.first().is_some_and(|c| description_start(c) == Some(0)) {
            continue;
        }
        let mut pieces = Vec::new();
        let mut all = true;
        for chunk in chunks {
            // After a place, a chunk that begins with a description (`onshore`) is skipped, not unknown.
            if description_start(chunk) == Some(0) {
                continue;
            }
            match place_of(chunk).filter(|p| is_known(p)) {
                Some(p) => pieces.push(p),
                None => {
                    let both: Vec<_> = chunk.split(" and ").map(|p| place_of(p.trim()).filter(|p| is_known(p))).collect();
                    all &= both.len() > 1 && both.iter().all(Option::is_some);
                    pieces.extend(both.into_iter().flatten());
                }
            }
        }
        if all && !pieces.is_empty() {
            out.extend(pieces);
        }
    }
    out
}

/// Where the description of a place begins in `text`: at the space before the first of these
/// words, as a whole word and not inside parentheses (`Canada between 66°W and 60°W` begins it at
/// ` between`), or at 0 when `text` begins with one; or at the space before a parenthesis that
/// holds one, a `;` or degrees (`South America (Aruba; Bonaire) between …` begins at ` (`).
fn description_start(text: &str) -> Option<usize> {
    const WORDS: [&str; 8] = ["between", "west of", "east of", "north of", "south of", "onshore", "offshore", "including"];
    // ASCII lower case keeps every byte where it was, so an index of one is an index of the other.
    let lower = text.to_ascii_lowercase();
    let word_at = |text: &str, i: usize| {
        (i == 0 || text.as_bytes()[i - 1] == b' ')
            && WORDS.iter().any(|w| text[i..].starts_with(w) && !text[i + w.len()..].starts_with(|c: char| c.is_alphanumeric()))
    };
    let mut depth = 0usize;
    for (i, c) in lower.char_indices() {
        let before = i.saturating_sub(1);
        match c {
            '(' => {
                // Only a parenthesis outside every other one is looked into: each stretch of text is read once.
                if depth == 0 && i > 0 && lower.as_bytes()[i - 1] == b' ' {
                    let rest = &lower[i + 1..];
                    // Up to the `)` that closes this `(`, nested ones included: `Arctic (Norway (Svalbard) onshore)`.
                    let mut open = 1usize;
                    let end = rest
                        .char_indices()
                        .find(|&(_, ch)| {
                            open = (open + usize::from(ch == '(')).saturating_sub(usize::from(ch == ')'));
                            open == 0
                        })
                        .map_or(rest.len(), |(j, _)| j);
                    let inside = &rest[..end];
                    if inside.contains(['°', ';']) || inside.char_indices().any(|(j, _)| word_at(inside, j)) {
                        return Some(before);
                    }
                }
                depth += 1;
            }
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 && word_at(&lower, i) => return Some(before),
            _ => {}
        }
    }
    None
}

/// How well `e` matches the query, lower first, and how many words were found only inside a word
/// of the name (`93` in `ISN93`, not beginning `Lambert-93`'s); `None` when it doesn't match. Every
/// word must be in the name, the projection's method or the area of use's name, begin the code or
/// `authority:code`, or be the authority.
fn rank(e: &Entry, words: &[String], whole: &str) -> Option<(u8, usize)> {
    let mut code_word = false;
    let mut beside_name = false;
    let mut inside = 0;
    for w in words {
        // A number begins the code, or `epsg:2` its key; a letter alone (`e`) begins no code.
        let in_code = (w.bytes().all(|b| b.is_ascii_digit()) && e.digits.starts_with(w.as_str()))
            || (w.contains(':') && e.key.starts_with(w.as_str()));
        // `lambert93`, `wgs84` are words of the name typed without the space or mark between.
        let glued = || w.len() > 3 && e.compact.contains(&w.chars().filter(|c| c.is_alphanumeric()).collect::<String>());
        let in_name = in_code || e.search.contains(w.as_str()) || w.eq_ignore_ascii_case(e.authority) || glued();
        if !in_name && !e.method.contains(w.as_str()) && !e.area.contains(w.as_str()) {
            return None;
        }
        // A word's own words (`ch1903+` is `ch1903`) each begin one of the name's.
        let starts_a_word =
            w.split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).all(|p| e.tokens.iter().any(|t| t.starts_with(p)));
        // Among words, a number beginning only the code (`32` of 32601 in `utm 32`) is inside too.
        if in_name && !starts_a_word && (words.len() > 1 || !in_code) {
            inside += 1;
        }
        code_word |= in_code;
        beside_name |= !in_name;
    }
    let r = if whole == e.digits || whole == e.key {
        0
    } else if code_word && words.len() == 1 {
        // A code begun (`205`); a number among words (`lambert 93`) is a word of the name.
        1
    } else if e.places.iter().any(|p| p == whole) {
        // A country typed: the systems for that country before those naming it otherwise.
        2
    } else if beside_name {
        5
    } else if e.search.starts_with(whole) {
        3
    } else {
        4
    };
    Some((r, inside))
}

/// The text searched for, in lower case, and its words.
fn query(text: &str) -> (String, Vec<String>) {
    // No name is longer: a pasted text past it is searched by its start, so a frame stays short.
    let text = text.get(..text.char_indices().nth(200).map_or(text.len(), |(i, _)| i)).unwrap_or(text);
    // `EPSG: 2056` and `epsg : 2056` are one code.
    let mut whole = text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    for spaced in [" :", ": "] {
        whole = whole.replace(spaced, ":");
    }
    // `EPSG 2056` is `EPSG:2056` too.
    let mut joined: Vec<String> = Vec::new();
    for w in whole.split_whitespace() {
        match joined.last_mut() {
            Some(last) if (last == "epsg" || last == "esri") && w.bytes().all(|b| b.is_ascii_digit()) => {
                *last = format!("{last}:{w}");
            }
            _ => joined.push(w.to_string()),
        }
    }
    let whole = joined.join(" ");
    // A word without a letter or digit (`/`, `+`) says nothing of a system.
    let words = joined.into_iter().filter(|w| w.chars().any(char::is_alphanumeric)).collect();
    (whole, words)
}

/// Whether `e` is on WGS 84 or ETRS89, the datums most data comes in today.
fn current_datum(e: &Entry) -> bool {
    ["wgs 84", "etrs89"].iter().any(|d| e.search.strip_prefix(d).is_some_and(|rest| rest.is_empty() || rest.starts_with(" /")))
}

/// The coordinate systems matching `text` (words of the name, the projection's method or the area
/// of use, a code or `EPSG:code`, in any case), best first: the code typed, codes beginning with it,
/// names beginning with the text, other names, then systems matched by their method or area of use;
/// within each, names with every word beginning one of theirs first, then those with the words in
/// a row, WGS 84 and ETRS89, EPSG before ESRI, shorter names, and by code. At most `limit`, and only projected ones when
/// `projected_only` (a map is drawn in one). Nothing for blank text.
pub fn search(text: &str, projected_only: bool, limit: usize) -> Vec<Found> {
    let (whole, words) = query(text);
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<((u8, usize), &Entry)> = entries()
        .iter()
        .filter(|e| !projected_only || e.found.kind == Kind::Projected)
        .filter_map(|e| rank(e, &words, &whole).map(|r| (r, e)))
        .collect();
    // Among equal name matches, the systems on today's global datums first (`utm 32n wgs` is WGS
    // 84's zone before WGS 72's), and the plain system before its variants (`ETRS89 / UTM zone 32N`
    // before `… (N-E)`); codes typed stay in code order.
    // The words typed in a row in the name (`lambert 93` in `… / Lambert-93`) before apart.
    let typed = format!(" {} ", words_of(&whole).join(" "));
    hits.sort_by_cached_key(|((r, inside), e)| {
        (
            *r,
            *inside,
            !e.phrase.contains(&typed),
            !current_datum(e),
            e.authority != "EPSG",
            if *r >= 2 { e.search.len() } else { 0 },
            e.number,
        )
    });
    hits.into_iter().take(limit).map(|(_, e)| e.found.clone()).collect()
}

/// The catalog's entry for `code` (`EPSG:2056`, `esri:102033`, `2056`), if it lists it.
pub fn lookup(code: &str) -> Option<&'static Found> {
    lookup_entry(code).map(|e| &e.found)
}

fn lookup_entry(code: &str) -> Option<&'static Entry> {
    let lower = code.to_ascii_lowercase();
    let mut parts = lower.split(|c: char| c == ':' || c.is_whitespace()).filter(|p| !p.is_empty());
    let found = |key: String| index().get(&key).map(|&i| &entries()[i]);
    match (parts.next(), parts.next(), parts.next()) {
        // `2056` is EPSG's; a number RustGIS doesn't read as EPSG's (as `102100`, Web Mercator, is)
        // and ESRI lists (`102033`) is ESRI's, as [`super::crs::Crs::parse`] reads it.
        (Some(n), None, None) if n.bytes().all(|b| b.is_ascii_digit()) => {
            // `02056` is 2056.
            let n = n.parse::<u32>().ok()?;
            found(format!("epsg:{n}")).or_else(|| super::crs::bare_number_is_esri(n).then(|| found(format!("esri:{n}"))).flatten())
        }
        // `EPSG:2056`, `epsg : 2056`, `EPSG 2056`.
        (Some(authority), Some(n), None) => {
            // `EPSG:02056` is EPSG:2056 too.
            let n = if n.bytes().all(|b| b.is_ascii_digit()) { n.parse::<u32>().ok()?.to_string() } else { n.to_string() };
            found(format!("{authority}:{n}"))
        }
        _ => None,
    }
}

/// Whether the system `code` matches `text` as [`search`] matches it: by its code, the words of
/// its name, its projection's method or its area of use.
pub fn matches(code: &str, text: &str) -> bool {
    let (whole, words) = query(text);
    !words.is_empty() && lookup_entry(code).is_some_and(|e| rank(e, &words, &whole).is_some())
}

/// The catalog's name of `code` (`EPSG:2056`, `esri:102033`, `2056`), if it lists it.
pub fn name_of(code: &str) -> Option<&'static str> {
    lookup(code).map(|f| f.name.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_is_cut_to_its_place_and_a_list_splits_only_into_known_places() {
        assert_eq!(area_places("Liechtenstein; Switzerland."), ["Liechtenstein", "Switzerland"]);
        assert_eq!(area_places("Canada between 66°W and 60°W onshore and offshore - New Brunswick, Quebec."), ["Canada"]);
        assert_eq!(area_places("Norway including Svalbard south of 84°N between 30°E and 36°E, onshore and offshore."), ["Norway"]);
        // With or without a degree in it, one place is one group.
        assert_eq!(area_places("Norway including Svalbard - west of 0°E."), ["Norway"]);
        assert_eq!(area_places("France onshore."), ["France"]);
        assert_eq!(area_places("Latin America between 108°W and 102°W, northern hemisphere, onshore and offshore."), ["Latin America"]);
        assert!(area_places("Between 6°E and 12°E, northern hemisphere between equator and 84°N, onshore and offshore.").is_empty());
        assert!(area_places("").is_empty());
        // A part that is only a description is no place.
        assert_eq!(
            area_places("Guam and Northern Mariana Islands; onshore and offshore east of 144°E."),
            ["Guam", "Northern Mariana Islands"]
        );
        // What follows a colon lists parts of the place before it.
        assert_eq!(area_places("World: Afghanistan; Albania; BES Islands - Bonaire."), ["World"]);
        assert_eq!(area_places("North and central America: Antigua and Barbuda - onshore."), ["North and central America"]);
        assert_eq!(area_places("Arctic (Norway (Svalbard) onshore and offshore) - between 81°10'N and 76°10'N."), ["Arctic"]);
        assert_eq!(area_places("Cocos (Keeling) Islands."), ["Cocos (Keeling) Islands"]);
        // A ` - ` inside a parenthesis does not end the place; the search keeps its own reading of it.
        assert_eq!(
            area_places("South America (Chile - north of 45°S; Ecuador; Peru) between 78°W and 72°W, southern hemisphere, onshore."),
            ["South America"]
        );
        // A colon after a head that is no place falls through to the reading of the whole text.
        assert_eq!(area_places("Canada (Nunavut: onshore)."), ["Canada"]);
        assert!(area_places("Onshore: Bulgaria, Czechia and Slovakia. Onshore and offshore: Albania and Romania.").is_empty());
        // A `;` inside parentheses doesn't end the place, and the parenthesis is cut with the description.
        assert_eq!(area_places("South America (Aruba; Bonaire; Curacao; Venezuela) between 72°W and 66°W, onshore."), ["South America"]);
        assert_eq!(
            area_places(
                "Ecuador (mainland whole country including areas east of 78°W), onshore and offshore. In remainder of South America."
            ),
            ["Ecuador"]
        );
        assert_eq!(area_places("Cocos (Keeling) Islands."), ["Cocos (Keeling) Islands"]);
        assert_eq!(area_places("Cocos (Keeling, Christmas) Islands."), ["Cocos (Keeling, Christmas) Islands"]);
        // A list whose every piece names a place of its own somewhere else; «Taiwan, Republic of China» is not one.
        assert_eq!(area_places("Bahrain, Kuwait and Saudi Arabia."), ["Bahrain", "Kuwait", "Saudi Arabia"]);
        assert_eq!(area_places("Eritrea. Ethiopia."), ["Eritrea", "Ethiopia"]);
        assert!(area_places("Taiwan, Republic of China - onshore - Taiwan Island.").is_empty());
        // A description among the pieces of a list is skipped; the places around it stay.
        assert_eq!(area_places("Canada, onshore, north of 60°N."), ["Canada"]);
        assert_eq!(area_places("Bahrain, Kuwait, onshore and offshore."), ["Bahrain", "Kuwait"]);
    }

    #[test]
    fn a_description_begins_at_a_whole_word_outside_parentheses() {
        assert_eq!(description_start("Canada between 66°W"), Some(6));
        assert_eq!(description_start("Onshore and offshore"), Some(0), "a word at the start");
        assert_eq!(description_start("Betweenness"), None, "a word inside a longer one");
        assert_eq!(description_start("Côte d'Ivoire onshore"), Some("Côte d'Ivoire".len()));
        assert_eq!(description_start("Spain (including the Canary Islands)"), Some(5), "a parenthesis holding one");
        assert_eq!(description_start("Cocos (Keeling) Islands"), None);
        assert_eq!(parts("A (b; c) d; e", ';'), ["A (b; c) d", " e"]);
        assert_eq!(parts("A (b, c) d, e", ','), ["A (b, c) d", " e"]);
    }

    #[test]
    fn nested_parentheses_cost_one_pass_not_one_level_of_recursion_each() {
        let deep = "a (".repeat(1_000_000);
        let started = std::time::Instant::now();
        assert_eq!(description_start(&deep), None);
        assert!(area_places(&deep).is_empty());
        // Linear: milliseconds. Scanning to the next `)` from every `(` is ~3 TB here, minutes.
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[test]
    fn the_search_keeps_reading_every_semicolon_so_a_country_typed_still_ranks() {
        // The search keeps reading every `;`, so a country typed still ranks: `bonaire` is a place of this area.
        let places = places("South America (Aruba; Bonaire; Venezuela) between 72°W and 66°W, onshore.");
        assert!(places.iter().any(|p| p == "Bonaire"), "{places:?}");
    }

    #[test]
    fn no_place_a_catalog_groups_by_is_a_description_or_a_list() {
        for f in catalog() {
            for p in area_places(f.area.as_deref().unwrap_or_default()) {
                assert!(is_place(&p) && description_start(&p).is_none(), "{}: {p:?}", f.code);
            }
        }
        // A pair of places each named elsewhere is under both, not under a group of the two.
        let rail = |code: &str| area_places(lookup(code).and_then(|f| f.area.as_deref()).unwrap_or_default());
        assert_eq!(rail("EPSG:9549"), ["France", "Italy"]);
        // And a system named by two places that only go together stays one.
        assert_eq!(area_places("Trinidad and Tobago - onshore."), ["Trinidad and Tobago"]);
        assert_eq!(rail("EPSG:6070"), ["Arctic"]);
        // The world's system is one group, not one for each country of its list.
        assert_eq!(area_places(lookup("EPSG:4326").and_then(|f| f.area.as_deref()).unwrap_or_default()), ["World"]);
    }

    #[test]
    fn a_system_is_found_by_its_code_and_by_words_of_its_name() {
        for text in ["2056", "EPSG:2056", "epsg: 2056", "lv95", "CH1903+ LV95", "epsg lv95"] {
            let found = search(text, false, 50);
            assert!(found.iter().any(|f| f.code == "EPSG:2056" && f.name == "CH1903+ / LV95"), "{text}: {found:?}");
        }
        // The code typed comes first.
        assert_eq!(search("2056", false, 5)[0].code, "EPSG:2056");
        assert_eq!(search("esri:102033", false, 5)[0].code, "ESRI:102033");
    }

    /// A system's area of use is a box in degrees (west, south, east, north), so a map of where it
    /// applies can be drawn; across the antimeridian its west is greater than its east.
    #[test]
    fn a_system_carries_the_box_of_its_area_of_use() {
        let [w, s, e, n] = lookup("EPSG:2056").unwrap().bounds.expect("LV95 has an area of use");
        assert!((5.9..6.1).contains(&w) && (10.4..10.6).contains(&e), "{w} {e}");
        assert!((45.7..45.9).contains(&s) && (47.7..47.9).contains(&n), "{s} {n}");
        let across: Vec<&str> = catalog().filter(|f| f.bounds.is_some_and(|b| b[0] > b[2])).map(|f| f.code.as_str()).collect();
        assert!(across.contains(&"EPSG:3460"), "Fiji's grid crosses 180°: {across:?}");
        // Across the antimeridian a box can span almost the whole world, west just past east.
        let [w, _, e, _] = lookup("EPSG:8858").unwrap().bounds.unwrap();
        assert!(w > e && (e + 360.0 - w) > 359.0, "{w} {e}");
        // Every system has one, within the world's degrees and with south not above north.
        for f in catalog() {
            let Some([w, s, e, n]) = f.bounds else { panic!("{} has no area of use box", f.code) };
            assert!((-180.0..=180.0).contains(&w) && (-180.0..=180.0).contains(&e), "{}: {w} {e}", f.code);
            assert!((-90.0..=90.0).contains(&s) && (-90.0..=90.0).contains(&n) && s <= n, "{}: {s} {n}", f.code);
        }
    }

    /// The catalog lists every system a search can find, once each, so a browser shows what the
    /// pickers offer.
    #[test]
    fn the_catalog_lists_every_system_the_pickers_offer_once() {
        let all: Vec<&Found> = catalog().collect();
        assert!(all.len() > 6500, "{}", all.len());
        let codes: std::collections::HashSet<&str> = all.iter().map(|f| f.code.as_str()).collect();
        assert_eq!(codes.len(), all.len(), "a code twice");
        for code in ["EPSG:4326", "EPSG:2056", "ESRI:54030"] {
            assert!(codes.contains(code), "{code}");
        }
        // The same entries lookup finds.
        assert!(all.iter().all(|f| lookup(&f.code).is_some_and(|l| std::ptr::eq(l, *f))));
        // EPSG's systems, then ESRI's.
        let first_esri = all.iter().position(|f| f.code.starts_with("ESRI:")).unwrap();
        assert!(all[..first_esri].iter().all(|f| f.code.starts_with("EPSG:")));
        assert!(all[first_esri..].iter().all(|f| f.code.starts_with("ESRI:")));
        assert!(!codes.contains("EPSG:4979"), "a 3D system is not offered");
    }

    #[test]
    fn a_map_is_offered_only_projected_systems() {
        assert_eq!(search("4326", false, 1)[0].kind, Kind::Geographic);
        assert!(search("wgs 84", true, 500).iter().all(|f| f.kind == Kind::Projected));
        assert!(!search("4326", true, 500).iter().any(|f| f.code == "EPSG:4326"));
    }

    #[test]
    fn blank_or_unknown_text_finds_nothing() {
        assert!(search("  ", false, 10).is_empty());
        assert!(search("no such system anywhere", false, 10).is_empty());
        // A country finds the systems used there, after those it names.
        let swiss = search("switzerland", true, 500);
        assert!(swiss.iter().any(|f| f.code == "EPSG:2056"), "{swiss:?}");
        // Switzerland's own before Switzerland County, Indiana (EPSG:7285).
        let at = |code: &str| swiss.iter().position(|f| f.code == code);
        assert!(at("EPSG:2056") < at("EPSG:7285"), "{swiss:?}");
        // Every system for Switzerland before those of Indiana's Switzerland County (EPSG:26773).
        let (bern, indiana) = (at("EPSG:21780"), at("EPSG:26773"));
        assert!(bern.is_some() && indiana.is_some() && bern < indiana, "{swiss:?}");
        assert_eq!(places("Liechtenstein; Switzerland."), ["Liechtenstein", "Switzerland"]);
        assert_eq!(places("United States (USA) - Indiana - counties of Adams; Switzerland; Union."), ["United States (USA)"]);
        // So does a projection's method, with the area: Swiss Oblique Mercator.
        let oblique = search("oblique mercator switzerland", true, 50);
        assert!(oblique.iter().any(|f| f.code == "EPSG:2056"), "{oblique:?}");
        assert!(search("lambert azimuthal", true, 500).iter().any(|f| f.code == "EPSG:3035"));
        assert_eq!(search("utm", false, 7).len(), 7, "the limit holds");
        // WGS 84's zone before WGS 72's (32232), ETRS89's before ED50's (23032).
        assert_eq!(search("utm 32n wgs", true, 5)[0].code, "EPSG:32632");
        assert_eq!(search("utm 32n", true, 5)[0].code, "EPSG:25832");
        // A number among words is a word of the name, best where it begins one: Lambert-93, not
        // EPSG:9311 or ISN93.
        assert_eq!(search("lambert 93", true, 5)[0].code, "EPSG:2154");
        assert_eq!(search("utm 32", true, 5)[0].code, "EPSG:25832");
        // Spaces around the colon, and marks alone, change nothing.
        assert_eq!(search("epsg : 2056", false, 5)[0].code, "EPSG:2056");
        assert_eq!(search("EPSG:  2056", false, 5)[0].code, "EPSG:2056");
        assert_eq!(search("EPSG 3263", false, 5)[0].code, "EPSG:3263");
        assert_eq!(search("esri 102033", false, 5)[0].code, "ESRI:102033");
        assert!(search("/ +", false, 5).is_empty());
        // Words typed without their spaces.
        assert_eq!(search("lambert93", true, 5)[0].code, "EPSG:2154");
        assert_eq!(search("wgs84 utm 32n", true, 5)[0].code, "EPSG:32632");
        // A letter alone begins no code.
        assert!(search("e", false, 60).iter().all(|f| f.name.to_lowercase().contains('e')
            || f.area.as_deref().unwrap_or_default().to_lowercase().contains('e')
            || f.method.as_deref().unwrap_or_default().to_lowercase().contains('e')));
        assert!(matches("EPSG:2056", "switzerland") && matches("EPSG:2056", "oblique mercator"));
        assert!(!matches("EPSG:2056", "france") && !matches("EPSG:2056", " "));
        assert_eq!(search("+ lv95", false, 5)[0].code, "EPSG:2056");
    }

    #[test]
    fn a_code_is_named_from_the_catalog() {
        assert_eq!(name_of("EPSG:2056"), Some("CH1903+ / LV95"));
        assert_eq!(name_of("2056"), Some("CH1903+ / LV95"));
        assert_eq!(name_of("epsg:4326"), Some("WGS 84"));
        assert_eq!(name_of("vn2000tm3"), None);
        assert_eq!(lookup("4326").map(|f| f.kind), Some(Kind::Geographic));
        for spelt in ["EPSG 2056", "epsg : 2056", " EPSG:2056 "] {
            assert_eq!(lookup(spelt).map(|f| f.code.as_str()), Some("EPSG:2056"), "{spelt}");
        }
        assert_eq!(lookup("102033").map(|f| f.code.as_str()), Some("ESRI:102033"));
        // Web Mercator's old number stays EPSG's, as the parser reads it.
        assert_eq!(lookup("102100"), None);
        assert_eq!(lookup("0102033").map(|f| f.code.as_str()), Some("ESRI:102033"));
        assert_eq!(lookup("EPSG:02056").map(|f| f.code.as_str()), Some("EPSG:2056"));
        assert_eq!(lookup("EPSG:2056 x"), None);
    }
}
