//! Bounds for BIFF records before calamine eagerly reads every XLS sheet.
//!
//! Record layouts: Microsoft [MS-XLS], sections 2.4 (records) and 2.5.198 (formula tokens):
//! <https://learn.microsoft.com/en-us/openspecs/office_file_formats/ms-xls/6fba0383-0d7a-4c7a-afe9-642ff70cbd36>.
//! This checks lengths and allocation spans, without evaluating formulas or decoding cells.

type Result<T> = std::result::Result<T, String>;

fn short() -> String {
    "a BIFF record or formula token is cut short".into()
}

/// A random-access view of a BIFF Workbook stream, either as a contiguous slice or directly
/// across Compound File sectors without copying the whole stream.
pub(super) enum Stream<'a> {
    Slice(&'a [u8]),
    Sectors {
        body: &'a [u8],
        ids: &'a [u32],
        sector_size: usize,
        /// Exact stream byte length (clamped to the bytes actually present in `ids`).
        len: usize,
        /// Non-empty only when a non-final sector in `ids` is cut short by EOF; holds cumulative
        /// byte ends so every offset matches `ids.iter().flat_map(sector).take(len)`.
        ends: Vec<usize>,
    },
}

impl<'a> Stream<'a> {
    pub(super) fn from_sectors(body: &'a [u8], ids: &'a [u32], sector_size: usize, declared_len: usize) -> Self {
        let sector_len = |id: u32| -> usize {
            let start = (id as usize).saturating_mul(sector_size);
            body.len().saturating_sub(start).min(sector_size)
        };
        let mut total = 0usize;
        let mut ragged = false;
        for (i, &id) in ids.iter().enumerate() {
            let n = sector_len(id);
            if i + 1 < ids.len() && n < sector_size && total < declared_len {
                ragged = true;
            }
            total = total.saturating_add(n);
            if total >= declared_len {
                total = declared_len;
                break;
            }
        }
        let ends = if ragged {
            let mut out = Vec::with_capacity(ids.len());
            let mut acc = 0usize;
            for &id in ids {
                let n = sector_len(id).min(total.saturating_sub(acc));
                acc = acc.saturating_add(n);
                out.push(acc);
            }
            out
        } else {
            Vec::new()
        };
        Self::Sectors { body, ids, sector_size, len: total, ends }
    }

    fn len(&self) -> usize {
        match self {
            Self::Slice(s) => s.len(),
            Self::Sectors { len, .. } => *len,
        }
    }

