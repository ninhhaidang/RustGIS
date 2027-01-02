//! The RustGIS documentation (`docs/`), built in, so an agent can look up how RustGIS works
//! without a network: search it by words, then read a page or one of its sections.

use serde_json::{Value, json};

use crate::skills::Skill;

/// Where a skill is read as an MCP resource.
fn skill_url(skill: &Skill) -> String {
    format!("rustgis://skills/{}", skill.name)
}

/// Where the published documentation lives.
pub const SITE: &str = "https://rustgis.app/";

/// One documentation page: its path under `docs/` and its Markdown.
pub struct Page {
    pub path: &'static str,
    pub text: &'static str,
}

macro_rules! pages {
    ($($path:literal),* $(,)?) => {
        &[$(Page { path: $path, text: include_str!(concat!("../../../docs/", $path)) }),*]
    };
}

/// Every page, in the site's order.
pub const PAGES: &[Page] = pages![
    "index.md",
    "installation.md",
    "getting-started.md",
    "videos.md",
    "user-guide/index.md",
    "user-guide/data.md",
    "user-guide/web-data.md",
    "user-guide/data-formats.md",
    "user-guide/shapefile-encoding.md",
    "user-guide/maps.md",
    "user-guide/coordinates.md",
    "user-guide/cartography.md",
    "user-guide/editing.md",
    "user-guide/analysis.md",
    "user-guide/expressions.md",
    "user-guide/loss-codes.md",
    "user-guide/known-limitations.md",
    "user-guide/error-codes.md",
    "user-guide/layouts.md",
    "user-guide/sharing.md",
    "user-guide/workspace.md",
    "user-guide/field-work.md",
    "user-guide/assistant.md",
    "comparison/index.md",
    "comparison/geolibre.md",
    "comparison/qgis.md",
    "geolibre-parity.md",
    "cli.md",
    "python.md",
    "mcp.md",
    "plugins.md",
    "themes.md",
    "i18n.md",
    "architecture.md",
    "contributing.md",
    "building-and-testing.md",
    "ribbon-guidelines.md",
    "maintaining.md",
    "saved-file-capabilities.md",
    "acknowledgements.md",
    "citation.md",
    "sponsor.md",
    "privacy.md",
];

/// Default maximum lines per documentation read, following Pi’s read-tool convention.
pub const MAX_READ_LINES: usize = 2000;

impl Page {
    /// The page's first heading.
    pub fn title(&self) -> &'static str {
        sections(self.text).into_iter().find_map(|(h, _)| (!h.is_empty()).then_some(h)).unwrap_or(self.path)
    }

    /// The page on the published site.
    pub fn url(&self) -> String {
        let p = self.path.trim_end_matches(".md");
        let p = p.strip_suffix("index").unwrap_or(p);
        if p.is_empty() || p.ends_with('/') { format!("{SITE}{p}") } else { format!("{SITE}{p}/") }
    }
}

/// A page by its path (`cli.md`, `user-guide/maps`, `/user-guide/maps.md`, or its site URL).
pub fn page(path: &str) -> Option<&'static Page> {
    let p = path.trim().trim_start_matches(SITE).trim_start_matches("rustgis://docs/").trim_matches('/');
    let p = p.strip_prefix("docs/").unwrap_or(p);
    let with_md = if p.ends_with(".md") {
        p.to_string()
    } else if p.is_empty() {
        "index.md".into()
    } else {
        format!("{p}.md")
    };
    PAGES.iter().find(|pg| pg.path.eq_ignore_ascii_case(&with_md) || pg.path.eq_ignore_ascii_case(&format!("{p}/index.md")))
}

