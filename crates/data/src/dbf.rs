//! Shared Shapefile character encoding selection for whole-file and streamed reads.

use encoding_rs as rs;
use shapefile::dbase::{CodePageMark, UnicodeLossy, encoding::DynEncoding};

const MAX_CPG_BYTES: usize = 1024;

/// Keep the selection thread-safe; dbase's dynamic decoder is created per read because it
/// is `Send` but not `Sync`, whereas feature sources can be shared between readers.
#[derive(Clone, Copy)]
pub(crate) enum DbfEncoding {
    Standard(&'static rs::Encoding),
    Oem(CodePageMark),
    Utf8,
}

impl DbfEncoding {
    /// Create a per-read decoder, preserving leading U+FEFF and replacing malformed
    /// bytes for UTF-8 field names and values regardless of the metadata source.
    pub(crate) fn decoder(&self) -> DynEncoding {
        match self {
            // DBF fields are not standalone files: preserve a leading U+FEFF as
            // content instead of letting EncodingRs strip it as a UTF-8 signature.
            Self::Standard(encoding) if *encoding == rs::UTF_8 => UnicodeLossy.into(),
            Self::Standard(encoding) => shapefile::dbase::encoding::EncodingRs::from(*encoding).into(),
            Self::Oem(mark) => mark.to_encoding().unwrap_or_else(|| UnicodeLossy.into()),
            Self::Utf8 => UnicodeLossy.into(),
        }
    }

    /// Decode a streamed character field and detect replacements in the same pass.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn decode_reported<'a>(
        &self,
        bytes: &'a [u8],
        decoder: &dyn shapefile::dbase::Encoding,
    ) -> (std::borrow::Cow<'a, str>, bool) {
        match self {
            Self::Standard(encoding) if *encoding != rs::UTF_8 => {
                let (text, _, malformed) = encoding.decode(bytes);
                (text, malformed && !bytes.is_ascii())
            }
            // Preserve a leading U+FEFF, and distinguish invalid bytes from a literal U+FFFD.
            Self::Standard(_) | Self::Utf8 => match std::str::from_utf8(bytes) {
                Ok(text) => (text.into(), false),
                Err(_) => (String::from_utf8_lossy(bytes), true),
            },
            Self::Oem(_) => (decoder.decode(bytes).unwrap_or_else(|_| String::from_utf8_lossy(bytes)), false),
        }
    }

    /// Decode a whole text file, and count the malformed sequences its decoder replaced with U+FFFD.
    /// A single-byte set may pass a byte it has no letter for as a control character, which isn't
    /// counted. The bytes are taken as they are: in a code page a byte order mark is ordinary
    /// letters. Literal U+FFFD characters already in the file aren't counted.
    pub(crate) fn decode_file(&self, bytes: &[u8]) -> (String, usize) {
        use shapefile::dbase::Encoding as _;
        match self {
            Self::Standard(encoding) => decode_in_pieces(encoding, bytes),
            Self::Oem(_) => (self.decoder().decode(bytes).unwrap_or_else(|_| String::from_utf8_lossy(bytes)).into_owned(), 0),
            Self::Utf8 => decode_in_pieces(rs::UTF_8, bytes),
        }
    }

    /// Whether `text` holds bytes this encoding can't read. Its decoder puts U+FFFD in place of
    /// them without a word, so the read counts them itself ([`not_utf8`]). It asks the decoder
    /// `dbase` calls, so a count is of the values that were replaced. A DOS page gives every
    /// byte a character, so nothing is.
    pub(crate) fn malformed(&self, text: &[u8]) -> bool {
        match self {
            Self::Standard(encoding) if *encoding != rs::UTF_8 => !text.is_ascii() && encoding.decode(text).2,
            Self::Standard(_) | Self::Utf8 => std::str::from_utf8(text).is_err(),
            Self::Oem(_) => false,
        }
    }

    /// The name of the encoding, for the notices of text it can't read.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Standard(encoding) => encoding.name(),
            Self::Oem(_) => "a DOS code page",
            Self::Utf8 => "UTF-8",
        }
    }

    pub(crate) fn parse(name: &str) -> crate::Result<Self> {
        if name.len() <= MAX_CPG_BYTES
            && let Some(encoding) = Self::from_name(name.trim())
        {
            return Ok(encoding);
        }
        Err(crate::DataError::Format(
            "unsupported dBASE encoding; use an ASCII-compatible WHATWG encoding name (such as UTF-8, Shift_JIS, GBK, EUC-KR, Big5 or windows-1252) or code page 437, 850, 852, 861, 865, 866, 874, 932, 936, 949, 950, 10000, 10007, 1250–1258 or 65001".into(),
        ))
    }

    fn from_number(number: u16) -> Option<Self> {
        // DOS 437, 850, 852, 861 and 865 go to dbase's OEM adapter; DOS 866 and the other pages
        // decoded here keep encoding_rs, because dbase's yore adapter is strict for those and can
        // discard records containing malformed text. Any other page isn't decoded (`None`).
        let encoding = match number {
            437 => return Some(Self::Oem(CodePageMark::CP437)),
            850 => return Some(Self::Oem(CodePageMark::CP850)),
            852 => return Some(Self::Oem(CodePageMark::CP852)),
            861 => return Some(Self::Oem(CodePageMark::CP861)),
            865 => return Some(Self::Oem(CodePageMark::CP865)),
            866 => rs::IBM866,
            874 => rs::WINDOWS_874,
            932 => rs::SHIFT_JIS,
            936 => rs::GBK,
            949 => rs::EUC_KR,
            950 => rs::BIG5,
            10000 => rs::MACINTOSH,
            // WHATWG's x-mac-cyrillic is Mac Ukrainian (10017): the same Cyrillic letters as
            // Mac Cyrillic, and the nearest encoding there is.
            10007 => rs::X_MAC_CYRILLIC,
            1250..=1258 => return Self::from_label(&format!("windows-{number}")),
            65001 => rs::UTF_8,
            _ => return None,
        };
        Some(Self::Standard(encoding))
    }

    fn from_label(label: &str) -> Option<Self> {
        // dbase's name lookup with both decoder features enabled falls back to CP1252
        // for unknown labels. Resolve explicitly so unusable metadata is reported.
        let encoding = rs::Encoding::for_label(label.as_bytes())?;
        // UTF-16 and replacement encodings cannot represent DBF's ASCII padding and
        // NUL-terminated field names. Treat these labels as unsupported metadata.
        encoding.is_ascii_compatible().then_some(Self::Standard(encoding))
    }

    fn from_name(name: &str) -> Option<Self> {
        let upper = name.to_ascii_uppercase();
        if let Some(suffix) = upper.strip_prefix("8859") {
            return Self::from_label(&format!("iso-8859-{}", suffix.strip_prefix('-').unwrap_or(suffix)));
        }
        let prefixed = ["CP", "IBM", "OEM", "WINDOWS", "ANSI"].into_iter().find_map(|prefix| upper.strip_prefix(prefix));
        let number = match prefixed {
            Some(suffix) => suffix.strip_prefix('-').unwrap_or(suffix).trim(),
            None => &upper,
        }
        .parse::<u16>();
        match number {
            Ok(number) => Self::from_number(number),
            Err(_) => Self::from_label(&upper),
        }
    }
}

/// Decode a whole file's `bytes`, and count the malformed sequences replaced with U+FFFD. They go
/// through a small buffer, as a decoder given a whole file takes three bytes of memory for each of
/// its bytes.
fn decode_in_pieces(encoding: &'static rs::Encoding, bytes: &[u8]) -> (String, usize) {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let mut piece = String::with_capacity(1 << 16);
    let (mut text, mut lost, mut rest) = (String::with_capacity(bytes.len()), 0usize, bytes);
    loop {
        let (result, read) = decoder.decode_to_string_without_replacement(rest, &mut piece, true);
        text.push_str(&piece);
        piece.clear();
        rest = rest.get(read..).unwrap_or_default();
        match result {
            rs::DecoderResult::InputEmpty => return (text, lost),
            rs::DecoderResult::OutputFull => {}
            rs::DecoderResult::Malformed(_, _) => {
                text.push('\u{fffd}');
                lost += 1;
            }
        }
    }
}

