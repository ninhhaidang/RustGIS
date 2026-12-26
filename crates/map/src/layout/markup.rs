//! Inline marks in a layout text (#5198): `**bold**`, `*italic*` and `{color=#A8431F}…{/color}`,
//! read when the text's `markup` is on.

use super::*;

/// How a part of a marked text differs from the text's own style.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MarkLook {
    /// Bold besides what the text is: in a bold text it changes nothing.
    pub bold: bool,
    /// Italic besides what the text is.
    pub italic: bool,
    /// Its letters' colour; none, the text's.
    pub color: Option<Rgba>,
}

/// A part of a marked text in one look, its marks taken out.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkedPart {
    pub text: String,
    pub look: MarkLook,
}

/// A text read for its marks ([`read_markup`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marked {
    pub parts: Vec<MarkedPart>,
    /// The marks in braces that aren't read, as written, in order: a colour that isn't
    /// `#RRGGBB` or `#RRGGBBAA`, one never closed or never opened, and any other word (`{size=…}`).
    /// They stay in `parts` as typed.
    pub unread: Vec<String>,
}

impl Marked {
    /// The faces its parts draw in, each once, as (bold, italic), in a text `bold` and `italic` as
    /// a whole.
    pub fn faces(&self, bold: bool, italic: bool) -> Vec<(bool, bool)> {
        let mut faces = Vec::new();
        for part in &self.parts {
            let face = (bold || part.look.bold, italic || part.look.italic);
            if !faces.contains(&face) {
                faces.push(face);
            }
        }
        faces
    }
}

/// The most marks of a kind open at once, which bounds the search for the one a closing mark ends.
/// A colour past it isn't read; past it, the star open the longest is text.
const MAX_OPEN_MARKS: usize = 64;