/// A page's headings: (level, heading, where its line starts). Lines in fenced code (``` or ~~~)
/// and indented code (four spaces or more) are never headings.
fn headings(text: &str) -> Vec<(usize, &str, usize)> {
    let mut out = Vec::new();
    // The open fence: its character and length.
    let mut fence: Option<(char, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let t = line.trim_start_matches(' ');
        if indent <= 3 && !t.starts_with('\t') {
            // A fence is three or more backticks or tildes (CommonMark).
            let marker = ['`', '~'].into_iter().find_map(|c| {
                let n = t.len() - t.trim_start_matches(c).len();
                (n >= 3).then_some((c, n))
            });
            match (fence, marker) {
                (None, Some(m)) => fence = Some(m),
                // It closes on the same character, at least as long, with nothing after it.
                (Some((c, n)), Some((mc, mn))) if c == mc && mn >= n && t.get(mn..).is_some_and(|r| r.trim().is_empty()) => fence = None,
                (None, None) if t.starts_with('#') => {
                    let level = t.len() - t.trim_start_matches('#').len();
                    let h = t.get(level..).unwrap_or("");
                    if level <= 6 && h.starts_with([' ', '\t']) {
                        out.push((level, h.trim(), at));
                    }
                }
                _ => {}
            }
        }
        at += line.len();
    }
    out
}

/// A page's sections: (heading, body up to the next heading of any level), the text before the
/// first heading under an empty one.
pub fn sections(text: &str) -> Vec<(&str, &str)> {
    let hs = headings(text);
    let line_end = |at: usize| text.get(at..).and_then(|t| t.find('\n')).map_or(text.len(), |n| at + n + 1);
    let mut out = vec![("", text.get(..hs.first().map_or(text.len(), |h| h.2)).unwrap_or(""))];
    for (i, &(_, heading, at)) in hs.iter().enumerate() {
        let end = hs.get(i + 1).map_or(text.len(), |h| h.2);
        out.push((heading, text.get(line_end(at).min(end)..end).unwrap_or("")));
    }
    out.retain(|(h, b)| !h.is_empty() || !b.trim().is_empty());
    out
}

/// A trailing explicit heading id overrides the generated site anchor. Keep the original
/// heading line in Markdown results, but compare its title without the attribute.
fn heading_parts(heading: &str) -> (&str, Option<&str>) {
    let explicit = heading.trim_end().strip_suffix('}').and_then(|h| h.rsplit_once('{')).and_then(|(title, attributes)| {
        let id = attributes.trim().strip_prefix('#')?;
        (!id.is_empty() && !id.contains(char::is_whitespace)).then_some((title.trim_end(), id))
    });
    explicit.map_or((heading, None), |(title, id)| (title, Some(id)))
}

/// A section by its heading (any case, or its anchor), with its subsections and its heading
/// line: (heading, Markdown).
fn find_section<'a>(text: &'a str, want: &str) -> Option<(&'a str, &'a str)> {
    let hs = headings(text);
    let want_slug = slug(want);
    // An empty anchor (a heading of only symbols) matches nothing by anchor.
    let i = hs.iter().position(|(_, h, _)| {
        let (title, anchor) = heading_parts(h);
        h.eq_ignore_ascii_case(want)
            || title.eq_ignore_ascii_case(want)
            || anchor.is_some_and(|id| id.eq_ignore_ascii_case(want.trim_start_matches('#')))
            || (!want_slug.is_empty() && slug(title) == want_slug)
    })?;
    let &(level, heading, at) = hs.get(i)?;
    // Up to the next heading at the same level or above.
    let end = hs.iter().skip(i + 1).find(|h| h.0 <= level).map_or(text.len(), |h| h.2);
    Some((heading, text.get(at..end)?))
}

/// The anchor the site gives a heading.
pub fn slug(heading: &str) -> String {
    if let (_, Some(id)) = heading_parts(heading) {
        return id.to_string();
    }
    let mut s = String::new();
    for c in heading.trim().to_lowercase().chars() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            s.push(c);
        } else if c.is_whitespace() && !s.ends_with('-') {
            s.push('-');
        }
    }
    s.trim_matches('-').to_string()
}

