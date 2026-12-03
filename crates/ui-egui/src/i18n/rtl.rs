//! Display order for lines the UI toolkit lays out back to front.
//!
//! egui has no bidirectional algorithm: it shapes each line of text as one
//! run, in the direction of the line's first strong character. A line that
//! starts with a right-to-left letter is laid out back to front — the shaper
//! reverses its glyphs and mirrors its brackets — which pure right-to-left
//! text survives; but a Latin run inside the line, a product name, a file
//! format, a number, comes out back to front too, so it reads reversed. A
//! line that starts with a left-to-right letter is laid out in logical order,
//! and the right-to-left text in it reads backwards, so the catalogs of such
//! languages start their lines with right-to-left text (see `fa.tsv`).
//!
//! [`visual`] (in `rustgis-data`, beside the marks it writes) rewrites a back-to-front
//! line into the form that reads correctly once laid out: each left-to-right run is reversed
//! ahead of time, and every bracket is mirrored, for the shaper mirrors every bracket of a
//! back-to-front line, those inside a left-to-right run too. Joining, which the shaper does on
//! the text as given, is untouched: right-to-left text keeps its written order. Each line is
//! rewritten on its own strength, and a line that starts left-to-right, or a string with no
//! right-to-left text at all, comes back unchanged.
//!
//! [`fit`] breaks a long line into lines whose display form fits a width, so
//! the toolkit's own wrapping never has to: it fills rows from the start of a
//! back-to-front line's glyph stream — the end of the sentence — so every row
//! is handed over whole. A row that would start with a left-to-right word
//! while still holding right-to-left text would be laid out front to back and
//! read wrong, so the break moves a word earlier. Laying out the widgets
//! themselves right to left is separate, future work.
//!
//! The run rules are the Unicode bidirectional algorithm's, kept to what one
//! line needs: a neutral joins a run when left-to-right text is on both sides
//! of it (N1), and a bracket when it opens or closes onto a Latin letter (N0).
//!
//! What is rewritten is marked ([`rustgis_engine::data::display_marks`]), so text that leaves
//! the screen can be put back in logical order.

use rustgis_engine::data::display_marks::{back_to_front, strong, visual_line};
pub use rustgis_engine::data::display_marks::{has_rtl, has_rtl_letter, visual};

/// `s` broken into lines whose display form is no wider than `max_width`, so the
/// toolkit's own wrapping never has to: it fills rows from the start of a
/// back-to-front line's glyph stream — the end of the sentence — so every row is
/// handed over whole, in display form. A row that starts with a left-to-right word
/// is laid out front to back, and the right-to-left words in it would read
/// backwards, so it ends before the first word with right-to-left text; a row with
/// no right-to-left text at all reads correctly front to back on its own. `width`
/// measures a line's display form, marks included (they have no width). Strings with no
/// right-to-left text come back unchanged.
#[must_use]
pub fn fit(s: &str, max_width: f32, width: &dyn Fn(&str) -> f32) -> String {
    if !has_rtl(s) || !max_width.is_finite() || max_width <= 0.0 {
        return s.to_owned();
    }
    let mut rows = Vec::new();
    for line in s.split('\n') {
        if back_to_front(line) {
            fit_line(line, max_width, width, &mut rows);
        } else {
            rows.push(line.to_owned());
        }
    }
    rows.join("\n")
}

