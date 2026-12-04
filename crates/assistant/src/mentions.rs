//! Plain-text layer mentions, shared by the composer and the provider request.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use rustgis_engine::Session;
use rustgis_engine::cmd::project::layer_description_with_fields;
use serde_json::Value;

pub(crate) const CONTEXT_OPEN: &str = "<mentioned_layers>\n";
pub(crate) const CONTEXT_CLOSE: &str = "\n</mentioned_layers>\n\n";

struct Token<'a> {
    range: Range<usize>,
    name: &'a str,
    quoted: bool,
    closed: bool,
}

fn bare(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-')
}

fn tokens(text: &str) -> impl Iterator<Item = Token<'_>> {
    let mut end = 0;
    std::iter::from_fn(move || {
        while let Some(at) = text.get(end..)?.find('@') {
            let start = end + at;
            end = start + 1;
            // Avoid the @ in email addresses and in the middle of another word.
            if text.get(..start)?.chars().next_back().is_some_and(|ch| bare(ch) || ch == '@') {
                continue;
            }
            let tail = text.get(end..)?;
            if let Some(quoted) = tail.strip_prefix('"') {
                let mut escaped = false;
                let boundary = quoted.char_indices().find(|&(_, ch)| {
                    let found = matches!(ch, '\r' | '\n') || (ch == '"' && !escaped);
                    escaped = ch == '\\' && !escaped;
                    found
                });
                let (len, closed) = boundary.map_or((quoted.len(), false), |(i, ch)| (i, ch == '"'));
                end += 1 + len + usize::from(closed);
                return Some(Token { range: start..end, name: quoted.get(..len)?, quoted: true, closed });
            }
            let len = tail.find(|ch| !bare(ch)).unwrap_or(tail.len());
            end += len;
            return Some(Token { range: start..end, name: tail.get(..len)?, quoted: false, closed: false });
        }
        None
    })
}

/// The byte range to replace, and the layer name prefix up to the cursor.
/// A closed quoted token is complete when the cursor is after its final quote.
pub fn at_cursor(text: &str, cursor: usize) -> Option<(Range<usize>, Cow<'_, str>)> {
    let token = tokens(text).find(|t| t.range.start < cursor && cursor <= t.range.end && !(t.closed && cursor == t.range.end))?;
    let start = token.range.start + 1 + usize::from(token.quoted);
    let prefix = text.get(start..cursor)?;
    let name = if token.quoted { serde_json::from_str(&format!("\"{prefix}\"")).ok().map(Cow::Owned)? } else { Cow::Borrowed(prefix) };
    // Text following the cursor could be the rest of the instruction until a quote closes the name.
    let end = if token.quoted && !token.closed { cursor } else { token.range.end };
    Some((token.range.start..end, name))
}

/// The text the picker inserts for a layer's exact name.
pub fn format(name: &str) -> String {
    if !name.is_empty() && name.chars().all(bare) { format!("@{name}") } else { format!("@{}", Value::String(name.to_owned())) }
}

pub(crate) fn context(text: &str, session: &Session) -> Option<String> {
    let mut seen = HashSet::new();
    let mut descriptions = Vec::new();
    for token in tokens(text) {
        let name = if token.quoted {
            let Some(name) = serde_json::from_str(&format!("\"{}\"", token.name)).ok() else {
                continue;
            };
            Cow::Owned(name)
        } else if token.name.is_empty() {
            continue;
        } else {
            Cow::Borrowed(token.name)
        };
        let layers = &session.map().layers;
        let exact = layers.iter().any(|layer| layer.name == name);
        let folded = (!exact).then(|| name.to_lowercase());
        for layer in layers.iter().filter(|layer| match &folded {
            Some(name) => layer.name.to_lowercase() == *name,
            None => layer.name == name,
        }) {
            if seen.insert(layer.id) {
                const MAX_FIELDS: usize = 100;
                let fields = &layer.dataset.fields;
                let shown = fields.len().min(MAX_FIELDS);
                let mut description = layer_description_with_fields(layer, Some(&fields[..shown]));
                if !layer.is_raster() && fields.len() > shown {
                    description["more_fields"] =
                        Value::String(format!("{} more fields. Use layer.fields to list them.", fields.len() - shown));
                }
                descriptions.push(description);
            }
        }
    }
    if descriptions.is_empty() {
        return None;
    }
    // Layer and field names are data and cannot close the enclosing prompt delimiter.
    Some(Value::Array(descriptions).to_string().replace('<', "\\u003c"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_layer_mentions_preserve_text_after_the_cursor_when_unclosed() {
        let before = r#"Show @"Ma"#;
        let suffix = " then label Countries";
        for (extended, expected) in
            [(format!("{before}{suffix}"), before), (format!(r#"{before}jor Cities"{suffix}"#), r#"Show @"Major Cities""#)]
        {
            let (range, prefix) = at_cursor(&extended, before.len()).unwrap();
            assert_eq!(prefix, "Ma");
            assert_eq!(&extended[..range.end], expected);
            assert_eq!(&extended[range.end..], suffix);
        }
    }

    #[test]
    fn layer_mentions_respect_name_boundaries_and_the_cursor() {
        let text = r#"mail@Cities and @"São ""#;
        let (range, prefix) = at_cursor(text, text.len() - 1).unwrap();
        assert_eq!(&text[range], r#"@"São ""#);
        assert_eq!(prefix, "São ");
        assert!(at_cursor(text, text.len()).is_none());
        assert!(at_cursor(text, "mail@Cit".len()).is_none());

        let name = r#"St. John's "East""#;
        let text = format(name);
        let token = tokens(&text).next().unwrap();
        assert!(token.closed);
        assert_eq!(serde_json::from_str::<String>(&text[1..]).unwrap(), name);

        let text = "Find @Rivers, and zoom in";
        let (range, prefix) = at_cursor(text, "Find @Ri".len()).unwrap();
        assert_eq!(&text[range], "@Rivers");
        assert_eq!(prefix, "Ri");
    }
}