/// The query's words, lower case, of two or more letters.
fn words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 1)
        // One plural `s` ("labels" finds "label"); "class" and "address" stay whole.
        .map(|w| if w.chars().count() > 3 && !w.ends_with("ss") { w.strip_suffix('s').unwrap_or(w) } else { w })
        .map(str::to_string)
        .take(12)
        .collect()
}

/// The sections that best match `query`: page, heading, address and a snippet around the first
/// match.
pub fn search(query: &str, limit: usize) -> Result<Value, String> {
    search_with(query, limit, &[])
}

/// The prefix of a skill's page path, `skills/<name>`.
const SKILLS: &str = "skills/";

/// [`search`] over the documentation and `skills`, the enabled skills, as pages `skills/<name>`.
pub fn search_with(query: &str, limit: usize, skills: &[Skill]) -> Result<Value, String> {
    let words = words(query);
    if words.is_empty() {
        return Err("query needs at least one word of two or more letters, e.g. \"label field\"".into());
    }
    // A skill is searched with its name and description before its body, as a model that hasn't
    // read it knows it by what it is for.
    let skill_texts: Vec<String> = skills.iter().map(|sk| format!("{}: {}\n\n{}", sk.name, sk.description, sk.body)).collect();
    let pages = PAGES.iter().map(|pg| (pg.path.to_string(), pg.title(), pg.url(), pg.text));
    let skills =
        skills.iter().zip(&skill_texts).map(|(sk, text)| (format!("{SKILLS}{}", sk.name), sk.name.as_str(), skill_url(sk), text.as_str()));
    let mut hits: Vec<(usize, Value)> = Vec::new();
    for (path, title, page_url, text) in pages.chain(skills) {
        for (heading, body) in sections(text) {
            let (h, b) = (heading.to_lowercase(), body.to_lowercase());
            let mut score = 0;
            let mut matched = 0;
            for w in &words {
                let in_heading = h.contains(w.as_str());
                let in_body = b.matches(w.as_str()).count().min(5);
                if in_heading || in_body > 0 {
                    matched += 1;
                }
                score += if in_heading { 6 } else { 0 } + in_body;
            }
            if matched == 0 {
                continue;
            }
            // Sections holding every word come first.
            let score = score + if matched == words.len() { 20 } else { 0 };
            // A skill's address is its resource's, which has no sections: `section` names the one hit.
            let whole = heading.is_empty() || heading == title || path.starts_with(SKILLS);
            let url = if whole { page_url.clone() } else { format!("{page_url}#{}", slug(heading)) };
            hits.push((score, json!({"page": path, "title": title, "section": heading, "url": url, "snippet": snippet(body, &words)})));
        }
    }
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    let total = hits.len();
    Ok(json!({"matches": total, "results": hits.into_iter().take(limit.clamp(1, 30)).map(|h| h.1).collect::<Vec<_>>()}))
}

/// About 300 characters of `body` around the first of `words` in it.
fn snippet(body: &str, words: &[String]) -> String {
    // Images say nothing an agent can use.
    let body: String = body.split_inclusive('\n').filter(|l| !l.trim_start().starts_with("![")).collect();
    let chars: Vec<char> = body.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let lower: String = lower.into_iter().collect();
    let first = words.iter().filter_map(|w| lower.find(w.as_str())).min().unwrap_or(0);
    // `find` gives a byte offset into `lower`; count the characters before it.
    let at = lower.get(..first).map_or(0, |p| p.chars().count());
    let start = at.saturating_sub(80);
    let text: String = chars.iter().skip(start).take(300).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(&text);
    if start + 300 < chars.len() {
        out.push('…');
    }
    out
}

/// A page, or one section of it (by heading, any case), as Markdown.
pub fn read(path: &str, section: Option<&str>) -> Result<Value, String> {
    read_with_budget(path, section, 1, MAX_READ_LINES, crate::tools::MAX_RESULT)
}

