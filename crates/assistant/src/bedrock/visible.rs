//! Only a leading sequence of reasoning sections is private. Hold ambiguous
//! prefixes back from the preview, including when a delimiter spans frames.
#[derive(Default)]
pub(super) struct Visible {
    pending: String,
    closing: Option<&'static str>,
    started: bool,
}

impl Visible {
    pub(super) fn push(&mut self, text: &str) -> String {
        if self.started {
            return text.into();
        }
        self.pending.push_str(text);
        loop {
            if let Some(end) = self.closing {
                if let Some(pos) = self.pending.find(end) {
                    self.pending.drain(..pos + end.len());
                    self.closing = None;
                    continue;
                }
                // Retain at most a possible prefix of the closing delimiter.
                let from = self.pending.floor_char_boundary(self.pending.len().saturating_sub(end.len() - 1));
                self.pending.drain(..from);
                return String::new();
            }
            let head = self.pending.trim_start();
            let tags = [("<thinking>", "</thinking>"), ("<reasoning>", "</reasoning>")];
            if let Some((open, close)) = tags.into_iter().find(|(open, _)| head.starts_with(open)) {
                self.closing = Some(close);
                self.pending.drain(..self.pending.len() - head.len() + open.len());
            } else if tags.iter().any(|(open, _)| open.starts_with(head)) {
                return String::new();
            } else {
                self.started = true;
                return std::mem::take(&mut self.pending);
            }
        }
    }

    pub(super) fn finish(self, truncated: bool) -> Result<String, String> {
        if self.closing.is_none() {
            Ok(self.pending)
        } else if truncated {
            Ok(String::new())
        } else {
            Err("Bedrock stopped inside a reasoning section.".into())
        }
    }
}
