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

/// Breaks `s` into display-form rows whose widths fit `max_width`. When `max_rows` is given,
/// stops once `max_rows + 1` rows exist (enough to know truncation is needed) and splits any
/// oversized single word on back-to-front lines in logical character order so an early row cannot
/// wrap across multiple physical rows in the toolkit. Without it, only a word with right-to-left
/// text is split.
fn fit_rows(s: &str, max_width: f32, max_rows: Option<usize>, width: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut rows = Vec::new();
    for line in s.split('\n') {
        if max_rows.is_some_and(|cap| rows.len() > cap) {
            break;
        }
        if back_to_front(line) {
            fit_line(line, max_width, max_rows, width, &mut rows);
        } else {
            rows.push(line.to_owned());
        }
    }
    rows
}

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
    fit_rows(s, max_width, None, width).join("\n")
}

/// Like [`fit`], capped to at most `max_rows` rows. When more rows are needed, the last kept row
/// ends with `…` at its logical end so the toolkit's back-to-front shaper paints the ellipsis at
/// the visual left rather than popping the logical start of the row.
#[must_use]
pub fn fit_max_rows(s: &str, max_width: f32, max_rows: usize, width: &dyn Fn(&str) -> f32) -> String {
    if max_rows == 0 || !has_rtl(s) || !max_width.is_finite() || max_width <= 0.0 {
        return fit(s, max_width, width);
    }
    let mut rows = fit_rows(s, max_width, Some(max_rows), width);
    if rows.len() <= max_rows {
        return rows.join("\n");
    }
    rows.truncate(max_rows);
    if let Some(last) = rows.last_mut() {
        let logical = rustgis_engine::data::display_marks::logical(last).unwrap_or_else(|| last.clone());
        *last = ellipsize_row(&logical, max_width, width);
    }
    rows.join("\n")
}

/// Appends `…` at the logical end of `logical` and trims from the logical end until the display
/// form fits `max_width`.
fn ellipsize_row(logical: &str, max_width: f32, width: &dyn Fn(&str) -> f32) -> String {
    let shape = |candidate: String| {
        if back_to_front(&candidate) { visual_line(&candidate) } else { candidate }
    };
    let full = shape(format!("{logical}…"));
    if width(&full) <= max_width {
        return full;
    }
    let words: Vec<&str> = logical.split(' ').collect();
    for end in (1..words.len()).rev() {
        let candidate = shape(format!("{}…", words[..end].join(" ")));
        if width(&candidate) <= max_width {
            return candidate;
        }
    }
    if let Some(first) = words.first() {
        for (byte_idx, _) in first.char_indices().rev() {
            if byte_idx == 0 {
                break;
            }
            let candidate = shape(format!("{}…", &first[..byte_idx]));
            if width(&candidate) <= max_width {
                return candidate;
            }
        }
    }
    "…".to_owned()
}