    fn sector_slice(body: &'a [u8], id: u32, sector_size: usize) -> &'a [u8] {
        let start = (id as usize).saturating_mul(sector_size);
        body.get(start..start.saturating_add(sector_size).min(body.len())).unwrap_or(&[])
    }

    /// Reads `len` bytes starting at `at` into `buf` (replacing `buf`), returning `Err` if the
    /// range runs past the stream's end.
    fn read_into(&self, at: usize, len: usize, buf: &mut Vec<u8>) -> Result<()> {
        let end = at.checked_add(len).ok_or_else(short)?;
        if end > self.len() {
            return Err(short());
        }
        buf.clear();
        buf.reserve(len);
        match self {
            Self::Slice(s) => {
                buf.extend_from_slice(s.get(at..end).ok_or_else(short)?);
                Ok(())
            }
            Self::Sectors { body, ids, sector_size, ends, .. } => {
                let mut cur = at;
                let mut rem = len;
                while rem > 0 {
                    let (idx, in_sec) = if ends.is_empty() {
                        (cur / *sector_size, cur % *sector_size)
                    } else {
                        let idx = ends.partition_point(|&e| e <= cur);
                        let prev = idx.checked_sub(1).and_then(|p| ends.get(p).copied()).unwrap_or(0);
                        (idx, cur.saturating_sub(prev))
                    };
                    let &id = ids.get(idx).ok_or_else(short)?;
                    let sec = Self::sector_slice(body, id, *sector_size);
                    let avail = sec.get(in_sec..).ok_or_else(short)?;
                    if avail.is_empty() {
                        return Err(short());
                    }
                    let take = rem.min(avail.len());
                    buf.extend_from_slice(avail.get(..take).ok_or_else(short)?);
                    cur = cur.saturating_add(take);
                    rem -= take;
                }
                Ok(())
            }
        }
    }

    /// Copies `dst.len()` bytes starting at `at` into `dst` without heap allocation.
    fn read_exact_slice(&self, at: usize, dst: &mut [u8]) -> Result<()> {
        let len = dst.len();
        let end = at.checked_add(len).ok_or_else(short)?;
        if end > self.len() {
            return Err(short());
        }
        match self {
            Self::Slice(s) => {
                dst.copy_from_slice(s.get(at..end).ok_or_else(short)?);
                Ok(())
            }
            Self::Sectors { body, ids, sector_size, ends, .. } => {
                let mut cur = at;
                let mut written = 0usize;
                while written < len {
                    let (idx, in_sec) = if ends.is_empty() {
                        (cur / *sector_size, cur % *sector_size)
                    } else {
                        let idx = ends.partition_point(|&e| e <= cur);
                        let prev = idx.checked_sub(1).and_then(|p| ends.get(p).copied()).unwrap_or(0);
                        (idx, cur.saturating_sub(prev))
                    };
                    let &id = ids.get(idx).ok_or_else(short)?;
                    let sec = Self::sector_slice(body, id, *sector_size);
                    let avail = sec.get(in_sec..).ok_or_else(short)?;
                    if avail.is_empty() {
                        return Err(short());
                    }
                    let take = (len - written).min(avail.len());
                    dst.get_mut(written..written + take).ok_or_else(short)?.copy_from_slice(avail.get(..take).ok_or_else(short)?);
                    cur = cur.saturating_add(take);
                    written += take;
                }
                Ok(())
            }
        }
    }

    fn word_at(&self, at: usize) -> Result<u16> {
        let mut tmp = [0u8; 2];
        self.read_exact_slice(at, &mut tmp)?;
        Ok(u16::from_le_bytes(tmp))
    }

    fn header_at(&self, at: usize) -> Result<(u16, usize)> {
        let mut tmp = [0u8; 4];
        self.read_exact_slice(at, &mut tmp)?;
        Ok((u16::from_le_bytes([tmp[0], tmp[1]]), usize::from(u16::from_le_bytes([tmp[2], tmp[3]]))))
    }
}

fn bytes(data: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    data.get(at..at.saturating_add(len)).ok_or_else(short)
}

fn byte(data: &[u8], at: usize) -> Result<u8> {
    data.get(at).copied().ok_or_else(short)
}

fn word(data: &[u8], at: usize) -> Result<u16> {
    bytes(data, at, 2)?.try_into().map(u16::from_le_bytes).map_err(|_| short())
}

fn dword(data: &[u8], at: usize) -> Result<u32> {
    bytes(data, at, 4)?.try_into().map(u32::from_le_bytes).map_err(|_| short())
}

struct Record {
    kind: u16,
    /// Offset range in the stream of any encoded CONTINUE records following this record.
    cont_start: usize,
    cont_end: usize,
    next: usize,
}

fn record(stream: &Stream<'_>, at: usize, data: &mut Vec<u8>) -> Result<Record> {
    let (kind, len) = stream.header_at(at)?;
    let start = at.saturating_add(4);
    stream.read_into(start, len, data)?;
    let end = start + len;
    let mut next = end;
    // Match the reader: a final four-byte CONTINUE header is an independent record.
    while stream.len().saturating_sub(next) > 4 && stream.word_at(next)? == 0x003c {
        let cont_len = usize::from(stream.word_at(next + 2)?);
        let cont_end = next.checked_add(4).and_then(|v| v.checked_add(cont_len)).ok_or_else(short)?;
        if cont_end > stream.len() {
            return Err(short());
        }
        next = cont_end;
    }
    Ok(Record { kind, cont_start: end, cont_end: next, next })
}

/// Text and dense cells allocated while opening the whole workbook, not just the chosen sheet.
struct Budget {
    max_cells: usize,
    cells: usize,
    text: usize,
    /// Sheet scans together may visit at most one Workbook stream's worth of bytes.
    work: usize,
}

impl Budget {
    fn cells(&mut self, count: usize) -> Result<()> {
        self.cells = self.cells.saturating_add(count);
        if self.cells > self.max_cells {
            return Err(format!(
                "the XLS workbook is too large (more than {} allocated entries across its sheets and metadata)",
                self.max_cells
            ));
        }
        Ok(())
    }

