//! Why a fetch failed (#509), kept for the user: the status a server answered with, the few
//! headers that say who answered (a firewall in front of it, a sign-in it wants), and a short,
//! plain-text excerpt of its answer.
//!
//! Everything here came from the server or the network, so it is untrusted text: bounded,
//! stripped of markup and control characters, and only ever shown as text.

use rustgis_data::date::http_date;

/// Headers kept from a failed answer: who answered, what it wants, and the request's id.
pub const KEPT_HEADERS: [&str; 13] = [
    "server",
    "content-type",
    "www-authenticate",
    "retry-after",
    "cf-ray",
    "cf-mitigated",
    "x-iinfo",
    "x-sucuri-id",
    "x-sucuri-block",
    "x-amzn-waf-action",
    "x-amzn-requestid",
    "x-amz-cf-id",
    "x-request-id",
];
/// The longest header value or excerpt kept, in characters.
const MAX_TEXT: usize = 200;
/// The most of a failed answer's body read for its excerpt.
pub const MAX_BODY: u64 = 16 << 10;

/// What kind of failure it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The server answered with this HTTP status (4xx or 5xx).
    Status(u16),
    /// The server couldn't be reached: its name, a connection or a secure connection failed.
    Unreachable,
    /// The server didn't answer in time.
    Timeout,
    /// Anything else (an address refused before fetching, a redirect refused, an answer too large).
    Other,
}

impl Reason {
    /// The network cause of a failure the native transport classified itself: a time limit or a
    /// failed connection (#4972). A status, or anything else, has none; so has every failure an
    /// installed fetcher (the browser's) gives, which is read back from its text.
    pub fn transport(self) -> Option<rustgis_data::source::remote::Transport> {
        use rustgis_data::source::remote::Transport;
        match self {
            Reason::Timeout => Some(Transport::Timeout),
            Reason::Unreachable => Some(Transport::Unreachable),
            Reason::Status(_) | Reason::Other => None,
        }
    }
}

/// A failed fetch, with what is known about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The address asked for (as given, so it may hold a key: redact it before showing it).
    pub url: String,
    /// The error as text, as fetches have always given it (`http status: 403`, …).
    pub message: String,
    pub reason: Reason,
    /// The refusal came from another origin a redirect led to, which never gets the login sent to
    /// the first. (Native only: the browser doesn't follow a request with a login elsewhere.)
    pub elsewhere: bool,
    /// What the server said, when it answered and it is known (not from the browser). Boxed: most
    /// failures have none, and the failure travels in a `Result`.
    pub answer: Option<Box<Answer>>,
}

/// What a server said when it refused a request.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The kept headers, lowercase names in [`KEPT_HEADERS`] order.
    pub headers: Vec<(String, String)>,
    /// The answer's page title, or the start of its text.
    pub excerpt: Option<String>,
    /// The `User-Agent` the request went with (this app's).
    pub user_agent: Option<String>,
}

impl Failure {
    /// A failure known only by its text: its status is read back from it (`http status: 403`,
    /// the browser's `HTTP 403`).
    pub fn new(url: &str, message: impl Into<String>) -> Self {
        let message = message.into();
        let reason = crate::cache::http_status(&message).filter(|s| *s >= 400).map_or(Reason::Other, Reason::Status);
        // Known address occurrences, wherever they are, are sanitized whole first, so an
        // unescaped secret value can't be mistaken for the reason or force the cut that drops it.
        let message = if !url.is_empty() && message.contains(url) {
            rustgis_data::diagnostics::with_address_sanitized(url, &message)
        } else {
            message
        };
        let message = crate::logins::scrub_error(&message);
        let url = if url.contains(rustgis_data::login_address::PREFIX) { crate::logins::scrub_error(url) } else { url.to_string() };
        Failure { url, message, reason, elsewhere: false, answer: None }
    }

