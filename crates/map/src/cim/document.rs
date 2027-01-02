//! One borrowed view over either syntax. XML keeps only roxmltree's document.
//! A single bounded parse is indivisible. Preflight counts structural tokens
//! before serde can allocate an array of millions of tiny values.
use super::{MAX_BYTES, TOO_LARGE, check};
use roxmltree::{Node, ParsingOptions};
use serde_json::Value;

const NODES: usize = 200_000;
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

pub(super) fn parse<T>(bytes: &[u8], read: impl FnOnce(Item<'_>) -> Result<T, String>) -> Result<T, String> {
    if bytes.len() > rustgis_data::memory::planned(256 << 10, MAX_BYTES, 128) {
        return Err(TOO_LARGE.into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 ArcGIS Pro text")?.trim_start_matches('\u{feff}').trim();
    let xml = text.starts_with('<');
    let mut quoted = false;
    let mut escape = false;
    let mut depth = 0usize;
    let mut tokens = 0;
    for chunk in text.as_bytes().chunks(16384) {
        check()?;
        for &b in chunk {
            if xml {
                tokens += usize::from(b == b'<');
            } else if escape {
                escape = false
            } else if quoted && b == b'\\' {
                escape = true
            } else if b == b'"' {
                quoted = !quoted
            } else if !quoted {
                match b {
                    b'{' | b'[' => {
                        depth += 1;
                        tokens += 1;
                        if depth > 48 {
                            return Err(TOO_LARGE.into());
                        }
                    }
                    b'}' | b']' => depth = depth.saturating_sub(1),
                    b',' | b':' => tokens += 1,
                    _ => {}
                }
            }
            if tokens > NODES {
                return Err(TOO_LARGE.into());
            }
        }
    }
    if xml {
        let doc = rustgis_data::xml::parse(text, ParsingOptions { allow_dtd: false, nodes_limit: NODES as u32, ..Default::default() })?;
        for (i, node) in doc.descendants().enumerate() {
            if i % 1024 == 0 {
                check()?
            }
            if node.ancestors().take(49).count() > 48 {
                return Err(TOO_LARGE.into());
            }
        }
        read(Item::Xml(doc.root_element()))
    } else {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        read(Item::Json(&root))
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum Item<'a> {
    Json(&'a Value),
    Xml(Node<'a, 'a>),
    #[default]
    Missing,
}
impl<'a> Item<'a> {
    pub fn present(self) -> bool {
        !matches!(self, Self::Missing | Self::Json(Value::Null))
    }
    pub fn kind(self) -> &'a str {
        match self {
            Self::Xml(n) => n.attribute((XSI, "type")).and_then(|s| s.rsplit(':').next()).unwrap_or(n.tag_name().name()),
            _ => self.get("type").text(),
        }
    }
    pub fn get(self, key: &str) -> Self {
        match self {
            Self::Json(v) => v.get(key).or_else(|| if key == "uRI" { v.get("URI") } else { None }).map(Self::Json),
            Self::Xml(n) => n.children().find(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(key)).map(Self::Xml),
            _ => None,
        }
        .unwrap_or_default()
    }
    pub fn text(self) -> &'a str {
        match self {
            Self::Json(v) => v.as_str(),
            Self::Xml(n) => n.text(),
            _ => None,
        }
        .unwrap_or_default()
    }
    pub fn num(self) -> Option<f64> {
        match self {
            Self::Json(v) => v.as_f64(),
            _ => self.text().trim().parse().ok(),
        }
        .filter(|v| v.is_finite())
    }
    pub fn is_true(self) -> bool {
        matches!(self, Self::Json(Value::Bool(true))) || (matches!(self, Self::Xml(_)) && matches!(self.text().trim(), "true" | "1"))
    }
    pub fn enabled(self) -> bool {
        let text = self.text().trim();
        !matches!(self, Self::Json(Value::Bool(false))) && !text.eq_ignore_ascii_case("false") && text != "0"
    }
    pub fn children(self) -> Vec<(&'a str, Self)> {
        match self {
            Self::Json(Value::Object(o)) => o.iter().map(|(k, v)| (k.as_str(), Self::Json(v))).collect(),
            Self::Json(Value::Array(a)) => a.iter().map(|v| ("", Self::Json(v))).collect(),
            Self::Xml(n) => n.children().filter(Node::is_element).map(|c| (c.tag_name().name(), Self::Xml(c))).collect(),
            _ => Vec::new(),
        }
    }
    pub fn list(self, key: &str) -> Vec<Self> {
        self.get(key).children().into_iter().map(|(_, v)| v).collect()
    }
    pub fn array(self) -> bool {
        matches!(self, Self::Json(Value::Array(_))) || matches!(self, Self::Xml(_)) && self.kind().starts_with("ArrayOf")
    }
}