    fn text(&mut self, count: usize) -> Result<()> {
        self.text = self.text.saturating_add(count);
        if self.text > self.max_cells.saturating_mul(8) {
            return Err("the XLS workbook's expanded strings, names and formulas are too large".into());
        }
        Ok(())
    }
}

#[derive(Default)]
struct Span {
    bounds: Option<(u16, u16, u16, u16)>,
    count: usize,
}

impl Span {
    fn add(&mut self, row: u16, col: u16) -> Result<()> {
        // BIFF8 has 65,536 rows and 256 columns. A 16-bit cell column must not become a
        // 65,536-column dense range just because it fits in the record's storage field.
        if col > 255 {
            return Err("a BIFF cell is past column IV (256 columns)".into());
        }
        self.bounds = Some(self.bounds.map_or((row, row, col, col), |(a, b, c, d)| (a.min(row), b.max(row), c.min(col), d.max(col))));
        self.count = self.count.saturating_add(1);
        Ok(())
    }

    fn cells(&self) -> usize {
        self.bounds.map_or(0, |(a, b, c, d)| (usize::from(b - a) + 1).saturating_mul(usize::from(d - c) + 1)).max(self.count)
    }
}

/// Refuse malformed records and excessive allocations before the XLS reader is entered.
#[cfg(test)]
pub(crate) fn check(stream: &[u8], max_cells: usize) -> Result<()> {
    check_stream(&Stream::Slice(stream), max_cells)
}

/// [`check`] over a [`Stream`] (slice or sector chain) without copying the full Workbook stream.
pub(super) fn check_stream(stream: &Stream<'_>, max_cells: usize) -> Result<()> {
    let mut at = 0;
    let mut biff8 = true;
    let mut sheets = Vec::new();
    let mut strings = Vec::new();
    let mut budget = Budget { max_cells, cells: 0, text: 0, work: stream.len() };
    let mut buf = Vec::new();
    while at < stream.len() {
        let r = record(stream, at, &mut buf)?;
        at = r.next;
        match r.kind {
            0x000a => break,
            0x0809 => {
                let version = word(&buf, 0)?;
                biff8 = !matches!(version, 0x0002 | 0x0007 | 0x0200 | 0x0300 | 0x0400 | 0x0500)
                    && !(version == 0 && word(&buf, 2).unwrap_or(0) == 0x1000);
            }
            0x002f => {
                word(&buf, 0)?;
                return Err("the XLS workbook is encrypted or obfuscated and cannot be read".into());
            }
            0x0042 | 0x0022 => {
                word(&buf, 0)?;
            }
            0x0017 if biff8 => {
                let count = usize::from(word(&buf, 0)?);
                bytes(&buf, 2, count * 6)?;
                budget.cells(count)?;
            }
            0x00e0 => {
                // The reader retains each XF, then allocates its resolved format table.
                bytes(&buf, 0, 4)?;
                budget.cells(1)?;
            }
            0x0085 => {
                let offset = usize::try_from(dword(&buf, 0)?).map_err(|_| "a sheet offset cannot be addressed")?;
                if offset > stream.len() {
                    return Err("a sheet starts past the end of the Workbook stream".into());
                }
                let chars = usize::from(byte(&buf, 6)?);
                let prefix = if biff8 { 8 } else { 7 };
                let width = if biff8 && byte(&buf, 7)? & 1 != 0 { 2 } else { 1 };
                bytes(&buf, prefix, chars * width)?;
                // Two sheet-name collections and the empty sheet's state are retained too.
                budget.text(512 + chars * 8)?;
                if sheets.len() >= max_cells {
                    return Err("the XLS workbook has too many sheets".into());
                }
                sheets.push(offset);
            }
            0x0018 => {
                defined_name(&buf, biff8)?;
                // Bound both copies of the name and its rendered reference, plus object storage.
                budget.text(256 + usize::from(byte(&buf, 3)?) * 8)?;
            }
            0x00fc => strings = shared_strings(stream, &buf, r.cont_start, r.cont_end, &mut budget)?,
            _ => {}
        }
    }
    sheets.sort_unstable();
    if sheets.windows(2).any(|pair| pair.first() == pair.get(1)) {
        return Err("XLS sheets share a Workbook stream offset".into());
    }
    for start in sheets {
        worksheet(stream, start, biff8, &strings, &mut budget, &mut buf)?;
    }
    Ok(())
}

fn defined_name(data: &[u8], biff8: bool) -> Result<()> {
    bytes(data, 0, 14)?;
    let chars = usize::from(byte(data, 3)?);
    let len = usize::from(word(data, 4)?);
    // calamine's parse_lbl reads the final cce bytes, including for names with rgcb data.
    // Guard the bytes the reader actually indexes, rather than interpreting a different slice.
    let start = data.len().checked_sub(len).ok_or_else(short)?;
    let prefix = if biff8 { 15 } else { 14 };
    let width = if biff8 && byte(data, 14)? & 1 != 0 { 2 } else { 1 };
    if start < prefix + chars * width {
        return Err("a defined name or its formula is cut short".into());
    }
    let formula = bytes(data, start, len)?;
    let need = match formula.first().copied() {
        Some(0x3a | 0x5a | 0x7a) => {
            if biff8 {
                7
            } else {
                18
            }
        }
        Some(0x3b | 0x5b | 0x7b) => {
            if biff8 {
                11
            } else {
                21
            }
        }
        Some(0x3c | 0x5c | 0x7c | 0x3d | 0x5d | 0x7d) => {
            // parse_defined_names reads only the external-sheet index for an error token.
            if biff8 { 3 } else { 13 }
        }
        _ => 0,
    };
    bytes(formula, 0, need)?;
    Ok(())
}

/// Remaining pieces of an SST, preserving the character encoding flag on each continuation,
/// loading one CONTINUE record at a time into a single scratch buffer.
struct Parts<'a> {
    stream: &'a Stream<'a>,
    buf: Vec<u8>,
    pos: usize,
    cont_at: usize,
    cont_end: usize,
}

