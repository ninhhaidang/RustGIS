//! Spreadsheets: Excel (`.xlsx`, `.xlsm`, `.xlsb`, `.xls`) and OpenDocument (`.ods`) workbooks,
//! read in pure Rust (in the browser too). A sheet is read like delimited text: its first
//! non-empty row names the columns, and x/y or WKT columns (found, or given with
//! [`CsvOptions`]) make the geometry; a sheet without them is a table.

use std::io::Cursor;

use calamine::{Data, ExcelDateTime, ExcelDateTimeType, Reader, Sheets, Xls, open_workbook_auto_from_rs, open_workbook_from_rs};

use crate::io::{Columns, CsvOptions, Workbook, columns_of, read_rows};
use crate::{DataError, Dataset, Field, FieldType, ReadReport, Result};

mod biff;
mod ods;
mod xlsb;

/// Spreadsheet file types.
pub const EXTENSIONS: &[&str] = &["xlsx", "xlsm", "xlsb", "xls", "ods"];

/// The most cells read from one sheet (calamine holds a sheet as a dense grid, and its cells are
/// copied as text).
const MAX_CELLS: usize = if cfg!(target_arch = "wasm32") { 4_000_000 } else { 20_000_000 };

/// Whether a file name is a spreadsheet.
pub fn is_sheet_name(name: &str) -> bool {
    let ext = std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

/// The sheets of a workbook, in order.
pub fn sheet_names(bytes: &[u8]) -> Result<Vec<String>> {
    let zip_checked = check_expansion(bytes)?;
    check_compound(bytes)?;
    guarded(|| {
        let wb = open_checked(bytes, zip_checked)?;
        Ok(wb.sheet_names())
    })
}

/// Runs calamine on a workbook, turning a panic into an error. calamine indexes some of a file's
/// tables without checking them (an `.xls` sector chain that points past its allocation table
/// panics, even in 0.38), so a damaged file is refused rather than taking the app down. In the
/// browser, where a panic can't be caught, this guards nothing.
fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(DataError::Format("spreadsheet: the file is damaged and can't be read".into())))
}

/// Reads one sheet of a workbook (`sheet` by name, without regard to case; the first when `None`),
/// named `<name>` (or `<name> <sheet>` when the workbook has several). The report names the other
/// sheets.
pub fn read(bytes: &[u8], name: &str, sheet: Option<&str>, opts: &CsvOptions) -> Result<(Dataset, ReadReport)> {
    read_with_hint(bytes, name, sheet, opts, "", "add one with \"layer\"")
}

/// [`read`], its note of the other sheets after `prefix` (a zip member's path) and ending with
/// `hint`, the way to pick one: a workbook inside a zip can't be picked from with `"layer"`, which
/// picks among the zip's own layers.
pub(crate) fn read_with_hint(
    bytes: &[u8],
    name: &str,
    sheet: Option<&str>,
    opts: &CsvOptions,
    prefix: &str,
    hint: &str,
) -> Result<(Dataset, ReadReport)> {
    let g = grid(bytes, sheet)?;
    let title = if g.names.len() > 1 { format!("{name} {}", g.pick) } else { name.to_string() };
    // Serial date-times rounded to the microsecond are said with the date-time text rounded there.
    let workbook = Workbook { types: &g.dates, phantom_dates: &g.phantom_dates, rounded_dates: &g.rounded_dates };
    let (ds, mut report) = read_rows(&g.headers, &g.rows, 0, &title, opts, Some(workbook))?;
    let errors: usize = g.error_cells.iter().sum();
    let headings: usize = g.header_error_cells.iter().sum();
    let fields: Vec<Field> =
        if errors > 0 || headings > 0 { g.headers.iter().map(|h| Field::new(h, FieldType::Text)).collect() } else { vec![] };
    // A heading that is an error is named by its column letter: the column's name, not its data.
    if headings > 0 {
        let what = if headings == 1 {
            "1 erroneous heading was named by its column letter".to_string()
        } else {
            format!("{headings} erroneous headings were named by their column letters")
        };
        report.messages.push(format!("{what}, {}", crate::io::named_fields(&fields, &g.header_error_cells)));
    }
    if errors > 0 {
        let what = if errors == 1 { "1 spreadsheet error cell was".to_string() } else { format!("{errors} spreadsheet error cells were") };
        let message = format!("{what} read as empty, in {}", crate::io::named_fields(&fields, &g.error_cells));
        // Each error cell's value is read as empty: a value lost.
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, message));
        // A row with nothing but error cells is left out whole: a row lost, said on its own.
        if g.empty_error_rows > 0 {
            let what = if g.empty_error_rows == 1 {
                "1 otherwise empty row with error cells was omitted".to_string()
            } else {
                format!("{} otherwise empty rows with error cells were omitted", g.empty_error_rows)
            };
            report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, what));
        }
    }
    if g.empty_phantom_rows > 0 {
        let what = if g.empty_phantom_rows == 1 {
            "1 row was omitted, as its only values were serial-60 dates (a day that never was), read as empty".to_string()
        } else {
            format!(
                "{} rows were omitted, as their only values were serial-60 dates (a day that never was), read as empty",
                g.empty_phantom_rows
            )
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, what));
    }
    let others: Vec<&str> = g.names.iter().filter(|n| **n != g.pick).map(String::as_str).take(20).collect();
    if !others.is_empty() {
        report.messages.push(format!("{prefix}the workbook has more sheets ({}): {hint}", others.join(", ")));
    }
    Ok((ds, report))
}

/// The columns of one sheet of a workbook (`sheet` as [`read`] takes it), and those its geometry
/// is read from when none are given, respecting the supplied coordinate system.
pub fn columns(bytes: &[u8], sheet: Option<&str>, crs: Option<crate::raster::Crs>) -> Result<Columns> {
    let g = grid(bytes, sheet)?;
    columns_of(&g.headers, &g.rows, crs, &g.dates)
}

/// A sheet as text: the workbook's sheets, the one picked, its column names and its rows.
struct Grid {
    names: Vec<String>,
    pick: String,
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
    dates: Vec<Option<FieldType>>,
    rounded_dates: Vec<usize>,
    /// Source cells whose spreadsheet error value became empty text, per source column.
    error_cells: Vec<usize>,
    /// Error-valued headings replaced with column letters, per source column.
    header_error_cells: Vec<usize>,
    /// Otherwise empty rows with errors, omitted by the existing blank-row rule.
    empty_error_rows: usize,
    /// Per column that isn't one of dates, the serial-60 cells read as empty.
    phantom_dates: Vec<usize>,
    /// Rows left out because their only values were serial-60 dates, read as empty.
    empty_phantom_rows: usize,
}

fn grid(bytes: &[u8], sheet: Option<&str>) -> Result<Grid> {
    let zip_checked = check_expansion(bytes)?;
    check_compound(bytes)?;
    guarded(|| grid_unguarded(open_checked(bytes, zip_checked)?, sheet))
}

fn open_checked(bytes: &[u8], zip_checked: bool) -> Result<Sheets<Cursor<&[u8]>>> {
    let reader = Cursor::new(bytes);
    if zip_checked {
        open_workbook_auto_from_rs(reader).map_err(|e| DataError::Format(format!("spreadsheet: {e}")))
    } else {
        // Embedded ZIP signatures may occur in XLS data. If ZIP preflight did not pass,
        // never let format detection retry the same bytes as a ZIP-based workbook.
        open_workbook_from_rs::<Xls<_>, _>(reader).map(Sheets::Xls).map_err(|e| DataError::Format(format!("spreadsheet: {e}")))
    }
}

/// Reads a bounded workbook grid, retaining date types from cells rather than guessing ISO text.
fn grid_unguarded(mut wb: Sheets<Cursor<&[u8]>>, sheet: Option<&str>) -> Result<Grid> {
    let names = wb.sheet_names();
    let pick = match sheet.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(s))
            .cloned()
            .ok_or_else(|| DataError::Format(format!("no sheet '{s}' (sheets: {})", names.join(", "))))?,
        None => names.first().cloned().ok_or_else(|| DataError::Format("the workbook has no sheets".into()))?,
    };
    check_size(&mut wb, &pick)?;
    let range = wb.worksheet_range(&pick).map_err(|e| DataError::Format(format!("sheet '{pick}': {e}")))?;
    let (h, w) = range.get_size();
    if h.saturating_mul(w) > MAX_CELLS {
        return Err(DataError::Format(format!("sheet '{pick}' is too large ({h} × {w} cells)")));
    }
    // The first row with anything in it, looking at Cancel on each row passed.
    let mut header_at = 0;
    for (i, r) in range.rows().enumerate() {
        crate::progress::check()?;
        if r.iter().any(|c| !cell(c).trim().is_empty()) {
            header_at = i;
            break;
        }
    }
    let dates = (0..w)
        .map(|i| {
            let mut ty = Some(FieldType::Date);
            let mut seen = false;
            for row in range.rows().skip(header_at + 1) {
                crate::progress::check()?;
                let Some(d) = row.get(i) else { continue };
                let text = cell(d);
                // `<Null>` is read as empty (and counted), so it types a column no more than an
                // empty cell does.
                if text.trim().is_empty() || crate::Value::is_null_marker(&text) {
                    continue;
                }
                let temporal = matches!(d, Data::DateTime(t) if !t.is_duration()) || matches!(d, Data::DateTimeIso(_));
                if !temporal {
                    ty = None;
                    break;
                }
                // A time without a day is kept as text. Invalid dates in an otherwise typed
                // column become null and are counted after the rows are read.
                if text.contains(':') && !text.contains(['T', 't']) {
                    ty = None;
                    break;
                }
                seen = true;
                if text.contains(['T', 't']) {
                    ty = Some(FieldType::DateTime);
                }
            }
            Ok(if seen { ty } else { None })
        })
        .collect::<Result<Vec<_>>>()?;
    // Serial 60 is the 1900 system's 1900-02-29, a day that never was. A column of dates reads it
    // as one that isn't a date (null, and counted); in a column of other things it is read as
    // empty and counted here, as it would not be text of a day.
    // Counted for the rows below the heading, each a value read as empty: kept, or left out as
    // empty when it was all the row held.
    let mut phantom_dates = vec![0usize; w];
    let mut error_cells = vec![0usize; w];
    // Serial date-times that held more than the microsecond, counted as their text is made.
    let mut rounded_dates = vec![0usize; w];
    // Error cells and rounded serials too are counted below the heading only: a title row's error
    // is no cell of the table.
    // Cancel is looked at once a row: the rows stop, and the read ends with it below.
    let stopped = std::cell::Cell::new(None);
    let mut rows = range
        .rows()
        .take_while(|_| match crate::progress::check() {
            Ok(()) => true,
            Err(e) => {
                stopped.set(Some(e));
                false
            }
        })
        .enumerate()
        .map(|(row, r)| {
            let mut errors: Vec<usize> = Vec::new();
            let mut phantom: Vec<usize> = Vec::new();
            let mut rounded: Vec<usize> = Vec::new();
            let cells = r
                .iter()
                .enumerate()
                .map(|(k, d)| match (d, dates.get(k)) {
                    (Data::Error(_), _) => {
                        errors.push(k);
                        String::new()
                    }
                    (Data::DateTime(t), Some(None)) if is_phantom_day(t) => {
                        phantom.push(k);
                        String::new()
                    }
                    (Data::DateTime(t), _) if !t.is_duration() => {
                        let stored = t.as_f64();
                        let (text, held_more) = excel_date(stored, is_1904(t), true);
                        // In a date-only column the rendered time was midnight. Rounding up to
                        // the next day changes the date; rounding down leaves the date intact.
                        let date_only = dates.get(k) == Some(&Some(FieldType::Date));
                        if held_more && (!date_only || stored.rem_euclid(1.0) > 0.5) {
                            rounded.push(k);
                        }
                        text
                    }
                    _ => cell(d),
                })
                .collect::<Vec<String>>();
            (row, cells, errors, phantom, rounded)
        });
    let (mut empty_error_rows, mut empty_phantom_rows) = (0, 0);
    let keep = |(_, cells, _, _, _): &(usize, Vec<String>, Vec<usize>, Vec<usize>, Vec<usize>)| cells.iter().any(|c| !c.trim().is_empty());
    // The first row with anything in it names the columns.
    let (header_row, headers, _, _, _) = rows.by_ref().find(keep).unwrap_or_default();
    // Stopped before the header: not an empty sheet.
    if let Some(e) = stopped.take() {
        return Err(e);
    }
    if headers.is_empty() {
        return Err(DataError::Format(format!("sheet '{pick}' is empty")));
    }
    // Columns without a heading are named by their letter, as the spreadsheet shows them (the
    // range starts at its first column with anything in it).
    let first_col = range.start().map(|(_, c)| c as usize).unwrap_or(0);
    let source_header = range.rows().nth(header_row);
    let mut header_error_cells = vec![0usize; w];
    let headers: Vec<String> = headers
        .into_iter()
        .enumerate()
        .map(|(i, h)| {
            if matches!(source_header.and_then(|r| r.get(i)), Some(Data::Error(_)))
                && let Some(n) = header_error_cells.get_mut(i)
            {
                *n = 1;
            }
            if h.trim().is_empty() { column_letter(first_col + i) } else { h.trim().to_string() }
        })
        .collect();
    let rows = rows
        .inspect(|(_, cells, errors, phantom, rounded)| {
            for k in errors {
                if let Some(n) = error_cells.get_mut(*k) {
                    *n += 1;
                }
            }
            for k in rounded {
                if let Some(n) = rounded_dates.get_mut(*k) {
                    *n += 1;
                }
            }
            // A data row left out whole, below the heading: one whose only values were error
            // cells, or serial-60 dates, read as empty (one with both is said with the errors).
            if cells.iter().all(|c| c.trim().is_empty()) {
                if !errors.is_empty() {
                    empty_error_rows += 1;
                } else if !phantom.is_empty() {
                    empty_phantom_rows += 1;
                }
            }
            for k in phantom {
                if let Some(n) = phantom_dates.get_mut(*k) {
                    *n += 1;
                }
            }
        })
        .filter(keep)
        .map(|(_, cells, _, _, _)| cells)
        .collect();
    if let Some(e) = stopped.take() {
        return Err(e);
    }
    Ok(Grid {
        names,
        pick,
        headers,
        rows,
        dates,
        rounded_dates,
        error_cells,
        header_error_cells,
        empty_error_rows,
        empty_phantom_rows,
        phantom_dates,
    })
}

