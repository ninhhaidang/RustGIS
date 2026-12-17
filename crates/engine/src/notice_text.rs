//! Deferred interface text. The engine keeps English diagnostics; a front end translates
//! trusted templates while treating project names and other file contents as literal data.

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoticeText {
    Plain(String),
    SourceAttention(Box<Self>),
    Format { key: &'static str, args: Vec<(&'static str, NoticeText)> },
}

impl From<String> for NoticeText {
    /// Keeps file contents literal rather than interpreting them as translation keys.
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

/// Most entries [`NoticeText::list_capped`] names.
pub(crate) const LIST_NAMED: usize = 5;

impl NoticeText {
    /// A trusted source-language phrase, optionally with other phrases or literal data as args.
    pub(crate) fn format(key: &'static str, args: impl IntoIterator<Item = (&'static str, Self)>) -> Self {
        Self::Format { key, args: args.into_iter().collect() }
    }

    /// A trusted phrase without arguments (for example, the kind of item a repair changed).
    pub(crate) fn term(key: &'static str) -> Self {
        Self::format(key, [])
    }

    /// Joins independently translatable entries; list nesting is bounded by the repair kinds.
    pub(crate) fn list(items: impl IntoIterator<Item = Self>) -> Self {
        items
            .into_iter()
            .reduce(|first, next| Self::format("{first}, {next}", [("first", first), ("next", next)]))
            .unwrap_or_else(|| String::new().into())
    }

    /// At most [`LIST_NAMED`] entries named, the rest counted ("{list}; {count} more"), so a notice
    /// over many layers stays a few phrases deep however many there are.
    pub(crate) fn list_capped(items: Vec<Self>) -> Self {
        let total = items.len();
        let list = Self::list(items.into_iter().take(LIST_NAMED));
        match total.saturating_sub(LIST_NAMED) {
            0 => list,
            more => Self::format("{list}; {count} more", [("list", list), ("count", more.to_string().into())]),
        }
    }

    /// One counted source-read notice, with at most five supplied layer details and repair
    /// advice once when any failure names a local file. Callers choose which failures are new.
    pub(crate) fn source_errors(count: usize, layers: Vec<Self>, linked: usize) -> Option<Self> {
        if count == 0 {
            return None;
        }
        let more = count.saturating_sub(layers.len());
        let mut layers = Self::list(layers);
        if more > 0 {
            layers = Self::format("{layers}; {count} more", [("layers", layers), ("count", more.to_string().into())]);
        }
        let key = match (count, linked == count) {
            (1, true) => "{count} linked layer could not be read: {layers}",
            (_, true) => "{count} linked layers could not be read: {layers}",
            (1, false) => "{count} layer could not be read: {layers}",
            (_, false) => "{count} layers could not be read: {layers}",
        };
        let message = Self::format(key, [("count", count.to_string().into()), ("layers", layers)]);
        Some(if linked > 0 {
            Self::format("{message}; {repair}", [("message", message), ("repair", Self::term(rustgis_map::source::REPAIR_SOURCE))])
        } else {
            message
        })
    }

    /// One notice for `total` layers whose definition query no longer reads, naming the given
    /// `details` (callers keep at most five) and counting the rest as "1 more layer" or
    /// "{count} more layers". `None` when no layer failed.
    pub(crate) fn unreadable_queries(total: usize, details: Vec<Self>) -> Option<Self> {
        if total == 0 {
            return None;
        }
        let more = total.saturating_sub(details.len());
        let mut layers = Self::list(details);
        if more == 1 {
            layers = Self::format("{layers}; 1 more layer", [("layers", layers)]);
        } else if more > 1 {
            layers = Self::format("{layers}; {count} more layers", [("layers", layers), ("count", more.to_string().into())]);
        }
        let key = if total == 1 {
            "{count} layer with an unreadable definition query; reading without that query: {layers}"
        } else {
            "{count} layers with unreadable definition queries; reading without those queries: {layers}"
        };
        Some(Self::format(key, [("count", total.to_string().into()), ("layers", layers)]))
    }

    /// Renders trusted templates through the front end's formatter; literal data bypasses it.
    pub(crate) fn render(&self, format: &impl Fn(&str, &[(&str, &str)]) -> String) -> String {
        match self {
            Self::Plain(text) => text.clone(),
            Self::SourceAttention(text) => text.render(format),
            Self::Format { key, args } => {
                let rendered: Vec<_> = args.iter().map(|(name, value)| (*name, value.render(format))).collect();
                let args: Vec<_> = rendered.iter().map(|(name, value)| (*name, value.as_str())).collect();
                format(key, &args)
            }
        }
    }

    /// The engine, CLI, Python and copied diagnostics retain source-language text.
    pub(crate) fn english(&self) -> String {
        self.render(&|key, args| {
            let mut output = String::new();
            let mut rest = key;
            while let Some((before, after)) = rest.split_once('{') {
                output.push_str(before);
                let Some((name, tail)) = after.split_once('}') else {
                    output.push('{');
                    output.push_str(after);
                    return output;
                };
                if let Some((_, value)) = args.iter().find(|(argument, _)| *argument == name) {
                    output.push_str(value);
                } else {
                    output.push('{');
                    output.push_str(name);
                    output.push('}');
                }
                rest = tail;
            }
            output.push_str(rest);
            output
        })
    }