impl Parts<'_> {
    fn rest(&self) -> &[u8] {
        self.buf.get(self.pos..).unwrap_or(&[])
    }

    fn advance(&mut self) -> Result<bool> {
        if self.cont_at >= self.cont_end {
            return Ok(false);
        }
        let len = usize::from(self.stream.word_at(self.cont_at + 2)?);
        let data_start = self.cont_at.checked_add(4).ok_or_else(short)?;
        let next = data_start.checked_add(len).ok_or_else(short)?;
        if next > self.cont_end {
            return Err(short());
        }
        self.stream.read_into(data_start, len, &mut self.buf)?;
        self.pos = 0;
        self.cont_at = next;
        Ok(true)
    }

    fn skip(&mut self, mut count: usize) -> Result<()> {
        while count > 0 {
            if self.rest().is_empty() && !self.advance()? {
                return Err(short());
            }
            let n = count.min(self.rest().len());
            self.pos = self.pos.saturating_add(n);
            count -= n;
        }
        Ok(())
    }
}

fn shared_strings(stream: &Stream<'_>, data: &[u8], cont_start: usize, cont_end: usize, budget: &mut Budget) -> Result<Vec<usize>> {
    let mut parts = Parts { stream, buf: data.get(8..).ok_or_else(short)?.to_vec(), pos: 0, cont_at: cont_start, cont_end };
    let mut lengths = Vec::new();
    loop {
        if parts.rest().is_empty() && !parts.advance()? {
            break;
        }
        // An empty continuation at a string boundary is harmless to the reader.
        if parts.rest().is_empty() {
            continue;
        }
        let cur = parts.rest();
        let chars = usize::from(word(cur, 0)?);
        let flags = byte(cur, 2)?;
        let mut prefix = 3;
        let runs = if flags & 8 != 0 {
            prefix += 2;
            usize::from(word(cur, 3)?)
        } else {
            0
        };
        let extension = if flags & 4 != 0 {
            let size = dword(cur, prefix)?;
            prefix += 4;
            if size > i32::MAX as u32 {
                return Err("a BIFF string has a negative extension length".into());
            }
            usize::try_from(size).map_err(|_| short())?
        } else {
            0
        };
        if prefix > cur.len() {
            return Err(short());
        }
        parts.pos += prefix;
        let mut left = chars;
        let mut wide = flags & 1 != 0;
        while left > 0 {
            let width = if wide { 2 } else { 1 };
            let n = left.min(parts.rest().len() / width);
            parts.pos += n * width;
            left -= n;
            if left > 0 {
                if !parts.advance()? {
                    return Err(short());
                }
                wide = byte(parts.rest(), 0)? & 1 != 0;
                parts.pos += 1;
            }
        }
        parts.skip(runs * 4)?;
        parts.skip(extension)?;
        if lengths.len() >= budget.max_cells {
            return Err("the XLS shared-string table is too large".into());
        }
        // Even an empty string retains a String plus this guard's length entry.
        budget.cells(1)?;
        budget.text(32usize.saturating_add(chars))?;
        lengths.push(chars);
    }
    Ok(lengths)
}

