//! The two lengths the panes show in "pt" (#4205). Symbol sizes and line widths, with their
//! offsets and spacings, are points of 1/96 inch, a screen pixel at 100 %. Text sizes, and the
//! lengths drawn with the text (a label's offset, halo or letter spacing), are typographic points
//! of 1/72 inch. Both read "pt"; a symbol point says which it is when hovered. Every "pt" in the
//! panes comes through [`Unit`], so each control says which point it shows.

use egui::{DragValue, Response, Ui};

/// What a number shown with a unit after it is measured in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Points of 1/96 inch: symbol sizes, line widths, and their offsets and spacings.
    SymbolPt,
    /// Typographic points of 1/72 inch: text sizes and the lengths drawn with them.
    TextPt,
    /// Another unit, as its suffix: " mm", "°", " %".
    Other(&'static str),
}

impl Unit {
    /// What follows the number.
    pub(crate) fn suffix(self) -> &'static str {
        match self {
            Unit::SymbolPt | Unit::TextPt => " pt",
            Unit::Other(suffix) => suffix,
        }
    }

    /// `r`, a number in this unit: a symbol point's says what it is when hovered.
    pub(crate) fn hint(self, r: Response) -> Response {
        if self == Unit::SymbolPt { r.on_hover_text(tl!("Points of 1/96 inch, 3/4 of a text point")) } else { r }
    }

    /// `r` with its own hover, `tip`, and after it on a line of its own what a symbol point is, as
    /// one text. egui shows every hover added, but gives a screen reader only the first as the
    /// control's description, so the two given apart would leave one unheard.
    pub(crate) fn hint_with(self, r: Response, tip: &str) -> Response {
        if self != Unit::SymbolPt {
            return r.on_hover_text(tip);
        }
        let mut text = tip.to_owned();
        text.push('\n');
        text.push_str(tl!("Points of 1/96 inch, 3/4 of a text point"));
        r.on_hover_text(text)
    }

    /// Adds `drag` with this unit after its number.
    pub(crate) fn add(self, ui: &mut Ui, drag: DragValue<'_>) -> Response {
        self.hint(ui.add(drag.suffix(self.suffix())))
    }

    /// [`Self::add`], with the control's own hover, `tip`, when it has one ([`Self::hint_with`]).
    pub(crate) fn add_with(self, ui: &mut Ui, drag: DragValue<'_>, tip: Option<&str>) -> Response {
        let r = ui.add(drag.suffix(self.suffix()));
        match tip {
            Some(tip) => self.hint_with(r, tip),
            None => self.hint(r),
        }
    }
}

#[cfg(test)]
mod tests {
    /// No pane writes "pt" after a number itself: each goes through [`super::Unit`], which says
    /// whether it is a symbol's point or a text's (#4205).
    #[test]
    fn every_pt_in_the_panes_says_which_point_it_is() {
        fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&src, &mut files);
        let own = src.join("points.rs");
        let written: Vec<String> = files
            .iter()
            .filter(|path| **path != own)
            .flat_map(|path| {
                let text = std::fs::read_to_string(path).unwrap();
                let name = path.strip_prefix(&src).unwrap().display().to_string();
                text.lines()
                    .enumerate()
                    .filter(|(_, line)| line.contains("\" pt\""))
                    .map(|(i, _)| format!("{name}:{}", i + 1))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(files.len() > 100, "{} source files under {}", files.len(), src.display());
        assert!(written.is_empty(), "\" pt\" written by hand, not through points::Unit: {written:?}");
    }
}