    /// Redacts data before retaining translation arguments, as the ordinary notice path does.
    pub(crate) fn redacted(self) -> Self {
        match self {
            Self::Plain(text) => Self::Plain(crate::Session::redacted(&text).into_string()),
            Self::SourceAttention(text) => Self::SourceAttention(Box::new(text.redacted())),
            Self::Format { key, args } => {
                Self::Format { key, args: args.into_iter().map(|(name, value)| (name, value.redacted())).collect() }
            }
        }
    }
}

/// Count failures by their explicit attempt code; mixed batches never inherit one cause.
#[derive(Default)]
pub(crate) struct SourceFailures {
    groups: Vec<(Option<rustgis_data::error::ErrorCode>, usize, Vec<NoticeText>)>,
}
impl SourceFailures {
    pub(crate) fn push(&mut self, error: &str, context: String) {
        use rustgis_data::error::ErrorCode;
        let code = ErrorCode::from_message(error);
        let detail = code.and_then(|code| error.strip_prefix(&format!("[{}] ", code.spec().id))).unwrap_or(error);
        let i = self.groups.iter().position(|g| g.0 == code).unwrap_or_else(|| {
            self.groups.push((code, 0, Vec::new()));
            self.groups.len() - 1
        });
        if let Some((_, count, details)) = self.groups.get_mut(i) {
            *count += 1;
            if details.len() < LIST_NAMED {
                details.push(NoticeText::format("{context}: {error}", [("context", context.into()), ("error", detail.to_string().into())]));
            }
        }
    }
    pub(crate) fn notices(self, linked: bool) -> impl Iterator<Item = NoticeText> {
        self.notices_for(linked, false)
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn notices_after_login_change(self) -> impl Iterator<Item = NoticeText> {
        self.notices_for(false, true)
    }
    fn notices_for(self, linked: bool, login_changed: bool) -> impl Iterator<Item = NoticeText> {
        self.groups.into_iter().filter_map(move |(code, count, details)| {
            let message = NoticeText::source_errors(count, details, if linked { count } else { 0 })?;
            Some(match code {
                Some(code) => {
                    use rustgis_data::error::ErrorCode;
                    let reason = match code {
                        ErrorCode::FileNotFound => "The source file could not be found.",
                        ErrorCode::PermissionDenied => "Access to the source was denied.",
                        ErrorCode::SourceAccessDenied if login_changed => "An earlier database sign-in failed. The newer sign-in has not been tried on these layers. Choose Log In on the connection or layer to retry.",
                        ErrorCode::SourceAccessDenied => "The database sign-in failed. Choose Log In on the connection or layer to retry.",
                        _ => code.spec().meaning,
                    };
                    let key = match (count, linked) {
                        (1, true) => "{count} linked layer could not be read. {reason}",
                        (_, true) => "{count} linked layers could not be read. {reason}",
                        (1, false) => "{count} layer could not be read. {reason}",
                        (_, false) => "{count} layers could not be read. {reason}",
                    };
                    let summary = NoticeText::format(key, [("count", count.to_string().into()), ("reason", NoticeText::term(reason))]);
                    NoticeText::format(
                        "{code} {summary}\n\n{details}",
                        [("code", format!("[{}]", code.spec().id).into()), ("summary", summary), ("details", message)],
                    )
                }
                None => message,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_arguments_are_redacted_before_the_notice_retains_them() -> Result<(), String> {
        let mut session = crate::Session::new(crate::Project::default());
        let message =
            NoticeText::format("Removed {name}", [("name", "https://example.invalid/data?token=NOT_A_REAL_NOTICE_KEY".to_string().into())]);
        session.notify_text(message, false);
        let notice = session.notices.last().ok_or("missing notice")?;
        assert!(!format!("{notice:?}").contains("NOT_A_REAL_NOTICE_KEY"));
        let translated = notice
            .translated(|key, args| args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value)))
            .ok_or("missing translation")?;
        assert!(!translated.contains("NOT_A_REAL_NOTICE_KEY"));
        Ok(())
    }

    /// A list of very many entries names five and counts the rest, so it is a few phrases deep:
    /// redacting and rendering it can't run out of stack, however many layers a file holds.
    #[test]
    fn a_capped_list_stays_shallow_however_long() {
        let items: Vec<NoticeText> = (0..10_000).map(|i| format!("layer {i}").into()).collect();
        let text = NoticeText::format("Changed: {layers}", [("layers", NoticeText::list_capped(items))]).redacted().english();
        assert_eq!(text, "Changed: layer 0, layer 1, layer 2, layer 3, layer 4; 9995 more");
        let few: Vec<NoticeText> = (0..3).map(|i| format!("l{i}").into()).collect();
        assert_eq!(NoticeText::list_capped(few).english(), "l0, l1, l2");
    }

    /// A QGIS expression quoted cut short is redacted whole first: a secret that starts before the
    /// 80th character and runs past it isn't left in by halves.
    #[test]
    fn a_quoted_expression_is_redacted_before_it_is_cut() {
        let _session = crate::Session::new(crate::Project::default());
        let expr = format!("\"name\" = '{}https://e.invalid/d?token=NOT_A_REAL_SECRET_VALUE_PAST_EIGHTY'", "a".repeat(30));
        let quoted = rustgis_map::qgis::quoted_expression(&expr);
        assert!(!quoted.contains("NOT_A_R"), "{quoted}");
        assert!(quoted.starts_with("\"name\" = 'aaa"), "{quoted}");
    }

    #[test]
    fn inserted_names_are_never_read_as_more_placeholders() {
        let text =
            NoticeText::format("{name}: {message}", [("name", "{message}".to_string().into()), ("message", "removed".to_string().into())]);
        assert_eq!(text.english(), "{message}: removed");
    }
}