/// The code page a `.dbf`'s language driver ID (byte 29) names: the language driver table as GDAL's
/// Shapefile driver reads it (#1079), with dbase's own entries. `0x57`, which GDAL reads as
/// ISO-8859-1, is Windows-1252, its superset, as the shapefile code page documentation has it.
/// `None` for an ID no table names.
fn ldid_code_page(ldid: u8) -> Option<u16> {
    Some(match ldid {
        0x01 | 0x09 | 0x0B | 0x0D | 0x0F | 0x11 | 0x15 | 0x18 | 0x19 | 0x1B => 437,
        0x02 | 0x0A | 0x0E | 0x10 | 0x12 | 0x14 | 0x16 | 0x1A | 0x1D | 0x25 | 0x37 => 850,
        0x03 | 0x57 | 0x58 | 0x59 => 1252,
        0x04 => 10000,
        0x08 | 0x17 | 0x66 => 865,
        0x13 | 0x7B => 932,
        0x1C | 0x6C => 863,
        0x1F | 0x22 | 0x23 | 0x40 | 0x64 | 0x87 => 852,
        0x24 => 860,
        0x26 | 0x65 => 866,
        0x4D | 0x7A => 936,
        0x4E | 0x79 => 949,
        0x4F | 0x78 => 950,
        0x50 | 0x7C => 874,
        0x67 => 861,
        0x68 => 895,
        0x69 => 620,
        0x6A | 0x86 => 737,
        0x6B | 0x88 => 857,
        0x7D => 1255,
        0x7E => 1256,
        0x96 => 10007,
        0x97 => 10029,
        0xC8 => 1250,
        0xC9 => 1251,
        0xCA => 1254,
        0xCB => 1253,
        0xCC => 1257,
        0xF0 => 65001,
        _ => return None,
    })
}

/// Selects a supported CPG, otherwise the language driver and then UTF-8.
/// Unusable declarations and unsupported nonzero drivers add their existing fallback notes.
pub(crate) fn encoding(cpg: Option<&[u8]>, ldid: u8, notes: &mut crate::loss::Notes) -> DbfEncoding {
    if let Some(encoding) = cpg_encoding(cpg) {
        return encoding;
    }
    // A `.cpg` that can't be used: the file's own language driver gives the encoding, and then
    // nothing is assumed; without one it is UTF-8, assumed. One that names a code page RustGIS
    // can't read is said below, as assumed, on its own.
    let page = (ldid != 0).then(|| ldid_code_page(ldid)).flatten();
    let resolved = page.and_then(DbfEncoding::from_number);
    if cpg.is_some() {
        let text = "unsupported or empty .cpg; using the .dbf code page, or UTF-8 if unavailable";
        notes.push(if ldid == 0 {
            crate::loss::Note::loss(crate::loss::LossCode::AssumedEncoding, text)
        } else {
            crate::loss::Note::plain(text)
        });
    }
    // No language driver: UTF-8, as it always was, without a note.
    if ldid == 0 {
        return DbfEncoding::Utf8;
    }
    if let Some(encoding) = resolved {
        return encoding;
    }
    let named = page.map_or_else(String::new, |p| match page_name(p) {
        Some(name) => format!(" (code page {p}, {name})"),
        None => format!(" (code page {p})"),
    });
    notes.push(crate::loss::Note::loss(
        crate::loss::LossCode::AssumedEncoding,
        format!("unsupported .dbf code page 0x{ldid:02X}{named}; using UTF-8"),
    ));
    DbfEncoding::Utf8
}

/// The name of a code page a language driver may name and RustGIS can't decode, for the note.
fn page_name(page: u16) -> Option<&'static str> {
    Some(match page {
        620 => "DOS Polish (Mazovia)",
        737 => "DOS Greek",
        857 => "DOS Turkish",
        860 => "DOS Portuguese",
        863 => "DOS French Canadian",
        895 => "DOS Czech (Kamenický)",
        10029 => "Mac Central European",
        _ => return None,
    })
}

/// Advice in a loss notice for DBF text that could not be decoded.
pub(crate) const ENCODING_HINT: &str = "if the file uses another code page, supply it with encoding or a .cpg file";

/// What opening a `.dbf` says of its field names that aren't valid in its `encoding` ([`not_utf8`]),
/// naming the first five by their column (from 1). `None` when there are none.
pub(crate) fn not_utf8_names_note(columns: &[usize], encoding: &str) -> Option<crate::loss::Note> {
    let (what, label) = match columns.len() {
        0 => return None,
        1 => (format!("1 field name isn't valid {encoding} and was"), "field"),
        n => (format!("{n} field names aren't valid {encoding} and were"), "fields"),
    };
    let named: Vec<String> = columns.iter().take(5).map(usize::to_string).collect();
    let more = if columns.len() > 5 { format!(" and {} more", columns.len() - 5) } else { String::new() };
    let text =
        format!("{what} read with U+FFFD in place of the bytes that can't be read, in {label} {}{more}; {ENCODING_HINT}", named.join(", "));
    Some(crate::loss::Note::loss(crate::loss::LossCode::ChangedEncoding, text))
}

/// What a `.dbf` holds that isn't valid in its `encoding`: which of its field names (by column, from
/// 1), and for each column by its position how many of its text values. `dbase` reads them with
/// U+FFFD in place of those bytes and doesn't say so. They are counted on the bytes, since U+FFFD in
/// the text read can also be what the file holds. The values are the ones `dbase` decodes as text: a
/// character (`C`) column's, up to a NUL, in the rows the header counts that aren't marked deleted
/// (a row the read then leaves out as unreadable is counted too). It doesn't look at Cancel: it is
/// one pass over a file that is read whole, so of at most [`crate::io::max_bytes`].
pub(crate) fn not_utf8(dbf: &[u8], encoding: &DbfEncoding) -> (Vec<usize>, Vec<usize>) {
    let mut count = NotUtf8::new(dbf, encoding);
    for row in dbf.get(count.header_len..).unwrap_or(&[]).chunks_exact(count.row_len).take(count.rows) {
        count.row(row, encoding);
    }
    count.finish()
}

/// [`not_utf8`]'s count, a row at a time, for a `.dbf` read as a stream: made from its header, then
/// given each row of [`NotUtf8::row_len`] bytes from [`NotUtf8::header_len`] on, up to
/// [`NotUtf8::rows`] of them.
pub(crate) struct NotUtf8 {
    pub header_len: usize,
    pub row_len: usize,
    pub rows: usize,
    names: Vec<usize>,
    /// Each column's width, and whether its values are text.
    columns: Vec<(usize, bool)>,
    values: Vec<usize>,
}

impl NotUtf8 {
    /// From the start of a `.dbf`, its header at least (as much as the file holds).
    pub(crate) fn new(head: &[u8], encoding: &DbfEncoding) -> Self {
        let header_len = usize::from(u16::from_le_bytes([head.get(8).copied().unwrap_or(0), head.get(9).copied().unwrap_or(0)]));
        let rows = head.get(4..8).and_then(|b| <[u8; 4]>::try_from(b).ok()).map_or(0, |b| u32::from_le_bytes(b) as usize);
        let mut names = Vec::new();
        let mut columns = Vec::new();
        for start in (32..header_len.min(head.len())).step_by(32) {
            let Some(d) = head.get(start..start + 32).filter(|d| d.first() != Some(&0x0D)) else { break };
            if d.get(..11).is_some_and(|name| malformed(encoding, name)) {
                names.push(columns.len() + 1);
            }
            columns.push((usize::from(d.get(16).copied().unwrap_or(0)), d.get(11) == Some(&b'C')));
        }
        let row_len = 1 + columns.iter().map(|(len, _)| len).sum::<usize>();
        NotUtf8 { header_len, row_len, rows, names, values: vec![0; columns.len()], columns }
    }