/// The inline strings decoded directly from one record (LABEL/RSTRING and formula STRING).
/// Calamine clamps a short body rather than reading CONTINUE records for these strings.
fn inline_string(data: &[u8], at: usize, biff8: bool) -> Result<usize> {
    let chars = usize::from(word(data, at)?);
    if biff8 && chars == 0 && data.len() == at.saturating_add(2) {
        return Ok(0);
    }
    let width = if biff8 && byte(data, at.saturating_add(2))? & 1 != 0 { 2 } else { 1 };
    let start = at.saturating_add(if biff8 { 3 } else { 2 });
    bytes(data, start, chars * width)
        .map_err(|_| "an XLS inline string is cut short or continues beyond this reader's supported record".to_string())?;
    Ok(chars)
}

fn dimensions(data: &[u8]) -> Result<usize> {
    let (first, end, col, last) = match data.len() {
        10 => (u32::from(word(data, 0)?), u32::from(word(data, 2)?), word(data, 4)?, word(data, 6)?),
        14 | 16 => (dword(data, 0)?, dword(data, 4)?, word(data, 8)?, word(data, 10)?),
        _ => return Err("a BIFF Dimensions record has the wrong length".into()),
    };
    if first > 65_535
        || end > 65_536
        || col > 255
        || last > 256
        || (end > 0 && end <= first)
        || last < col
        || (end > 0 && last > 0 && last == col)
    {
        return Err("a BIFF Dimensions record has reversed or out-of-range bounds".into());
    }
    let rows = if end == 0 { 1 } else { (end - first) as usize };
    let cols = if last == 0 { 1 } else { usize::from(last - col) };
    Ok(rows.saturating_mul(cols.max(1)))
}

fn worksheet(stream: &Stream<'_>, start: usize, biff8: bool, strings: &[usize], budget: &mut Budget, buf: &mut Vec<u8>) -> Result<()> {
    let mut at = start;
    let mut formula_position = (0u16, 0u16);
    let mut seen_bof = false;
    let mut depth = 0usize;
    let mut cells = Span::default();
    let mut formulas = Span::default();
    let mut declared = 0;
    while at < stream.len() {
        let r = record(stream, at, buf)?;
        budget.work = budget.work.checked_sub(r.next - at).ok_or("XLS sheet scans overlap or exceed the Workbook stream size")?;
        at = r.next;
        if depth > 0 {
            match r.kind {
                0x0809 => depth += 1,
                0x000a => depth -= 1,
                _ => {}
            }
            continue;
        }
        match r.kind {
            0x000a => break,
            0x0809 => {
                if seen_bof {
                    depth += 1;
                } else {
                    seen_bof = true;
                }
            }
            0x0200 => declared = declared.max(dimensions(buf)?),
            0x00e5 => {
                let n = usize::from(word(buf, 0)?);
                bytes(buf, 2, n * 8)?;
                budget.cells(n)?;
            }
            0x00bd => {
                bytes(buf, 0, 6)?;
                let row = word(buf, 0)?;
                let first = word(buf, 2)?;
                let last = word(buf, buf.len() - 2)?;
                let count = last.checked_sub(first).and_then(|n| n.checked_add(1)).ok_or_else(short)?;
                if buf.len() != 6 + usize::from(count) * 6 {
                    return Err("a BIFF MulRk record has inconsistent columns".into());
                }
                for col in first..=last {
                    cells.add(row, col)?;
                }
            }
            0x0203 | 0x0204 | 0x00d6 | 0x0205 | 0x027e | 0x00fd | 0x0006 => {
                let min = match r.kind {
                    0x0203 => 14,
                    0x0204 | 0x00d6 => 6,
                    0x0205 => 8,
                    0x0006 => 22,
                    _ => 10,
                };
                bytes(buf, 0, min)?;
                let (row, col) = (word(buf, 0)?, word(buf, 2)?);
                // A cached string is materialized by its following STRING record, not FORMULA.
                let cached_string = r.kind == 0x0006 && byte(buf, 6)? == 0 && bytes(buf, 12, 2)? == [0xff, 0xff];
                if !cached_string {
                    cells.add(row, col)?;
                }
                if r.kind == 0x0006 {
                    formula_position = (word(buf, 0)?, word(buf, 2)?);
                    formulas.add(row, col)?;
                    formula(buf.get(20..).ok_or_else(short)?, biff8, budget)?;
                } else if r.kind == 0x00fd {
                    if let Some(len) = strings.get(dword(buf, 6)? as usize) {
                        budget.text(*len)?;
                    }
                } else if matches!(r.kind, 0x0204 | 0x00d6) {
                    budget.text(inline_string(buf, 6, biff8)?)?;
                }
            }
            0x0207 => {
                budget.text(inline_string(buf, 0, biff8)?)?;
                cells.add(formula_position.0, formula_position.1)?;
            }
            _ => {}
        }
        if cells.cells().max(declared).saturating_add(formulas.cells()) > budget.max_cells {
            return Err(format!("an XLS sheet is too large (more than {} cells)", budget.max_cells));
        }
    }
    budget.cells(cells.cells().max(declared).saturating_add(formulas.cells()))
}