/// Splits one oversized word across rows in logical character order so each row fits `max_width`
/// (taking at least one character per row), stopping once `max_rows` is exceeded. Without a row cap,
/// a row ends after an underscore or hyphen where it can. An LTR-start continuation slice is split
/// before its first RTL letter so front-to-back rows never carry RTL letters.
fn push_oversized_word(mut rest: &str, max_width: f32, max_rows: Option<usize>, width: &dyn Fn(&str) -> f32, rows: &mut Vec<String>) {
    let shape = |chunk: &str| {
        if back_to_front(chunk) { visual_line(chunk) } else { chunk.to_owned() }
    };
    while !rest.is_empty() {
        if max_rows.is_some_and(|cap| rows.len() > cap) {
            break;
        }
        // Only as much of the word as is wider than the row, so its rest isn't measured for every row.
        let mut take = 32usize;
        let chunk = loop {
            let near = rest.char_indices().nth(take).and_then(|(i, _)| rest.get(..i)).unwrap_or(rest);
            let chunk = if !back_to_front(near)
                && let Some(rtl_pos) = near
                    .char_indices()
                    .find(|&(_, c)| {
                        let mut buf = [0u8; 4];
                        has_rtl_letter(c.encode_utf8(&mut buf))
                    })
                    .map(|(i, _)| i)
                && rtl_pos > 0
            {
                near.get(..rtl_pos).unwrap_or(near)
            } else {
                near
            };
            if near.len() == rest.len() || chunk.len() < near.len() || width(&shape(chunk)) > max_width {
                break chunk;
            }
            take = take.saturating_mul(2);
        };
        let whole = shape(chunk);
        if width(&whole) <= max_width {
            rows.push(whole);
            let Some(tail) = rest.get(chunk.len()..) else {
                break;
            };
            rest = tail;
            continue;
        }
        let ends: Vec<usize> = chunk.char_indices().skip(1).map(|(i, _)| i).chain(std::iter::once(chunk.len())).collect();
        let mut lo = 0usize;
        let mut hi = ends.len();
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            let Some(&byte_end) = ends.get(mid) else {
                break;
            };
            let Some(prefix) = chunk.get(..byte_end) else {
                break;
            };
            if width(&shape(prefix)) <= max_width {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let Some(&cut) = ends.get(lo) else {
            break;
        };
        // After the last underscore or hyphen in the row's second half, as letters cut apart lose their
        // joined forms. Not with a row cap, where a shorter row could cut off text that fits.
        let separator =
            chunk.get(..cut).and_then(|head| head.rfind(['_', '-'])).filter(|&i| i > 0 && max_rows.is_none() && (i + 1) * 2 >= cut);
        let cut = separator.map_or(cut, |i| i + 1);
        let (Some(head), Some(tail)) = (chunk.get(..cut), rest.get(cut..)) else {
            break;
        };
        rows.push(shape(head));
        rest = tail;
    }
}

/// One line of [`fit`] or [`fit_max_rows`]: rows of whole words that fit, each in display form. An
/// oversized single word is split in logical character order when `max_rows` is given or it has
/// right-to-left text; the toolkit breaks a left-to-right one in order by itself.
fn fit_line(line: &str, max_width: f32, max_rows: Option<usize>, width: &dyn Fn(&str) -> f32, rows: &mut Vec<String>) {
    let words: Vec<&str> = line.split(' ').collect();
    let mut start = 0;
    while start < words.len() {
        if max_rows.is_some_and(|cap| rows.len() > cap) {
            break;
        }
        // The widest run of words that fits, always at least one word: a single
        // word wider than the row goes on one of its own or splits.
        let mut end = start + 1;
        while end < words.len() && width(&visual_line(&words[start..=end].join(" "))) <= max_width {
            end += 1;
        }
        if end == start + 1
            && let Some(&word) = words.get(start)
            && (max_rows.is_some() || back_to_front(word) || has_rtl_letter(word))
            && width(&visual_line(word)) > max_width
        {
            push_oversized_word(word, max_width, max_rows, width, rows);
            start += 1;
            continue;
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
    fn a_toast_line_broken_to_its_width_starts_with_its_first_words() {
        // A notice may arrive in display or logical form; in an Arabic-script interface, a label's
        // own wrapping would fill the rows from the end of the sentence, so the first row would
        // hold the last words.
        let logical = "لایه انتخاب شده هیچ ویژگی ندارد و خروجی خالی است";
        let mixed = "تهران (1) could not be exported";
        let shown = crate::i18n::display(logical);
        let width = |row: &str| painted(row).chars().count() as f32;
        // Outside an Arabic-script interface, text with Persian words (e.g. a layer name) stays
        // untouched, matching `i18n::shaped`.
        set_current(Lang::EN);
        assert_eq!(crate::i18n::fit_display(mixed, 10.0, &width), mixed);
        assert_eq!(crate::i18n::fit_display(&shown, 20.0, &width), shown);

        let fa = Lang::from_code("fa").unwrap();
        set_current(fa);
        let from_display = painted(&crate::i18n::fit_display(&shown, 20.0, &width));
        let from_logical = painted(&crate::i18n::fit_display(logical, 20.0, &width));
        let english = crate::i18n::fit_display("A long English notice", 5.0, &width);
        set_current(Lang::EN);

        for rows in [from_display, from_logical] {
            let rows: Vec<&str> = rows.split('\n').collect();
            assert!(rows.len() >= 2, "{rows:?}");
            assert!(rows.iter().all(|row| width(row) <= 20.0), "{rows:?}");
            // Row 1 holds the first words, and the rows together are the whole sentence in order.
            assert!(rows[0].starts_with("لایه انتخاب"), "{rows:?}");
            assert_eq!(rows.join(" "), logical);
        }
        // Left-to-right text is left to the label.
        assert_eq!(english, "A long English notice");
    }

    #[test]
    fn a_three_row_persian_toast_caps_to_two_rows_with_ellipsis_at_logical_end() {
        let logical = "لایه انتخاب شده هیچ ویژگی ندارد و خروجی خالی است و باید بررسی شود";
        let chars = |row: &str| painted(row).chars().count() as f32;
        let full = painted(&super::fit(logical, 20.0, &chars));
        let full_rows: Vec<&str> = full.split('\n').collect();
        assert!(full_rows.len() >= 3, "{full_rows:?}");
        let fitted = painted(&super::fit_max_rows(logical, 20.0, 2, &chars));
        let rows: Vec<&str> = fitted.split('\n').collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| chars(row) <= 20.0), "{rows:?}");
        assert_eq!(rows[0], full_rows[0]);
        // Row 2 keeps its logical first word and puts the ellipsis at its logical end.
        let row2_first_word = full_rows[1].split(' ').next().unwrap();
        assert!(rows[1].starts_with(row2_first_word), "{rows:?}");
        assert!(rows[1].ends_with('…'), "{rows:?}");
    }

    #[test]
    fn fit_max_rows_splits_oversized_rtl_words_in_logical_order() {
        let chars = |row: &str| painted(row).chars().count() as f32;
        let long_word = "تهران".repeat(20);
        for input in [long_word.clone(), format!("{long_word} بعدی پایان")] {
            let fitted = painted(&super::fit_max_rows(&input, 10.0, 2, &chars));
            let rows: Vec<&str> = fitted.split('\n').collect();
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert!(rows.iter().all(|row| chars(row) <= 10.0), "{rows:?}");
            assert_eq!(rows[0], "تهرانتهران", "row 1 should keep logical prefix: {rows:?}");
            assert!(rows[1].starts_with("تهران"), "row 2 should continue in logical order: {rows:?}");
            assert!(rows[1].ends_with('…'), "row 2 should end with logical-end ellipsis: {rows:?}");
        }

        // A row is filled past an underscore, as one more row would cut off text that fits.
        let separated = format!("ابجد_{}", "ه".repeat(15));
        assert_eq!(painted(&super::fit_max_rows(&separated, 10.0, 2, &chars)).replace('\n', ""), separated);

        // An LTR-start continuation inside an oversized mixed-script word ends before its first RTL
        // letter so no front-to-back row holds RTL letters (even when the LTR head itself wraps).
        let mixed_short_ltr = "تهرانتهرانABسلام";
        let fitted = painted(&super::fit_max_rows(mixed_short_ltr, 10.0, 3, &chars));
        assert_eq!(fitted, "تهرانتهران\nAB\nسلام");

        let mixed_long_ltr = "تهرانتهرانABCDEFGHIJKLMNOسلام";
        let fitted = painted(&super::fit_max_rows(mixed_long_ltr, 10.0, 4, &chars));
        assert_eq!(fitted, "تهرانتهران\nABCDEFGHIJ\nKLMNO\nسلام");
    }

    /// The toolkit would fill the rows of a word too wide for its row from the word's end.
    #[test]
    fn fit_splits_an_oversized_rtl_word_in_logical_order() {
        let logical_row = |row: &str| rustgis_engine::data::display_marks::logical(row).unwrap_or_else(|| row.to_owned());
        let chars = |t: &str| painted(t).chars().count() as f32;
        let word = format!("آغازین_{}پایان", "ارتفاع_".repeat(20));
        let fitted = painted(&super::fit(&format!("نقشه {word} (نیست)"), 10.0, &chars));
        let rows: Vec<&str> = fitted.split('\n').collect();
        assert!(rows.iter().all(|r| r.chars().count() <= 10), "{rows:?}");
        assert_eq!(rows[1..rows.len() - 1].concat(), word);
        assert!(rows[1..rows.len() - 2].iter().all(|r| r.ends_with('_')), "{rows:?}");
        // A row ends after a hyphen too…
        assert_eq!(painted(&super::fit("تهران-شمال-غرب", 8.0, &chars)), "تهران-\nشمال-غرب");
        // …but not after one near its start, which would add a row.
        for word in [format!("_{}", "ه".repeat(19)), format!("ابجد_{}", "ه".repeat(15))] {
            assert_eq!(painted(&super::fit(&word, 10.0, &chars)).split('\n').map(|r| r.chars().count()).collect::<Vec<_>>(), [10, 10]);
        }
        assert_eq!(painted(&super::fit("ا _abcdefgه", 2.0, &chars)), "ا\n_a\nbc\nde\nfg\nه");
        // A word with neither is cut between its letters.
        assert_eq!(painted(&super::fit("الف بت ج", 2.0, &chars)), "ال\nف\nبت\nج");
        // Persian digits alone are laid out back to front too.
        assert_eq!(super::fit("۱۲۳۴۵۶", 4.0, &chars).split('\n').map(logical_row).collect::<Vec<_>>(), ["۱۲۳۴", "۵۶"]);
        // A left-to-right word reads in order however the toolkit breaks it.
        assert_eq!(painted(&super::fit("نقشه elevation_model_2023", 10.0, &chars)), "نقشه\nelevation_model_2023");
    }

    #[test]
    fn splitting_an_oversized_word_measures_in_proportion_to_its_length() {
        let measured = std::cell::Cell::new(0usize);
        let chars = |row: &str| {
            let n = painted(row).chars().count();
            measured.set(measured.get() + n);
            n as f32
        };
        let word = "تهران".repeat(1000);
        assert_eq!(painted(&super::fit(&word, 10.0, &chars)).replace('\n', ""), word);
        assert!(measured.get() < 30 * word.chars().count(), "measured {} characters", measured.get());
    }

    #[test]
    fn fit_max_rows_stops_measuring_past_the_row_cap() {
        let calls = std::cell::Cell::new(0usize);
        let chars = |row: &str| {
            calls.set(calls.get() + 1);
            painted(row).chars().count() as f32
        };
        let long_notice = vec!["تهران"; 300].join(" ");
        let fitted = painted(&super::fit_max_rows(&long_notice, 15.0, 2, &chars));
        let rows: Vec<&str> = fitted.split('\n').collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[1].ends_with('…'), "{rows:?}");
        assert!(calls.get() < 40, "expected early stop past max_rows, measured {} times", calls.get());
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
        // Whole words, one to a row. `fit_splits_an_oversized_rtl_word_in_logical_order` has the narrower row.
        assert_eq!(fit("الف بت ج", 3.0, &chars), "الف\nبت\nج");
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