/// Check every ZIP member before calamine opens it, without suffix or case filters. ODS
/// eagerly materializes every sheet in its constructor, even for a names-only read. Cancel is
/// looked at between members; inflating one member isn't interrupted. `false` permits only XLS.
fn check_expansion(bytes: &[u8]) -> Result<bool> {
    use crate::zip::Failure;
    if !bytes.windows(4).any(|b| b == b"PK\x03\x04") {
        return Ok(false);
    }
    let entries = match crate::zip::read_all_within(bytes, crate::zip::MAX_TOTAL) {
        Ok(entries) => entries,
        Err(Failure::Cancelled) => return Err(DataError::Cancelled),
        // An .xls can hold these signatures in its data (an embedded workbook, a stray run of
        // bytes): check_compound judges it. A member of an archive that does read is refused
        // whatever precedes it.
        Err(Failure::Layout(_)) if bytes.starts_with(COMPOUND) => return Ok(false),
        Err(Failure::Layout(m) | Failure::Member(m)) => return Err(DataError::Format(format!("spreadsheet: {m}"))),
    };
    let is_ods = entries
        .iter()
        .any(|(name, data)| name.eq_ignore_ascii_case("mimetype") && data.starts_with(b"application/vnd.oasis.opendocument.spreadsheet"));
    xlsb::check(&entries)?;
    for (name, data) in entries {
        crate::progress::check()?;
        if is_ods && name.eq_ignore_ascii_case("content.xml") {
            ods::check(&data, MAX_CELLS, crate::zip::MAX_TOTAL)?;
        }
    }
    Ok(true)
}

/// The signature of a compound file (`.xls`).
const COMPOUND: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";
/// Sector ids from here up are markers, not sectors.
const RESERVED_SECTORS: u32 = 0xFFFF_FFFA;
const DIFAT_SECTOR: u32 = 0xFFFF_FFFC;
const END_OF_CHAIN: u32 = 0xFFFF_FFFE;

/// Refuses a compound file (`.xls`) whose sector tables calamine can't walk safely. calamine
/// follows each chain of sectors through an allocation table without checking it: a chain that
/// loops runs forever, growing memory as it goes, and one that reaches past its table or its data
/// panics (still so in calamine 0.38). The tables are rebuilt here as calamine builds them (the
/// FAT, the directory, the mini FAT), and each chain calamine reads (the directory, the mini FAT,
/// the mini stream and the streams it opens) is replayed as it reads it, to the length it reads.
/// Other chains, and unused entries with junk in them, are never followed and aren't checked.
/// Other files pass unchecked.
fn check_compound(bytes: &[u8]) -> Result<()> {
    if !bytes.starts_with(COMPOUND) {
        return Ok(());
    }
    let u16_at = |at: usize| bytes.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: usize| bytes.get(at..at + 4).map_or(END_OF_CHAIN, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let size: usize = match u16_at(30) {
        0x09 => 512,
        0x0C => 4096,
        // calamine refuses the rest itself.
        _ => return Ok(()),
    };
    // The sectors follow the header, which takes one sector; calamine reads a sector cut short by
    // the end of the file as far as it goes.
    let body = bytes.get(size..).unwrap_or(&[]);
    let sector = |id: u32| -> &[u8] {
        let start = (id as usize).saturating_mul(size);
        body.get(start..start.saturating_add(size).min(body.len())).unwrap_or(&[])
    };
    let max_sector = body.len() / size;
    // The FAT's sectors: 109 listed in the header, more in a chain of DIFAT sectors whose last
    // entry links to the next (calamine takes the link off the end of the list it has gathered).
    let mut difat = words(bytes.get(76..512).unwrap_or(&[]))?;
    let mut next = u32_at(68);
    let mut hops = 0usize;
    while next < RESERVED_SECTORS {
        hops += 1;
        if hops > max_sector + 1 {
            return damaged("its DIFAT chain loops");
        }
        let more = sector(next);
        if more.is_empty() {
            // calamine would take the last FAT sector gathered for the next link.
            return damaged("a DIFAT sector is past the end of the file");
        }
        difat.extend(words(more)?);
        next = difat.pop().unwrap_or(END_OF_CHAIN);
    }
    let fat_sectors: Vec<u32> = difat.into_iter().filter(|id| *id < DIFAT_SECTOR).collect();
    // A file can't hold more FAT sectors than it has sectors.
    if fat_sectors.len() > max_sector + 1 {
        return damaged("its allocation table is larger than the file");
    }
    let mut fat = Vec::new();
    for id in fat_sectors {
        // A FAT sector bypasses Sectors::read. calamine slices from this start even when
        // EOF was reached before it, and panics instead of returning an error.
        if (id as usize).saturating_mul(size) > body.len() {
            return damaged("a FAT sector is past the end of the file");
        }
        fat.extend(words(sector(id))?);
    }
    let main = Sectors { table: &fat, data_len: body.len(), size };
    // The directory, one 128-byte entry per stream; its chain starts in the header, and calamine
    // reads it to its end.
    let dir: Vec<u8> = main.read(u32_at(48), usize::MAX)?.into_iter().flat_map(sector).copied().collect();
    let (entries, _) = dir.as_chunks::<128>();
    // Each stream's length: four bytes with 512-byte sectors, eight with 4096-byte ones, which
    // calamine expects to fit a `usize` (it panics in the browser on one past 4 GiB).
    let mut streams = Vec::new();
    for e in entries {
        let at = |i: usize| e.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let len = if size == 512 { u64::from(at(120)) } else { u64::from(at(120)) | (u64::from(at(124)) << 32) };
        let Ok(len) = usize::try_from(len) else {
            return damaged("a stream is longer than this system can address");
        };
        // The name as calamine reads it: decoded as UTF-16 (a byte-order mark is dropped, or
        // switches it to big-endian), up to the first NUL.
        let mut name = encoding_rs::UTF_16LE.decode(e.get(..64).unwrap_or(&[])).0.into_owned();
        if let Some(nul) = name.find('\0') {
            name.truncate(nul);
        }
        streams.push((name, at(116), len));
    }
    // Small streams sit in the mini stream (the root entry's chain), in 64-byte sectors laid out
    // by the mini FAT. calamine reads both only when the header gives the mini FAT a length.
    let mini_fat_len = u32_at(64) as usize;
    let (mini_fat, mini_len, root_sectors) = if mini_fat_len > 0 {
        let (root, root_len) = streams.first().map_or((END_OF_CHAIN, 0), |(_, s, l)| (*s, *l));
        let root_sectors = main.read(root, root_len)?;
        let mini_len = root_sectors.iter().map(|id| sector(*id).len()).sum::<usize>().min(root_len);
        let table_len = mini_fat_len.saturating_mul(size);
        let mini_fat: Vec<u8> = main.read(u32_at(60), table_len)?.into_iter().flat_map(sector).copied().take(table_len).collect();
        (words(&mini_fat)?, mini_len, root_sectors)
    } else {
        (Vec::new(), 0, Vec::new())
    };
    let mini = Sectors { table: &mini_fat, data_len: mini_len, size: 64 };
    // calamine reads these streams, each the first entry by its name (without regard to case),
    // through the mini FAT when it is shorter than 4096 bytes. Other entries, unused ones with
    // junk in them among them, are never read.
    let has_workbook = streams.iter().any(|(name, ..)| name.eq_ignore_ascii_case("Workbook"));
    for want in ["Workbook", "Book", "\u{5}SummaryInformation", "\u{5}DocumentSummaryInformation"] {
        if let Some((_, start, len)) = streams.iter().find(|(name, ..)| name.eq_ignore_ascii_case(want)) {
            let ids = if *len < 4096 { mini.read(*start, *len)? } else { main.read(*start, *len)? };
            if want == "Workbook" || (want == "Book" && !has_workbook) {
                // Fixed, whatever the memory: spreadsheets keep their own limits.
                if *len as u64 > crate::io::BYTES_FLOOR {
                    return Err(DataError::Format(format!(
                        "spreadsheet: the XLS Workbook stream is too large ({len} bytes; at most {} MiB)",
                        crate::io::BYTES_FLOOR >> 20
                    )));
                }
                // Read only the chosen stream. Small streams (< 4096 bytes) sit in the mini stream
                // (at most 4 KiB copied); larger Workbook streams (up to 256 MiB) are checked in
                // place through a sector-chain view without copying the whole stream.
                let checked = if *len < 4096 {
                    let workbook: Vec<u8> = ids
                        .iter()
                        .flat_map(|id| {
                            let from = (*id as usize).saturating_mul(64);
                            root_sectors.get(from / size).map_or(&[][..], |root| {
                                let data = sector(*root);
                                let offset = from % size;
                                data.get(offset..offset.saturating_add(64).min(data.len())).unwrap_or(&[])
                            })
                        })
                        .copied()
                        .take(*len)
                        .collect();
                    biff::check_stream(&biff::Stream::Slice(&workbook), MAX_CELLS)
                } else {
                    let stream = biff::Stream::from_sectors(body, &ids, size, *len);
                    biff::check_stream(&stream, MAX_CELLS)
                };
                checked.map_err(|e| DataError::Format(format!("spreadsheet: the .xls file cannot be read safely ({e})")))?;
            }
        }
    }
    Ok(())
}

/// Sectors of `size` bytes over `data_len` bytes of data, chained by `table`.
struct Sectors<'a> {
    table: &'a [u32],
    data_len: usize,
    size: usize,
}

impl Sectors<'_> {
    /// The sectors calamine reads for `len` bytes from `start`, replaying its walk: it reads a
    /// sector, stops once it has `len` bytes, and only then looks up the next link, unchecked. A
    /// sector must start within the data (calamine slices its buffer from the sector's start to
    /// what it could read, which panics for one past the data unless an earlier read happened to
    /// grow the buffer that far); a link must be in the table; and a chain can't read more sectors
    /// than there are without looping.
    fn read(&self, start: u32, len: usize) -> Result<Vec<u32>> {
        let mut ids = Vec::new();
        let (mut at, mut got) = (start, 0usize);
        while at != END_OF_CHAIN {
            let from = (at as usize).saturating_mul(self.size);
            if from > self.data_len {
                return damaged(if ids.is_empty() {
                    "a chain of sectors starts past the end of its data"
                } else {
                    "a chain of sectors runs past the end of its data"
                });
            }
            if ids.len() > self.data_len / self.size + 1 {
                return damaged("a chain of sectors loops");
            }
            ids.push(at);
            got = got.saturating_add(self.size.min(self.data_len - from));
            if got >= len {
                break;
            }
            let Some(next) = self.table.get(at as usize) else {
                return damaged("a chain of sectors runs past its allocation table");
            };
            at = *next;
        }
        Ok(ids)
    }
}

/// A sector's (or a table's) little-endian 32-bit words. calamine asserts that no partial
/// word remains, so refuse a cut-short table before handing the file to it.
fn words(b: &[u8]) -> Result<Vec<u32>> {
    let (whole, tail) = b.as_chunks::<4>();
    if !tail.is_empty() {
        return damaged("an allocation table ends with a partial 32-bit word");
    }
    Ok(whole.iter().map(|w| u32::from_le_bytes(*w)).collect())
}

fn damaged<T>(what: &str) -> Result<T> {
    Err(DataError::Format(format!("spreadsheet: the .xls file is damaged ({what})")))
}

/// Grows `bounds` (`r0, r1, c0, c1`) to include `(r, c)` and refuses spans past [`MAX_CELLS`].
fn grow_sheet_bounds(bounds: &mut Option<(u32, u32, u32, u32)>, (r, c): (u32, u32), sheet: &str) -> Result<()> {
    let (r0, r1, c0, c1) = bounds.map_or((r, r, c, c), |(r0, r1, c0, c1)| (r0.min(r), r1.max(r), c0.min(c), c1.max(c)));
    *bounds = Some((r0, r1, c0, c1));
    let rows = u64::from(r1 - r0) + 1;
    let cols = u64::from(c1 - c0) + 1;
    if rows.saturating_mul(cols) > MAX_CELLS as u64 {
        return Err(DataError::Format(format!(
            "sheet '{sheet}' is too large (cells from row {} to {}, column {} to {})",
            u64::from(r0) + 1,
            u64::from(r1) + 1,
            column_letter(c0 as usize),
            column_letter(c1 as usize)
        )));
    }
    Ok(())
}