    /// A failure that never reached an answer.
    pub fn without_answer(url: &str, message: impl Into<String>, reason: Reason) -> Self {
        Failure { reason, ..Failure::new(url, message) }
    }

    /// A server's answer with an error status: its kept headers and the excerpt of its `body`.
    pub fn answered(url: &str, status: u16, headers: &[(String, String)], body: &[u8]) -> Self {
        let mut kept: Vec<(String, String)> = Vec::new();
        for name in KEPT_HEADERS {
            if let Some((_, v)) = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
                kept.push((name.to_string(), plain(v)));
            }
        }
        let html = kept.iter().any(|(k, v)| k == "content-type" && v.to_ascii_lowercase().contains("html"));
        let wait = kept.iter().find(|(k, _)| k == "retry-after").map(|(_, v)| v.as_str());
        Failure {
            url: crate::logins::inner(url).to_string(),
            // As ureq has always said it, so text that reads the status back still finds it.
            message: with_retry_after(format!("http status: {status}"), status, wait),
            reason: Reason::Status(status),
            elsewhere: false,
            answer: Some(Box::new(Answer { headers: kept, excerpt: excerpt(body, html), user_agent: None })),
        }
    }

    /// The failure, its request having gone as `user_agent`.
    pub fn sent_as(mut self, user_agent: &str) -> Self {
        if let Some(a) = self.answer.as_mut() {
            a.user_agent = Some(user_agent.to_string());
        }
        self
    }

    /// The HTTP status, if the server answered with one.
    pub fn status(&self) -> Option<u16> {
        match self.reason {
            Reason::Status(s) => Some(s),
            _ => None,
        }
    }

    /// A kept header's value (`name` in lowercase).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.answer.as_ref()?.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The answer's page title, or the start of its text.
    pub fn excerpt(&self) -> Option<&str> {
        self.answer.as_ref()?.excerpt.as_deref()
    }

    /// The `User-Agent` the request went with, when it was this app's (not the browser's).
    pub fn user_agent(&self) -> Option<&str> {
        self.answer.as_ref()?.user_agent.as_deref()
    }

    /// The failure as a command's error text: `http status: 400: <excerpt>` when the server's answer
    /// is known (#3892), else the message. The excerpt has no `{ } [ ] < >`, so the redaction every
    /// error goes through keeps a JSON answer's words instead of omitting it as structured content;
    /// no `( )` either, so the only `(retry after N s)` is the wait the server's header asked for, last,
    /// where [`crate::cache::retry_after`] reads it.
    pub fn text(&self) -> String {
        let flat = self
            .excerpt()
            .map(|e| plain(&e.replace(['{', '}', '[', ']', '<', '>'], " ").replace(['(', ')'], "")))
            .filter(|e| !e.is_empty());
        let (Some(excerpt), true) = (flat, matches!(self.reason, Reason::Status(_)) && self.message.starts_with("http status: ")) else {
            return self.message.clone();
        };
        let text = match self.message.split_once(" (retry after ") {
            Some((status, wait)) => format!("{status}: {excerpt} (retry after {wait}"),
            None => format!("{}: {excerpt}", self.message),
        };
        crate::logins::scrub_error(&text)
    }

    /// [`Failure::text`] as a whole download's error ends, for a caller that keeps only text: led by
    /// the network code ([`Reason::transport`]) when the transport knows the cause (#4972), so a
    /// caller adding its context with [`rustgis_data::error::ErrorCode::with_context`] keeps it
    /// first. The rest of the text is unchanged.
    pub fn coded_text(&self) -> String {
        self.with_code(self.text())
    }

    /// [`Failure::message`] led by the network code as [`Failure::coded_text`] leads its text, for a
    /// caller that keeps the bare message (no answer's excerpt): a project or document download, a
    /// POST's error.
    pub fn coded_message(&self) -> String {
        self.with_code(self.message.clone())
    }

    /// `text`, this failure's words as its caller keeps them, led by the network code when the
    /// transport knows the cause ([`Reason::transport`]) and the text has no code yet; unchanged
    /// otherwise.
    pub fn with_code(&self, text: String) -> String {
        match self.reason.transport() {
            Some(cause) if rustgis_data::error::ErrorCode::from_message(&text).is_none() => cause.code().message(text),
            _ => text,
        }
    }

    /// The firewall in front of the server, when its headers say so beyond doubt. It adds them to
    /// every answer, the server's own refusals included: whether it refused the request itself is
    /// [`Failure::firewall_blocked`].
    pub fn firewall(&self) -> Option<&'static str> {
        let server = self.header("server").unwrap_or("").to_ascii_lowercase();
        if server.contains("cloudflare") || self.header("cf-ray").is_some() {
            Some("Cloudflare")
        } else if server.contains("akamaighost") {
            Some("Akamai")
        } else if self.header("x-iinfo").is_some() {
            Some("Imperva")
        } else if self.header("x-sucuri-id").is_some() || server.contains("sucuri") {
            Some("Sucuri")
        } else if self.header("x-amzn-waf-action").is_some() {
            Some("AWS WAF")
        } else {
            None
        }
    }

    /// Whether the firewall in front blocked or challenged the request itself, rather than passing
    /// on the service's own refusal (a private service wanting a token, say): told by a header it
    /// sends only then, or by its own page.
    pub fn firewall_blocked(&self) -> bool {
        let page = self.excerpt().unwrap_or("").to_ascii_lowercase();
        let says = |words: &[&str]| words.iter().any(|w| page.contains(w));
        match self.firewall() {
            Some("Cloudflare") => {
                self.header("cf-mitigated").is_some() || says(&["attention required", "just a moment", "you have been blocked"])
            }
            Some("Akamai") => says(&["access denied"]),
            Some("Imperva") => says(&["incapsula incident", "request unsuccessful"]),
            Some("Sucuri") => self.header("x-sucuri-block").is_some() || says(&["sucuri website firewall"]),
            // Sent only when one of its rules acted on the request.
            Some("AWS WAF") => true,
            _ => false,
        }
    }

    /// The id the server gave the request, to quote to its administrator.
    pub fn request_id(&self) -> Option<String> {
        ["cf-ray", "x-iinfo", "x-sucuri-id", "x-amzn-requestid", "x-amz-cf-id", "x-request-id"]
            .iter()
            .find_map(|k| self.header(k).map(|v| format!("{k} {v}")))
    }
}