/// Read complete lines within a serialized JSON byte budget. `next_offset` resumes the
/// same page/section without losing text. Offsets are 1-based, like Pi's file-read tool.
pub fn read_with_budget(path: &str, section: Option<&str>, offset: u64, limit: usize, max_bytes: usize) -> Result<Value, String> {
    read_with_skills(path, section, offset, limit, max_bytes, &[])
}

/// [`read_with_budget`], where a path `skills/<name>` (or `rustgis://skills/<name>`) reads one
/// of `skills`, the enabled skills, as a page.
pub fn read_with_skills(
    path: &str,
    section: Option<&str>,
    offset: u64,
    limit: usize,
    max_bytes: usize,
    skills: &[Skill],
) -> Result<Value, String> {
    if offset == 0 {
        return Err("offset must be a positive integer (1-based line)".into());
    }
    let wanted = path.trim().trim_start_matches("rustgis://").trim_start_matches('/');
    let (path, title, page_url, page_text) = match wanted.strip_prefix(SKILLS) {
        Some(name) => {
            let sk = skills.iter().find(|sk| sk.name == name.trim_end_matches('/')).ok_or_else(|| {
                let names: Vec<&str> = skills.iter().take(20).map(|sk| sk.name.as_str()).collect();
                let more = skills.len().saturating_sub(names.len());
                let more = if more == 0 { String::new() } else { format!(" and {more} more") };
                let short: String = name.chars().take(80).collect();
                if names.is_empty() {
                    format!("no skill '{short}': none is switched on")
                } else {
                    format!("no skill '{short}' (one of {}{more})", names.join(", "))
                }
            })?;
            (format!("{SKILLS}{}", sk.name), sk.name.as_str(), skill_url(sk), sk.body.as_str())
        }
        None => {
            let pg = page(path).ok_or_else(|| {
                let all: Vec<&str> = PAGES.iter().map(|p| p.path).collect();
                let skills = if skills.is_empty() { "" } else { ", or skills/<name> for a skill" };
                format!("no page '{path}' (one of {}{skills})", all.join(", "))
            })?;
            (pg.path.to_string(), pg.title(), pg.url(), pg.text)
        }
    };
    let (text, url) = match section.map(str::trim).filter(|s| !s.is_empty()) {
        None => (page_text, page_url),
        Some(want) => {
            let (heading, text) = find_section(page_text, want).ok_or_else(|| {
                let hs: Vec<&str> = headings(page_text).into_iter().map(|h| h.1).collect();
                format!("{path} has no section '{want}' (its sections: {})", hs.join("; "))
            })?;
            // A skill's resource has no sections: its address is the skill's, and the request names the section.
            (text, if path.starts_with(SKILLS) { page_url } else { format!("{page_url}#{}", slug(heading)) })
        }
    };
    let lines: Vec<&str> = text.trim().split_inclusive('\n').collect();
    let start = usize::try_from(offset.saturating_sub(1)).unwrap_or(usize::MAX).min(lines.len());
    let available = lines.len().saturating_sub(start).min(limit.clamp(1, MAX_READ_LINES));
    let make = |count: usize| {
        let end = start + count;
        let mut value = json!({"page": path, "title": title, "url": url,
            "markdown": lines.iter().skip(start).take(count).copied().collect::<String>()});
        if end < lines.len() {
            value["truncated"] = json!(true);
            value["next_offset"] = json!(end + 1);
        }
        value
    };
    if make(available).to_string().len() <= max_bytes {
        return Ok(make(available));
    }
    let (mut low, mut high) = (0, available);
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if make(mid).to_string().len() <= max_bytes {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let value = make(low);
    if value.to_string().len() > max_bytes || (low == 0 && available > 0) {
        return Err(
            "The documentation line exceeds the tool output budget; increase the context/output budget or read a narrower section.".into(),
        );
    }
    Ok(value)
}