    /// Counts the text values of one row that aren't valid; a row marked deleted isn't looked at.
    pub(crate) fn row(&mut self, row: &[u8], encoding: &DbfEncoding) {
        if row.first() == Some(&b'*') {
            return;
        }
        let mut at = 1;
        for ((len, text), count) in self.columns.iter().zip(&mut self.values) {
            if *text && row.get(at..at + len).is_some_and(|value| malformed(encoding, value)) {
                *count += 1;
            }
            at += len;
        }
    }

    /// The columns (from 1) whose field names aren't valid in the encoding.
    pub(crate) fn names(&self) -> &[usize] {
        &self.names
    }

    /// Takes each column's count of invalid text values, leaving the counter empty.
    pub(crate) fn take_values(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.values)
    }

    /// The field names, by column, and each column's count of values.
    pub(crate) fn finish(self) -> (Vec<usize>, Vec<usize>) {
        (self.names, self.values)
    }
}

/// Whether `text`, up to a NUL, isn't valid in `encoding`.
fn malformed(encoding: &DbfEncoding, text: &[u8]) -> bool {
    encoding.malformed(text.split(|b| *b == 0).next().unwrap_or(&[]))
}

/// Makes a `.dbf` header's last-update date (bytes 1–3: years since 1900, month, day) one `dbase`
/// accepts, so a writer that leaves it zero doesn't make the file unreadable (#1272). Nothing reads
/// the date, so a placeholder (1 January of its year) is all it takes; a real date is kept.
pub(crate) fn readable_header_date(dbf: &mut [u8]) {
    if let Some([month, day]) = dbf.get_mut(2..4)
        && (!(1..=12).contains(month) || !(1..=31).contains(day))
    {
        (*month, *day) = (1, 1);
    }
}

/// Marks a `.dbf`'s date (`D`) columns as character columns in its header, so `dbase` hands their
/// bytes over as text for [`date`] to read instead of failing the whole record on a date it can't
/// read (`20260230`, `00000000`). Returns the positions of those columns.
pub(crate) fn dates_as_text(dbf: &mut [u8]) -> Vec<usize> {
    retype_columns(dbf, b'D', b'C')
}

/// Marks a `.dbf`'s number columns (`N` and `F`) as character columns in its header, so `dbase`
/// hands their text over for [`number`] to read. It would fail the whole record, and the shape with
/// it, on one that isn't a number (`12,50`), and read an `F` column only as an `f32`, which rounds
/// `1809878594` to `1809878656` and a latitude after its seventh digit. Returns the positions of
/// those columns.
pub(crate) fn numbers_as_text(dbf: &mut [u8]) -> Vec<usize> {
    let mut columns = retype_columns(dbf, b'N', b'C');
    columns.extend(retype_columns(dbf, b'F', b'C'));
    columns
}

/// The number a `.dbf`'s number column holds as `text`: `Ok(None)` when it is blank, or filled with
/// asterisks, as a number that doesn't fit its column is often written; `Err` when it isn't one.
pub(crate) fn number(text: &str) -> Result<Option<f64>, ()> {
    let text = text.trim_matches(' ');
    if text.bytes().all(|b| b == b'*') {
        return Ok(None);
    }
    text.parse().map(Some).map_err(|_| ())
}

/// The number of decimal places declared for each field in the `.dbf` header.
pub(crate) fn field_decimals(dbf: &[u8]) -> Vec<u8> {
    let header_len = usize::from(u16::from_le_bytes([dbf.get(8).copied().unwrap_or(0), dbf.get(9).copied().unwrap_or(0)]));
    let mut decimals = Vec::new();
    for start in (32..header_len.min(dbf.len())).step_by(32) {
        if dbf.get(start).is_none_or(|b| *b == 0x0D) {
            break;
        }
        decimals.push(dbf.get(start + 17).copied().unwrap_or(0));
    }
    decimals
}

/// Marks the date-time columns (`T`, and dBASE 7's `@`) as currency in the header, and returns their
/// positions: the reader then gives a value's 8 bytes as they are, where its own date-times end the
/// read at a blank one. [`moment`] reads them.
pub(crate) fn moments_as_currency(dbf: &mut [u8]) -> Vec<usize> {
    let mut columns = retype_columns(dbf, b'T', b'Y');
    columns.extend(retype_columns(dbf, b'@', b'Y'));
    columns
}

/// What a `.dbf` column holds that is never read, by its type letter and length: a memo or binary
/// data, kept in another file (`.dbt`, `.fpt`) by its place there.
pub(crate) fn unread_kind(ty: u8, len: usize) -> Option<&'static str> {
    match ty.to_ascii_uppercase() {
        b'M' => Some("memo"),
        b'G' | b'P' => Some("binary"),
        // (Eight bytes are Visual FoxPro's double.)
        b'B' if len != 8 => Some("binary"),
        b'T' | b'@' if len != 8 => Some("date and time"),
        _ => None,
    }
}

/// Says the columns [`unread_kind`] leaves empty, each with its kind.
pub(crate) fn unread_columns_note(columns: &[(String, String)]) -> Option<crate::loss::Note> {
    crate::source::columns_note(columns, ["isn't read: its values are empty", "aren't read: their values are empty"])
}

/// Marks the columns that are never read ([`unread_kind`]) as logical in the header, and returns
/// their positions and kinds: dBASE's reader would refuse the file for them, or every record.
pub(crate) fn unread_as_logical(dbf: &mut [u8]) -> Vec<(usize, &'static str)> {
    let mut changed = Vec::new();
    each_column(dbf, |k, column| {
        let (Some(ty), Some(len)) = (column.get(11).copied(), column.get(16).copied()) else { return };
        if let (Some(kind), Some(ty)) = (unread_kind(ty, usize::from(len)), column.get_mut(11)) {
            *ty = b'L';
            changed.push((k, kind));
        }
    });
    changed
}

/// A currency (`Y`) field's value: a whole number of ten-thousandths. `None` when it's blank.
pub(crate) fn currency(field: [u8; 8]) -> Option<f64> {
    (field != [b' '; 8]).then(|| i64::from_le_bytes(field) as f64 / 10_000.0)
}

/// A date-time (`T`, `@`) field's value: the Julian day, then the milliseconds since midnight.
/// `Ok(None)` when it's blank or all zeros, and `Err(())` when it isn't a date and time.
pub(crate) fn moment(field: [u8; 8]) -> std::result::Result<Option<crate::date::DateTime>, ()> {
    /// The Julian day of 1970-01-01.
    const EPOCH: i64 = 2_440_588;
    let [d0, d1, d2, d3, t0, t1, t2, t3] = field;
    let (day, ms) = (i32::from_le_bytes([d0, d1, d2, d3]), i32::from_le_bytes([t0, t1, t2, t3]));
    if field == [0; 8] || field == [b' '; 8] {
        return Ok(None);
    }
    // (A time with no day isn't a moment, and isn't blank.)
    if day == 0 {
        return Err(());
    }
    // (A day may end on its last moment, written as 24:00.)
    if !(0..=86_400_000).contains(&ms) {
        return Err(());
    }
    let ms = (i64::from(day) - EPOCH) * 86_400_000 + i64::from(ms);
    // (A day millions of years away passes what the microseconds hold.)
    ms.checked_mul(1000).and_then(crate::date::DateTime::local).map(Some).ok_or(())
}

/// Changes the type of the `.dbf` columns whose type letter is `from` (either case) to `to` in the
/// header, and returns their positions among the columns.
fn retype_columns(dbf: &mut [u8], from: u8, to: u8) -> Vec<usize> {
    let mut changed = Vec::new();
    each_column(dbf, |k, column| {
        if let Some(ty) = column.get_mut(11)
            && ty.eq_ignore_ascii_case(&from)
        {
            *ty = to;
            changed.push(k);
        }
    });
    changed
}