#[derive(Clone, Copy, PartialEq)]
enum Item<'a> {
    Text(&'a str),
    /// One to three stars, and whether they may start and end a part.
    Stars {
        run: &'a str,
        starts: bool,
        ends: bool,
    },
    /// A `{color=…}` or, without a colour, a `{/color}`; `read` once it has its other end.
    Color {
        raw: &'a str,
        color: Option<Rgba>,
        read: bool,
    },
    /// A mark in braces that isn't read.
    Unread(&'a str),
}

/// Reads the marks of `text`. `**` and `*` start a part where a character that isn't a space
/// follows them and end it where one comes before, so `2 * 3` has none; the marks nest, may span
/// lines, and a mark without its other end is text, as typed. Stars pair within a colour, not
/// across its ends. A backslash before `*` or `\` makes it that character. A token in braces
/// (`{scale}`, `{count:Layer}`) is kept whole, whatever it holds.
pub fn read_markup(text: &str) -> Marked {
    let mut items = items_of(text);
    pair_colors(&mut items);
    // The text and looks so far, each star that starts a part kept as text until it is ended.
    let mut out: Vec<Built> = Vec::new();
    // The stars open: where each is in `out`, the run it was written in, and how many colours are
    // open round it.
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    let mut colors = 0_usize;
    for (at, item) in items.iter().enumerate() {
        match *item {
            Item::Text(t) => out.push(Built::Text(t)),
            Item::Unread(raw) | Item::Color { raw, read: false, .. } => out.push(Built::Unread(raw)),
            Item::Color { color: Some(c), .. } => {
                colors += 1;
                out.push(Built::Color(Some(c)));
            }
            Item::Color { color: None, .. } => {
                // The stars opened in it have no end outside it.
                open.retain(|o| o.2 < colors);
                colors = colors.saturating_sub(1);
                out.push(Built::Color(None));
            }
            Item::Stars { run, starts, ends } => {
                let mut left = run.len();
                while ends && left > 0 {
                    // The nearest one these stars can end, within the innermost colour.
                    let bold_at = |&(i, ..): &(usize, usize, usize)| matches!(out.get(i), Some(Built::Star { bold: true, .. }));
                    let found = open.iter().rposition(|o| o.2 == colors && (left == 3 || bold_at(o) == (left == 2)));
                    let Some(mut k) = found else { break };
                    let bold = bold_at(&open[k]);
                    // `***a** b*`: the stars of one run start in the order they are ended.
                    if open.get(k + 1).is_some_and(|next| next.1 == open[k].1) {
                        for (i, bold) in [(open[k].0, !bold), (open[k + 1].0, bold)] {
                            out[i] = Built::Star { bold, on: None };
                        }
                        k += 1;
                    }
                    out[open[k].0] = Built::Star { bold, on: Some(true) };
                    open.truncate(k);
                    out.push(Built::Star { bold, on: Some(false) });
                    left -= if bold { 2 } else { 1 };
                }
                let begun: &[bool] = match left {
                    _ if !starts => &[],
                    3 => &[true, false],
                    2 => &[true],
                    1 => &[false],
                    _ => &[],
                };
                if begun.is_empty() {
                    out.push(Built::Text(&run[run.len() - left..]));
                }
                for &bold in begun {
                    if open.len() >= MAX_OPEN_MARKS {
                        open.remove(0);
                    }
                    open.push((out.len(), at, colors));
                    out.push(Built::Star { bold, on: None });
                }
            }
        }
    }
    parts_of(&out)
}

/// The text and the marks of `text`, in order.
fn items_of(text: &str) -> Vec<Item<'_>> {
    let mut items: Vec<Item> = Vec::new();
    // Where the scan is, and where the text not yet put in `items` starts.
    let (mut at, mut plain) = (0, 0);
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        // The mark here, how long it is, and the length to pass over when there is none.
        let (item, len) = match c {
            '\\' => match rest.get(1..2).filter(|n| ["*", "\\"].contains(n)) {
                Some(kept) => (Some(Item::Text(kept)), 2),
                None => (None, 1),
            },
            '*' => {
                let run = rest.len() - rest.trim_start_matches('*').len();
                let solid = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
                let ends = solid(text[..at].chars().next_back());
                let starts = solid(rest[run..].chars().next());
                ((run <= 3).then_some(Item::Stars { run: &rest[..run], starts, ends }), run)
            }
            // Up to its closing brace, on its line, with no other opening one between.
            '{' => match rest[1..].find(['{', '}', '\n']).map(|e| e + 1).filter(|&e| rest[e..].starts_with('}')) {
                Some(end) => (mark_in_braces(&rest[..=end], &rest[1..end]), end + 1),
                None => (None, 1),
            },
            c => (None, c.len_utf8()),
        };
        if let Some(item) = item {
            items.push(Item::Text(&text[plain..at]));
            items.push(item);
            plain = at + len;
        }
        at += len;
    }
    items.push(Item::Text(&text[plain..]));
    items
}

/// The mark `raw`, `inner` in braces; `None` for another token. Its name in any case, as spaced.
fn mark_in_braces<'a>(raw: &'a str, inner: &str) -> Option<Item<'a>> {
    let (name, value) = inner.split_once('=').map_or((inner, None), |(n, v)| (n, Some(v.trim())));
    match (name.trim().to_ascii_lowercase().as_str(), value) {
        ("color", Some(v)) => Some(mark_color(v).map_or(Item::Unread(raw), |c| Item::Color { raw, color: Some(c), read: false })),
        ("/color", None) => Some(Item::Color { raw, color: None, read: false }),
        // Written as a mark is (`{size=8}`, `{/size}`), which no token is: a token has a colon
        // before any `=` it holds.
        (name, value) => {
            let word = if value.is_some() { Some(name) } else { name.strip_prefix('/') };
            word.is_some_and(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphabetic())).then_some(Item::Unread(raw))
        }
    }
}

