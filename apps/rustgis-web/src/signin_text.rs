//! What the browser's ArcGIS sign-in says when it can't start, kept apart from `arcgis` (built only
//! for the browser) so a native test checks every catalog translates it.

use rustgis_ui_egui::i18n;

const ALREADY_OPEN: &str = "a sign-in is already open: finish it in its window, or close that window";
const BLOCKED: &str = "the browser blocked the sign-in window: allow pop-ups for this site, then Sign in again";

/// A second sign-in started while the first one's window is still open.
pub fn already_open() -> String {
    i18n::t(ALREADY_OPEN).to_string()
}

/// The browser refused to open the sign-in pop-up.
pub fn blocked() -> String {
    i18n::t(BLOCKED).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_failures_are_translated_in_every_language() {
        for lang in i18n::Lang::all().filter(|l| l.code() != "en") {
            for key in [ALREADY_OPEN, BLOCKED] {
                assert_ne!(i18n::tr(lang, key), key, "{} has no translation of {key:?}", lang.code());
            }
        }
    }
}