/// Check token operands the reader indexes, without computing a formula or following references.
fn formula(data: &[u8], biff8: bool, budget: &mut Budget) -> Result<()> {
    let len = usize::from(word(data, 0)?);
    let mut tokens = bytes(data, 2, len)?;
    while let Some((&raw, rest)) = tokens.split_first() {
        // Operand-class variants have identical record widths.
        let kind = if raw >= 0x40 { (raw & 0x1f) | 0x20 } else { raw };
        let need = match kind {
            0x01 => 4,
            0x03..=0x16 => 0,
            0x17 => {
                let chars = usize::from(byte(rest, 0)?);
                let prefix = if biff8 { 2 } else { 1 };
                let width = if biff8 && byte(rest, 1)? & 1 != 0 { 2 } else { 1 };
                budget.text(chars * 4 + 2)?;
                prefix + chars * width
            }
            0x18 => 5,
            0x19 => match byte(rest, 0)? {
                0x04 => 3 + 2 * (usize::from(word(rest, 1)?) + 1),
                0x01 | 0x02 | 0x08 | 0x10 | 0x20 | 0x21 | 0x40 | 0x41 => {
                    budget.text(usize::from(byte(rest, 2)?))?;
                    3
                }
                _ => return Ok(()), // An unknown token is a checked error in calamine.
            },
            0x1c | 0x1d => 1,
            0x1e | 0x21 => 2,
            0x1f => 8,
            0x20 => 7,
            0x22 => 3,
            0x23 => {
                if dword(rest, 0)? == 0 {
                    return Err("a BIFF name reference has index zero".into());
                }
                budget.text(1024)?;
                4
            }
            // 0x2c, PtgRefN, is relative to the cell.
            0x24 | 0x2a | 0x2c => {
                if biff8 {
                    4
                } else {
                    3
                }
            }
            // 0x2d, PtgAreaN, is relative to the cell.
            0x25 | 0x2b | 0x2d => {
                if biff8 {
                    8
                } else {
                    6
                }
            }
            // A reference subexpression's header (PtgMemArea, PtgMemErr, PtgMemNoMem, PtgMemFunc).
            // calamine 0.41 skips it and reads the subexpression's own tokens, so they count here too.
            0x26..=0x28 => 6,
            0x29 => 2,
            0x39 | 0x3a | 0x3c => 6,
            0x3b | 0x3d => 10,
            _ => return Ok(()), // An unknown token is a checked error in calamine.
        };
        bytes(rest, 0, need)?;
        budget.text(if matches!(kind, 0x39..=0x3d) { 160 } else { 32 })?;
        tokens = rest.get(need..).ok_or_else(short)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_string_formulas_use_one_value_and_one_formula_slot() {
        let mut stream = Vec::new();
        for row in 0..3u16 {
            let mut data = vec![0; 22];
            data[..2].copy_from_slice(&row.to_le_bytes());
            data[12..14].fill(0xff);
            // The reader retains cached values even if the formula body is empty.
            stream.extend([6, 0, 22, 0]);
            stream.extend(data);
            stream.extend([7, 2, 3, 0, 0, 0, 0]);
        }
        stream.extend([10, 0, 0, 0]);
        let mut budget = Budget { max_cells: 6, cells: 0, text: 0, work: stream.len() };
        assert_eq!(worksheet(&Stream::Slice(&stream), 0, true, &[], &mut budget, &mut Vec::new()), Ok(()));
    }

    /// Tokens after a subexpression header or a relative reference use the text budget, as calamine
    /// reads on past both.
    #[test]
    fn tokens_after_references_use_the_text_budget() {
        // `n` PtgAttrSpace tokens, each of which writes 255 spaces.
        let spaced = |lead: &[u8], n: usize| {
            let mut tokens = lead.to_vec();
            tokens.extend([0x1e, 1, 0]);
            tokens.extend([0x19, 0x40, 0, 255].repeat(n));
            let mut data = (tokens.len() as u16).to_le_bytes().to_vec();
            data.extend(tokens);
            data
        };
        let run = |data: &[u8], biff8| formula(data, biff8, &mut Budget { max_cells: 256, cells: 0, text: 0, work: 0 });
        for biff8 in [false, true] {
            let (one, two) = if biff8 { (4, 8) } else { (3, 6) };
            for (token, operands) in [(0x26u8, 6), (0x27, 6), (0x28, 6), (0x29, 2), (0x2c, one), (0x2d, two)] {
                for class in [0, 0x20, 0x40] {
                    let mut lead = vec![token + class];
                    lead.extend(vec![0; operands]);
                    assert_eq!(run(&spaced(&lead, 1), biff8), Ok(()), "{token:x}+{class:x}, biff8={biff8}");
                    assert!(run(&spaced(&lead, 20), biff8).is_err_and(|e| e.contains("too large")), "{token:x}+{class:x}, biff8={biff8}");
                }
            }
        }
    }

    #[test]
    fn external_sheet_counts_require_their_declared_entries() {
        assert!(check(&[0x17, 0, 8, 0, 2, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0], 64).is_err());
        assert!(check(&[0x17, 0, 8, 0, 1, 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0], 64).is_ok());
    }

    #[test]
    fn repeated_empty_formula_string_values_use_the_cell_budget() {
        let mut stream = [0x07, 0x02, 3, 0, 0, 0, 0].repeat(20);
        stream.extend([0x0a, 0, 0, 0]);
        let mut budget = Budget { max_cells: 8, cells: 0, text: 0, work: stream.len() };
        assert!(worksheet(&Stream::Slice(&stream), 0, true, &[], &mut budget, &mut Vec::new()).is_err());
    }

    #[test]
    fn inline_labels_and_formula_strings_require_their_declared_body() {
        for biff8 in [false, true] {
            for (kind, offset) in [(0x0204u16, 6usize), (0x00d6, 6), (0x0207, 0)] {
                for chars in [100u16, 1] {
                    let mut data = vec![0; offset + 2 + usize::from(biff8)];
                    data[offset..offset + 2].copy_from_slice(&chars.to_le_bytes());
                    data.push(b'A');
                    let mut stream = kind.to_le_bytes().to_vec();
                    stream.extend((data.len() as u16).to_le_bytes());
                    stream.extend(data);
                    stream.extend([0x0a, 0, 0, 0]);
                    let mut budget = Budget { max_cells: 64, cells: 0, text: 0, work: stream.len() };
                    assert_eq!(
                        worksheet(&Stream::Slice(&stream), 0, biff8, &[], &mut budget, &mut Vec::new()).is_ok(),
                        chars == 1,
                        "kind={kind:x}, biff8={biff8}, chars={chars}"
                    );
                }
            }
        }
    }

    #[test]
    fn xor_obfuscated_workbooks_are_refused() {
        assert!(check(&[0x2f, 0, 2, 0, 0, 0, 0x0a, 0, 0, 0], 64).is_err_and(|e| e.contains("encrypted")));
    }

    #[test]
    fn encrypted_workbooks_are_refused_before_unchecked_records() {
        assert!(check(&[0x2f, 0, 2, 0, 1, 0, 0xff], 64).is_err_and(|error| error.contains("encrypted")));
    }

    #[test]
    fn empty_shared_strings_use_the_shared_allocation_budget() {
        let mut data = 3u32.to_le_bytes().repeat(2);
        data.extend([0u8; 9]);
        let mut stream = vec![0xfc, 0, 17, 0];
        stream.extend(data);
        stream.extend([0x0a, 0, 0, 0]);
        assert!(check(&stream, 8).is_err(), "empty strings still allocate table entries");
        assert!(check(&stream, 64).is_ok());
    }

    #[test]
    fn xls_review_equal_nonzero_column_bounds_are_refused() {
        let mut data = vec![0; 14];
        data[4..8].copy_from_slice(&10u32.to_le_bytes());
        data[8..10].copy_from_slice(&2u16.to_le_bytes());
        data[10..12].copy_from_slice(&2u16.to_le_bytes());
        assert!(dimensions(&data).is_err(), "calamine subtracts one from the exclusive column end");
        data[8..12].fill(0);
        assert!(dimensions(&data).is_ok(), "zero column bounds remain an empty-sheet sentinel");
    }

    #[test]
    fn xls_review_metadata_shares_the_allocation_budget() {
        let mut name = vec![0; 15];
        name[3] = 1;
        name[4..6].copy_from_slice(&3u16.to_le_bytes());
        name.extend([b'N', 0x1e, 1, 0]);
        for (kind, data) in [(0x18u16, name), (0xe0, vec![0; 20]), (0x17, vec![1, 0, 0, 0, 0, 0, 0, 0])] {
            let mut record = kind.to_le_bytes().to_vec();
            record.extend((data.len() as u16).to_le_bytes());
            record.extend(data);
            let mut one = record.clone();
            one.extend([0x0a, 0, 0, 0]);
            assert!(check(&one, 64).is_ok(), "one metadata entry fits: {kind:x}");
            let mut many = record.repeat(100);
            many.extend([0x0a, 0, 0, 0]);
            assert!(
                check(&many, 64).is_err_and(|error| error.contains("too large")),
                "metadata cannot allocate outside the shared budget: {kind:x}"
            );
        }
    }

    #[test]
    fn repeated_and_overlapping_empty_sheets_have_bounded_work() {
        let mut stream = Vec::new();
        let offset = (500 * 13 + 4) as u32;
        for _ in 0..500 {
            stream.extend([0x85, 0, 9, 0]);
            stream.extend(offset.to_le_bytes());
            stream.extend([0, 0, 1, 0, b'A']);
        }
        stream.extend([0x0a, 0, 0, 0]);
        for _ in 0..1000 {
            stream.extend([0xff, 0, 0, 0]);
        }
        stream.extend([0x0a, 0, 0, 0]);
        assert!(check(&stream, 1_000_000).is_err_and(|e| e.contains("share")));
        // Different offsets into the same cell-less substream must not multiply scan work.
        for i in 0..500 {
            stream[i * 13 + 4..i * 13 + 8].copy_from_slice(&(offset + i as u32 * 4).to_le_bytes());
        }
        assert!(check(&stream, 1_000_000).is_err_and(|e| e.contains("overlap")));
    }

    #[test]
    fn sector_stream_matches_slice_across_boundaries_and_ragged_eof() {
        // Build a valid BIFF workbook spanning multiple 512-byte sectors with a CONTINUE SST.
        let mut raw = Vec::new();
        raw.extend([0x09, 0x08, 16, 0]);
        raw.extend([0u8; 16]);
        let mut sst = 2u32.to_le_bytes().repeat(2);
        // First string (300 ASCII chars) in SST body, second string (300 ASCII chars) in CONTINUE.
        sst.extend(300u16.to_le_bytes());
        sst.push(0);
        sst.extend([b'a'; 300]);
        raw.extend([0xfc, 0]);
        raw.extend((sst.len() as u16).to_le_bytes());
        raw.extend(sst);
        let mut cont = Vec::new();
        cont.extend(300u16.to_le_bytes());
        cont.push(0);
        cont.extend([b'b'; 300]);
        raw.extend([0x3c, 0]);
        raw.extend((cont.len() as u16).to_le_bytes());
        raw.extend(cont);
        raw.extend([0x0a, 0, 0, 0]);
        assert!(raw.len() > 512);
        // Lay out across scrambled sectors (sector 2, then sector 0) with no full copy.
        let mut body = vec![0u8; 3 * 512];
        body[2 * 512..2 * 512 + 512].copy_from_slice(&raw[..512]);
        let tail_len = raw.len() - 512;
        body[..tail_len].copy_from_slice(&raw[512..]);
        let sectors = Stream::from_sectors(&body, &[2, 0], 512, raw.len());
        assert_eq!(check(&raw, 100_000), check_stream(&sectors, 100_000));
        assert!(check_stream(&sectors, 100_000).is_ok());

        // Ragged EOF sector reused mid-chain: still matches flat_map behavior without copying.
        let mut ragged_body = vec![0u8; 512 + 10];
        ragged_body[512..512 + 10].copy_from_slice(&[0x2f, 0, 2, 0, 0, 0, 0x0a, 0, 0, 0]);
        let ragged = Stream::from_sectors(&ragged_body, &[1, 0], 512, 20);
        assert!(check_stream(&ragged, 64).is_err_and(|e| e.contains("encrypted")));
    }
}