/// Marks as read each colour that is ended, and what ends it.
fn pair_colors(items: &mut [Item]) {
    // One past the limit is kept as `None`: its end is its own, and neither is read.
    let mut open: Vec<Option<usize>> = Vec::new();
    for i in 0..items.len() {
        let started = match items[i] {
            Item::Color { color: Some(_), .. } => {
                open.push((open.len() < MAX_OPEN_MARKS).then_some(i));
                continue;
            }
            Item::Color { color: None, .. } => open.pop().flatten(),
            _ => continue,
        };
        let Some(started) = started else { continue };
        for end in [started, i] {
            if let Item::Color { read, .. } = &mut items[end] {
                *read = true;
            }
        }
    }
}

/// What a marked text is made of, its colours paired.
#[derive(Clone, Copy)]
enum Built<'a> {
    Text(&'a str),
    Unread(&'a str),
    /// A colour started, or the last one ended.
    Color(Option<Rgba>),
    /// `**` or `*`: whether it starts its part or ends it, once it has its other end.
    Star {
        bold: bool,
        on: Option<bool>,
    },
}

/// The parts of the marks read, those without their other end as text.
fn parts_of(built: &[Built]) -> Marked {
    let mut out = Marked::default();
    let (mut bolds, mut italics, mut colors) = (0_usize, 0_usize, Vec::new());
    for item in built {
        let text = match *item {
            Built::Text(t) => t,
            Built::Unread(raw) => {
                out.unread.push(raw.to_string());
                raw
            }
            Built::Star { bold, on: None } => {
                if bold {
                    "**"
                } else {
                    "*"
                }
            }
            Built::Star { bold, on: Some(on) } => {
                let n = if bold { &mut bolds } else { &mut italics };
                *n = if on { *n + 1 } else { n.saturating_sub(1) };
                continue;
            }
            Built::Color(Some(c)) => {
                colors.push(c);
                continue;
            }
            Built::Color(None) => {
                colors.pop();
                continue;
            }
        };
        let look = MarkLook { bold: bolds > 0, italic: italics > 0, color: colors.last().copied() };
        match out.parts.last_mut() {
            _ if text.is_empty() => {}
            Some(last) if last.look == look => last.text.push_str(text),
            _ => out.parts.push(MarkedPart { text: text.to_string(), look }),
        }
    }
    out
}

/// A mark's colour: `#RRGGBB` or `#RRGGBBAA`, and nothing else.
fn mark_color(s: &str) -> Option<Rgba> {
    let digits = s.strip_prefix('#')?;
    digits.chars().all(|c| c.is_ascii_hexdigit()).then(|| Rgba::from_hex(digits)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of `text`, each with its look: `b`, `i` and its colour.
    fn read(text: &str) -> Vec<(String, String)> {
        let look = |l: MarkLook| {
            let color = l.color.map(|c| c.hex()).unwrap_or_default();
            format!("{}{}{color}", if l.bold { "b" } else { "" }, if l.italic { "i" } else { "" })
        };
        read_markup(text).parts.into_iter().map(|p| (p.text, look(p.look))).collect()
    }

    fn is(text: &str, parts: &[(&str, &str)]) {
        let parts: Vec<_> = parts.iter().map(|(t, l)| (t.to_string(), l.to_string())).collect();
        assert_eq!(read(text), parts, "{text}");
    }

    #[test]
    fn marks_start_end_and_nest() {
        is("Pico **2.892 m**", &[("Pico ", ""), ("2.892 m", "b")]);
        is("a *b* c", &[("a ", ""), ("b", "i"), (" c", "")]);
        is("***a***", &[("a", "bi")]);
        is("***a** b*", &[("a", "bi"), (" b", "i")]);
        is("***a* b**", &[("a", "bi"), (" b", "b")]);
        is("**a *b* c**", &[("a ", "b"), ("b", "bi"), (" c", "b")]);
        is("*a **b***", &[("a ", "i"), ("b", "bi")]);
        is("**two\nlines**", &[("two\nlines", "b")]);
        is("{color=#A8431F}a {color=#00ff0080}*b*{/color} c{/color}", &[("a ", "#A8431F"), ("b", "i#00FF0080"), (" c", "#A8431F")]);
        is("a**b**c", &[("a", ""), ("b", "b"), ("c", "")]);
    }

    #[test]
    fn a_mark_without_its_other_end_is_text() {
        for text in ["2 * 3 * 4", "a* b", "**open", "close**", "****", "*", "**", "** a **", "****a****", "{color", "{", "}", "\\", "a\\b"]
        {
            is(text, &[(text, "")]);
            assert!(read_markup(text).unread.is_empty(), "{text}");
        }
        is("**a *b**", &[("a *b", "b")]);
        is("*a **b*", &[("a **b", "i")]);
        is("*a**", &[("*a**", "")]);
        // Stars don't end what a colour's own marks opened outside it.
        is("**a {color=#000000}b** c{/color}", &[("**a ", ""), ("b** c", "#000000")]);
        assert!(read("").is_empty());
        assert_eq!(read_markup("a **b** *c* **d**").faces(false, false), [(false, false), (true, false), (false, true)]);
        is("***a *b** c*", &[("a *b", "bi"), (" c", "i")]);
    }

    #[test]
    fn marks_in_braces_not_read_are_kept_and_told() {
        for mark in [
            "{color=red}",
            "{color=#12}",
            "{color=#+1+2+3}",
            "{color=##123456}",
            "{color=}",
            "{color=#A8431F}",
            "{/color}",
            "{size=8}",
            "{/size}",
            "{weight=bold}",
            "{/weight}",
        ] {
            let text = format!("a {mark}b");
            is(&text, &[(&text, "")]);
            assert_eq!(read_markup(&text).unread, [mark], "{text}");
        }
    }

    #[test]
    fn a_backslash_and_a_token_keep_their_characters() {
        is("\\*a\\* \\\\", &[("*a* \\", "")]);
        is("\\{page}", &[("\\{page}", "")]);
        is("**{sum:La*yer*:f}**", &[("{sum:La*yer*:f}", "b")]);
        is("{scale} *a*", &[("{scale} ", ""), ("a", "i")]);
    }

    #[test]
    fn a_colour_without_its_end_leaves_the_stars_round_it() {
        is("**Total {color=#A8431F}x**", &[("Total {color=#A8431F}x", "b")]);
        is("{ Color = #A8431F }a{/COLOR}", &[("a", "#A8431F")]);
    }

    #[test]
    fn a_text_of_nothing_but_marks_is_read_whole() {
        for mark in ["*a ", "**a ", "{color=#000000}", "*", "{", "\\", "***a", "é*"] {
            let text = mark.repeat(MAX_TEXT_CHARS);
            let kept: usize = read_markup(&text).parts.iter().map(|p| p.text.len()).sum();
            assert!(kept <= text.len(), "{mark}");
        }
        // Stars never ended, however many, leave a pair after them.
        let notes = format!("{}**Total**", "*note\n".repeat(200));
        assert_eq!(read_markup(&notes).parts.last().map(|p| (p.text.as_str(), p.look.bold)), Some(("Total", true)));
        let nested = format!("{}x{}", "{color=#000000}".repeat(MAX_OPEN_MARKS + 1), "{/color}".repeat(MAX_OPEN_MARKS + 1));
        assert_eq!(read_markup(&nested).unread, ["{color=#000000}", "{/color}"]);
        // One past the limit takes its own end, not the end of the last one read.
        let (outer, ends) = ("{color=#000000}".repeat(MAX_OPEN_MARKS - 1), "{/color}".repeat(MAX_OPEN_MARKS - 1));
        let deep = read_markup(&format!("{outer}{{color=#112233}}{{color=#445566}}x{{/color}}y{{/color}}z{ends}"));
        let colors: Vec<_> = deep.parts.iter().map(|p| (p.text.as_str(), p.look.color.map(|c| c.hex()).unwrap_or_default())).collect();
        assert_eq!(colors, [("{color=#445566}x{/color}y", "#112233".to_string()), ("z", "#000000".to_string())]);
    }
}