/// A failure known only by its text, whose address the fetch fills in.
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::new("", message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Failure::new("", message)
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The longest a server's `Retry-After` is waited for: a longer wait (or a hostile one) is cut
/// to it, so the read is tried again within the hour.
pub(crate) const MAX_RETRY_AFTER: u64 = 3600;

/// A refusal's text (`http status: 503`, or the browser's `HTTP 503`), with how long the server
/// asked to be left (`… (retry after 30 s)`) when it refused with 429 or 503 and its `Retry-After`
/// header (`retry_after`) says so, in seconds or as a date. Read back by
/// [`crate::cache::retry_after`].
pub fn with_retry_after(text: String, status: u16, retry_after: Option<&str>) -> String {
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    match retry_after.filter(|_| matches!(status, 429 | 503)).and_then(|v| retry_after_secs(v, now)) {
        Some(secs) => format!("{text} (retry after {secs} s)"),
        None => text,
    }
}

/// A `Retry-After` header's wait in seconds (at least one, at most [`MAX_RETRY_AFTER`]): a number
/// of seconds, or an HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`) after `now` (seconds since 1970).
fn retry_after_secs(value: &str, now: u64) -> Option<u64> {
    let value = value.trim();
    let secs = match value.parse::<u64>() {
        Ok(secs) => secs,
        Err(_) => u64::try_from(http_date(value)?).ok()?.saturating_sub(now),
    };
    Some(secs.clamp(1, MAX_RETRY_AFTER))
}

/// A failure's text (`io: Peer disconnected`) with how many times its range was asked for, the
/// connection dropped before its bytes were in each time (#2886). Read back by
/// [`crate::cache::connection_dropped`].
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_drops(text: &str, tries: usize) -> String {
    format!("{text} (the connection dropped, tries: {tries})")
}

/// A status's usual name (`403` → `Forbidden`), for the common ones.
pub fn status_name(status: u16) -> Option<&'static str> {
    Some(match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        410 => "Gone",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => return None,
    })
}

