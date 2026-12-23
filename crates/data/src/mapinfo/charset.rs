//! The character set of a MIF's text and its MID's: the one the header's `Charset` names.

use super::read;
use crate::dbf::DbfEncoding;
use crate::loss::{LossCode, Note};
use crate::{Dataset, ReadReport, Result};

/// The encoding of the character set a MIF's header names, by the names MapBasic's `CharSet` clause
/// takes. `None` for `Neutral`, which converts nothing, and for one RustGIS can't read.
fn encoding_of(charset: &str) -> Option<DbfEncoding> {
    let upper = charset.to_ascii_uppercase();
    let page = match upper.as_str() {
        "WINDOWSLATIN1" => "1252",
        "WINDOWSLATIN2" => "1250",
        "WINDOWSCYRILLIC" => "1251",
        "WINDOWSGREEK" => "1253",
        "WINDOWSTURKISH" => "1254",
        "WINDOWSHEBREW" => "1255",
        "WINDOWSARABIC" => "1256",
        "WINDOWSBALTICRIM" => "1257",
        "WINDOWSVIETNAMESE" => "1258",
        "WINDOWSTHAI" => "874",
        "WINDOWSJAPANESE" => "932",
        "WINDOWSSIMPCHINESE" => "936",
        "WINDOWSKOREAN" => "949",
        "WINDOWSTRADCHINESE" => "950",
        // The second is how GDAL writes it.
        "PACKEDEUCJAPANESE" | "PACKEDEUCJAPAESE" => "EUC-JP",
        "UTF-8" => "UTF-8",
        // `ISO8859_2`, `CodePage850`.
        other => match other.strip_prefix("ISO8859_") {
            Some(part) => return DbfEncoding::parse(&format!("8859-{part}")).ok(),
            None => other.strip_prefix("CODEPAGE")?,
        },
    };
    DbfEncoding::parse(page).ok()
}

/// The next word in a MIF header, with quoted strings as single words (quotes dropped),
/// returning its bytes without allocating the whole file.
fn next_header_word<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    while let Some(&b) = bytes.get(*pos) {
        if !b.is_ascii_whitespace() {
            break;
        }
        *pos += 1;
    }
    let &first = bytes.get(*pos)?;
    if first == b'"' {
        *pos += 1;
        let start = *pos;
        while let Some(&b) = bytes.get(*pos) {
            if b == b'"' {
                let word = bytes.get(start..*pos)?;
                *pos += 1;
                return Some(word);
            }
            *pos += 1;
        }
        return bytes.get(start..);
    }
    let start = *pos;
    while let Some(&b) = bytes.get(*pos) {
        if b.is_ascii_whitespace() || b == b'"' {
            break;
        }
        *pos += 1;
    }
    bytes.get(start..*pos)
}

/// The character set a MIF's header names (`Charset "WindowsLatin1"`), if any.
fn charset(mif: &[u8]) -> Option<String> {
    let mif = mif.strip_prefix(b"\xef\xbb\xbf").unwrap_or(mif);
    let mut pos = 0;
    while let Some(word) = next_header_word(mif, &mut pos) {
        if word.eq_ignore_ascii_case(b"COLUMNS") || word.eq_ignore_ascii_case(b"DATA") {
            return None;
        }
        if word.eq_ignore_ascii_case(b"CHARSET") {
            let value = next_header_word(mif, &mut pos)?;
            if value.eq_ignore_ascii_case(b"COLUMNS") || value.eq_ignore_ascii_case(b"DATA") {
                return None;
            }
            let capped = value.get(..value.len().min(256)).unwrap_or(value);
            return Some(String::from_utf8_lossy(capped).into_owned());
        }
    }
    None
}