/// Refuses a sheet whose cells span more than [`MAX_CELLS`] before calamine lays it out as a dense
/// grid (one cell at `XFD1048576` would ask for 17 billion): an `.xlsx` or `.xlsb` sheet's cells
/// are read one at a time for their extent first. Every `.xls` sheet's BIFF records and cell
/// spans are checked by [`check_compound`] before the workbook is opened; ODS repetition and
/// extents are checked by [`check_expansion`] before its eagerly loaded sheets are allocated.
fn check_size(wb: &mut Sheets<Cursor<&[u8]>>, sheet: &str) -> Result<()> {
    let mut b: Option<(u32, u32, u32, u32)> = None;
    let bad = |e: String| DataError::Format(format!("sheet '{sheet}': {e}"));
    match wb {
        Sheets::Xlsx(x) => {
            let mut cells = x.worksheet_cells_reader(sheet).map_err(|e| bad(e.to_string()))?;
            while let Some(c) = cells.next_cell().map_err(|e| bad(e.to_string()))? {
                grow_sheet_bounds(&mut b, c.get_position(), sheet)?;
            }
        }
        Sheets::Xlsb(x) => {
            let mut cells = x.worksheet_cells_reader(sheet).map_err(|e| bad(e.to_string()))?;
            while let Some(c) = cells.next_cell().map_err(|e| bad(e.to_string()))? {
                grow_sheet_bounds(&mut b, c.get_position(), sheet)?;
            }
        }
        Sheets::Xls(_) | Sheets::Ods(_) => {}
    }
    Ok(())
}

/// A cell as text: whole numbers without a decimal point, dates as ISO 8601, times of day as
/// ISO clock text with fractional seconds and durations as `[h]:MM:SS`.
fn cell(d: &Data) -> String {
    match d {
        Data::Empty | Data::Error(_) => String::new(),
        Data::String(s) => s.clone(),
        Data::Bool(b) => b.to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", *f as i64),
        Data::Float(f) => f.to_string(),
        Data::DateTime(dt) if dt.is_duration() => duration(dt.as_f64()),
        Data::DateTime(dt) => excel_date(dt.as_f64(), is_1904(dt), true).0,
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
    }
}

/// Whether a date cell is serial 60, the 1900 system's 1900-02-29.
fn is_phantom_day(dt: &ExcelDateTime) -> bool {
    !dt.is_duration() && !is_1904(dt) && dt.as_f64().floor() == 60.0
}

/// Days from the 1900 date system's day 0 to the 1904 one's (workbooks made on old Macs).
const DAYS_1900_TO_1904: f64 = 1462.0;

/// Whether a date counts its days from 1904: calamine converts it by its workbook's date system,
/// so the same serial converted from 1900 comes out differently.
fn is_1904(dt: &ExcelDateTime) -> bool {
    let v = dt.as_f64();
    v.is_finite()
        && (0.0..3_000_000.0).contains(&v)
        && dt.to_ymd_hms_milli() != ExcelDateTime::new(v, ExcelDateTimeType::DateTime, false).to_ymd_hms_milli()
}