/// Untrusted text as one plain line: control characters out, spaces collapsed, at most
/// [`MAX_TEXT`] characters.
fn plain(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let words: Vec<&str> = one.split_whitespace().collect();
    let line = words.join(" ");
    if line.chars().count() > MAX_TEXT { line.chars().take(MAX_TEXT - 1).chain(['…']).collect() } else { line }
}

/// What a failed answer says, as one plain line: a page's title, else its text without markup.
fn excerpt(body: &[u8], html: bool) -> Option<String> {
    let body = body.get(..usize::try_from(MAX_BODY).unwrap_or(usize::MAX)).unwrap_or(body);
    let text = String::from_utf8_lossy(body);
    let html = html || text.trim_start().starts_with('<');
    let line = if html {
        match between(&text, "<title", "</title>") {
            Some(title) => plain(&entities(title.split_once('>').map_or("", |(_, t)| t))),
            None => plain(&entities(&without_tags(&text))),
        }
    } else {
        plain(&text)
    };
    (!line.is_empty()).then_some(line)
}

/// The text from `open` to `close`, case aside (the first of each).
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let a = lower.find(open)?;
    let b = a + lower.get(a..)?.find(close)?;
    text.get(a + open.len()..b)
}

/// Markup removed, with the text of scripts and styles.
fn without_tags(html: &str) -> String {
    // Lowercased once: ASCII lowercasing leaves every byte where it was, so offsets match `html`.
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower.get(at..).and_then(|r| r.find('<')).map(|i| at + i) {
        out.push_str(html.get(at..i).unwrap_or(""));
        out.push(' ');
        // A script's or style's contents aren't text to read.
        let close = if opens(&lower, i, "script") {
            "</script>"
        } else if opens(&lower, i, "style") {
            "</style>"
        } else {
            ">"
        };
        match lower.get(i..).and_then(|r| r.find(close)) {
            Some(j) => at = i + j + close.len(),
            // Never closed: the rest is the tag's.
            None => return out,
        }
    }
    out.push_str(html.get(at..).unwrap_or(""));
    out
}

/// Whether the tag at `i` of lowercased `html` is `<name`, the name ending there: `<style>` or
/// `<style media=…>`, not `<styles>`.
fn opens(html: &str, i: usize, name: &str) -> bool {
    let end = i + 1 + name.len();
    html.get(i + 1..end) == Some(name)
        && html.get(end..).and_then(|r| r.chars().next()).is_none_or(|c| c == '>' || c == '/' || c.is_whitespace())
}