/// Reads a MIF file's bytes and its MID's. Both are UTF-8, or else in the character set the MIF's
/// header names, or else in Windows-1252, which is said.
pub fn read_bytes(mif: &[u8], mid: Option<&[u8]>, name: &str) -> Result<(Dataset, ReadReport)> {
    if let (Ok(mif), Ok(mid)) = (std::str::from_utf8(mif), mid.map(std::str::from_utf8).transpose()) {
        return read(mif, mid, name);
    }
    let charset = charset(mif);
    let known = charset.as_deref().and_then(encoding_of);
    let assumed = known.is_none().then(|| {
        let why = match charset.as_deref() {
            None => "it names no character set".to_string(),
            Some(c) if c.eq_ignore_ascii_case("Neutral") => "it names no character set (\"Neutral\")".to_string(),
            Some(c) => format!("its character set '{}' isn't one RustGIS reads", c.chars().take(40).collect::<String>()),
        };
        Note::loss(
            LossCode::AssumedEncoding,
            format!("the file's text isn't UTF-8 and {why}: it is read as Windows-1252, so non-ASCII text may be wrong"),
        )
    });
    let encoding = known.unwrap_or(DbfEncoding::Standard(encoding_rs::WINDOWS_1252));
    let (mif, mif_lost) = encoding.decode_file(mif);
    let (mid, mid_lost) = mid.map(|m| encoding.decode_file(m)).unzip();
    let (ds, mut report) = read(&mif, mid.as_deref(), name)?;
    report.messages.extend(assumed);
    let lost = mif_lost + mid_lost.unwrap_or(0);
    if lost > 0 {
        let s = if lost == 1 { "" } else { "s" };
        let each = mid_lost.map(|mid_lost| format!(": {mif_lost} in the .mif, {mid_lost} in the .mid")).unwrap_or_default();
        report.messages.push(Note::loss(
            LossCode::ChangedEncoding,
            format!(
                "{lost} character{s} of the file's text couldn't be read as {} (its character set) and became a replacement character{each}",
                encoding.name()
            ),
        ));
    }
    Ok((ds, report))
}

#[cfg(test)]
mod tests {
    use crate::Value;
    use crate::loss::{LossCode, Notes};
    use crate::mapinfo::read_bytes;

    /// A MIF of one point with a text column, naming this character set, and its MID's row.
    fn named(charset: &str, text: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mif = format!("Version 300\n{charset}Delimiter \",\"\nColumns 1\n  name Char(40)\nData\nPoint 1 2\n");
        (mif.into_bytes(), [b"\"", text, b"\"\n"].concat())
    }

    /// The text a MIF naming this character set gives for these bytes, and what the read says.
    fn text(charset: &str, bytes: &[u8]) -> (String, Notes) {
        let (mif, mid) = named(charset, bytes);
        let (ds, report) = read_bytes(&mif, Some(&mid), "t").unwrap();
        (ds.features[0].attrs[0].to_string(), report.messages)
    }

    /// The notes of a loss of encoding, without the one of a missing coordinate system.
    fn encoding_codes(notes: &Notes) -> Vec<LossCode> {
        notes.iter().filter_map(|n| n.loss).filter(|c| matches!(c, LossCode::AssumedEncoding | LossCode::ChangedEncoding)).collect()
    }

    #[test]
    fn text_in_the_character_set_the_file_names() {
        let cases: [(&str, &[u8], &str); 15] = [
            ("WindowsCyrillic", b"\xcc\xee\xf1\xea\xe2\xe0", "Москва"),
            ("windowscyrillic", b"\xcc\xee\xf1\xea\xe2\xe0", "Москва"),
            ("WindowsJapanese", b"\x93\x8c\x8b\x9e", "東京"),
            ("PackedEUCJapanese", b"\xc5\xec\xb5\xfe", "東京"),
            ("WindowsSimpChinese", b"\xb1\xb1\xbe\xa9", "北京"),
            ("WindowsLatin2", b"\xa3\xf3d\x9f", "Łódź"),
            ("WindowsThai", b"\xe4\xb7\xc2", "ไทย"),
            ("ISO8859_2", b"\xa3\xf3d\xbc", "Łódź"),
            ("ISO8859_5", b"\xbc\xde\xe1\xda\xd2\xd0", "Москва"),
            ("CodePage850", b"Orl\x82ans", "Orléans"),
            ("CodePage866", b"\x8c\xae\xe1\xaa\xa2\xa0", "Москва"),
            ("WindowsLatin1", b"Caf\xe9 \x80", "Café €"),
            ("ISO8859_1", b"Caf\xe9 \x80", "Café €"),
            // A file that is UTF-8 is read as it is, whatever it names.
            ("UTF-8", "Москва".as_bytes(), "Москва"),
            ("WindowsLatin1", "Москва".as_bytes(), "Москва"),
        ];
        for (charset, bytes, expected) in cases {
            let (got, notes) = text(&format!("Charset \"{charset}\"\n"), bytes);
            assert_eq!(got, expected, "{charset}");
            assert!(encoding_codes(&notes).is_empty(), "{charset}: {notes:?}");
        }
    }