/// Gives `each` column's description in a `.dbf`'s header, by its position.
fn each_column(dbf: &mut [u8], mut each: impl FnMut(usize, &mut [u8])) {
    let header_len = usize::from(u16::from_le_bytes([dbf.get(8).copied().unwrap_or(0), dbf.get(9).copied().unwrap_or(0)]));
    let end = header_len.min(dbf.len());
    for (k, start) in (32..end).step_by(32).enumerate() {
        if dbf.get(start).is_none_or(|b| *b == 0x0D) {
            break;
        }
        if let Some(column) = dbf.get_mut(start..) {
            each(k, column);
        }
    }
}

/// The records of a `.dbf` marked deleted (`*`), by their position, with their marks cleared so
/// dBASE's reader gives every record the header counts, one for each shape: it passes over a
/// deleted record, which would pair every later shape with the next record. Only the records the
/// header counts that the file holds are looked at.
pub(crate) fn take_deleted(dbf: &mut [u8], allowance: usize, too_large: impl FnOnce() -> crate::DataError) -> crate::Result<Vec<usize>> {
    let le16 = |at: usize| Some(usize::from(u16::from_le_bytes([*dbf.get(at)?, *dbf.get(at + 1)?])));
    let (Some(header_len), Some(record_len)) = (le16(8), le16(10)) else { return Ok(Vec::new()) };
    let count = dbf.get(4..8).and_then(|b| <[u8; 4]>::try_from(b).ok()).map_or(0, u32::from_le_bytes);
    if record_len == 0 {
        return Ok(Vec::new());
    }
    let Some(body) = dbf.get_mut(header_len..) else { return Ok(Vec::new()) };
    let rows = usize::try_from(count).unwrap_or(usize::MAX);
    let marked = body.chunks_exact(record_len).take(rows).filter(|record| record.first() == Some(&b'*')).count();
    if crate::memory::allocation_block(marked.saturating_mul(size_of::<usize>())) > allowance {
        return Err(too_large());
    }
    let mut deleted = Vec::new();
    if marked != 0 {
        deleted.try_reserve_exact(marked).map_err(|_| crate::DataError::Format("not enough memory for deleted dBASE records".into()))?;
        for (k, record) in body.chunks_exact_mut(record_len).take(rows).enumerate() {
            if let Some(flag) = record.first_mut().filter(|f| **f == b'*') {
                *flag = b' ';
                deleted.push(k);
            }
        }
    }
    Ok(deleted)
}

/// A column of a `.dbf` as its header describes it: its name's bytes (up to the first NUL),
/// type letter, length in bytes and decimals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Column {
    pub name: Vec<u8>,
    pub ty: u8,
    pub len: u8,
    pub decimals: u8,
}

#[cfg(not(target_arch = "wasm32"))]
/// A `.dbf` read as its bytes, without decoding a value: its columns, and each record that isn't
/// marked deleted ([`RawTable::records`]), whose cells are views of the file's bytes. It holds one
/// slice a record, not one a cell: a cell is found from where its column lies in the record.
pub(crate) struct RawTable<'a> {
    pub columns: Vec<Column>,
    /// Each record that isn't marked deleted, its deletion flag and all.
    records: Vec<&'a [u8]>,
    /// Where each column's cell lies in a record.
    cells: Vec<std::ops::Range<usize>>,
    /// The records marked deleted, which aren't among the records.
    pub deleted: usize,
}

/// A record of a [`RawTable`]: the bytes of each of its columns.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
pub(crate) struct RawRecord<'t, 'a> {
    bytes: &'a [u8],
    cells: &'t [std::ops::Range<usize>],
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> RawRecord<'_, 'a> {
    /// The bytes of column `column`'s cell.
    pub fn get(&self, column: usize) -> Option<&'a [u8]> {
        self.bytes.get(self.cells.get(column)?.clone())
    }

    /// The bytes of each column's cell, in column order.
    pub fn cells(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
        let bytes = self.bytes;
        self.cells.iter().map(move |at| bytes.get(at.clone()).unwrap_or_default())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> RawTable<'a> {
    /// How many records aren't marked deleted.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// The `k`th record that isn't marked deleted.
    pub fn record(&self, k: usize) -> Option<RawRecord<'_, 'a>> {
        self.records.get(k).map(|bytes| RawRecord { bytes, cells: &self.cells })
    }

    /// The records that aren't marked deleted, in file order.
    pub fn records(&self) -> impl ExactSizeIterator<Item = RawRecord<'_, 'a>> + '_ {
        self.records.iter().map(|bytes| RawRecord { bytes, cells: &self.cells })
    }

    /// Every record's cells, for a test to index.
    #[cfg(test)]
    pub fn rows(&self) -> Vec<Vec<&'a [u8]>> {
        self.records().map(|r| r.cells().collect()).collect()
    }
}

/// Scans only the 1-byte deletion flag of each declared record without allocating a [`RawTable`].
/// Returns `true` when the header is structurally valid and at least one declared record is marked
/// deleted (`b'*'`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn has_deleted_records(dbf: &[u8]) -> bool {
    let le16 = |at: usize| Some(usize::from(u16::from_le_bytes([*dbf.get(at)?, *dbf.get(at + 1)?])));
    let Some(count) = dbf.get(4..8).and_then(|b| b.try_into().ok()).and_then(|b| usize::try_from(u32::from_le_bytes(b)).ok()) else {
        return false;
    };
    let (Some(header_len), Some(record_len)) = (le16(8), le16(10)) else {
        return false;
    };
    if record_len == 0 {
        return false;
    }
    let Some(body) = dbf.get(header_len..) else {
        return false;
    };
    let end = count.saturating_mul(record_len);
    // A truncated body is scanned as far as it goes: a deleted record that starts inside the
    // available bytes is still deleted even if its body is cut short.
    let present = body.get(..end.min(body.len())).unwrap_or_default();
    present.chunks(record_len).any(|record| record.first() == Some(&b'*'))
}

#[cfg(not(target_arch = "wasm32"))]
/// Reads `dbf` as a [`RawTable`]: what a rewrite is compared with, byte for byte, where a
/// decoded value would hide a difference (text with leading spaces, which a read trims; a code
/// page's bytes).
pub(crate) fn raw_table(dbf: &[u8]) -> Option<RawTable<'_>> {
    let le16 = |at: usize| Some(usize::from(u16::from_le_bytes([*dbf.get(at)?, *dbf.get(at + 1)?])));
    let count = usize::try_from(u32::from_le_bytes(dbf.get(4..8)?.try_into().ok()?)).ok()?;
    let (header_len, record_len) = (le16(8)?, le16(10)?);
    let columns = column_descriptors(dbf, header_len)?;
    let width: usize = 1 + columns.iter().map(|c| usize::from(c.len)).sum::<usize>();
    if width != record_len || record_len == 0 {
        return None;
    }
    let body = dbf.get(header_len..)?;
    // Every byte must belong to a counted record or the optional EOF marker. A rewrite
    // must not discard uncounted records or other data left past the declared body.
    let trailing = body.get(count.checked_mul(record_len)?..)?;
    if !trailing.is_empty() && trailing != [0x1a] {
        return None;
    }
    // Each record is as wide as its columns together (checked above), so every cell is in it.
    let mut at = 1;
    let cells = columns
        .iter()
        .map(|c| {
            let end = at + usize::from(c.len);
            let cell = at..end;
            at = end;
            cell
        })
        .collect();
    let (mut records, mut deleted) = (Vec::new(), 0);
    records.try_reserve_exact(count.min(body.len() / record_len)).ok()?;
    for record in body.chunks_exact(record_len).take(count) {
        if record.first() == Some(&b'*') {
            deleted += 1;
            continue;
        }
        records.push(record);
    }
    Some(RawTable { columns, records, cells, deleted })
}