/// The few character references a page title uses.
fn entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&nbsp;", " ")
        .replace("&#8212;", "—")
        .replace("&mdash;", "—")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure's bare message, led by the network code only when the transport knows the cause
    /// (#4972): a status keeps its message without the answer's excerpt, and a coded message isn't
    /// coded twice.
    #[test]
    fn a_coded_message_leads_with_the_transport_code_only() {
        // Other tests' logins redact words such as these process-wide: their turn is waited for.
        let _turn = crate::cache::turn();
        let unreachable = Failure::without_answer("", "io: Connection refused (os error 111)", Reason::Unreachable);
        assert_eq!(unreachable.coded_message(), "[error.network-unreachable] io: Connection refused (os error 111)");
        let timeout = Failure::without_answer("", "timeout: global", Reason::Timeout);
        assert_eq!(timeout.coded_message(), "[error.network-timeout] timeout: global");
        let refused = Failure::answered("", 400, &[], b"bad subset");
        assert_eq!(refused.coded_message(), refused.message);
        assert_eq!(Failure::new("", "Failed to fetch").coded_message(), "Failed to fetch");
        let coded = Failure::without_answer("", "[error.network-timeout] timeout: global", Reason::Timeout);
        assert_eq!(coded.coded_message(), "[error.network-timeout] timeout: global");
    }

    #[test]
    fn inactive_runtime_bindings_are_removed_from_failure_fields() {
        let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://failure.test", "https://failure.test/tile").unwrap();
        let failure = Failure::new(&bound, format!("failed to fetch {bound}"));
        assert!(!failure.url.contains("rustgis-login:") && !failure.url.contains("0123456789abcdef"));
        assert!(!failure.message.contains("rustgis-login:") && !failure.message.contains("0123456789abcdef"));
    }

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_cloudflare_block_is_named_with_its_page_title() {
        let _turn = crate::cache::turn();
        let body = b"<!DOCTYPE html><html><head><title>Attention Required! | Cloudflare</title><style>x{}</style></head><body>Sorry, you have been blocked</body></html>";
        let f = Failure::answered(
            "https://example.org/MapServer?f=json",
            403,
            &h(&[
                ("Server", "cloudflare"),
                ("CF-RAY", "a4c929d3fa78a259-BOG"),
                ("Content-Type", "text/html; charset=UTF-8"),
                ("Set-Cookie", "x"),
            ]),
            body,
        );
        assert_eq!((f.status(), f.firewall(), f.message.as_str()), (Some(403), Some("Cloudflare"), "http status: 403"));
        assert_eq!(f.excerpt(), Some("Attention Required! | Cloudflare"));
        assert_eq!(f.request_id().as_deref(), Some("cf-ray a4c929d3fa78a259-BOG"));
        assert!(f.header("set-cookie").is_none(), "only the kept headers");
        assert_eq!(crate::cache::http_status(&f.message), Some(403), "the status reads back as before");
    }

    #[test]
    fn firewalls_are_named_only_when_sure() {
        let named = |pairs: &[(&str, &str)]| Failure::answered("u", 403, &h(pairs), b"").firewall();
        assert_eq!(named(&[("server", "AkamaiGHost")]), Some("Akamai"));
        assert_eq!(named(&[("x-iinfo", "1-2-3")]), Some("Imperva"));
        assert_eq!(named(&[("x-sucuri-id", "1")]), Some("Sucuri"));
        assert_eq!(named(&[("x-amzn-waf-action", "block")]), Some("AWS WAF"));
        assert_eq!(named(&[("server", "nginx")]), None);
        assert_eq!(named(&[]), None);
    }

    /// A firewall in front passes the service's own refusals on with its headers: only its own
    /// block or challenge says it refused the request.
    #[test]
    fn a_firewall_in_front_is_not_taken_for_one_that_blocked() {
        let blocked = |pairs: &[(&str, &str)], body: &[u8]| {
            let f = Failure::answered("u", 403, &h(pairs), body);
            (f.firewall(), f.firewall_blocked())
        };
        let cloudflare = [("server", "cloudflare"), ("cf-ray", "1-BOG")];
        // The service's own 403 (a token it wants), passed on through Cloudflare.
        assert_eq!(blocked(&cloudflare, br#"{"error":{"code":403,"message":"Token Required"}}"#), (Some("Cloudflare"), false));
        // Cloudflare's own: a challenge header, its challenge page or its block page.
        assert_eq!(blocked(&[("cf-ray", "1"), ("cf-mitigated", "challenge")], b""), (Some("Cloudflare"), true));
        assert_eq!(blocked(&cloudflare, b"<title>Just a moment...</title>"), (Some("Cloudflare"), true));
        assert_eq!(blocked(&cloudflare, b"<title>Attention Required! | Cloudflare</title>"), (Some("Cloudflare"), true));
        assert_eq!(blocked(&[("server", "AkamaiGHost")], b"<title>Access Denied</title>"), (Some("Akamai"), true));
        assert_eq!(blocked(&[("server", "AkamaiGHost")], b"Not here"), (Some("Akamai"), false));
        assert_eq!(blocked(&[("x-sucuri-id", "1"), ("x-sucuri-block", "1")], b""), (Some("Sucuri"), true));
        assert_eq!(blocked(&[("x-amzn-waf-action", "captcha")], b""), (Some("AWS WAF"), true));
        assert_eq!(blocked(&[("server", "nginx")], b"<title>Attention Required</title>"), (None, false));
    }

    #[test]
    fn answers_are_plain_bounded_text() {
        // A page without a title: its text, without scripts or tags.
        let f = Failure::answered("u", 500, &[], b"<html><script>alert(1)</script><p>Internal   error\n</p></html>");
        assert_eq!(f.excerpt(), Some("Internal error"));
        // Plain text, cut to its first 200 characters; control characters become spaces.
        let f = Failure::answered("u", 503, &h(&[("server", "a\u{7}b")]), "x".repeat(5000).as_bytes());
        assert_eq!(f.excerpt().map(|e| e.chars().count()), Some(200));
        assert_eq!(f.header("server"), Some("a b"));
        // Nothing to say: no excerpt. Not UTF-8: read as far as it is.
        assert_eq!(Failure::answered("u", 404, &[], b"  ").excerpt(), None);
        assert_eq!(Failure::answered("u", 404, &[], b"ok \xff").excerpt(), Some("ok \u{fffd}"));
        // Only `<script>` and `<style>` hide their text, whatever their case, not tags whose names
        // start the same.
        assert_eq!(Failure::answered("u", 404, &[], b"<STYLE media=x>a{}</Style><styles>Kept</styles>").excerpt(), Some("Kept"));
        assert_eq!(Failure::answered("u", 404, &[], b"<scripting>Too</scripting><script src=x></script>").excerpt(), Some("Too"));
        // A title or tag never closed doesn't hang or panic.
        assert_eq!(Failure::answered("u", 404, &[], b"<html><title>Half").excerpt(), Some("Half"));
        assert_eq!(Failure::answered("u", 404, &[], b"<html><title").excerpt(), None);
    }

    /// A command's error text is the status, the answer's start flattened and the wait last; a failure
    /// with nothing to add is its message.
    #[test]
    fn text_adds_the_answer_after_the_status() {
        let _turn = crate::cache::turn();
        let json = br#"{"code":"x.Error","list":[1,2],"description":"why <b>not</b>"}"#;
        assert_eq!(
            Failure::answered("u", 400, &[], json).text(),
            r#"http status: 400: "code":"x.Error","list": 1,2 ,"description":"why b not /b ""#
        );
        let headers = h(&[("retry-after", "30")]);
        assert_eq!(Failure::answered("u", 503, &headers, b"busy").text(), "http status: 503: busy (retry after 30 s)");
        // A body that says `(retry after` itself is not trusted with the wait: its words stay, without parentheses.
        assert_eq!(
            Failure::answered("u", 503, &headers, b"x (retry after 99 s)").text(),
            "http status: 503: x retry after 99 s (retry after 30 s)"
        );
        assert_eq!(Failure::answered("u", 500, &[], b"x (retry after 99 s)").text(), "http status: 500: x retry after 99 s");

        assert_eq!(Failure::answered("u", 404, &[], b" \n ").text(), "http status: 404");
        assert_eq!(Failure::without_answer("u", "http status: 404", Reason::Status(404)).text(), "http status: 404");
        assert_eq!(Failure::new("u", "too many redirects").text(), "too many redirects");
        // Control characters and markup are gone, the length bounded.
        let text = Failure::answered("u", 500, &[], format!("a\u{7}b {}", "z".repeat(5000)).as_bytes()).text();
        assert!(text.starts_with("http status: 500: a b zzz") && text.chars().count() == "http status: 500: ".len() + 200, "{text}");
        assert_eq!(crate::cache::http_status(&text), Some(500));
    }

    /// However a body spells it, it can't ask for a wait the server's `Retry-After` header didn't.
    #[test]
    fn a_body_cannot_ask_for_a_wait() {
        let _turn = crate::cache::turn();
        for body in ["((retry after 9 s)", "(((retry after 9 s))", "(retry (retry after 9 s) after 9 s)", "( retry after 9 s)"] {
            let text = Failure::answered("u", 429, &[], body.as_bytes()).text();
            assert_eq!(crate::cache::retry_after(&text), None, "{body}: {text}");
        }
    }

    #[test]
    fn a_failure_known_by_its_text_reads_its_status() {
        assert_eq!(Failure::new("u", "http status: 401").reason, Reason::Status(401));
        assert_eq!(Failure::new("u", "HTTP 429").reason, Reason::Status(429));
        assert_eq!(Failure::new("u", "too many redirects").reason, Reason::Other);
        assert_eq!(Failure::without_answer("u", "timeout: global", Reason::Timeout).reason, Reason::Timeout);
        assert_eq!((status_name(403), status_name(299)), (Some("Forbidden"), None));
    }

    /// A 429 or 503 refusal says how long its server asked to be left, from its `Retry-After`
    /// header in seconds or as a date, within an hour; other refusals, and a header that can't be
    /// read, say nothing more.
    #[test]
    fn retry_after_on_429_and_503() {
        let _turn = crate::cache::turn();
        let base = || "http status: 503".to_string();
        assert_eq!(with_retry_after(base(), 503, Some("30")), "http status: 503 (retry after 30 s)");
        assert_eq!(with_retry_after("HTTP 429".into(), 429, Some(" 2 ")), "HTTP 429 (retry after 2 s)");
        assert_eq!(with_retry_after(base(), 503, Some("0")), "http status: 503 (retry after 1 s)");
        assert_eq!(with_retry_after(base(), 503, Some("86400")), "http status: 503 (retry after 3600 s)");
        assert_eq!(with_retry_after(base(), 503, Some("soon")), "http status: 503");
        assert_eq!(with_retry_after(base(), 503, None), "http status: 503");
        assert_eq!(with_retry_after("http status: 500".into(), 500, Some("30")), "http status: 500");
        // A date: the seconds until it (Sun, 06 Nov 1994 08:49:37 GMT is 784 111 777).
        assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(retry_after_secs("Sun, 06 Nov 1994 08:50:37 GMT", 784_111_777), Some(60));
        assert_eq!(retry_after_secs("Sun, 06 Nov 1994 08:49:37 GMT", 784_200_000), Some(1), "past: at once, after a second");
        assert_eq!(http_date("Sun, 06 Nov 1994 08:49:37 PST"), None);
        assert_eq!(http_date("Sun, 32 Nov 1994 08:49:37 GMT"), None);
        assert_eq!(http_date("Wed, 31 Feb 2024 00:00:00 GMT"), None, "no 31 February");
        assert_eq!(http_date("Sun, 06 Nov 1994 -8:49:37 GMT"), None, "no negative hour");
        assert_eq!(http_date("Sun, 06 Nov 1994 +8:49:37 GMT"), None, "no sign on an hour");
        assert_eq!(http_date("Sun, +6 Nov 1994 08:49:37 GMT"), None, "no sign on a day");
        assert!(http_date("Thu, 29 Feb 2024 00:00:00 GMT").is_some() && http_date("Sat, 29 Feb 2025 00:00:00 GMT").is_none());
        // A refused answer's own header.
        let headers = vec![("Retry-After".to_string(), "12".to_string())];
        assert_eq!(Failure::answered("u", 429, &headers, b"").message, "http status: 429 (retry after 12 s)");
    }
}