    #[test]
    fn a_long_text_is_read_to_its_end() {
        // Several of the pieces a file is decoded in, with a byte the set has no letter for in the last.
        let long = format!("x{}", "東京".repeat(40_000));
        let mut bytes = encoding_rs::SHIFT_JIS.encode(&long).0.into_owned();
        bytes.extend(b"\xff!");
        let (got, notes) = text("Charset \"WindowsJapanese\"\n", &bytes);
        assert!(got == format!("{long}\u{fffd}!"), "{} bytes", got.len());
        assert_eq!(encoding_codes(&notes), [LossCode::ChangedEncoding]);
    }

    #[test]
    fn a_character_set_assumed_is_said() {
        // None named, "Neutral" (no conversion) and one RustGIS can't read: Windows-1252, and it says so.
        for (line, said) in [
            ("", "it names no character set"),
            ("Charset \"Neutral\"\n", "it names no character set"),
            ("Charset \"LMBCS\"\n", "'LMBCS' isn't one RustGIS reads"),
        ] {
            let (got, notes) = text(line, b"Caf\xe9");
            assert_eq!(got, "Café", "{line}");
            assert_eq!(encoding_codes(&notes), [LossCode::AssumedEncoding], "{line}");
            assert!(notes.iter().any(|n| n.text.contains(said)), "{line}: {notes:?}");
            // Nothing is assumed of text that is ASCII or UTF-8.
            for plain in ["Cafe", "Café"] {
                assert!(encoding_codes(&text(line, plain.as_bytes()).1).is_empty(), "{line} {plain}");
            }
        }
        // A column's name isn't the header's clause.
        let mif = b"Version 300\nDelimiter \",\"\nColumns 1\n  charset Char(9)\nData\nText \"WindowsCyrillic\" 0 0 1 1\n";
        let (ds, report) = read_bytes(mif, Some(b"\"Caf\xe9\"\n"), "t").unwrap();
        assert_eq!(ds.features[0].attrs[0], Value::Text("Café".into()));
        assert_eq!(encoding_codes(&report.messages), [LossCode::AssumedEncoding]);
    }

    #[test]
    fn text_the_character_set_cannot_read_is_counted_once() {
        // 0xD2 and 0xAA are no characters in Windows-1253: one in the MIF's column name, two in the MID's row.
        let mif = b"Version 300\nCharset \"WindowsGreek\"\nDelimiter \",\"\nColumns 1\n  n\xd2 Char(9)\nData\nPoint 1 2\n";
        let (ds, report) = read_bytes(mif, Some(b"\"\xc1\xd2\xaa\"\n"), "t").unwrap();
        assert_eq!(ds.fields[0].name, "n\u{fffd}");
        assert_eq!(ds.features[0].attrs[0], Value::Text("Α\u{fffd}\u{fffd}".into()));
        assert_eq!(encoding_codes(&report.messages), [LossCode::ChangedEncoding]);
        let note = report.messages.iter().find(|n| n.loss == Some(LossCode::ChangedEncoding)).unwrap();
        assert!(note.text.contains("3 characters") && note.text.contains("1 in the .mif, 2 in the .mid"), "{note:?}");
    }

    #[test]
    fn literal_replacement_character_is_not_counted_as_malformed() {
        // Literal U+FFFD (EF BF BD) beside one invalid UTF-8 byte (FF): only the invalid byte counts.
        let (got, notes) = text("Charset \"UTF-8\"\n", b"\xef\xbf\xbd\xff");
        assert_eq!(got, "\u{fffd}\u{fffd}");
        assert_eq!(encoding_codes(&notes), [LossCode::ChangedEncoding]);
        let note = notes.iter().find(|n| n.loss == Some(LossCode::ChangedEncoding)).unwrap();
        assert!(note.text.contains("1 character ") && note.text.contains("0 in the .mif, 1 in the .mid"), "{note:?}");
    }

    #[test]
    fn charset_past_4096_bytes_of_header_is_read() {
        let padding = " ".repeat(5000);
        let (got, notes) = text(&format!("{padding}Charset \"WindowsCyrillic\"\n"), b"\xcc\xee\xf1\xea\xe2\xe0");
        assert_eq!(got, "Москва");
        assert!(encoding_codes(&notes).is_empty(), "{notes:?}");
    }
}