/// A duration in days as `[h]:MM:SS` (hours past 24 kept, as Excel shows `[h]:mm:ss`).
fn duration(days: f64) -> String {
    if !days.is_finite() || days.abs() > 1e9 {
        return days.to_string();
    }
    let secs = (days.abs() * 86_400.0).round() as i64;
    let sign = if days < 0.0 && secs > 0 { "-" } else { "" };
    format!("{sign}{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// An Excel serial date as stored (days since 1899-12-30, or since 1904-01-01 in a workbook of the
/// 1904 system) as `YYYY-MM-DD`, or `YYYY-MM-DDTHH:MM:SS` when it has a time of day; a time alone (a
/// serial below 1) keeps fractional seconds as ISO text. The boolean says the serial held more than
/// the microsecond ([`crate::date::serial_datetime`]): the date system is applied in whole days,
/// so the serial is judged as stored.
fn excel_date(stored: f64, date1904: bool, with_time: bool) -> (String, bool) {
    let serial = stored + if date1904 { DAYS_1900_TO_1904 } else { 0.0 };
    if !serial.is_finite() || !(0.0..3_000_000.0).contains(&serial) {
        return (stored.to_string(), false);
    }
    // A time without a day is a serial below 1 in the 1900 system. In the 1904 system serial 0 is
    // 1904-01-01, a real day (ECMA-376 Part 1, §18.17.4.1), and the cell's type here can't tell a
    // time format from a date one, so it stays a date.
    if serial < 1.0 && with_time {
        return crate::date::serial_datetime(stored, 0)
            .and_then(|(t, rounded)| t.to_string().split_once('T').map(|(_, clock)| (clock.to_string(), rounded)))
            .unwrap_or_else(|| (stored.to_string(), false));
    }
    // Serial 60 is the 1900 system's fictitious 1900-02-29. Keep that invalid spelling so
    // a typed read reports it instead of silently changing it to a real day.
    if !date1904 && serial.floor() == 60.0 {
        return ("1900-02-29".into(), false);
    }
    // The 1904 system's day 0 is 1462 days after the 1900 one's; the 1900 system counts a day that
    // never was, so its days before it are one day later than their count.
    let epoch = -25_569 + if date1904 { DAYS_1900_TO_1904 as i64 } else { i64::from(serial < 60.0) };
    let Some((t, rounded)) = crate::date::serial_datetime(stored, epoch) else { return (stored.to_string(), false) };
    (if !with_time || t.is_date() { t.date().to_string() } else { t.to_string() }, rounded)
}

/// A column's letter name: A, B, …, Z, AA, AB…
pub(crate) fn column_letter(mut i: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (i % 26) as u8);
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// A minimal `.xlsx`: sheets of rows of cells (numbers, or inline strings), for tests.
#[doc(hidden)]
pub fn xlsx(sheets: &[(&str, &[&[&str]])]) -> Vec<u8> {
    // A cell given as `<c …>` XML goes in as it is (to place it with `r="…"`).
    let cell = |v: &str| {
        if v.starts_with("<c") {
            v.to_string()
        } else if v.parse::<f64>().is_ok() {
            format!("<c><v>{v}</v></c>")
        } else {
            format!("<c t=\"inlineStr\"><is><t>{v}</t></is></c>")
        }
    };
    let mut entries = vec![
        (
            "[Content_Types].xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>{}</Types>"#,
                (1..=sheets.len())
                    .map(|i| format!(r#"<Override PartName="/xl/worksheets/sheet{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#))
                    .collect::<String>()
            )
            .into_bytes(),
        ),
        (
            "_rels/.rels".to_string(),
            br#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#.to_vec(),
        ),
        (
            "xl/workbook.xml".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{}</sheets></workbook>"#,
                sheets.iter().enumerate().map(|(i, (n, _))| format!(r#"<sheet name="{n}" sheetId="{}" r:id="rId{}"/>"#, i + 1, i + 1)).collect::<String>()
            )
            .into_bytes(),
        ),
        (
            "xl/_rels/workbook.xml.rels".to_string(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                (1..=sheets.len())
                    .map(|i| format!(r#"<Relationship Id="rId{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{i}.xml"/>"#))
                    .collect::<String>()
            )
            .into_bytes(),
        ),
    ];
    for (i, (_, rows)) in sheets.iter().enumerate() {
        let data: String = rows.iter().map(|r| format!("<row>{}</row>", r.iter().map(|v| cell(v)).collect::<String>())).collect();
        entries.push((
            format!("xl/worksheets/sheet{}.xml", i + 1),
            format!(r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{data}</sheetData></worksheet>"#).into_bytes(),
        ));
    }
    crate::zip::write(&entries).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    /// The independent short-cell fixture must be refused, never imported without attributes.
    #[test]
    fn loss_coverage_xlsb_short_cells() {
        let clean = include_bytes!("../../engine/testdata/reading-losses/book-clean.xlsb");
        let short = include_bytes!("../../engine/testdata/reading-losses/book-short.xlsb");
        let (ds, report) = read(clean, "a", None, &Default::default()).unwrap();
        assert_eq!(ds.fields.len(), 2);
        assert_eq!(ds.value(0, 0), &crate::Value::Int(7));
        assert!(report.messages.is_empty());
        let error = read(short, "a", None, &Default::default()).unwrap_err().to_string();
        assert!(error.contains("unsupported XLSB short-cell records"), "{error}");
        assert!(sheet_names(short).unwrap_err().to_string().contains("short-cell"));
        assert!(columns(short, None, None).unwrap_err().to_string().contains("short-cell"));
    }

    #[test]
    fn dates_and_letters() {
        assert_eq!(excel_date(45_000.0, false, false).0, "2023-03-15");
        assert_eq!(excel_date(25_569.5, false, true).0, "1970-01-01T12:00:00");
        assert_eq!(excel_date(1.0, false, false).0, "1900-01-01");
        assert_eq!(excel_date(59.0, false, false).0, "1900-02-28");
        assert_eq!(excel_date(61.0, false, false).0, "1900-03-01");
        assert_eq!(excel_date(45_000.999_999_9, false, true).0, "2023-03-15T23:59:59.991360", "fractional seconds are kept");
        assert_eq!(excel_date(0.5, false, true).0, "12:00:00", "a time of day alone");
        assert_eq!(excel_date(0.500_001, false, true).0, "12:00:00.086400", "clock fractions are kept");
        assert_eq!(excel_date(0.0, false, true).0, "00:00:00");
        // Day 0 of the 1904 system is a real day, 1904-01-01, not a time alone.
        assert_eq!(excel_date(0.0, true, false).0, "1904-01-01");
        assert_eq!(excel_date(0.5, true, true).0, "1904-01-01T12:00:00");
        assert_eq!(excel_date(1.5, true, true).0, "1904-01-02T12:00:00");
        assert_eq!(excel_date(1.5, false, true).0, "1900-01-01T12:00:00");
        assert_eq!(duration(1.5), "36:00:00");
        assert_eq!(duration(-0.25), "-6:00:00");
        // A 1904-system date is the same day as its 1900-system serial plus 1462.
        let d1904 = ExcelDateTime::new(45_000.0 - DAYS_1900_TO_1904, ExcelDateTimeType::DateTime, true);
        assert!(is_1904(&d1904));
        assert_eq!(cell(&Data::DateTime(d1904)), "2023-03-15");
        let d1900 = ExcelDateTime::new(45_000.0, ExcelDateTimeType::DateTime, false);
        assert!(!is_1904(&d1900));
        assert_eq!(cell(&Data::DateTime(d1900)), "2023-03-15");
        assert_eq!(column_letter(0), "A");
        assert_eq!(column_letter(25), "Z");
        assert_eq!(column_letter(26), "AA");
        assert_eq!(column_letter(701), "ZZ");
        assert!(is_sheet_name("a.XLSX") && is_sheet_name("b.ods") && !is_sheet_name("c.csv"));
    }

    #[test]
    fn workbook_date_cells_are_typed_but_date_looking_text_is_not() {
        let book = xlsx(&[(
            "Dates",
            &[
                &["day", "moment", "text", "mixed"],
                &[
                    r#"<c t="d"><v>2024-02-29</v></c>"#,
                    r#"<c t="d"><v>2026-03-05T14:30:00.123456+02:00</v></c>"#,
                    "2024-02-29",
                    r#"<c t="d"><v>2024-02-29</v></c>"#,
                ],
                &[r#"<c t="d"><v>2026-02-30</v></c>"#, "", "2026-03-05", "other"],
            ],
        )]);
        let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
        assert_eq!(
            ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>(),
            [FieldType::Date, FieldType::DateTime, FieldType::Text, FieldType::Text]
        );
        assert_eq!(ds.value(0, 0).to_string(), "2024-02-29");
        assert_eq!(ds.value(0, 1).to_string(), "2026-03-05T14:30:00.123456+02:00");
        assert!(ds.value(1, 0).is_null());
        assert!(report.unread_dates.unwrap().starts_with("1 value"));
        assert_eq!(ds.value(0, 3), &Value::Text("2024-02-29".into()));
    }

    /// A workbook's `book` with its cells styled by number format `fmt` (`<c s="0">`), of the 1904
    /// date system when `date1904`.
    fn styled_xlsx(book: &[u8], fmt: u32, date1904: bool) -> Vec<u8> {
        let mut entries = crate::zip::read(book).unwrap();
        let styles = format!(
            r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf numFmtId="{fmt}"/></cellXfs></styleSheet>"#
        );
        entries.push(("xl/styles.xml".into(), styles.into_bytes()));
        if date1904 {
            let at = entries.iter().position(|(n, _)| n == "xl/workbook.xml").unwrap();
            let xml = String::from_utf8(entries[at].1.clone()).unwrap().replace("<sheets>", r#"<workbookPr date1904="1"/><sheets>"#);
            entries[at].1 = xml.into_bytes();
        }
        crate::zip::write(&entries).unwrap()
    }

    /// Making a sheet's cells text looks at Cancel once a row, as typing its columns does, and a
    /// Cancel at any look ends the read with it, never with the rows read so far.
    #[test]
    fn a_sheet_looks_at_cancel_once_a_row_as_its_cells_become_text() {
        use crate::progress::tests::Counted;
        let cells: Vec<String> = (0..20).map(|i| format!(r#"<c t="d"><v>2023-03-{:02}</v></c>"#, i + 1)).collect();
        let mut rows: Vec<Vec<&str>> = vec![vec!["day"]];
        rows.extend(cells.iter().map(|c| vec![c.as_str()]));
        let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
        let book = xlsx(&[("Dates", &rows)]);
        let counted = std::sync::Arc::new(Counted::default());
        {
            let _probe = crate::progress::install(Some(counted.clone()));
            read(&book, "dates", None, &CsvOptions::default()).unwrap();
        }
        let looks = counted.checks.load(std::sync::atomic::Ordering::Relaxed);
        // 20 rows typed, then 21 made text: the header and each row.
        assert!(looks >= 41, "{looks}");
        for n in 0..looks {
            let _probe = crate::progress::install(Some(std::sync::Arc::new(Counted { after_checks: Some(n), ..Default::default() })));
            let got = read(&book, "dates", None, &CsvOptions::default());
            assert!(matches!(got, Err(DataError::Cancelled)), "look {n}: {:?}", got.map(|(d, r)| (d.features.len(), r)));
        }
    }

    /// A `<Null>` cell among date cells is read as empty and said, and doesn't make the column
    /// text (#1894); a column of dates alone says nothing.
    #[test]
    fn a_null_cell_does_not_make_a_date_column_text() {
        let date = |d: &str| format!(r#"<c t="d"><v>{d}</v></c>"#);
        let (a, b) = (date("2023-03-15"), date("2023-03-16"));
        let book = xlsx(&[("Dates", &[&["day"], &[&a], &["&lt;Null&gt;"], &[&b]])]);
        let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Date);
        assert_eq!(ds.value(0, 0).to_string(), "2023-03-15");
        assert!(ds.value(1, 0).is_null());
        assert_eq!(ds.value(2, 0).to_string(), "2023-03-16");
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["1 value written as Null was read as empty, in 'day'"]);
        assert_eq!(report.unread_dates, None);
        let book = xlsx(&[("Dates", &[&["day"], &[&a], &[&b]])]);
        let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::Date);
        assert!(report.messages.is_empty(), "{report:?}");
    }

    /// An ISO date-time cell with seven fractional digits is rounded to the microsecond and said,
    /// as a GPX time is; six are kept as they are.
    #[test]
    fn workbook_iso_times_past_the_microsecond_are_rounded_and_said() {
        let cell = |t: &str| format!(r#"<c t="d"><v>{t}</v></c>"#);
        let book = xlsx(&[("Times", &[&["moment"], &[&cell("2019-07-04T12:30:15.1234567Z")], &[&cell("2019-07-04T12:30:16Z")]])]);
        let (ds, report) = read(&book, "times", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::DateTime);
        assert_eq!(ds.value(0, 0).to_string(), "2019-07-04T12:30:15.123457Z");
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            ["1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'moment'"]
        );
        // A serial cell that held more than the microsecond, in the same column, is said in the
        // same notice.
        let book =
            xlsx(&[("Times", &[&["moment"], &[&cell("2019-07-04T12:30:15.1234567Z")], &[r#"<c s="0"><v>45000.000001428896</v></c>"#]])]);
        let book = styled_xlsx(&book, 22, false);
        let (ds, report) = read(&book, "times", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.fields[0].ty, FieldType::DateTime);
        assert_eq!(
            report.messages.texts().collect::<Vec<_>>(),
            ["2 date-times were rounded to the microsecond, as more digits than that aren't kept, in 'moment'"]
        );
        let book = xlsx(&[("Times", &[&["moment"], &[&cell("2019-07-04T12:30:15.123456Z")]])]);
        let (ds, report) = read(&book, "times", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.value(0, 0).to_string(), "2019-07-04T12:30:15.123456Z");
        assert!(report.messages.is_empty() && report.rounded_dates.is_none(), "{report:?}");
    }

    /// Whole minutes are never said to be rounded, in either date system: the system and the 1900
    /// system's leap day are applied in whole days, not by adding to the serial, which would
    /// round it again where the sum crosses a power of two (#1894).
    #[test]
    fn whole_minutes_are_not_rounded_in_either_date_system() {
        // Stored days whose shifted sums cross a power of two: 1 and 3 in the 1900 system (one day
        // is added before 1900-03-01), 16383 and 32767 in the 1904 system (1462 days are added).
        for (day, date1904) in [(1i64, false), (3, false), (16_383, true), (32_767, true)] {
            // The minute's serial as decimal text to 30 places, which the reader rounds once.
            let serial = |minute: i64| format!(r#"<c s="0"><v>{}</v></c>"#, crate::date::serial_text(day, minute, 1440));
            let cells: Vec<String> = (0..1440).map(serial).collect();
            let mut rows: Vec<Vec<&str>> = vec![vec!["moment"]];
            rows.extend(cells.iter().map(|c| vec![c.as_str()]));
            let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
            let book = xlsx(&[("Dates", &rows)]);
            let book = styled_xlsx(&book, 22, date1904);
            let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
            assert_eq!(ds.fields[0].ty, FieldType::DateTime, "day {day}");
            assert!(report.messages.is_empty() && report.rounded_dates.is_none(), "day {day}: {report:?}");
            let micros = |row: usize| match ds.value(row, 0) {
                crate::ValueRef::DateTime(t) => t.micros(),
                v => panic!("day {day}, row {row}: {v:?}"),
            };
            for minute in 0..1440 {
                assert_eq!(micros(minute) - micros(0), minute as i64 * 60_000_000, "day {day}, minute {minute}");
            }
        }
    }

    /// In a 1904 workbook, cells on day 0 (1904-01-01) are dates like any other, so a date column
    /// stays one; in a 1900 workbook a serial below 1 is a time alone and stays text.
    #[test]
    fn day_0_of_a_1904_workbook_is_a_date() {
        let book = |serials: &[&str], fmt: u32, date1904: bool| {
            let cells: Vec<String> = serials.iter().map(|s| format!(r#"<c s="0"><v>{s}</v></c>"#)).collect();
            let mut rows: Vec<Vec<&str>> = vec![vec!["day"]];
            rows.extend(cells.iter().map(|c| vec![c.as_str()]));
            let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
            let book = styled_xlsx(&xlsx(&[("Dates", &rows)]), fmt, date1904);
            read(&book, "dates", None, &CsvOptions::default()).unwrap()
        };
        let (ds, report) = book(&["0", "1"], 14, true);
        assert_eq!(ds.fields[0].ty, FieldType::Date, "{report:?}");
        assert_eq!(ds.value(0, 0).to_string(), "1904-01-01");
        let (ds, report) = book(&["0.5", "1.25"], 22, true);
        assert_eq!(ds.fields[0].ty, FieldType::DateTime, "{report:?}");
        assert_eq!(ds.value(0, 0).to_string(), "1904-01-01T12:00:00");
        assert!(report.messages.is_empty(), "{report:?}");
        let (ds, _) = book(&["0.5"], 22, false);
        assert_eq!(ds.fields[0].ty, FieldType::Text);
        assert_eq!(ds.value(0, 0).to_string(), "12:00:00");
    }

    /// A workbook of the 1904 date system has no 1900-02-29: its serial 60 is a real day, and its
    /// serials read as they did before serials were judged as stored. A negative serial isn't
    /// taken for the 1904 system (`is_1904` looks at serials from 0), so it reads as the number it
    /// is, then as no date, as it always has.
    #[test]
    fn a_1904_workbook_has_no_phantom_leap_day() {
        let book = |serials: &[&str]| {
            let cells: Vec<String> = serials.iter().map(|s| format!(r#"<c s="0"><v>{s}</v></c>"#)).collect();
            let mut rows: Vec<Vec<&str>> = vec![vec!["day"]];
            rows.extend(cells.iter().map(|c| vec![c.as_str()]));
            let rows: Vec<&[&str]> = rows.iter().map(Vec::as_slice).collect();
            let book = styled_xlsx(&xlsx(&[("Dates", &rows)]), 14, true);
            read(&book, "dates", None, &CsvOptions::default()).unwrap()
        };
        let (ds, report) = book(&["59", "60", "61"]);
        assert_eq!(ds.fields[0].ty, FieldType::Date);
        let days: Vec<String> = (0..3).map(|r| ds.value(r, 0).to_string()).collect();
        assert_eq!(days, ["1904-02-29", "1904-03-01", "1904-03-02"]);
        assert!(report.messages.is_empty(), "{report:?}");
        // A negative serial: no date, and counted, as before.
        let (ds, report) = book(&["-1000", "61"]);
        assert_eq!(ds.fields[0].ty, FieldType::Date);
        assert!(ds.value(0, 0).is_null(), "{:?}", ds.value(0, 0));
        assert_eq!(ds.value(1, 0).to_string(), "1904-03-02");
        assert_eq!(
            report.unread_dates.as_ref().map(crate::loss::Note::as_str),
            Some("1 value isn't a date and was read as empty, in 'day'")
        );
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["1 value isn't a date and was read as empty, in 'day'"]);
    }

    #[test]
    fn wkt_curves_in_a_workbook_are_read_as_segments_and_said() {
        let rows: &[&[&str]] = &[&["name", "wkt"], &["a", "CIRCULARSTRING(1 0,2 1,3 0)"], &["b", "LINESTRING(0 0,1 1)"]];
        let (ds, report) = read(&xlsx(&[("Lines", rows)]), "lines", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.geometry_type, crate::GeometryType::Polyline);
        assert!(matches!(ds.features.geometry(0).as_deref(), Some(crate::Geometry::Line(parts)) if parts[0].len() == 65));
        let lost: Vec<_> = report.messages.iter().filter_map(|n| n.loss).collect();
        assert_eq!(lost, [crate::loss::LossCode::ApproximatedCurve]);
    }

    /// A rounded serial in the WKT column isn't WKT, so its row has no geometry, and the bad-WKT
    /// notice counts it.
    #[test]
    fn a_serial_in_the_wkt_column_is_counted_as_bad_wkt() {
        let book = xlsx(&[("Dates", &[&["geom", "name"], &[r#"<c s="0"><v>45000.000001428896</v></c>"#, "a"]])]);
        let book = styled_xlsx(&book, 22, false);
        let opts = CsvOptions { wkt: Some("geom".into()), ..CsvOptions::default() };
        let (ds, report) = read(&book, "dates", None, &opts).unwrap();
        assert!(ds.features[0].geometry.is_none());
        assert!(report.messages.iter().any(|m| m.as_str() == "1 rows had geometry that isn't readable WKT"), "{report:?}");
    }

    #[test]
    fn a_workbook_date_rounding_past_midnight_reports_the_change() {
        let midnight = 20_001.0_f64;
        for (serial, rounded) in [(midnight, false), (midnight.next_down(), true), (midnight.next_up(), false)] {
            let cell = format!(r#"<c s="0"><v>{serial}</v></c>"#);
            let book = styled_xlsx(&xlsx(&[("Dates", &[&["day"], &[&cell]])]), 22, false);
            let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
            assert_eq!(ds.fields[0].ty, FieldType::Date, "{serial}");
            assert_eq!(ds.value(0, 0).to_string(), "1954-10-04", "{serial}");
            assert_eq!(report.messages.iter().any(|n| n.loss == Some(crate::loss::LossCode::ChangedRounded)), rounded, "{serial}");
            // The day changed, which is more than rounding to the microsecond.
            if rounded {
                let said: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ChangedRounded)).collect();
                assert_eq!(
                    said[0].as_str(),
                    "1 date moved to the next day, as the time stored with it was a fraction of a microsecond before midnight and rounds up to it, in 'day'",
                    "{serial}"
                );
            }
        }
    }

    /// Native numeric date styles reach the public reader's rounding notice, including
    /// time-only text. A serial is said to be rounded only when it holds more than the
    /// microsecond: 45000.1 isn't 45000.1 in binary, but it is the f64 02:24:00 makes, so nothing
    /// finer was lost (#1894). 45000.123456789 is 15 significant digits, which hold the time here
    /// only to 8.64 µs, so it is what a program writing 15 digits writes for its microsecond.
    /// 0.123456789 days is 02:57:46.6665696, and 45000.000001428896 is 0.12345663 s past
    /// midnight, which were rounded.
    #[test]
    fn workbook_serial_dates_report_rounding_and_keep_clock_fractions() {
        let cases = [
            ("45000.5", false),
            ("45000.1", false),
            ("0.5", false),
            ("0.500001", false),
            ("0.123456789", true),
            ("45000.123456789", false),
            ("45000.000001428896", true),
        ];
        for (serial, rounded) in cases {
            let cell = format!(r#"<c s="0"><v>{serial}</v></c>"#);
            let book = xlsx(&[("Dates", &[&["moment"], &[&cell]])]);
            let book = styled_xlsx(&book, 22, false);
            let (ds, report) = read(&book, "dates", None, &CsvOptions::default()).unwrap();
            let notices: Vec<_> = report.messages.iter().filter(|n| n.contains("rounded to the microsecond")).collect();
            assert_eq!(notices.len(), usize::from(rounded), "{serial}: {report:?}");
            assert_eq!(report.rounded_dates.is_some(), rounded, "{serial}");
            if rounded {
                // A time without a day stays text, so it is said as a time.
                let what = if ds.fields[0].ty == FieldType::DateTime { "1 date-time was" } else { "1 date or time value was" };
                assert_eq!(
                    notices[0].as_str(),
                    format!("{what} rounded to the microsecond, as more digits than that aren't kept, in 'moment'")
                );
                assert_eq!(notices[0].loss, Some(crate::loss::LossCode::ChangedRounded));
                assert_eq!(ds.fields[0].ty == FieldType::DateTime, serial != "0.123456789");
            }
            if serial == "45000.123456789" {
                assert_eq!(ds.value(0, 0).to_string(), "2023-03-15T02:57:46.666569");
            }
            if serial == "45000.000001428896" {
                assert_eq!(ds.value(0, 0).to_string(), "2023-03-15T00:00:00.123457");
            }
            if serial == "0.500001" {
                assert_eq!(ds.fields[0].ty, FieldType::Text);
                assert_eq!(ds.value(0, 0).to_string(), "12:00:00.086400");
            }
            if serial == "0.123456789" {
                assert_eq!(ds.value(0, 0).to_string(), "02:57:46.666570");
            }
            if serial == "45000.1" {
                assert_eq!(ds.value(0, 0).to_string(), "2023-03-15T02:24:00");
            }
        }
    }

    /// Serial 60, Excel's 1900-02-29, is no day: in a column of dates it is empty and counted, and
    /// so it is in a column of other things (not text of a day that never was). Other serials
    /// there, and time-only cells, are as they were.
    #[test]
    fn the_phantom_leap_day_is_empty_and_counted_in_a_mixed_column() {
        let book = |cells: [&str; 3]| {
            let rows: Vec<String> =
                cells.iter().map(|c| if *c == "x" { (*c).to_string() } else { format!(r#"<c s="0"><v>{c}</v></c>"#) }).collect();
            let book = xlsx(&[("Dates", &[&["a"], &[&rows[0]], &[&rows[1]], &[&rows[2]]])]);
            let book = styled_xlsx(&book, 14, false);
            read(&book, "dates", None, &CsvOptions::default()).unwrap()
        };
        // A column of dates: the cell is null and counted.
        let (ds, report) = book(["45000", "60", "45002"]);
        assert_eq!(ds.fields[0].ty, FieldType::Date);
        assert!(ds.value(1, 0).is_null());
        assert_eq!(report.unread_dates.as_ref().map(crate::loss::Note::as_str), Some("1 value isn't a date and was read as empty, in 'a'"));
        // A mixed column (text among the dates) says the same, and keeps the rest as text.
        let (ds, report) = book(["45000", "60", "x"]);
        assert_eq!(ds.fields[0].ty, FieldType::Text);
        // (A row left with nothing in it is skipped, as any empty row is.)
        let seen: Vec<String> = (0..ds.features.len()).map(|r| ds.value(r, 0).to_string()).collect();
        assert_eq!(seen, ["2023-03-15", "x"], "{seen:?}");
        assert_eq!(report.unread_dates.as_ref().map(crate::loss::Note::as_str), Some("1 value isn't a date and was read as empty, in 'a'"));
        // Without it, nothing is said.
        let (_, report) = book(["45000", "61", "x"]);
        assert_eq!(report.unread_dates, None);
    }

    /// Serial 60 in the WKT column: the cell is empty, so its row has no geometry, and that is said;
    /// a WKT column without one says nothing of it.
    #[test]
    fn the_phantom_leap_day_in_a_wkt_column_is_said() {
        let book = |second: &str| {
            let book = xlsx(&[("Places", &[&["name", "wkt"], &["a", "POINT (1 2)"], &["b", second]])]);
            let book = styled_xlsx(&book, 14, false);
            let opts = CsvOptions { wkt: Some("wkt".into()), ..CsvOptions::default() };
            read(&book, "places", None, &opts).unwrap()
        };
        let (ds, report) = book(r#"<c s="0"><v>60</v></c>"#);
        assert_eq!(ds.features.len(), 2);
        assert_eq!(ds.features.iter().filter(|f| f.geometry.is_none()).count(), 1);
        assert!(
            report.messages.says(
                "1 value in 'wkt' isn't a date and was read as empty, so its row has no geometry, or is left out if it held nothing else"
            ),
            "{:?}",
            report.messages
        );
        let said = report.messages.iter().find(|m| m.contains("isn't a date")).unwrap();
        assert_eq!(said.loss, Some(crate::loss::LossCode::DroppedValue));
        let (_, report) = book("POINT (3 4)");
        assert!(!report.messages.iter().any(|m| m.contains("isn't a date")), "{:?}", report.messages);
        // A row whose only value is serial 60 in the WKT column is left out as empty, and its value
        // read as empty is said.
        let phantom = r#"<c s="0"><v>60</v></c>"#;
        let empty = xlsx(&[("Places", &[&["name", "wkt"], &["a", "POINT (1 2)"], &["", phantom]])]);
        let mut entries = crate::zip::read(&empty).unwrap();
        entries.push(("xl/styles.xml".into(), br#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf numFmtId="14"/></cellXfs></styleSheet>"#.to_vec()));
        let opts = CsvOptions { wkt: Some("wkt".into()), ..CsvOptions::default() };
        let (ds, report) = read(&crate::zip::write(&entries).unwrap(), "places", None, &opts).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|m| m.contains("1 value in 'wkt' isn't a date")), "{:?}", report.messages);
        let row = report.messages.iter().find(|m| m.contains("row was omitted")).unwrap();
        assert_eq!(row.loss, Some(crate::loss::LossCode::DroppedFeature));
        // One above the heading is no data row: nothing of it is said.
        let above = xlsx(&[("Places", &[&["", phantom], &["name", "wkt"], &["a", "POINT (1 2)"]])]);
        let mut entries = crate::zip::read(&above).unwrap();
        entries.push(("xl/styles.xml".into(), br#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf numFmtId="14"/></cellXfs></styleSheet>"#.to_vec()));
        let (ds, report) = read(&crate::zip::write(&entries).unwrap(), "places", None, &opts).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(!report.messages.iter().any(|m| m.contains("omitted") || m.contains("isn't a date")), "{:?}", report.messages);
        // Nor is one there with an error cell besides: no row of the data is left out.
        let error = r#"<c t="e"><v>#DIV/0!</v></c>"#;
        let mixed = xlsx(&[("Places", &[&[error, phantom], &["name", "wkt"], &["a", "POINT (1 2)"]])]);
        let mut entries = crate::zip::read(&mixed).unwrap();
        entries.push(("xl/styles.xml".into(), br#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="1"><xf numFmtId="14"/></cellXfs></styleSheet>"#.to_vec()));
        let (ds, report) = read(&crate::zip::write(&entries).unwrap(), "places", None, &opts).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(!report.messages.iter().any(|m| m.contains("omitted") || m.contains("error cell")), "{:?}", report.messages);
    }

    /// Multiple errors in one column and another column count once each; blank cells don't.
    #[test]
    fn error_cells_are_counted_without_changing_other_values() {
        let error = r#"<c t="e"><v>#DIV/0!</v></c>"#;
        let book = xlsx(&[("S", &[&["id", "note", "other"], &["7", error, "kept"], &["8", error, error], &["9", "", ""]])]);
        let (ds, report) = read(&book, "book", None, &CsvOptions::default()).unwrap();
        assert_eq!(report.messages.texts().collect::<Vec<_>>(), ["3 spreadsheet error cells were read as empty, in 'note', 'other'"]);
        assert_eq!(report.messages[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert_eq!(report.skipped, 0);
        let attrs: Vec<_> = ds.features.iter().map(|f| f.attrs.clone()).collect();
        use crate::Value::{Int, Null, Text};
        assert_eq!(attrs, [vec![Int(7), Null, Text("kept".into())], vec![Int(8), Null, Null], vec![Int(9), Null, Null]]);
    }

    /// Error headings still use column letters, with the lost heading counted separately.
    #[test]
    fn spreadsheet_error_headings_are_reported() {
        let error = r#"<c t="e"><v>#REF!</v></c>"#;
        for heading in ["", error] {
            let book = xlsx(&[("S", &[&["id", heading], &["7", "kept"]])]);
            let (ds, report) = read(&book, "book", None, &CsvOptions::default()).unwrap();
            assert_eq!(ds.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["id", "B"]);
            assert_eq!(ds.features[0].attrs, [crate::Value::Int(7), crate::Value::Text("kept".into())]);
            let expected = if heading.is_empty() { vec![] } else { vec!["1 erroneous heading was named by its column letter, 'B'"] };
            assert_eq!(report.messages.texts().collect::<Vec<_>>(), expected);
        }
    }

    /// Error-only rows and genuinely blank rows keep their omission behavior, but only the
    /// former lose source content and need a counted notice.
    #[test]
    fn spreadsheet_error_only_rows_are_counted_when_omitted() {
        let error = r#"<c t="e"><v>#N/A</v></c>"#;
        for cell in ["", error] {
            let book = xlsx(&[("S", &[&["id", "note"], &["7", "kept"], &[cell, cell], &["", ""], &["8", ""]])]);
            let (ds, report) = read(&book, "book", None, &CsvOptions::default()).unwrap();
            let attrs: Vec<_> = ds.features.iter().map(|f| f.attrs.clone()).collect();
            use crate::Value::{Int, Null, Text};
            assert_eq!(attrs, [vec![Int(7), Text("kept".into())], vec![Int(8), Null]]);
            let expected = if cell.is_empty() {
                vec![]
            } else {
                vec!["2 spreadsheet error cells were read as empty, in 'id', 'note'", "1 otherwise empty row with error cells was omitted"]
            };
            assert_eq!(report.messages.texts().collect::<Vec<_>>(), expected);
            if !expected.is_empty() {
                use crate::loss::LossCode::{DroppedFeature, DroppedValue};
                assert_eq!(report.messages.iter().map(|m| m.loss).collect::<Vec<_>>(), [Some(DroppedValue), Some(DroppedFeature)]);
            }
        }
    }

    #[test]
    fn reads_sheets() {
        let book = xlsx(&[
            (
                "Cities",
                &[
                    &["name", "lon", "lat", "pop"],
                    &["Paris", "2.35", "48.85", "2100000"],
                    &["", "", "", ""],
                    &["Rome", "12.5", "41.9", "2800000"],
                ],
            ),
            ("Utm", &[&["", "", ""], &["id", "easting", "northing"], &["1", "500000", "4649776"]]),
            ("Notes", &[&["text", ""], &["hello", "x"]]),
        ]);
        assert_eq!(sheet_names(&book).unwrap(), ["Cities", "Utm", "Notes"]);
        let (ds, rep) = read(&book, "book", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.name, "book Cities");
        assert_eq!(ds.features.len(), 2, "the empty row is passed over");
        assert_eq!(ds.geometry_type, crate::GeometryType::Point);
        assert_eq!(ds.fields.iter().find(|f| f.name == "pop").map(|f| f.ty), Some(crate::FieldType::Integer));
        assert!(rep.messages.iter().any(|m| m.contains("Utm, Notes")));
        // The header row comes after a blank one; the coordinates are UTM 33N.
        let opts = CsvOptions { crs: crate::raster::Crs::from_epsg(32633), ..CsvOptions::default() };
        let (ds, _) = read(&book, "book", Some("utm"), &opts).unwrap();
        let e = ds.in_lonlat().unwrap().features[0].geometry.as_ref().unwrap().extent();
        assert!((e.min_x - 15.0).abs() < 0.01 && (e.min_y - 42.0).abs() < 0.05, "{e:?}");
        let (ds, _) = read(&book, "book", Some("Notes"), &CsvOptions::default()).unwrap();
        assert_eq!(ds.geometry_type, crate::GeometryType::None);
        assert_eq!(ds.fields[1].name, "B", "a column without a heading is named by its letter");
        assert!(read(&book, "book", Some("Missing"), &CsvOptions::default()).is_err());
        // The columns Add Delimited Text offers, found as the sheet is read.
        let c = columns(&book, None, None).unwrap();
        assert_eq!(c.names, ["name", "lon", "lat", "pop"]);
        assert_eq!((c.x.as_deref(), c.y.as_deref(), c.delimiter), (Some("lon"), Some("lat"), None));
        let c = columns(&book, Some("utm"), None).unwrap();
        assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("easting"), Some("northing")));
        assert_eq!(columns(&book, Some("Notes"), None).unwrap().names, ["text", "B"]);
        for cut in (0..book.len()).step_by(61) {
            let _ = read(&book[..cut], "t", None, &CsvOptions::default());
            let _ = columns(&book[..cut], None, None);
        }
    }

    #[test]
    fn csv_point_fields_skip_typed_dates_in_a_competing_sheet_pair() {
        // Even a malformed date that looks numeric is never a numeric attribute.
        let dated = r#"<c t="d"><v>1,25</v></c>"#;
        let book = xlsx(&[("Dates", &[&["X", "Y", "Longitude", "Latitude"], &["2", "3", dated, "4"]])]);
        let c = columns(&book, None, None).unwrap();
        assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some("X"), Some("Y")));
        let (ds, _) = read(&book, "t", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.features[0].geometry, Some(crate::Geometry::Point(crate::Coord::new(2.0, 3.0))));
    }

    /// Spreadsheet defaults respect a projected CRS just as the delimited reader does.
    #[test]
    fn coordinate_columns_follow_crs() {
        use crate::raster::Crs;
        let book = xlsx(&[("Mixed", &[&["X", "Y", "Longitude", "Latitude"], &["1000", "2000", "3", "4"]])]);
        for (crs, expected) in [
            (None, ("Longitude", "Latitude")),
            (Some(Crs::LonLat), ("Longitude", "Latitude")),
            (Some(Crs::parse("+proj=latlong +datum=WGS84 +no_defs").unwrap()), ("Longitude", "Latitude")),
            (Some(Crs::parse("EPSG:2263").unwrap()), ("X", "Y")),
        ] {
            let c = columns(&book, None, crs).unwrap();
            assert_eq!((c.x.as_deref(), c.y.as_deref()), (Some(expected.0), Some(expected.1)));
        }
    }

    #[test]
    fn junk_is_refused() {
        assert!(read(b"not a workbook", "t", None, &CsvOptions::default()).is_err());
        assert!(sheet_names(b"PK\x03\x04junk").is_err());
        // Two cells far apart are refused before calamine lays out the grid between them.
        let far = xlsx(&[("Far", &[&[r#"<c r="A1"><v>1</v></c>"#], &[r#"<c r="XFD1048576"><v>2</v></c>"#]])]);
        let e = read(&far, "t", None, &CsvOptions::default()).unwrap_err().to_string();
        assert!(e.contains("too large") && e.contains("XFD"), "{e}");
    }
    /// Minimal ODS content in a real container, for all three public entry points.
    fn ods(tables: &str) -> Vec<u8> {
        crate::zip::write(&[
            ("mimetype".into(), b"application/vnd.oasis.opendocument.spreadsheet".to_vec()),
            ("META-INF/manifest.xml".into(), br#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#.to_vec()),
            ("content.xml".into(), format!(
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
            ).into_bytes()),
        ]).unwrap()
    }

    fn prefixed(mut book: Vec<u8>, adjust_offsets: bool) -> Vec<u8> {
        let prefix = b"harmless workbook preamble\n";
        if adjust_offsets {
            let eocd = book.len() - 22;
            let mut p = u32::from_le_bytes(book[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
            book[eocd + 16..eocd + 20].copy_from_slice(&((p + prefix.len()) as u32).to_le_bytes());
            while p < eocd {
                let local = u32::from_le_bytes(book[p + 42..p + 46].try_into().unwrap()) as usize;
                book[p + 42..p + 46].copy_from_slice(&((local + prefix.len()) as u32).to_le_bytes());
                let size = |at| u16::from_le_bytes([book[at], book[at + 1]]) as usize;
                p += 46 + size(p + 28) + size(p + 30) + size(p + 32);
            }
        }
        [prefix.as_slice(), &book].concat()
    }

    #[test]
    fn zip_directory_trailer_does_not_shift_member_offsets() {
        let book = xlsx(&[("S", &[&["name"], &["city"]])]);
        for mut book in [book.clone(), prefixed(book.clone(), false), prefixed(book, true)] {
            let end = book.len() - 22;
            // APPNOTE central-directory digital signature, outside the recorded CD size.
            book.splice(end..end, *b"PK\x05\x05\x03\x00sig");
            assert_eq!(sheet_names(&book).unwrap(), ["S"]);
            assert_eq!(columns(&book, None, None).unwrap().names, ["name"]);
            let (ds, report) = read(&book, "book", None, &CsvOptions::default()).unwrap();
            assert_eq!(ds.value(0, 0), &Value::Text("city".into()));
            assert!(report.messages.is_empty());
        }
    }

    fn refused_before_calamine(book: &[u8], expected: &str) {
        // If the cheap preflight regresses, never run a hostile allocation.
        let error = check_expansion(book).unwrap_err().to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(sheet_names(book).unwrap_err().to_string(), error);
        assert_eq!(columns(book, None, None).unwrap_err().to_string(), error);
        assert_eq!(read(book, "bad", None, &CsvOptions::default()).unwrap_err().to_string(), error);
    }

    #[test]
    fn every_zip_member_is_checked_with_or_without_a_preamble() {
        for member in ["extra.XML", "extra.BiN", "extra.ReLs", "extra.data", "directory/"] {
            let mut entries = crate::zip::read(&xlsx(&[("S", &[&["name"], &["city"]])])).unwrap();
            entries.push((member.into(), vec![1, 2, 3]));
            let mut book = crate::zip::write(&entries).unwrap();
            let eocd = book.len() - 22;
            let mut p = u32::from_le_bytes(book[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
            for _ in 1..entries.len() {
                let size = |at| u16::from_le_bytes([book[at], book[at + 1]]) as usize;
                p += 46 + size(p + 28) + size(p + 30) + size(p + 32);
            }
            book[p + 24..p + 28].copy_from_slice(&((crate::zip::MAX_TOTAL + 1) as u32).to_le_bytes());
            refused_before_calamine(&book, "too large");
            for adjust in [false, true] {
                refused_before_calamine(&prefixed(book.clone(), adjust), "too large");
            }
            // A binary preamble isn't allowed to select the unguarded format fallback.
            refused_before_calamine(&[COMPOUND, &book].concat(), "too large");
        }
        let book = crate::zip::write(&[("one.XML".into(), vec![0; 6]), ("two.rels".into(), vec![0; 6])]).unwrap();
        let refused = crate::zip::read_all_within(&book, 11);
        assert!(matches!(refused, Err(crate::zip::Failure::Member(m)) if m.contains("too large")));
        assert_eq!(crate::zip::read_all_within(&book, 12).ok().map(|entries| entries.len()), Some(2));
    }

    #[test]
    fn ods_repetitions_are_bounded_before_the_eager_constructor() {
        for body in [
            format!(r#"<table:table-row table:number-rows-repeated="{}"><table:table-cell office:value="1"/></table:table-row>"#, usize::MAX),
            format!(r#"<table:table-row><table:table-cell table:number-columns-repeated="{}" office:value="1"/></table:table-row>"#, usize::MAX),
            r#"<table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384" office:value="1"/></table:table-row>"#.into(),
            r#"<table:table-row><table:table-cell office:value="1"/></table:table-row><table:table-row table:number-rows-repeated="1048574"/><table:table-row><table:table-cell table:number-columns-repeated="16384" office:value="2"/></table:table-row>"#.into(),
            r#"<table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="16384" table:formula="of:=1"/></table:table-row>"#.into(),
            r#"<table:table-row table:number-rows-repeated="1048576"/><table:table-row/>"#.into(),
            format!(r#"<table:table-row><table:table-cell office:value-type="string"><text:p><text:s text:c="{}"/></text:p></table:table-cell></table:table-row>"#, crate::zip::MAX_TOTAL + 1),
        ] {
            let book = ods(&format!(r#"<table:table table:name="S">{body}</table:table>"#));
            refused_before_calamine(&book, "too large");
            let mut entries = crate::zip::read(&book).unwrap();
            entries.iter_mut().find(|(name, _)| name == "mimetype").unwrap().1.extend(b"\n");
            refused_before_calamine(&crate::zip::write(&entries).unwrap(), "too large");
        }
        // All sheets load eagerly, including those not selected by read/columns.
        let rows = MAX_CELLS / 16_384 / 2 + 1;
        let table = |name| {
            format!(
                r#"<table:table table:name="{name}"><table:table-row table:number-rows-repeated="{rows}"><table:table-cell table:number-columns-repeated="16384" office:value="1"/></table:table-row></table:table>"#
            )
        };
        refused_before_calamine(&ods(&(table("first") + &table("second"))), "too large");
        // Bound cloned strings without allocating their expansion.
        let xml = br#"<table:table><table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="2" office:string-value="hello"/></table:table-row></table:table>"#;
        assert!(ods::check(xml, 4, 19).unwrap_err().to_string().contains("too large"));
        assert!(ods::check(xml, 4, 20).is_ok());
        // Trailing repeated blank cells are not stored once per encoded row.
        let row = r#"<table:table-row><table:table-cell office:value="1"/><table:table-cell table:number-columns-repeated="16383"/></table:table-row>"#;
        assert!(ods::check(format!("<table:table>{row}{row}</table:table>").as_bytes(), 2, 20).is_ok());
    }

    #[test]
    fn ods_error_cell_text_counts_against_the_expansion_limit() {
        let xml = r#"<table:table table:name="S"><table:table-row><table:table-cell office:string-value="message"/></table:table-row><table:table-row><table:table-cell office:string-value="" calcext:value-type="error"><text:p>bad<text:s text:c="2"/>value</text:p></table:table-cell></table:table-row></table:table>"#;
        assert!(ods::check(xml.as_bytes(), 2, 12).unwrap_err().to_string().contains("too large"));
        // Excel marks an error cell with its value type; calamine reads that text too.
        let excel = xml.replace(r#"calcext:value-type="error""#, r#"office:value-type="error""#);
        assert!(ods::check(excel.as_bytes(), 2, 12).unwrap_err().to_string().contains("too large"));
        // A lone error cell without a value reads as empty, so it doesn't widen the grid.
        let far = r#"<table:table><table:table-row><table:table-cell office:value="1"/></table:table-row><table:table-row table:number-rows-repeated="1000"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="1000"/><table:table-cell calcext:value-type="error" office:value-type="error"/></table:table-row></table:table>"#;
        assert!(ods::check(far.as_bytes(), 10_000, 1000).is_ok());
        let filled = far.replace(r#"office:value-type="error"/>"#, r#"office:value="1"/>"#);
        assert!(ods::check(filled.as_bytes(), 10_000, 1000).unwrap_err().to_string().contains("too large"));
        // The cell reads as an error value, as in an Excel file: empty, and its row of nothing
        // else left out, each said with its loss code.
        let (ds, report) = read(&ods(xml), "book", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.features.len(), 0);
        let notes: Vec<_> = report.messages.iter().map(|n| (n.text.as_str(), n.loss)).collect();
        assert_eq!(
            notes,
            [
                ("1 spreadsheet error cell was read as empty, in 'message'", Some(crate::loss::LossCode::DroppedValue)),
                ("1 otherwise empty row with error cells was omitted", Some(crate::loss::LossCode::DroppedFeature)),
            ]
        );
    }

    #[test]
    fn ods_rejects_malformed_nesting_but_preserves_ordinary_annotated_text() {
        let book = |content| {
            ods(&format!(
                r#"<table:table table:name="S"><table:table-row><table:table-cell office:string-value="message"/></table:table-row><table:table-row><table:table-cell office:value-type="string">{content}</table:table-cell></table:table-row></table:table>"#
            ))
        };
        refused_before_calamine(&book("<office:annotation><office:annotation/></office:annotation>"), "nested annotation");
        for cell in ["<table:table-cell/>", "<table:covered-table-cell/>"] {
            refused_before_calamine(&book(cell), "nested cell");
        }
        let clean = book("<office:annotation><text:p>note</text:p></office:annotation><text:p><text:span>value</text:span></text:p>");
        let (ds, report) = read(&clean, "book", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.value(0, 0), &Value::Text("value".into()));
        assert!(report.messages.is_empty());
    }

    #[test]
    fn ordinary_repeats_preambles_and_mixed_case_members_keep_values_and_notices() {
        for null in [false, true] {
            let note = if null { "&lt;Null&gt;" } else { " kept " };
            let ods = ods(&format!(
                r#"<table:table table:name="S"><table:table-column table:number-columns-repeated="16384"/><table:table-row><table:table-cell office:string-value="code"/><table:table-cell office:string-value="note"/></table:table-row><table:table-row table:number-rows-repeated="2"><table:table-cell office:string-value=" x "/><table:table-cell office:string-value="{note}"/><table:table-cell table:number-columns-repeated="16382"/></table:table-row><table:table-row table:number-rows-repeated="1048573"><table:table-cell table:number-columns-repeated="16384"/></table:table-row></table:table>"#
            ));
            let code_cell = r#"<c t="inlineStr"><is><t xml:space="preserve"> x </t></is></c>"#;
            let note_cell = format!(r#"<c t="inlineStr"><is><t xml:space="preserve">{note}</t></is></c>"#);
            let xlsx = xlsx(&[("S", &[&["code", "note"], &[code_cell, &note_cell], &[code_cell, &note_cell]])]);
            for book in [ods, xlsx] {
                let mut entries = crate::zip::read(&book).unwrap();
                if let Some((name, _)) = entries.iter_mut().find(|(name, _)| name == "xl/worksheets/sheet1.xml") {
                    *name = "xl/worksheets/sheet1.XmL".into();
                }
                entries.push(("Extra.ReLs".into(), b"harmless metadata".to_vec()));
                let book = crate::zip::write(&entries).unwrap();
                for book in [book.clone(), prefixed(book.clone(), false), prefixed(book, true)] {
                    assert_eq!(sheet_names(&book).unwrap(), ["S"]);
                    assert_eq!(columns(&book, None, None).unwrap().names, ["code", "note"]);
                    let (ds, report) = read(&book, "book", None, &CsvOptions::default()).unwrap();
                    assert_eq!(ds.features.len(), 2);
                    assert_eq!(ds.value(0, 0), &Value::Text(" x ".into()));
                    assert_eq!(ds.value(1, 1), &if null { Value::Null } else { Value::Text(" kept ".into()) });
                    assert_eq!(
                        report.messages.iter().filter(|m| m.contains("2 values written as Null")).count(),
                        usize::from(null),
                        "{report:?}"
                    );
                    if !null {
                        assert!(report.messages.is_empty(), "{report:?}");
                    }
                }
            }
        }
    }

    /// A compound-file (`.xls`) header with the given fields, followed by `body`.
    fn ole2(sector_shift: u16, fat_sectors: u32, first_dir: u32, difat_start: u32, difat_sectors: u32, body: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        b[24..26].copy_from_slice(&0x3Eu16.to_le_bytes());
        b[26..28].copy_from_slice(&3u16.to_le_bytes());
        b[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
        b[30..32].copy_from_slice(&sector_shift.to_le_bytes());
        b[32..34].copy_from_slice(&6u16.to_le_bytes());
        b[44..48].copy_from_slice(&fat_sectors.to_le_bytes());
        b[48..52].copy_from_slice(&first_dir.to_le_bytes());
        b[56..60].copy_from_slice(&4096u32.to_le_bytes());
        b[60..64].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        b[68..72].copy_from_slice(&difat_start.to_le_bytes());
        b[72..76].copy_from_slice(&difat_sectors.to_le_bytes());
        // The header's DIFAT points every FAT sector at sector 0.
        for i in 0..109 {
            let v: u32 = if i == 0 { 0 } else { 0xFFFF_FFFF };
            b[76 + i * 4..80 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(body);
        b
    }

    #[test]
    fn hostile_xls_is_refused() {
        // RUSTSEC-2026-0436: calamine before 0.38 panicked or allocated without bound on a
        // malformed compound file, and 0.38 still panics on a sector chain past the allocation
        // table. Each of these must be an error, not a crash.
        let sector = [0xFFu8; 512];
        let books = [
            ole2(9, u32::MAX, 0, 0xFFFF_FFFE, 0, &sector),
            ole2(9, 1, u32::MAX - 1, 0xFFFF_FFFE, 0, &sector),
            ole2(9, 1, 0, 0, 0x7FFF_FFFF, &sector),
            ole2(31, 1, 0, 0xFFFF_FFFE, 0, &sector),
            ole2(0, 1, 0, 0xFFFF_FFFE, 0, &sector),
            ole2(9, 1, 0, 0xFFFF_FFFE, 0, &[]),
            ole2(9, 1, 0, 0xFFFF_FFFE, 0, &[0u8; 512]),
        ];
        for (i, book) in books.iter().enumerate() {
            assert!(read(book, "t.xls", None, &CsvOptions::default()).is_err(), "book {i}");
            // Some damaged headers still list no sheets; none may panic.
            let _ = sheet_names(book);
            assert!(columns(book, None, None).is_err(), "book {i}");
        }
    }

    /// Little-endian words as bytes, padded with `fill` to whole 512-byte sectors.
    fn sectors(words: &[u32], fill: u8) -> Vec<u8> {
        let mut b: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        b.resize(b.len().div_ceil(512).max(1) * 512, fill);
        b
    }

    /// A small compound file: FAT in sector 0, directory in sector 1 (a root entry and a
    /// "Workbook" stream of `stream_len` bytes starting at `stream_start`), mini FAT in sector 2
    /// (`mini_fat`), mini stream in sector 3.
    fn small_book(fat: &[u32], stream_start: u32, stream_len: u32, mini_fat: &[u32]) -> Vec<u8> {
        let entry = |name: &str, kind: u8, start: u32, len: u32| {
            let mut e = [0u8; 128];
            let utf16: Vec<u8> = name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            e[..utf16.len()].copy_from_slice(&utf16);
            e[64..66].copy_from_slice(&(utf16.len() as u16).to_le_bytes());
            e[66] = kind;
            // No siblings; the root's one child is the workbook stream.
            let child = if kind == 5 { 1 } else { u32::MAX };
            e[68..72].copy_from_slice(&u32::MAX.to_le_bytes());
            e[72..76].copy_from_slice(&u32::MAX.to_le_bytes());
            e[76..80].copy_from_slice(&child.to_le_bytes());
            e[116..120].copy_from_slice(&start.to_le_bytes());
            e[120..124].copy_from_slice(&len.to_le_bytes());
            e
        };
        let mut dir = Vec::new();
        dir.extend(entry("Root Entry", 5, 3, 64));
        dir.extend(entry("Workbook", 2, stream_start, stream_len));
        dir.resize(512, 0);
        let mut body = sectors(fat, 0xFF);
        body.extend(dir);
        body.extend(sectors(mini_fat, 0xFF));
        body.extend([0u8; 512]);
        let mut b = ole2(9, 1, 1, 0xFFFF_FFFE, 0, &body);
        b[60..64].copy_from_slice(&2u32.to_le_bytes());
        b[64..68].copy_from_slice(&1u32.to_le_bytes());
        b
    }

    /// A BIFF8 workbook in a sound compound container, with small worksheet streams.
    fn biff_book(globals: &[(u16, Vec<u8>)], sheets: &[Vec<(u16, Vec<u8>)>]) -> Vec<u8> {
        fn record(out: &mut Vec<u8>, kind: u16, data: &[u8]) {
            out.extend(kind.to_le_bytes());
            out.extend((data.len() as u16).to_le_bytes());
            out.extend(data);
        }
        let bof = |kind: u16| {
            let mut data = vec![0u8; 16];
            data[..2].copy_from_slice(&0x0600u16.to_le_bytes());
            data[2..4].copy_from_slice(&kind.to_le_bytes());
            data
        };
        let mut stream = Vec::new();
        record(&mut stream, 0x0809, &bof(5));
        for (kind, data) in globals {
            record(&mut stream, *kind, data);
        }
        let mut offsets = Vec::new();
        for i in 0..sheets.len() {
            offsets.push(stream.len() + 4);
            let mut data = vec![0, 0, 0, 0, 0, 0, 1, 0];
            data.push(b'A' + i as u8);
            record(&mut stream, 0x0085, &data);
        }
        record(&mut stream, 0x000A, &[]);
        for (i, records) in sheets.iter().enumerate() {
            let offset = stream.len() as u32;
            stream[offsets[i]..offsets[i] + 4].copy_from_slice(&offset.to_le_bytes());
            record(&mut stream, 0x0809, &bof(0x0010));
            for (kind, data) in records {
                record(&mut stream, *kind, data);
            }
            record(&mut stream, 0x000A, &[]);
        }
        assert!(stream.len() <= 512);
        let mut book = small_book(
            &[0xFFFF_FFFD, END_OF_CHAIN, END_OF_CHAIN, END_OF_CHAIN],
            0,
            stream.len() as u32,
            &[1, 2, 3, 4, 5, 6, 7, END_OF_CHAIN],
        );
        book[1024 + 120..1024 + 124].copy_from_slice(&512u32.to_le_bytes());
        book[2048..2048 + stream.len()].copy_from_slice(&stream);
        book
    }

    /// BIFF fields are checked before calamine runs, including browser entry points (#1495).
    #[test]
    fn xls_biff_records_are_checked_before_the_parser() {
        let refuses = |book: &[u8], kind: &str| {
            assert!(check_compound(book).is_err(), "{kind} reached the unchecked BIFF parser");
            assert!(sheet_names(book).is_err(), "{kind}: names");
            assert!(columns(book, None, None).is_err(), "{kind}: columns");
            assert!(read(book, "bad.xls", None, &CsvOptions::default()).is_err(), "{kind}: read");
        };
        for kind in [0x002F, 0x0042, 0x0022, 0x0809, 0x0085, 0x0018, 0x0017] {
            refuses(&biff_book(&[(kind, vec![])], &[]), &format!("short global {kind:x}"));
        }
        for len in 0..14 {
            refuses(&biff_book(&[(0x0018, vec![0; len])], &[]), "short defined name");
        }
        let mut name = vec![0; 15];
        name[4..6].copy_from_slice(&100u16.to_le_bytes());
        refuses(&biff_book(&[(0x0018, name)], &[]), "defined-name formula length");
        for token in [0x3a, 0x3b, 0x3c, 0x3d, 0x5a, 0x7b] {
            let mut name = vec![0; 16];
            name[3] = 1;
            name[4..6].copy_from_slice(&1u16.to_le_bytes());
            name[15] = b'N';
            name.push(token);
            refuses(&biff_book(&[(0x0018, name)], &[]), "short defined-name reference");
        }
        for kind in [0x0203, 0x0204, 0x0205, 0x027E, 0x00FD, 0x00BD, 0x00E5, 0x0006] {
            refuses(&biff_book(&[], &[vec![(kind, vec![])]]), &format!("short cell record {kind:x}"));
        }
        let mut formula = vec![0; 22];
        formula[20..22].copy_from_slice(&200u16.to_le_bytes());
        refuses(&biff_book(&[], &[vec![(0x0006, formula)]]), "cell formula length");
        let mut reversed = vec![0; 6];
        reversed[2..4].copy_from_slice(&10u16.to_le_bytes());
        reversed[4..6].copy_from_slice(&1u16.to_le_bytes());
        refuses(&biff_book(&[], &[vec![(0x00bd, reversed)]]), "reversed MulRk columns");
        refuses(&biff_book(&[], &[vec![(0x00e5, vec![0xff, 0xff])]]), "merge count past its record");
        for token in [
            0x3a, 0x3b, 0x3c, 0x3d, 0x18, 0x19, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x29, 0x2a, 0x2b, 0x2c,
            0x2d, 0x39,
        ] {
            let mut formula = vec![0; 22];
            formula[20..22].copy_from_slice(&1u16.to_le_bytes());
            formula.push(token);
            refuses(&biff_book(&[], &[vec![(0x0006, formula)]]), &format!("short formula token {token:x}"));
        }
        for flags in [0x08, 0x04, 0x0c] {
            let mut sst = vec![0; 8];
            sst.extend([1, 0, flags]);
            refuses(&biff_book(&[(0x00fc, sst)], &[]), "short rich string header");
        }
        let mut sst = vec![0; 8];
        sst.extend([1, 0, 0]);
        refuses(&biff_book(&[(0x00fc, sst), (0x003c, vec![])], &[]), "empty string continuation");
        let mut offset = vec![0; 9];
        offset[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        offset[6] = 1;
        offset[8] = b'X';
        refuses(&biff_book(&[(0x0085, offset)], &[]), "sheet past Workbook");
    }

    /// Declared and actual cell spans, across every eagerly read sheet, have one bound (#1495).
    #[test]
    fn xls_biff_allocations_are_bounded_before_the_parser() {
        let dimensions = |first: u32, end: u32, cols: u16| {
            let mut data = Vec::new();
            data.extend(first.to_le_bytes());
            data.extend(end.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            data.extend(cols.to_le_bytes());
            data.extend(0u16.to_le_bytes());
            (0x0200, data)
        };
        for dims in [dimensions(50, 1, 1), dimensions(0, u32::MAX, 256)] {
            let book = biff_book(&[], &[vec![dims]]);
            assert!(check_compound(&book).is_err(), "Dimensions reached the unchecked allocator");
        }
        let mut number = vec![0; 14];
        number[..2].copy_from_slice(&u16::MAX.to_le_bytes());
        number[2..4].copy_from_slice(&u16::MAX.to_le_bytes());
        let book = biff_book(&[], &[vec![(0x0203, vec![0; 14]), (0x0203, number)]]);
        assert!(check_compound(&book).is_err(), "far-apart cells reached the dense-grid allocator");
        let book = biff_book(&[], &[vec![dimensions(0, 65_536, 256)], vec![dimensions(0, 65_536, 256)]]);
        assert!(check_compound(&book).is_err(), "the budget applies to all sheets, including unselected ones");
        // Normal cached formula values remain readable, and names-only reads still work.
        let mut header = vec![0; 6];
        header.extend(7.0f64.to_le_bytes());
        let mut formula = vec![0; 22];
        formula[..2].copy_from_slice(&1u16.to_le_bytes());
        formula[6..14].copy_from_slice(&8.0f64.to_le_bytes());
        formula[20..22].copy_from_slice(&3u16.to_le_bytes());
        formula.extend([0x1e, 8, 0]);
        let book = biff_book(&[], &[vec![(0x0203, header), (0x0006, formula)]]);
        assert!(check_compound(&book).is_ok());
        assert_eq!(sheet_names(&book).unwrap(), ["A"]);
        let (ds, report) = read(&book, "clean.xls", None, &CsvOptions::default()).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.is_empty());
    }

    /// A formula with a reference to the last row, alone or in a union (`PtgMemFunc`), is read.
    #[test]
    fn xls_formulas_may_refer_to_the_last_row() {
        let mut header = vec![0; 6];
        header.extend(7.0f64.to_le_bytes());
        // PtgRef A65536; PtgRef3d A65536 on the first sheet; PtgMemFunc over (A65536,A1).
        for tokens in
            [&[0x44, 0xff, 0xff, 0, 0][..], &[0x3a, 0, 0, 0xff, 0xff, 0, 0], &[0x29, 11, 0, 0x24, 0xff, 0xff, 0, 0, 0x24, 0, 0, 0, 0, 0x10]]
        {
            let mut formula = vec![0; 22];
            formula[..2].copy_from_slice(&1u16.to_le_bytes());
            formula[6..14].copy_from_slice(&8.0f64.to_le_bytes());
            formula[20..22].copy_from_slice(&(tokens.len() as u16).to_le_bytes());
            formula.extend(tokens);
            let book = biff_book(&[], &[vec![(0x0203, header.clone()), (0x0006, formula)]]);
            let (ds, report) = read(&book, "last.xls", None, &CsvOptions::default()).unwrap();
            assert_eq!(ds.features[0].attrs, [crate::Value::Int(8)], "{tokens:x?}");
            assert!(report.messages.is_empty());
        }
    }

    #[test]
    fn xls_biff_mutations_accepted_by_the_guard_do_not_panic() {
        let mut header = vec![0; 6];
        header.extend(7.0f64.to_le_bytes());
        let mut formula = vec![0; 22];
        formula[..2].copy_from_slice(&1u16.to_le_bytes());
        formula[6..14].copy_from_slice(&8.0f64.to_le_bytes());
        formula[20..22].copy_from_slice(&3u16.to_le_bytes());
        formula.extend([0x1e, 8, 0]);
        let mut sst = vec![0; 8];
        sst[..4].copy_from_slice(&2u32.to_le_bytes());
        sst[4..8].copy_from_slice(&2u32.to_le_bytes());
        sst.extend([4, 0, 0]);
        sst.extend(b"name");
        sst.extend([4, 0, 0]);
        sst.extend(b"city");
        let mut first = vec![0; 10];
        let mut second = first.clone();
        second[..2].copy_from_slice(&1u16.to_le_bytes());
        second[6..10].copy_from_slice(&1u32.to_le_bytes());
        first[6..10].copy_from_slice(&0u32.to_le_bytes());
        for seed in [
            biff_book(&[], &[vec![(0x0203, header), (0x0006, formula)]]),
            biff_book(&[(0x00fc, sst)], &[vec![(0x00fd, first), (0x00fd, second)]]),
        ] {
            assert!(check_compound(&seed).is_ok());
            assert!(open_workbook_auto_from_rs(Cursor::new(seed.as_slice())).is_ok());
            let len = u32::from_le_bytes(seed[1272..1276].try_into().unwrap()) as usize;
            for i in 0..len {
                for value in [0, 0x80, 0xff] {
                    let mut mutated = seed.clone();
                    mutated[2048 + i] = value;
                    if check_compound(&mutated).is_ok() {
                        let result = std::panic::catch_unwind(|| open_workbook_auto_from_rs(Cursor::new(mutated.as_slice())));
                        assert!(result.is_ok(), "BIFF byte {i}, value {value:x}, passed the guard but panicked");
                    }
                }
            }
        }
    }

    #[test]
    fn xls_sector_tables_are_checked() {
        const FAT: u32 = 0xFFFF_FFFD;
        const END: u32 = 0xFFFF_FFFE;
        let damaged = |book: &[u8], what: &str| {
            let e = read(book, "t.xls", None, &CsvOptions::default()).unwrap_err().to_string();
            assert!(e.contains("damaged") && e.contains(what), "{what}: {e}");
            assert!(columns(book, None, None).is_err() && sheet_names(book).is_err(), "{what}");
        };
        // The tables are sound: the check passes it on, and calamine reads it (it has no sheets).
        let sound = small_book(&[FAT, END, END, END], 0, 64, &[END]);
        assert!(check_compound(&sound).is_ok());
        // A directory chain that links past the end of the file (it holds sectors 0 to 3), or to
        // a sector after a file cut short mid-sector (calamine reads that one only if an earlier
        // read happened to reach that far), or that loops.
        damaged(&small_book(&[FAT, 0x100, END, END], 0, 64, &[END]), "runs past the end");
        damaged(&small_book(&[FAT, 5, END, END], 0, 64, &[END]), "runs past the end");
        let mut cut = small_book(&[FAT, 4, END, END], 0, 64, &[END]);
        cut.truncate(cut.len() - 100);
        damaged(&cut, "runs past the end");
        damaged(&small_book(&[FAT, 1, END, END], 0, 64, &[END]), "loops");
        // The directory's chain links past the FAT (128 entries) from a sector the file holds.
        let mut far = ole2(9, 1, 128, 0xFFFF_FFFE, 0, &sectors(&[FAT, END], 0xFF));
        far.resize(512 * 131, 0);
        damaged(&far, "allocation table");
        // calamine stops at a stream's length without looking up the last sector's link: a junk
        // link there (the root entry's, 64 bytes in one sector) passes.
        assert!(check_compound(&small_book(&[FAT, END, END, 0x100], 0, 64, &[END])).is_ok());
        // Unused FAT entries left as zeros, as some writers do, aren't followed and pass.
        let mut zeros = vec![FAT, END, END, END];
        zeros.resize(128, 0);
        assert!(check_compound(&small_book(&zeros, 0, 64, &[END])).is_ok());
        // Small streams: one that starts past the mini stream (one 64-byte mini sector), one whose
        // chain runs past it, one that loops on an empty mini sector, and an empty one, whose
        // first sector calamine reads all the same.
        damaged(&small_book(&[FAT, END, END, END], 200, 100, &[END]), "starts past");
        damaged(&small_book(&[FAT, END, END, END], 0, 100, &[2, END]), "runs past");
        damaged(&small_book(&[FAT, END, END, END], 1, 100, &[0, 1]), "loops");
        damaged(&small_book(&[FAT, END, END, END], 200, 0, &[END]), "starts past");
        // A mini sector starting right at the end of the mini stream reads as empty, and passes.
        assert!(check_compound(&small_book(&[FAT, END, END, END], 0, 100, &[1, END])).is_ok());
        // Without a mini FAT there is no mini stream: an empty stream at sector 0 reads nothing
        // and passes, one with bytes in it has no table to follow.
        let no_mini = |start: u32, len: u32| {
            let mut b = small_book(&[FAT, END, END, END], start, len, &[END]);
            b[64..68].copy_from_slice(&0u32.to_le_bytes());
            b
        };
        assert!(check_compound(&no_mini(0, 0)).is_ok());
        damaged(&no_mini(0, 100), "allocation table");
        // calamine drops a byte-order mark from a name: "\u{FEFF}Workbook" is the Workbook stream.
        let mut bom = small_book(&[FAT, END, END, END], 200, 100, &[END]);
        let name: Vec<u8> = "\u{FEFF}Workbook".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let entry = 512 + 512 + 128;
        bom[entry..entry + name.len()].copy_from_slice(&name);
        bom[entry + 64..entry + 66].copy_from_slice(&(name.len() as u16).to_le_bytes());
        damaged(&bom, "starts past");
        // A DIFAT chain whose next sector is past the end of the file.
        damaged(&ole2(9, 1, 0, 50, 1, &sectors(&[FAT, END], 0xFF)), "past the end");
    }

    #[test]
    fn truncated_xls_allocation_tables_are_refused_before_calamine() {
        const END: u32 = 0xFFFF_FFFE;
        // Both sector sizes, each table calamine interprets as u32 words, and each partial
        // word length. Generate the container rather than keeping opaque fuzz artifacts.
        for shift in [9, 12] {
            let size = 1usize << shift;
            for table in ["FAT", "DIFAT", "mini FAT"] {
                for tail in 1..=3 {
                    let mut book = ole2(shift, 1, 1, END, 0, &[]);
                    book.resize(size, 0);
                    let mut fat = vec![0xFF; size];
                    fat[..4].copy_from_slice(&0xFFFF_FFFDu32.to_le_bytes());
                    fat[4..8].copy_from_slice(&END.to_le_bytes());
                    fat[8..12].copy_from_slice(&END.to_le_bytes());
                    book.extend(fat);
                    let mut dir = vec![0; size];
                    dir[116..120].copy_from_slice(&END.to_le_bytes());
                    book.extend(dir);
                    book.extend(END.to_le_bytes());
                    book.extend(vec![0xFF; tail]);
                    match table {
                        "FAT" => book[80..84].copy_from_slice(&2u32.to_le_bytes()),
                        "DIFAT" => book[68..72].copy_from_slice(&2u32.to_le_bytes()),
                        _ => {
                            book[60..64].copy_from_slice(&2u32.to_le_bytes());
                            book[64..68].copy_from_slice(&1u32.to_le_bytes());
                        }
                    }
                    let check = check_compound(&book).unwrap_err().to_string();
                    assert!(check.contains("partial 32-bit word"), "{shift}/{table}/{tail}: {check}");
                    for error in [
                        sheet_names(&book).unwrap_err().to_string(),
                        columns(&book, None, None).unwrap_err().to_string(),
                        read(&book, "cut.xls", None, &CsvOptions::default()).unwrap_err().to_string(),
                    ] {
                        assert_eq!(error, check, "{shift}/{table}/{tail}: parser must never be reached");
                    }
                }
            }
        }
    }

    #[test]
    fn xls_fat_sectors_past_eof_are_refused_before_calamine() {
        const END: u32 = 0xFFFF_FFFE;
        // A 1541-byte container, as in #1952: after the 512-byte header there are two
        // sectors and five bytes. FAT id 3 begins after those bytes, although id 0 is sound.
        let mut body = sectors(&[0xFFFF_FFFD, END], 0xFF);
        body.extend([0; 512]);
        body.extend([0; 5]);
        for id in [3u32, 0x7FFF_FFFF] {
            let mut book = ole2(9, 1, 1, END, 0, &body);
            book[80..84].copy_from_slice(&id.to_le_bytes());
            let check = check_compound(&book).unwrap_err().to_string();
            assert!(check.contains("a FAT sector is past the end"), "{check}");
            assert_eq!(sheet_names(&book).unwrap_err().to_string(), check);
            assert_eq!(columns(&book, None, None).unwrap_err().to_string(), check);
            assert_eq!(read(&book, "cut.xls", None, &CsvOptions::default()).unwrap_err().to_string(), check);
        }
    }

    #[test]
    fn xls_unused_and_word_aligned_trailing_bytes_still_pass() {
        const END: u32 = 0xFFFF_FFFE;
        let mut book = small_book(&[0xFFFF_FFFD, END, END, END], 0, 64, &[END]);
        // Extra file bytes don't matter unless read as an allocation table.
        book.extend([0xFF; 3]);
        assert!(check_compound(&book).is_ok());
        // A table cut at a whole word is still safe for calamine's word conversion.
        assert_eq!(words(&END.to_le_bytes()).unwrap(), [END]);
        assert!(words(&[]).unwrap().is_empty());
    }

    /// An `.xls` whose data holds ZIP signatures (an embedded workbook, a stray run of bytes) is
    /// not taken for a ZIP archive that failed to read; its own checks judge it.
    #[test]
    fn an_xls_holding_zip_signatures_is_not_refused_as_a_zip() {
        const END: u32 = 0xFFFF_FFFE;
        let mut book = small_book(&[0xFFFF_FFFD, END, END, END], 0, 64, &[END]);
        book.extend(b"PK\x03\x04 an embedded part, then an end record: PK\x05\x06");
        // Not the ZIP64 sentinel: this run only fails as "not a zip archive".
        book.extend([b'x'; 40]);
        assert!(check_compound(&book).is_ok());
        assert!(check_expansion(&book).is_ok());
        for e in [sheet_names(&book).err(), columns(&book, None, None).err()].into_iter().flatten() {
            assert!(!e.to_string().contains("zip archive"), "{e}");
        }
    }

    #[test]
    fn unchecked_zip_does_not_open_through_the_xls_fallback() {
        let workbook = xlsx(&[("S", &[&["name"], &["city"]])]);
        let mut end = crate::zip::write(&[]).unwrap();
        // A second directory declaration whose offset leaves no room for a central header.
        end[8..12].copy_from_slice(&[1, 0, 1, 0]);
        end[16..20].copy_from_slice(&((workbook.len() - 1) as u32).to_le_bytes());
        let ambiguous = [workbook.as_slice(), &end].concat();
        assert!(matches!(sheet_names(&ambiguous), Err(DataError::Format(m)) if m.contains("ambiguous")));
        let compound = [COMPOUND, &ambiguous].concat();
        assert!(matches!(sheet_names(&compound), Err(DataError::Format(_))));
        assert!(matches!(columns(&compound, None, None), Err(DataError::Format(_))));
        assert!(matches!(read(&compound, "book", None, &CsvOptions::default()), Err(DataError::Format(_))));
    }

    /// ZIP64 and entry-count refusals aren't deferred to the compound checks: a ZIP64 workbook
    /// behind a compound-file header is one other readers open.
    #[test]
    fn a_zip64_workbook_behind_a_compound_header_is_still_refused() {
        let book = xlsx(&[("S", &[&["name"], &["city"]])]);
        let eocd = book.len() - 22;
        let central = u32::from_le_bytes(book[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
        let mut member = book.clone();
        member[central + 24..central + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut end = book.clone();
        end[eocd + 16..eocd + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        for zip64 in [member, end] {
            for book in [zip64.clone(), [COMPOUND, &zip64].concat()] {
                let e = check_expansion(&book).unwrap_err().to_string();
                assert!(e.contains("ZIP64"), "{e}");
                assert_eq!(sheet_names(&book).unwrap_err().to_string(), e);
            }
        }
    }

    /// Cancel is looked at between members, and is Cancel, not a damaged file.
    #[test]
    fn a_cancelled_run_stops_between_zip_members() {
        use std::sync::{Arc, atomic::Ordering};
        let book = xlsx(&[("S", &[&["name"], &["city"]])]);
        assert!(check_expansion(&book).is_ok());
        let probe = Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, Ordering::Relaxed);
        let _installed = crate::progress::install(Some(probe));
        assert!(matches!(check_expansion(&book), Err(DataError::Cancelled)));
        assert!(matches!(sheet_names(&book), Err(DataError::Cancelled)));
        assert!(matches!(columns(&book, None, None), Err(DataError::Cancelled)));
        assert!(matches!(read(&book, "book", None, &CsvOptions::default()), Err(DataError::Cancelled)));
    }

    #[test]
    fn a_panic_in_calamine_is_an_error() {
        let e = guarded(|| -> Result<()> { panic!("calamine indexed past a table") }).unwrap_err();
        assert!(e.to_string().contains("damaged"), "{e}");
    }

    #[test]
    fn letters_count_from_column_a() {
        // The data starts in column C: a column without a heading is still named by its letter.
        let book = xlsx(&[(
            "S",
            &[
                &[r#"<c r="C1" t="inlineStr"><is><t>name</t></is></c>"#],
                &[r#"<c r="C2" t="inlineStr"><is><t>x</t></is></c>"#, r#"<c r="D2" t="inlineStr"><is><t>y</t></is></c>"#],
            ],
        )]);
        let (ds, _) = read(&book, "t", None, &CsvOptions::default()).unwrap();
        let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["name", "D"]);
    }

    #[test]
    fn sheet_bounds_never_overflow_u32_max() {
        let mut bounds = None;
        grow_sheet_bounds(&mut bounds, (0, 0), "S").unwrap();
        let err = grow_sheet_bounds(&mut bounds, (u32::MAX, 0), "S").unwrap_err().to_string();
        assert!(err.contains("row 1 to 4294967296"), "{err}");

        let mut col_bounds = None;
        grow_sheet_bounds(&mut col_bounds, (0, 0), "S").unwrap();
        assert!(grow_sheet_bounds(&mut col_bounds, (0, u32::MAX), "S").is_err());
    }
}