/// Reads the column descriptors for Publish without decoding field values.
#[cfg(not(target_arch = "wasm32"))]
fn column_descriptors(dbf: &[u8], header_len: usize) -> Option<Vec<Column>> {
    let mut columns = Vec::new();
    for start in (32..header_len.min(dbf.len())).step_by(32) {
        let d = dbf.get(start..start + 32).filter(|d| d.first() != Some(&0x0D));
        let Some(d) = d else { break };
        columns.push(column_descriptor(d)?);
    }
    Some(columns)
}

fn column_descriptor(d: &[u8]) -> Option<Column> {
    let name = d.get(..11)?.split(|b| *b == 0).next()?.to_vec();
    Some(Column { name, ty: *d.get(11)?, len: *d.get(16)?, decimals: *d.get(17)? })
}

impl Column {
    /// Compares on-disk types and widths. Legacy character widths use the decimals byte as
    /// the high byte of their width.
    pub(crate) fn same_declaration(&self, other: &Self) -> bool {
        let width = |c: &Self| {
            if c.ty.eq_ignore_ascii_case(&b'C') { (u16::from_le_bytes([c.len, c.decimals]), 0) } else { (u16::from(c.len), c.decimals) }
        };
        self.ty.eq_ignore_ascii_case(&other.ty) && width(self) == width(other)
    }
}

/// Reads only the bounded header, stopping the descriptor scan at a terminator or the
/// declared end. Record width and padding after the descriptors do not affect comparison.
pub(crate) fn read_declarations(path: &std::path::Path) -> std::io::Result<(Vec<Column>, u8)> {
    use std::io::{Error, ErrorKind, Read};
    let invalid = || Error::new(ErrorKind::InvalidData, "incomplete DBF descriptors");
    let (file, size) = open_declaration_file(path)?;
    if size < 32 {
        return Err(invalid());
    }
    let mut file = file.take(size);
    let mut first = [0; 32];
    file.read_exact(&mut first)?;
    let header_len = u64::from(u16::from_le_bytes([first[8], first[9]])).checked_sub(32).ok_or_else(invalid)?;
    let mut header = Vec::new();
    file.take(header_len).read_to_end(&mut header)?;
    let mut columns = Vec::new();
    for start in (0..header_len as usize).step_by(32) {
        if header.get(start) == Some(&0x0D) {
            break;
        }
        if start + 32 > header_len as usize {
            return Err(invalid());
        }
        let descriptor = header.get(start..start + 32).and_then(column_descriptor).ok_or_else(invalid)?;
        columns.push(descriptor);
    }
    Ok((columns, first[29]))
}

/// Decodes only those names that need a code page. A metadata read error or an unknown
/// language driver leaves those names unresolved without affecting the ASCII descriptors.
pub(crate) fn declaration_names(path: &std::path::Path, columns: &[Column], ldid: u8) -> Vec<Option<String>> {
    use shapefile::dbase::Encoding;
    let mut encoding = None;
    columns
        .iter()
        .map(|column| {
            if column.name.is_ascii() {
                return std::str::from_utf8(&column.name).ok().map(str::to_owned);
            }
            let (encoding, decoder) = encoding
                .get_or_insert_with(|| {
                    let cpg = read_declaration_cpg(path).ok()?;
                    let encoding = cpg_encoding(cpg.as_deref()).or_else(|| {
                        if ldid == 0 { Some(DbfEncoding::Utf8) } else { ldid_code_page(ldid).and_then(DbfEncoding::from_number) }
                    })?;
                    let decoder = encoding.decoder();
                    Some((encoding, decoder))
                })
                .as_ref()?;
            if encoding.malformed(&column.name) {
                return None;
            }
            decoder.decode(&column.name).ok().map(|name| name.into_owned())
        })
        .collect()
}

/// A date (`D`) field's value, `YYYYMMDD`: `Ok(None)` when it's blank or zeros, as writers leave
/// a date empty, and `Err(())` when it isn't a date (`20260230`, `2026-3-5`). A year padded with
/// spaces (`   10101`, year 1, as GDAL writes it with `%4d`) is read as the zeros it stands for.
pub(crate) fn date(field: &[u8]) -> std::result::Result<Option<crate::date::Date>, ()> {
    let t = field.trim_ascii();
    if t.is_empty() || t == b"00000000" || field.iter().all(|b| *b == 0) {
        return Ok(None);
    }
    let padded: [u8; 8];
    let t = match <[u8; 8]>::try_from(field) {
        Ok(mut f) if t.len() != 8 => {
            f.iter_mut().take(4).take_while(|b| **b == b' ').for_each(|b| *b = b'0');
            padded = f;
            &padded[..]
        }
        _ => t,
    };
    let [y0, y1, y2, y3, m0, m1, d0, d1] = *t else { return Err(()) };
    let digits = |b: &[u8]| -> std::result::Result<i64, ()> {
        b.iter().try_fold(0i64, |n, c| if c.is_ascii_digit() { Ok(n * 10 + i64::from(c - b'0')) } else { Err(()) })
    };
    crate::date::Date::from_ymd(digits(&[y0, y1, y2, y3])?, digits(&[m0, m1])?, digits(&[d0, d1])?).map(Some).ok_or(())
}

/// Advises only when neither a usable CPG nor a supported DBF driver settles the encoding.
/// CST is a filename hint, never a decoder input or an observed source part.
pub(crate) fn unused_cst(cpg: Option<&[u8]>, ldid: u8, present: impl FnOnce() -> bool, notes: &mut crate::loss::Notes) {
    if cpg_encoding(cpg).is_none() && ldid_code_page(ldid).and_then(DbfEncoding::from_number).is_none() && present() {
        notes.push(crate::loss::Note::plain("an unused .cst sidecar exists; RustGIS does not read .cst encoding declarations. If its encoding label is trusted, write that label to a same-basename .cpg (replacing an unusable declaration if present) and reopen the data; otherwise confirm the encoding with the provider"));
    }
}

/// Reads sidecars only when the caller relies on their declarations.
pub(crate) fn cpg_for_read(
    path: &std::path::Path,
    ldid: u8,
    override_name: Option<&str>,
    notes: &mut crate::loss::Notes,
) -> crate::Result<Option<Vec<u8>>> {
    if override_name.is_some() {
        return Ok(None);
    }
    let cpg = read_cpg(path, ldid, notes)?;
    unused_cst(cpg.as_deref(), ldid, || has_cst(path), notes);
    Ok(cpg)
}

/// The decoder named by a bounded UTF-8 CPG label, with its optional BOM and padding removed.
fn cpg_encoding(cpg: Option<&[u8]>) -> Option<DbfEncoding> {
    cpg.filter(|b| b.len() <= MAX_CPG_BYTES)
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| DbfEncoding::from_name(s.trim().trim_start_matches('\u{feff}').trim()))
}

/// Stats regular files and links to them, without opening optional CST contents.
pub(crate) fn has_cst(path: &std::path::Path) -> bool {
    CST_SPELLINGS.iter().any(|ext| std::fs::metadata(path.with_extension(ext)).is_ok_and(|m| m.is_file()))
}

/// Every ASCII case of the optional CST hint's extension.
const CST_SPELLINGS: [&str; 8] = ["cst", "CST", "Cst", "cSt", "csT", "CSt", "CsT", "cST"];

/// A code-page label should be a few bytes. Bound reads even for a hostile sidecar. A `.cpg` that
/// can't be read is said once, with what is used instead: the `.dbf`'s code page (its language
/// driver `ldid`), or UTF-8, assumed, when it names none.
pub(crate) fn read_cpg(path: &std::path::Path, ldid: u8, notes: &mut crate::loss::Notes) -> crate::Result<Option<Vec<u8>>> {
    cpg_result(try_read_cpg(path), ldid, notes)
}