/// One line of [`fit`]: rows of whole words that fit, each in display form.
fn fit_line(line: &str, max_width: f32, width: &dyn Fn(&str) -> f32, rows: &mut Vec<String>) {
    let words: Vec<&str> = line.split(' ').collect();
    let mut start = 0;
    while start < words.len() {
        // The widest run of words that fits, always at least one word: a single
        // word wider than the row goes on one of its own.
        let mut end = start + 1;
        while end < words.len() && width(&visual_line(&words[start..=end].join(" "))) <= max_width {
            end += 1;
        }
        // A row whose first strong word is left-to-right is laid out front to
        // back, and the right-to-left words in it would read backwards: the row
        // ends before the first word that holds right-to-left text.
        if words[start..end].iter().find_map(|w| w.chars().find_map(strong)) == Some(false)
            && let Some(cut) = (start + 1..end).find(|&i| has_rtl_letter(words[i]))
        {
            end = cut;
        }
        rows.push(visual_line(&words[start..end].join(" ")));
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use crate::i18n::{Lang, set_current};
    use rustgis_engine::data::display_marks::MARKS;

    /// What is painted: the display form without its marks.
    fn painted(s: &str) -> String {
        s.replace(MARKS, "")
    }

    fn visual(s: &str) -> String {
        painted(&super::visual(s))
    }

    fn fit(s: &str, max_width: f32, width: &dyn Fn(&str) -> f32) -> String {
        painted(&super::fit(s, max_width, &|row| width(&painted(row))))
    }

    fn tr(lang: Lang, s: &'static str) -> String {
        painted(crate::i18n::tr(lang, s))
    }

    fn fmt(template: &str, args: &[(&str, &str)]) -> String {
        painted(&crate::i18n::fmt(template, args))
    }

    #[test]
    fn text_without_latin_runs_is_untouched() {
        assert_eq!(visual("سلام دوست من"), "سلام دوست من");
        assert_eq!(visual("Symbology"), "Symbology");
        assert_eq!(visual(""), "");
        // A line that starts left-to-right — also past a digit or a mark, which
        // count as none — is laid out in logical order, as is a string with no
        // right-to-left text at all.
        assert_eq!(visual("Symbology پنل"), "Symbology پنل");
        assert_eq!(visual("«{b}» نام"), "«{b}» نام");
    }

    #[test]
    fn the_first_strong_character_decides_the_line() {
        // Digits and marks are of no script of their own: the Persian text after
        // them still lays the line out back to front, so the Latin run inside is
        // rewritten as on any other back-to-front line.
        assert_eq!(visual("۳ باکت S3"), "۳ باکت 3S");
        assert_eq!(visual("3 باکت S3"), "3 باکت 3S");
        assert_eq!(visual("(کشورها، ایالت‌ها) در Natural Earth"), ")کشورها، ایالت‌ها( در htraE larutaN");
    }

    #[test]
    fn latin_runs_reverse_for_display() {
        // The separator space stays in the line's flow; a space inside a Latin phrase
        // joins the run, so the phrase doesn't break apart.
        assert_eq!(visual("پنل Symbology"), "پنل ygolobmyS");
        assert_eq!(visual("باکت‌های S3"), "باکت‌های 3S");
        assert_eq!(visual("نسخه 2.0 است"), "نسخه 0.2 است");
        assert_eq!(visual("دو S3 Bucket است"), "دو tekcuB 3S است");
        // Letters of other left-to-right scripts, and accented ones, are runs too.
        assert_eq!(visual("افزوده شد: Москва"), "افزوده شد: авксоМ");
        assert_eq!(visual("افزوده شد: Café"), "افزوده شد: éfaC");
    }

    #[test]
    fn brackets_pair_onto_letters_and_mirror_in_flow() {
        // Brackets that close onto Latin letters join the run as a unit, and mirror
        // as well: the shaper mirrors every bracket of the line, the run's too.
        assert_eq!(visual("مجوز (CC BY 4.0) است"), "مجوز (0.4 YB CC) است");
        assert_eq!(visual("قالب {z}/{x}/{y} است"), "قالب {y}/{x}/{z} است");
        assert_eq!(visual("مرکاتور وب (WGS 84)"), "مرکاتور وب (48 SGW)");
        // A pair is resolved as one: with right-to-left text inside, both brackets
        // stay in the line's flow, and the Latin words inside are runs of their own.
        assert_eq!(visual("پنل (Symbology و GPU) است"), "پنل )ygolobmyS و UPG( است");
        // …and those around right-to-left text mirror in its flow.
        assert_eq!(visual("پنل (نماد) است"), "پنل )نماد( است");
    }

    #[test]
    fn lines_are_rewritten_each_on_their_own_strength() {
        assert_eq!(visual("پنل Symbology\nSymbology پنل"), "پنل ygolobmyS\nSymbology پنل");
        assert_eq!(visual("GPU\nرندر"), "GPU\nرندر");
    }

    #[test]
    fn long_lines_break_where_the_next_row_stays_back_to_front() {
        let chars = |s: &str| s.chars().count() as f32;
        // Every row of one word.
        assert_eq!(fit("الف بت ج", 2.0, &chars), "الف\nبت\nج");
        // A line that fits stays whole, in display form.
        assert_eq!(fit("پنل Symbology", 30.0, &chars), "پنل ygolobmyS");
        // A row that starts with a Latin word holds no right-to-left words, so
        // "Symbology" stands on a row of its own before "است"; the row before it
        // takes the room it fits.
        assert_eq!(fit("پنل خوب Symbology است", 8.0, &chars), "پنل خوب\nSymbology\nاست");
        // Text with no right-to-left letters is left to the toolkit.
        assert_eq!(fit("hello world", 2.0, &chars), "hello world");
    }

    #[test]
    fn a_message_of_digits_alone_is_put_in_display_form() {
        let chars = |s: &str| s.chars().count() as f32;
        // The toolkit lays out a line that starts with a Persian or Arabic digit back to front,
        // so a message of those digits alone is rewritten the way one that holds a letter is.
        assert_eq!(visual("۱۲۳"), "۳۲۱");
        assert_eq!(visual("١٢٣"), "٣٢١");
        assert_eq!(visual("۱۲۳\nabc"), "۳۲۱\nabc");
        assert_ne!(super::visual("۱۲۳"), "۱۲۳", "the form is marked, so it can be put back");
        assert_eq!(fit("۱۲۳ ۴۵۶", 30.0, &chars), "۶۵۴ ۳۲۱");
        // One digit reads the same either way; ASCII digits and left-to-right lines stay.
        assert_eq!(visual("۱"), "۱");
        assert_eq!(visual("123"), "123");
        assert_eq!(visual("abc ۱۲۳"), "abc ۱۲۳");
        assert_eq!(visual(""), "");
        // A line that holds a mark of its data's own stays as it is.
        assert_eq!(super::visual("\u{2063}۱۲۳"), "\u{2063}۱۲۳");
        assert!(super::has_rtl("۱۲۳") && super::has_rtl("١٢٣"));
        assert!(!super::has_rtl("123") && !super::has_rtl("abc"));
    }

    #[test]
    fn a_row_of_digits_alone_is_put_in_display_form() {
        let chars = |s: &str| s.chars().count() as f32;
        // Persian and Arabic digits are laid out back to front, with no letter beside them.
        assert_eq!(fit("سلام ۱۲۳", 4.0, &chars), "سلام\n۳۲۱");
        assert_eq!(fit("سلام ١٢٣", 4.0, &chars), "سلام\n٣٢١");
    }

    #[test]
    fn a_latin_row_keeps_the_digits_that_fit_on_it() {
        let chars = |s: &str| s.chars().count() as f32;
        // Digits in a row laid out front to back read in logical order, so only a right-to-left
        // letter ends such a row: the year stays on the row of "Natural Earth".
        assert_eq!(fit("سلامسلامسلام Natural Earth ۲۰۲۴", 18.0, &chars), "سلامسلامسلام\nNatural Earth ۲۰۲۴");
    }

    #[test]
    fn a_row_that_starts_with_a_latin_word_holds_no_rtl_words() {
        let chars = |s: &str| s.chars().count() as f32;
        // The row "Symbology است" would be laid out front to back and show "است"
        // backwards, so the Latin word stands on a row of its own.
        assert_eq!(fit("خوبتر Symbology است", 14.0, &chars), "خوبتر\nSymbology\nاست");
    }

    #[test]
    fn the_catalog_and_messages_show_in_display_form() {
        let fa = Lang::from_code("fa").unwrap();
        assert_eq!(tr(fa, "List S3 Bucket"), "فهرست باکت 3S");
        assert_eq!(tr(fa, "3D mesh"), "مش سه‌بعدی");
        // Placeholders are filled in logical order, then the message is displayed.
        // `fmt` reads the thread's current language, and a test thread starts in
        // English: pin it to Persian, and put it back for whoever runs next.
        set_current(fa);
        assert_eq!(fmt("Added: {names}", &[("names", "Cities")]), "افزوده شد: seitiC");
        set_current(Lang::EN);
    }
}