/// As [`read_cpg`], for the `.cpg` a Shapefile's [`crate::sidecar::Sidecars`] found (`None` when
/// it has none): that one file, so the reader takes the spelling publish and save write back.
/// Anything there but a regular file (a folder, a named pipe) is said as unreadable.
pub(crate) fn read_cpg_at(cpg: Option<&std::path::Path>, ldid: u8, notes: &mut crate::loss::Notes) -> crate::Result<Option<Vec<u8>>> {
    let Some(cpg) = cpg else { return Ok(None) };
    let read = match read_one_cpg(cpg) {
        Ok(Some(bytes)) => Ok(Some(bytes)),
        Ok(None) => Err(std::io::Error::other("not a regular file")),
        // Gone since its folder was listed: there is none.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    cpg_result(read, ldid, notes)
}

/// An optional declaration can fall back after an I/O failure, but Cancel must end the read.
fn cpg_result(result: std::io::Result<Option<Vec<u8>>>, ldid: u8, notes: &mut crate::loss::Notes) -> crate::Result<Option<Vec<u8>>> {
    match result.map_err(crate::DataError::from) {
        Ok(bytes) => Ok(bytes),
        // One the run's guard refuses stops the read, saying why (#4005).
        Err(crate::DataError::Io(e)) if crate::open_guard::refusal(&e) => Err(crate::DataError::Io(e)),
        Err(crate::DataError::Io(e)) => {
            let text = format!("could not read the .cpg ({e}); using the .dbf code page if RustGIS reads it, otherwise UTF-8");
            notes.push(if ldid == 0 {
                crate::loss::Note::loss(crate::loss::LossCode::AssumedEncoding, text)
            } else {
                crate::loss::Note::plain(text)
            });
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// Every ASCII case of the `.cpg` extension, lower case first, then in byte order, the order a
/// Shapefile's parts are taken in ([`crate::sidecar::case_spellings`]): tried in turn, without
/// scanning a potentially large directory. Non-file spellings are skipped; the first regular file
/// wins.
pub const CPG_SPELLINGS: [&str; 8] = ["cpg", "CPG", "CPg", "CpG", "Cpg", "cPG", "cPg", "cpG"];

/// Every ASCII case of a Shapefile attribute table's extension, in reader preference order (as
/// [`CPG_SPELLINGS`]).
pub const DBF_SPELLINGS: [&str; 8] = ["dbf", "DBF", "DBf", "DbF", "Dbf", "dBF", "dBf", "dbF"];

/// Skips special-file spellings, retaining an unusable-declaration notice if none is regular.
fn try_read_cpg(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut non_file = false;
    for ext in CPG_SPELLINGS {
        match read_one_cpg(&path.with_extension(ext)) {
            Ok(None) => non_file = true,
            Ok(Some(bytes)) => return Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    if non_file {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(None)
}

/// The `.cpg` at `cpg` when it is a regular file (`None` when it is something else, never opened
/// for reading), its bytes recorded as a source input.
fn read_one_cpg(cpg: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    // Opened by path: checked under the thread's open guard first (#4005).
    crate::open_guard::check(cpg)?;
    let Some(file) = open_regular_file(cpg)? else { return Ok(None) };
    crate::provenance::opened(cpg, &file);
    let mut bytes = Vec::new();
    (&file).take(MAX_CPG_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() <= MAX_CPG_BYTES {
        crate::provenance::buffer(cpg, &file, &bytes);
    }
    Ok(Some(bytes))
}

/// Reads the first present code-page spelling without recording a provenance input.
fn read_declaration_cpg(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{Error, ErrorKind, Read};
    for ext in CPG_SPELLINGS {
        let sidecar = path.with_extension(ext);
        match open_declaration_file(&sidecar) {
            Ok((file, size)) => {
                let mut bytes = Vec::new();
                file.take(size.min(MAX_CPG_BYTES as u64 + 1)).read_to_end(&mut bytes)?;
                return Ok(Some(bytes));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if std::fs::symlink_metadata(sidecar).is_ok() {
                    return Err(Error::other("the .cpg has no readable target"));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Checks the path and the opened handle. A FIFO swapped in after the first check, or a
/// write lease on Unix, cannot block the open. Reads are limited to the reported file size,
/// so size-zero pseudo-files such as `/proc/kmsg` and `trace_pipe` aren't read.
fn open_declaration_file(path: &std::path::Path) -> std::io::Result<(std::fs::File, u64)> {
    let file = open_regular_file_now(path)?.ok_or_else(|| std::io::Error::other("not a regular file"))?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

/// Checks the path and opened descriptor, making one nonblocking attempt without provenance.
/// Comparisons use this directly: waiting on a lease would change the export's write behavior.
fn open_regular_file_now(path: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    if !std::fs::metadata(path)?.is_file() {
        return Ok(None);
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        std::fs::File::from(open(path, OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY, Mode::empty())?)
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

/// Regular-file leases retain their cancellable wait for imports and Publish. Comparisons
/// use the one-attempt opener instead; neither opener records a destination as a source input.
pub(crate) fn open_regular_file(path: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    #[cfg(not(unix))]
    {
        open_regular_file_now(path)
    }
    #[cfg(unix)]
    loop {
        match open_regular_file_now(path) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                crate::progress::check().map_err(std::io::Error::other)?;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A day so far off that its microseconds pass an `i64` isn't a date, rather than a crash or
    /// another date.
    #[test]
    fn a_moment_past_any_calendar_is_not_a_date() {
        let field = |day: i32, ms: i32| {
            let mut field = [0; 8];
            field[..4].copy_from_slice(&day.to_le_bytes());
            field[4..].copy_from_slice(&ms.to_le_bytes());
            super::moment(field)
        };
        for day in [216_000_000, i32::MAX, i32::MIN] {
            assert_eq!(field(day, 0), Err(()), "{day}");
        }
        assert!(matches!(field(2_440_588, 0), Ok(Some(_))));
        assert_eq!(field(0, 0), Ok(None));
        assert_eq!(field(0, 1), Err(()), "a time with no day is said, not taken as blank");
    }

    /// A cancelled lease wait ends the import; ordinary optional-file failures keep their notice.
    #[test]
    fn cpg_cancellation_is_not_an_encoding_fallback() {
        let mut notes = crate::loss::Notes::new();
        let cancelled = std::io::Error::other(crate::DataError::Cancelled);
        assert!(matches!(cpg_result(Err(cancelled), 0, &mut notes), Err(crate::DataError::Cancelled)));
        assert!(notes.is_empty());
        let unreadable = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        assert_eq!(cpg_result(Err(unreadable), 0, &mut notes).unwrap(), None);
        assert_eq!(notes.len(), 1);
        assert_eq!(
            notes[0].text,
            "could not read the .cpg (permission denied); using the .dbf code page if RustGIS reads it, otherwise UTF-8"
        );
        notes.clear();
        assert_eq!(cpg_result(Ok(None), 0, &mut notes).unwrap(), None);
        assert!(notes.is_empty());
    }

    /// Directories and dangling links are not encoding hints; a regular unread label is.
    #[test]
    fn cst_presence_requires_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.shp");
        let cst = path.with_extension("cst");
        assert!(!has_cst(&path));
        std::fs::create_dir(&cst).unwrap();
        assert!(!has_cst(&path));
        std::fs::remove_dir(&cst).unwrap();
        std::fs::write(&cst, b"1252").unwrap();
        assert!(has_cst(&path));
        std::fs::remove_file(&cst).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("label", &cst).unwrap();
            assert!(!has_cst(&path));
            std::fs::write(dir.path().join("label"), b"1252").unwrap();
            assert!(has_cst(&path));
        }
    }

    /// Run a potentially blocking read in a child so a regression fails within a bounded wait.
    #[cfg(unix)]
    #[test]
    fn cpg_special_files_do_not_block() {
        use std::process::{Command, Stdio};
        if std::env::var_os("RUSTGIS_CPG_CHILD").is_some() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("places.dbf");
            let cpg = path.with_extension("cpg");
            assert!(Command::new("mkfifo").arg(&cpg).status().unwrap().success());
            // No label, and one note saying so.
            let unusable = |path: &std::path::Path| {
                let mut notes = crate::loss::Notes::new();
                let read = read_cpg(path, 0, &mut notes).unwrap();
                assert_eq!(notes.len(), 1, "{notes:?}");
                read
            };
            assert_eq!(unusable(&path), None);
            // A rejected spelling must not hide a later regular one.
            // A case-insensitive filesystem gives this spelling to the FIFO itself.
            if !path.with_extension("CpG").exists() {
                std::fs::write(path.with_extension("CpG"), b"1252").unwrap();
                assert_eq!(read_cpg(&path, 0, &mut crate::loss::Notes::new()).unwrap(), Some(b"1252".to_vec()));
                std::fs::remove_file(path.with_extension("CpG")).unwrap();
            }
            std::fs::remove_file(&cpg).unwrap();
            let socket = std::os::unix::net::UnixListener::bind(&cpg).unwrap();
            assert_eq!(unusable(&path), None);
            drop(socket);
            std::fs::remove_file(&cpg).unwrap();
            std::fs::create_dir(&cpg).unwrap();
            assert_eq!(unusable(&path), None);
            std::fs::remove_dir(&cpg).unwrap();
            std::os::unix::fs::symlink("/dev/zero", &cpg).unwrap();
            assert_eq!(unusable(&path), None);
            std::fs::remove_file(&cpg).unwrap();
            std::fs::write(dir.path().join("label"), b"1252").unwrap();
            std::os::unix::fs::symlink("label", &cpg).unwrap();
            assert_eq!(read_cpg(&path, 0, &mut crate::loss::Notes::new()).unwrap(), Some(b"1252".to_vec()));
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "dbf::tests::cpg_special_files_do_not_block", "--nocapture"])
            .env("RUSTGIS_CPG_CHILD", "1")
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if std::time::Instant::now() >= until {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("CPG read blocked on a special file");
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: bound a child that may hang on the FIFO; no completion signal on failure.
        }
    }

    /// A `.dbf` date is a day, blank or zeros are empty, and anything else isn't a date.
    #[test]
    fn dbf_dates() {
        let day = |y, m, d| Ok(crate::date::Date::from_ymd(y, m, d));
        assert_eq!(date(b"20260305"), day(2026, 3, 5));
        assert_eq!(date(b"00010101"), day(1, 1, 1));
        // GDAL pads the year with spaces (`%4d%02d%02d`).
        assert_eq!(date(b"   10101"), day(1, 1, 1));
        assert_eq!(date(b"  990101"), day(99, 1, 1));
        assert_eq!(date(b" 9991231"), day(999, 12, 31));
        for empty in [&b""[..], b"        ", b"00000000", b"\0\0\0\0\0\0\0\0"] {
            assert_eq!(date(empty), Ok(None), "{empty:?}");
        }
        for bad in [
            &b"20260230"[..],
            b"20261301",
            b"2026-3-5",
            b"2026030",
            b"202603050",
            b"abcdefgh",
            b"00000101",
            b"0000    ",
            b"  2 0101",
            b"    0101",
            b"   1 101",
        ] {
            assert_eq!(date(bad), Err(()), "{bad:?}");
        }
    }

    /// Date columns are marked as character columns, and their positions given; others are kept.
    #[test]
    fn date_columns_read_as_text() {
        let mut dbf = vec![0u8; 32 + 3 * 32 + 1];
        dbf[8] = (dbf.len()) as u8;
        for (k, ty) in b"CDd".iter().copied().enumerate() {
            dbf[32 + k * 32 + 11] = ty;
        }
        dbf[32 + 3 * 32] = 0x0D;
        assert_eq!(dates_as_text(&mut dbf), [1, 2]);
        assert_eq!([dbf[43], dbf[75], dbf[107]], [b'C', b'C', b'C']);
        assert!(dates_as_text(&mut [0u8; 10]).is_empty());
    }

    /// Number columns are marked as character columns, and their positions given; others, and what
    /// follows the header, are kept.
    #[test]
    fn number_columns_read_as_text() {
        let mut dbf = vec![0u8; 32 + 3 * 32 + 2];
        dbf[8] = (32 + 3 * 32 + 1) as u8;
        for (k, ty) in b"fNL".iter().copied().enumerate() {
            dbf[32 + k * 32 + 11] = ty;
        }
        dbf[32 + 3 * 32] = 0x0D;
        dbf[32 + 3 * 32 + 1] = b'F';
        assert_eq!(numbers_as_text(&mut dbf), [1, 0]);
        assert_eq!([dbf[43], dbf[75], dbf[107], dbf[129]], [b'C', b'C', b'L', b'F']);
        assert!(numbers_as_text(&mut [0u8; 10]).is_empty());
    }

    #[test]
    fn a_number_column_holds_a_number_or_nothing() {
        for (text, read) in [
            ("  12.5", Ok(Some(12.5))),
            ("-1.5E+003", Ok(Some(-1500.0))),
            ("1809878594", Ok(Some(1_809_878_594.0))),
            ("", Ok(None)),
            ("****", Ok(None)),
            ("12,50", Err(())),
            ("12 50", Err(())),
            ("n/a", Err(())),
        ] {
            assert_eq!(number(text), read, "{text:?}");
        }
    }

    /// A header date that isn't one gets a placeholder; a real one, and a header cut too short
    /// to have one, are left as they are.
    #[test]
    fn a_header_date_that_isnt_one_is_made_readable() {
        for (date, readable) in [
            ([0, 0, 0], [0, 1, 1]),
            ([126, 0, 1], [126, 1, 1]),
            ([126, 11, 0], [126, 1, 1]),
            ([126, 13, 1], [126, 1, 1]),
            ([126, 2, 32], [126, 1, 1]),
            ([126, 11, 1], [126, 11, 1]),
            ([255, 12, 31], [255, 12, 31]),
        ] {
            let mut header = [3, date[0], date[1], date[2], 9];
            readable_header_date(&mut header);
            assert_eq!(header, [3, readable[0], readable[1], readable[2], 9], "{date:?}");
        }
        let mut short = [3, 0, 0];
        readable_header_date(&mut short);
        assert_eq!(short, [3, 0, 0]);
    }

    /// Every language driver dbase's own table names and RustGIS read before keeps its code page:
    /// the table replaced dbase's, and must not lose or change one of its entries.
    #[test]
    fn every_language_driver_dbase_names_keeps_its_code_page() {
        for ldid in 0..=u8::MAX {
            let before = match CodePageMark::from(ldid) {
                CodePageMark::CP437 => 437,
                CodePageMark::CP850 => 850,
                CodePageMark::CP852 => 852,
                CodePageMark::CP861 => 861,
                CodePageMark::CP865 => 865,
                CodePageMark::CP866 => 866,
                CodePageMark::CP874 => 874,
                CodePageMark::CP932 => 932,
                CodePageMark::CP936 => 936,
                CodePageMark::CP949 => 949,
                CodePageMark::CP950 => 950,
                CodePageMark::CP1250 => 1250,
                CodePageMark::CP1251 => 1251,
                CodePageMark::CP1252 => 1252,
                CodePageMark::CP1253 => 1253,
                CodePageMark::CP1254 => 1254,
                CodePageMark::CP1255 => 1255,
                CodePageMark::CP1256 => 1256,
                CodePageMark::Utf8 => 65001,
                // Pages dbase names that RustGIS can't decode: the table names them too.
                CodePageMark::CP620 => 620,
                CodePageMark::CP737 => 737,
                CodePageMark::CP857 => 857,
                CodePageMark::CP895 => 895,
                // Not a language driver: only 0, which the table leaves out (read as UTF-8, no note).
                CodePageMark::Undefined => {
                    assert_eq!(ldid, 0, "LDID 0x{ldid:02X}");
                    continue;
                }
                // An ID dbase doesn't know. (No other arm: a variant a dbase update adds fails to
                // compile here.)
                CodePageMark::Invalid => continue,
            };
            assert_eq!(ldid_code_page(ldid), Some(before), "LDID 0x{ldid:02X}");
            let decoded = !matches!(before, 620 | 737 | 857 | 895);
            assert_eq!(DbfEncoding::from_number(before).is_some(), decoded, "LDID 0x{ldid:02X}");
        }
    }

    #[test]
    fn a_page_rustgis_cant_decode_is_named_in_the_note() {
        let mut notes = crate::loss::Notes::new();
        assert!(matches!(encoding(None, 0x6C, &mut notes), DbfEncoding::Utf8));
        assert_eq!(
            notes.texts().collect::<Vec<_>>(),
            ["unsupported .dbf code page 0x6C (code page 863, DOS French Canadian); using UTF-8"]
        );
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::AssumedEncoding));
        let mut notes = crate::loss::Notes::new();
        encoding(None, 0xFF, &mut notes);
        assert_eq!(notes.texts().collect::<Vec<_>>(), ["unsupported .dbf code page 0xFF; using UTF-8"]);
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::AssumedEncoding));
    }

    /// Text is read as UTF-8 unless another encoding is named, with none named, with UTF-8 named
    /// and with a code page that can't be decoded; a code page that is decoded is named by it.
    #[test]
    fn utf8_is_what_text_is_read_as_unless_another_encoding_is_named() {
        let read = |cpg: Option<&[u8]>, ldid| encoding(cpg, ldid, &mut crate::loss::Notes::new()).name();
        for (cpg, ldid) in [(None, 0), (None, 0xF0), (Some(b"UTF-8".as_slice()), 0x03), (Some(b"65001".as_slice()), 0), (None, 0x6C)] {
            assert_eq!(read(cpg, ldid), "UTF-8");
        }
        assert_eq!(read(Some(b"950"), 0), "Big5");
        assert_eq!(read(None, 0x4F), "Big5");
        assert_eq!(read(None, 0x13), "Shift_JIS");
        assert_eq!(read(None, 0x4D), "GBK");
        assert_eq!(read(None, 0x4E), "EUC-KR");
        assert_eq!(read(Some(b"1252"), 0xF0), "windows-1252");
        assert_eq!(read(None, 0x01), "a DOS code page");
    }

    /// Bytes an encoding can't read are told by its own decoder: a lead byte with nothing after it,
    /// or before a byte that can't follow it, in the multibyte pages; ASCII and whole characters
    /// aren't. A DOS page gives every byte a character.
    #[test]
    fn bytes_that_cant_be_read_are_those_the_declared_decoder_replaces() {
        let page = |cpg: &[u8]| encoding(Some(cpg), 0, &mut crate::loss::Notes::new());
        let (sjis, big5, utf8) = (page(b"932"), page(b"950"), page(b"UTF-8"));
        assert!(sjis.malformed(b"X\x82") && sjis.malformed(b"\x82 ") && sjis.malformed(b"\xff"));
        assert!(!sjis.malformed(b"\x93\x8c\x8b\x9e") && !sjis.malformed(b"plain") && !sjis.malformed(b""));
        assert!(big5.malformed(b"X\xa4") && !big5.malformed(b"\xa4\x40"));
        // The same bytes are valid in one page and not in another.
        assert!(utf8.malformed(b"\x93\x8c") && !sjis.malformed(b"\x93\x8c"));
        assert!(!page(b"437").malformed(b"\xff") && !page(b"1252").malformed(b"\xff"));
    }

    /// A `.dbf` of these columns (name, type, width) and rows (the deletion flag, then the values).
    fn table(columns: &[(&[u8], u8, u8)], rows: &[&[u8]]) -> Vec<u8> {
        let header_len = 32 + 32 * columns.len() + 1;
        let row_len = 1 + columns.iter().map(|c| usize::from(c.2)).sum::<usize>();
        assert!(rows.iter().all(|row| row.len() == row_len), "rows of {row_len} bytes");
        let mut dbf = vec![0u8; header_len];
        dbf[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
        dbf[8..10].copy_from_slice(&(header_len as u16).to_le_bytes());
        for (k, (name, ty, len)) in columns.iter().enumerate() {
            let at = 32 + 32 * k;
            dbf[at..at + name.len()].copy_from_slice(name);
            (dbf[at + 11], dbf[at + 16]) = (*ty, *len);
        }
        dbf[header_len - 1] = 0x0D;
        rows.iter().for_each(|row| dbf.extend_from_slice(row));
        dbf
    }

    /// Text that isn't UTF-8 is counted where `dbase` decodes text: the field names, and the
    /// character values up to a NUL of the rows the header counts that aren't deleted.
    #[test]
    fn text_that_isnt_utf8_is_counted_in_names_and_character_values() {
        let columns: &[(&[u8], u8, u8)] = &[(b"caf\xe9", b'C', 4), (b"day", b'D', 8), (b"n", b'N', 2), ("né".as_bytes(), b'C', 3)];
        let rows: &[&[u8]] = &[
            b" \xe9t\xe9 20260305 1abc",
            // A date or a number that isn't one is said by its own notice.
            b" abc \xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xe9  ",
            b"*\xe9t\xe9 20260305 1\xe9bc",
            // Bytes past a NUL aren't read; UTF-8 is.
            b" a\0\xe9\xe9          \xc3\xa9 ",
        ];
        let mut dbf = table(columns, rows);
        assert_eq!(not_utf8(&dbf, &DbfEncoding::Utf8), (vec![1], vec![1, 0, 0, 1]));
        // A row past the header's count isn't read.
        dbf.extend_from_slice(b" \xe9t\xe9 20260305 1\xe9bc");
        assert_eq!(not_utf8(&dbf, &DbfEncoding::Utf8), (vec![1], vec![1, 0, 0, 1]));
        // A file cut short counts the rows that are whole, and one without a header nothing.
        let cut = dbf.len() - 2 * 18 - 1;
        assert_eq!(not_utf8(&dbf[..cut], &DbfEncoding::Utf8), (vec![1], vec![1, 0, 0, 1]));
        assert_eq!(not_utf8(&dbf[..cut - 18], &DbfEncoding::Utf8), (vec![1], vec![1, 0, 0, 0]));
        assert_eq!(not_utf8(&dbf[..40], &DbfEncoding::Utf8), (Vec::new(), Vec::new()));
        assert_eq!(not_utf8(&[], &DbfEncoding::Utf8), (Vec::new(), Vec::new()));
    }

    #[test]
    fn field_names_that_arent_utf8_are_said_with_their_columns() {
        assert_eq!(not_utf8_names_note(&[], "UTF-8"), None);
        let one = not_utf8_names_note(&[3], "UTF-8").unwrap();
        assert_eq!(one.loss, Some(crate::loss::LossCode::ChangedEncoding));
        let one = one.as_str();
        assert!(one.starts_with("1 field name isn't valid UTF-8 and was read with U+FFFD"), "{one}");
        assert!(one.contains("in field 3;"), "{one}");
        let two = not_utf8_names_note(&[3, 7], "UTF-8").unwrap();
        let two = two.as_str();
        assert!(two.starts_with("2 field names aren't valid UTF-8 and were read with U+FFFD"), "{two}");
        assert!(two.contains("in fields 3, 7;"), "{two}");
        assert!(two.ends_with(ENCODING_HINT), "{two}");
        let many = not_utf8_names_note(&[1, 2, 3, 4, 5, 6, 7], "UTF-8").unwrap();
        let many = many.as_str();
        assert!(many.contains("in fields 1, 2, 3, 4, 5 and 2 more;"), "{many}");
        // A declared code page is named, as what the file declares.
        assert_eq!(
            not_utf8_names_note(&[1], "Big5").as_ref().map(crate::loss::Note::as_str),
            Some(
                "1 field name isn't valid Big5 and was read with U+FFFD in place of the bytes that can't be read, in field 1; if the file uses another code page, supply it with encoding or a .cpg file"
            )
        );
    }
}
