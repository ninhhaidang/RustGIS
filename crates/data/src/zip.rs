//! Zip archives (Deflate or stored): packages bundle a project or map with its data files.

use std::io::{BufRead, Seek, SeekFrom, Write};

use crate::capped::{Limit, PIECE};

/// Most entries read from an archive (plain zip holds at most 65,535; ZIP64 isn't read).
const MAX_ENTRIES: usize = 65_535;
/// Largest entry inflated (1 GiB).
pub(crate) const MAX_ENTRY: usize = 1 << 30;
/// Most bytes inflated from one archive, all entries together (less in the browser).
pub const MAX_TOTAL: usize = if cfg!(target_arch = "wasm32") { 256 << 20 } else { 1 << 30 };

/// The CRC-32 lookup table, built at compile time.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub(crate) fn crc32(data: &[u8]) -> u32 {
    !crc32_update(u32::MAX, data)
}

pub(crate) fn crc32_update(mut c: u32, data: &[u8]) -> u32 {
    for b in data {
        c = CRC_TABLE.get(((c ^ *b as u32) & 0xFF) as usize).copied().unwrap_or(0) ^ (c >> 8);
    }
    c
}

/// Writes a zip archive of (name, bytes) entries, Deflate-compressed. Plain zip (no Zip64)
/// holds at most 65,535 entries and 4 GiB, and names of up to 65,535 bytes; beyond that it's an
/// error rather than a damaged archive.
pub fn write(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    write_to(entries, &mut out)?;
    Ok(out.into_inner())
}

/// [`write`]'s archive of `entries` within `limit`: the entries, held already, stay counted
/// against it while the archive is made, and the archive is written within what they leave, so
/// the two together never pass it.
pub fn write_within(entries: &[(String, Vec<u8>)], limit: &Limit) -> crate::Result<Vec<u8>> {
    let parts: usize = entries.iter().map(|(_, bytes)| bytes.capacity()).sum();
    let _parts = limit.hold(parts)?;
    let mut out = limit.buffer();
    let entries = entries.iter().map(|(name, data)| (name.as_str(), std::io::Cursor::new(data.as_slice()), data.len() as u64));
    let made = write_readers(entries, &mut out).map_err(crate::DataError::from);
    limit.whole(made.map(|()| out.into_inner()))
}

/// [`write`]'s archive, written to `out`, empty as it starts, as it is made (a buffer held to a
/// limit stops it there), the central directory too. Each entry is deflated into `out` a piece at
/// a time, so besides `out` it holds a few numbers for each entry, a piece and the compressor.
pub(crate) fn write_to(entries: &[(String, Vec<u8>)], out: &mut (impl Write + Seek)) -> Result<(), String> {
    let entries = entries.iter().map(|(name, data)| (name.as_str(), std::io::Cursor::new(data.as_slice()), data.len() as u64));
    write_readers(entries, out).map_err(|e| e.to_string())
}

/// Writes one staged entry without holding it in memory. The input starts at offset zero.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_file(name: &str, file: std::fs::File, out: &mut (impl Write + Seek)) -> crate::Result<()> {
    write_files(&[(name.to_string(), file)], out)
}

/// [`write`]'s archive of staged entries, each read from its file (from offset zero) as it is
/// deflated, so none is held in memory.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_files(entries: &[(String, std::fs::File)], out: &mut (impl Write + Seek)) -> crate::Result<()> {
    let lens = entries.iter().map(|(_, file)| file.metadata().map(|m| m.len())).collect::<std::io::Result<Vec<_>>>()?;
    let entries = entries.iter().zip(lens).map(|((name, file), len)| (name.as_str(), std::io::BufReader::new(file), len));
    write_readers(entries, out)?;
    Ok(())
}

fn write_readers<'a, R: BufRead + Seek>(
    entries: impl ExactSizeIterator<Item = (&'a str, R, u64)>,
    out: &mut (impl Write + Seek),
) -> std::io::Result<()> {
    let entries = entries.map(|(name, mut input, len)| {
        let produce = move |sink: &mut dyn Write| -> std::io::Result<()> {
            input.rewind()?;
            std::io::copy(&mut std::io::Read::take(&mut input, len), sink).map(|_| ())
        };
        (name, len, produce)
    });
    write_entries(entries, out)
}

/// Writes a zip archive of entries made as they are written: for each, its name, its length,
/// known before it is made, and what writes its bytes to the writer it is given, from the first
/// each time. Each is deflated into `out` as it comes, so none is held. One whose deflated form
/// takes as much room as it does is made a second time and stored as it is. An entry made longer
/// or shorter than its length is an error, never an archive.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_streamed<E: From<std::io::Error>>(
    entries: Vec<(&str, u64, Make<'_, E>)>,
    out: &mut (impl Write + Seek),
) -> Result<(), E> {
    write_entries(entries.into_iter(), out)
}

/// What makes an entry of [`write_streamed`]: writes its bytes to the writer it is given.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Make<'a, E> = Box<dyn FnMut(&mut dyn Write) -> Result<(), E> + 'a>;

/// How much of an entry is gathered before it is deflated.
const GATHERED: usize = 8 * PIECE;

fn write_entries<'n, E, P>(entries: impl ExactSizeIterator<Item = (&'n str, u64, P)>, out: &mut (impl Write + Seek)) -> Result<(), E>
where
    E: From<std::io::Error>,
    P: FnMut(&mut dyn Write) -> Result<(), E>,
{
    let too_big = |_| std::io::Error::other("the archive is too large for a zip file");
    let count = u16::try_from(entries.len()).map_err(too_big)?;
    // What each entry's central record repeats of it.
    let mut records = Vec::with_capacity(entries.len());
    let mut written = 0u64;
    for (name, len, mut produce) in entries {
        let n = name.as_bytes();
        let name_len = u16::try_from(n.len()).map_err(too_big)?;
        let data_len = u32::try_from(len).map_err(too_big)?;
        let offset = u32::try_from(written).map_err(too_big)?;
        // Reserve the local header, whose method, CRC and length are known after compression.
        let mut record = Record { method: 0, crc: 0, body_len: 0, data_len, name_len, offset };
        let local = record.header(n, false);
        out.write_all(&local)?;
        let body_at = written + local.len() as u64;
        let mut deflating = Deflating::new(&mut *out, len);
        let made = make(&mut produce, &mut deflating);
        let deflated = match made {
            Ok(()) => deflating.finish()?,
            // Compression would take as much space: the entry is stored instead.
            Err(_) if deflating.larger => None,
            Err(e) => return Err(e),
        };
        match deflated {
            Some((compressed, crc)) => {
                record.method = 8;
                record.body_len = u32::try_from(compressed).map_err(too_big)?;
                record.crc = crc;
            }
            None => {
                // Replace the compressed bytes with the entry as it is.
                out.seek(SeekFrom::Start(body_at))?;
                let mut storing = Storing { out: &mut *out, left: len, crc: u32::MAX };
                make(&mut produce, &mut storing)?;
                if storing.left != 0 {
                    return Err(short_entry().into());
                }
                record.body_len = data_len;
                record.crc = !storing.crc;
            }
        }
        out.seek(SeekFrom::Start(written))?;
        out.write_all(&record.header(n, false))?;
        written = body_at + u64::from(record.body_len);
        out.seek(SeekFrom::Start(written))?;
        records.push((n, record));
    }
    let cd_offset = u32::try_from(written).map_err(too_big)?;
    // A record at a time: a directory of many entries is never held apart from `out`.
    let mut cd_size: usize = 0;
    for (name, record) in records {
        let central = record.header(name, true);
        out.write_all(&central)?;
        cd_size = cd_size.saturating_add(central.len());
    }
    let cd_len = u32::try_from(cd_size).map_err(too_big)?;
    let mut end = Vec::new();
    end.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    end.extend_from_slice(&[0, 0, 0, 0]);
    end.extend_from_slice(&count.to_le_bytes());
    end.extend_from_slice(&count.to_le_bytes());
    end.extend_from_slice(&cd_len.to_le_bytes());
    end.extend_from_slice(&cd_offset.to_le_bytes());
    end.extend_from_slice(&0u16.to_le_bytes());
    out.write_all(&end).map_err(E::from)
}

/// Makes an entry with `produce` into `sink`, gathered a few pieces at a time.
fn make<E: From<std::io::Error>>(produce: &mut impl FnMut(&mut dyn Write) -> Result<(), E>, sink: &mut dyn Write) -> Result<(), E> {
    let mut gathered = std::io::BufWriter::with_capacity(GATHERED, sink);
    if let Err(e) = produce(&mut gathered) {
        // Drop buffered bytes unflushed so they cannot mark `Deflating::larger` and hide `e`.
        let _ = gathered.into_parts();
        return Err(e);
    }
    gathered.flush()?;
    Ok(())
}

fn short_entry() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "short zip entry")
}

fn long_entry() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, "a zip entry came to more bytes than it was measured at")
}

/// An entry being deflated into `out` as its bytes come.
struct Deflating<'o, W> {
    out: &'o mut W,
    compressor: Box<miniz_oxide::deflate::core::CompressorOxide>,
    piece: Box<[u8; PIECE]>,
    /// The entry's length, and how much of it has come.
    len: u64,
    taken: u64,
    /// How much its deflated form has come to.
    made: u64,
    crc: u32,
    /// Whether the deflated form came to the entry's length, so it is stored instead.
    larger: bool,
    done: bool,
}

impl<'o, W: Write> Deflating<'o, W> {
    fn new(out: &'o mut W, len: u64) -> Self {
        use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
        Self {
            out,
            compressor: Box::new(CompressorOxide::new(create_comp_flags_from_zip_params(6, 0, 0))),
            piece: Box::new([0; PIECE]),
            len,
            taken: 0,
            made: 0,
            crc: u32::MAX,
            larger: false,
            done: false,
        }
    }

    /// Deflates `bytes`, finishing the stream with the entry's last.
    fn feed(&mut self, mut bytes: &[u8]) -> std::io::Result<()> {
        use miniz_oxide::deflate::core::{TDEFLFlush, TDEFLStatus, compress};
        loop {
            check_cancel()?;
            let last = self.taken.saturating_add(bytes.len() as u64) >= self.len;
            let flush = if last { TDEFLFlush::Finish } else { TDEFLFlush::None };
            let (status, taken, made) = compress(&mut self.compressor, bytes, self.piece.as_mut_slice(), flush);
            self.made += made as u64;
            if self.made >= self.len {
                self.larger = true;
                return Err(std::io::Error::other("the entry is stored, as deflating doesn't make it smaller"));
            }
            self.out.write_all(self.piece.get(..made).unwrap_or_default())?;
            self.crc = crc32_update(self.crc, bytes.get(..taken).unwrap_or_default());
            bytes = bytes.get(taken..).unwrap_or_default();
            self.taken += taken as u64;
            match status {
                TDEFLStatus::Done => {
                    self.done = true;
                    return Ok(());
                }
                TDEFLStatus::Okay if taken > 0 || made > 0 => {
                    if bytes.is_empty() && !last {
                        return Ok(());
                    }
                }
                _ => return Err(std::io::Error::other("the entry couldn't be compressed")),
            }
        }
    }

    /// The deflated length and CRC, once all the entry has come; `None` when it is to be stored.
    fn finish(mut self) -> std::io::Result<Option<(u64, u32)>> {
        if self.taken != self.len {
            return Err(short_entry());
        }
        if !self.done && !self.larger {
            // Only an empty entry has had no last bytes to finish with.
            if let Err(e) = self.feed(&[]) {
                return if self.larger { Ok(None) } else { Err(e) };
            }
        }
        Ok((!self.larger).then_some((self.made, !self.crc)))
    }
}

impl<W: Write> Write for Deflating<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.larger {
            return Err(std::io::Error::other("the entry is stored, as deflating doesn't make it smaller"));
        }
        if bytes.len() as u64 > self.len - self.taken {
            return Err(long_entry());
        }
        if bytes.is_empty() {
            return Ok(0);
        }
        self.feed(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An entry being stored in `out` as its bytes come.
struct Storing<'o, W> {
    out: &'o mut W,
    left: u64,
    crc: u32,
}

impl<W: Write> Write for Storing<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.left {
            return Err(long_entry());
        }
        for chunk in bytes.chunks(PIECE) {
            check_cancel()?;
            self.out.write_all(chunk)?;
            self.crc = crc32_update(self.crc, chunk);
            self.left -= chunk.len() as u64;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An entry as its local header and its central record describe it.
struct Record {
    method: u16,
    crc: u32,
    body_len: u32,
    data_len: u32,
    name_len: u16,
    offset: u32,
}

impl Record {
    /// The entry's central record, or its local header, followed by its name `n`.
    fn header(&self, n: &[u8], central: bool) -> Vec<u8> {
        let mut h = Vec::new();
        h.extend_from_slice(&if central { 0x0201_4B50u32 } else { 0x0403_4B50 }.to_le_bytes());
        if central {
            h.extend_from_slice(&20u16.to_le_bytes()); // made by
        }
        h.extend_from_slice(&20u16.to_le_bytes()); // needed to extract
        h.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
        h.extend_from_slice(&self.method.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes()); // time
        h.extend_from_slice(&0x21u16.to_le_bytes()); // date: 1980-01-01
        h.extend_from_slice(&self.crc.to_le_bytes());
        h.extend_from_slice(&self.body_len.to_le_bytes());
        h.extend_from_slice(&self.data_len.to_le_bytes());
        h.extend_from_slice(&self.name_len.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes()); // extra
        if central {
            h.extend_from_slice(&0u16.to_le_bytes()); // comment
            h.extend_from_slice(&0u16.to_le_bytes()); // disk
            h.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
            h.extend_from_slice(&0u32.to_le_bytes()); // external attributes
            h.extend_from_slice(&self.offset.to_le_bytes());
        }
        h.extend_from_slice(n);
        h
    }
}

fn check_cancel() -> std::io::Result<()> {
    crate::progress::check().map_err(std::io::Error::other)
}

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    let s = b.get(i..i.checked_add(2)?)?;
    Some(u16::from_le_bytes([*s.first()?, *s.get(1)?]) as usize)
}

fn u32_at(b: &[u8], i: usize) -> Option<usize> {
    let s = b.get(i..i.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes([*s.first()?, *s.get(1)?, *s.get(2)?, *s.get(3)?])).ok()
}

fn u64_at(b: &[u8], i: usize) -> Option<usize> {
    let s = b.get(i..i.checked_add(8)?)?;
    usize::try_from(u64::from_le_bytes(s.try_into().ok()?)).ok()
}

/// The ZIP64 end record referenced by a valid locator just before `eocd`.
fn zip64_end(bytes: &[u8], eocd: usize) -> Option<usize> {
    let locator = eocd.checked_sub(20)?;
    if u32_at(bytes, locator) != Some(0x0706_4B50)
        || u32_at(bytes, add(&[locator, 4])?) != Some(0)
        || u32_at(bytes, add(&[locator, 16])?) != Some(1)
    {
        return None;
    }
    let record = u64_at(bytes, add(&[locator, 8])?)?;
    let size = u64_at(bytes, add(&[record, 4])?)?;
    (u32_at(bytes, record) == Some(0x0606_4B50) && size >= 44 && add(&[record, 12, size]) == Some(locator)).then_some(record)
}

/// `a + b + …` of offsets read from the archive, `None` on overflow.
fn add(parts: &[usize]) -> Option<usize> {
    parts.iter().try_fold(0usize, |acc, x| acc.checked_add(*x))
}

/// Reads every entry of a zip archive (stored or Deflate), within [`MAX_TOTAL`] inflated bytes.
pub fn read(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    read_matching(bytes, |_| true)
}

/// Reads the entries whose names pass `want` (others aren't inflated), within [`MAX_TOTAL`]
/// inflated bytes in all.
pub fn read_matching(bytes: &[u8], want: impl Fn(&str) -> bool) -> Result<Vec<(String, Vec<u8>)>, String> {
    read_matching_within(bytes, want, MAX_TOTAL)
}

/// [`read_matching`] within `budget` inflated bytes in all (at most [`MAX_TOTAL`]).
pub fn read_matching_within(bytes: &[u8], want: impl Fn(&str) -> bool, budget: usize) -> Result<Vec<(String, Vec<u8>)>, String> {
    read_matching_each_within(bytes, want, budget, MAX_ENTRY)
}

/// Error kind for [`read_matching_within_kind`], separating a caller's inflation budget cutoff
/// from a damaged, unsupported, or inherently oversized archive.
pub enum ReadWithinError {
    /// A matching entry within [`MAX_ENTRY`] exceeded the caller's remaining inflation budget.
    Budget(String),
    /// The archive was not a valid ZIP, used an unsupported feature, or exceeded built-in limits.
    Other(String),
}

impl ReadWithinError {
    pub fn into_message(self) -> String {
        match self {
            Self::Budget(m) | Self::Other(m) => m,
        }
    }
}

/// [`read_matching_within`] distinguishing a caller's budget cutoff from other read failures.
pub fn read_matching_within_kind(
    bytes: &[u8],
    want: impl Fn(&str) -> bool,
    budget: usize,
) -> Result<Vec<(String, Vec<u8>)>, ReadWithinError> {
    read_within_detail(bytes, |name| !name.ends_with('/') && want(name), budget, MAX_ENTRY, false).map_err(|e| match e {
        ZipFailure::Budget(m) => ReadWithinError::Budget(m),
        other => ReadWithinError::Other(other.into_failure().message()),
    })
}

/// [`read_matching_within`] with each entry at most `each` inflated bytes: one past it is refused
/// before it is inflated.
pub fn read_matching_each_within(
    bytes: &[u8],
    want: impl Fn(&str) -> bool,
    budget: usize,
    each: usize,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    read_within(bytes, |name| !name.ends_with('/') && want(name), budget, each, false).map_err(Failure::message)
}

enum ZipFailure {
    Layout(String),
    Member(String),
    Budget(String),
    Cancelled,
}

impl ZipFailure {
    fn into_failure(self) -> Failure {
        match self {
            Self::Layout(m) => Failure::Layout(m),
            Self::Member(m) | Self::Budget(m) => Failure::Member(m),
            Self::Cancelled => Failure::Cancelled,
        }
    }
}

/// Why a read failed.
pub(crate) enum Failure {
    /// The archive's layout can't be followed: not a zip, or damaged. A file of another kind may
    /// merely hold these bytes.
    Layout(String),
    /// Refused whatever precedes the archive: ZIP64 or too many entries (which other readers
    /// open), or a member that is encrypted, too large or damaged.
    Member(String),
    /// The run was asked to stop between members.
    Cancelled,
}

impl Failure {
    fn message(self) -> String {
        match self {
            Failure::Layout(m) | Failure::Member(m) => m,
            Failure::Cancelled => "cancelled".into(),
        }
    }
}

/// Require a single plausible end record before handing the bytes to a different ZIP reader.
/// That reader can fall back to earlier records even after locating a central directory.
fn spreadsheet_end(bytes: &[u8]) -> Result<Option<usize>, Failure> {
    let mut selected = None;
    // Cover the ZIP comment window and zip 9.5.1's in-memory record size allowance.
    let start = bytes.len().saturating_sub((1 << 16) + 64);
    for at in (start..bytes.len().saturating_sub(21)).rev() {
        if u32_at(bytes, at) != Some(0x0605_4B50) {
            continue;
        }
        let comment = u16_at(bytes, at + 20).unwrap_or_default();
        if comment > bytes.len() - at - 22 {
            continue;
        }
        let count = u16_at(bytes, at + 10).unwrap_or_default();
        let size = u32_at(bytes, at + 12).unwrap_or_default();
        let offset = u32_at(bytes, at + 16).unwrap_or_default();
        if size == u32::MAX as usize
            || offset == u32::MAX as usize
            || (count == u16::MAX as usize && at.checked_sub(20).and_then(|p| u32_at(bytes, p)) == Some(0x0706_4B50))
        {
            return Err(Failure::Member("the archive uses ZIP64, which can't be read yet".into()));
        }
        if u32_at(bytes, at + 4) != Some(0) || u16_at(bytes, at + 8) != Some(count) || offset > at || (count != 0 && offset == at) {
            continue;
        }
        if selected.replace(at).is_some() {
            return Err(Failure::Layout("the ZIP archive has ambiguous end records".into()));
        }
    }
    Ok(selected)
}

/// Info-ZIP Unicode Path (APPNOTE 4.6.9). zip 9.5.1 ignores the version byte and
/// applies the last UTF-8 name whose checksum matches the original filename. `strict` takes only a
/// field of the one version the APPNOTE defines, as it asks, and one that gives a name.
fn effective_name<'a>(raw: &'a [u8], mut extra: &'a [u8], strict: bool) -> Option<&'a [u8]> {
    let mut name = raw;
    let mut raw_crc = None;
    while !extra.is_empty() {
        let kind = u16_at(extra, 0)?;
        let end = 4 + u16_at(extra, 2)?;
        let field = extra.get(4..end)?;
        if kind == 0x7075 && (!strict || (field.first() == Some(&1) && field.len() > 5)) {
            let checksum = u32_at(field, 1)?;
            let candidate = field.get(5..)?;
            if checksum == *raw_crc.get_or_insert_with(|| crc32(raw) as usize) && std::str::from_utf8(candidate).is_ok() {
                name = candidate;
            }
        }
        extra = extra.get(end..)?;
    }
    Some(name)
}

/// A member's name as readers other than the spreadsheet one give it: the name stored, or, where
/// that isn't UTF-8 and the header's flags don't call it so (bit 11), its Unicode Path field's when
/// the field's checksum is that of the name stored (#4529). A name that reads as it is stored is
/// kept: references to members, such as a package's, are written with it. A damaged extra field
/// changes nothing.
/// Also whether bytes that aren't UTF-8 were replaced in it: a name may hold U+FFFD itself.
pub(crate) fn member_name(flags: usize, raw: &[u8], extra: &[u8]) -> (String, bool) {
    let garbled = flags & 0x800 == 0 && std::str::from_utf8(raw).is_err();
    let name = if garbled { effective_name(raw, extra, true).unwrap_or(raw) } else { raw };
    let text = String::from_utf8_lossy(name);
    let replaced = matches!(text, std::borrow::Cow::Owned(_));
    (text.into_owned(), replaced)
}

/// Every member, including directory payloads (spreadsheet relationships may name any member),
/// within `budget` inflated bytes in all. Cancel is looked at between members; inflating one
/// member, up to [`MAX_ENTRY`], isn't interrupted.
pub(crate) fn read_all_within(bytes: &[u8], budget: usize) -> Result<Vec<(String, Vec<u8>)>, Failure> {
    read_within(bytes, |_| true, budget, MAX_ENTRY, true)
}

fn read_within(
    bytes: &[u8],
    want: impl Fn(&str) -> bool,
    budget: usize,
    each: usize,
    spreadsheet: bool,
) -> Result<Vec<(String, Vec<u8>)>, Failure> {
    read_within_detail(bytes, want, budget, each, spreadsheet).map_err(ZipFailure::into_failure)
}

fn read_within_detail(
    bytes: &[u8],
    want: impl Fn(&str) -> bool,
    budget: usize,
    each: usize,
    spreadsheet: bool,
) -> Result<Vec<(String, Vec<u8>)>, ZipFailure> {
    let initial_budget = budget.min(MAX_TOTAL);
    let mut budget = initial_budget;
    let each = each.min(MAX_ENTRY);
    let bad = || ZipFailure::Layout("not a zip archive (or a damaged one)".to_string());
    let eocd = if spreadsheet {
        spreadsheet_end(bytes).map_err(|f| match f {
            Failure::Layout(m) => ZipFailure::Layout(m),
            Failure::Member(m) => ZipFailure::Member(m),
            Failure::Cancelled => ZipFailure::Cancelled,
        })?
    } else {
        // The ZIP end record is in the last 64 KiB + 22 bytes.
        let start = bytes.len().saturating_sub(65_557);
        (start..bytes.len().saturating_sub(21)).rev().find(|&i| u32_at(bytes, i) == Some(0x0605_4B50))
    }
    .ok_or_else(bad)?;
    // ZIP64 puts its 20-byte locator immediately before the ordinary end record.
    // Its count may be a sentinel even when all individual entries fit plain ZIP.
    let zip64_locator = zip64_end(bytes, eocd).is_some();
    if zip64_locator
        || u32_at(bytes, add(&[eocd, 12]).ok_or_else(bad)?) == Some(0xFFFF_FFFF)
        || u32_at(bytes, add(&[eocd, 16]).ok_or_else(bad)?) == Some(0xFFFF_FFFF)
    {
        return Err(ZipFailure::Member("the archive uses ZIP64, which can't be read yet".into()));
    }
    let count = u16_at(bytes, add(&[eocd, 10]).ok_or_else(bad)?).ok_or_else(bad)?;
    if count > MAX_ENTRIES {
        return Err(ZipFailure::Member(format!("the archive holds {count} entries; at most {MAX_ENTRIES} can be read")));
    }
    let recorded = u32_at(bytes, add(&[eocd, 16]).ok_or_else(bad)?).ok_or_else(bad)?;
    let central = if spreadsheet && count != 0 {
        // Like calamine's ZIP reader, allow a preamble not included in recorded offsets.
        let size = u32_at(bytes, add(&[eocd, 12]).ok_or_else(bad)?).ok_or_else(bad)?;
        let end = eocd.saturating_sub(3);
        let is_header = |start| u32_at(bytes, start) == Some(0x0201_4B50);
        eocd.checked_sub(size)
            .filter(|&start| start >= recorded && start < end && is_header(start))
            // A digital-signature trailer may separate the directory from EOCD.
            .or_else(|| (recorded..end).find(|&start| is_header(start)))
            .ok_or_else(bad)?
    } else {
        recorded
    };
    let offset = central.checked_sub(recorded).ok_or_else(bad)?;
    let mut p = central;
    let mut out = Vec::new();
    for _ in 0..count {
        if spreadsheet && crate::progress::check().is_err() {
            return Err(ZipFailure::Cancelled);
        }
        if u32_at(bytes, p) != Some(0x0201_4B50) {
            return Err(bad());
        }
        let at = |off: usize| add(&[p, off]).ok_or_else(bad);
        let method = u16_at(bytes, at(10)?).ok_or_else(bad)?;
        let flags = u16_at(bytes, at(8)?).ok_or_else(bad)?;
        let crc = u32_at(bytes, at(16)?).ok_or_else(bad)?;
        let csize = u32_at(bytes, at(20)?).ok_or_else(bad)?;
        let usize_ = u32_at(bytes, at(24)?).ok_or_else(bad)?;
        let (nl, xl, cl) =
            (u16_at(bytes, at(28)?).ok_or_else(bad)?, u16_at(bytes, at(30)?).ok_or_else(bad)?, u16_at(bytes, at(32)?).ok_or_else(bad)?);
        let local = u32_at(bytes, at(42)?).ok_or_else(bad)?;
        let name_end = add(&[p, 46, nl]).ok_or_else(bad)?;
        let raw = bytes.get(at(46)?..name_end).ok_or_else(bad)?;
        let name = if spreadsheet {
            let extra = bytes.get(name_end..add(&[name_end, xl]).ok_or_else(bad)?).ok_or_else(bad)?;
            String::from_utf8_lossy(effective_name(raw, extra, false).ok_or_else(bad)?).into_owned()
        } else {
            // An extra field that runs past the archive changes no name.
            member_name(flags, raw, add(&[name_end, xl]).and_then(|end| bytes.get(name_end..end)).unwrap_or_default()).0
        };
        p = add(&[p, 46, nl, xl, cl]).ok_or_else(bad)?;
        if !want(&name) {
            continue;
        }
        // Say what's wrong first: an encrypted entry or a ZIP64 one isn't damaged data.
        if flags & 1 != 0 {
            return Err(ZipFailure::Member(format!("{name} is encrypted; its contents can't be read")));
        }
        if csize == 0xFFFF_FFFF || usize_ == 0xFFFF_FFFF || local == 0xFFFF_FFFF {
            return Err(ZipFailure::Member("the archive uses ZIP64, which can't be read yet".into()));
        }
        let local = local.checked_add(offset).ok_or_else(bad)?;
        let lnl = u16_at(bytes, add(&[local, 26]).ok_or_else(bad)?).ok_or_else(bad)?;
        let lxl = u16_at(bytes, add(&[local, 28]).ok_or_else(bad)?).ok_or_else(bad)?;
        let data_at = add(&[local, 30, lnl, lxl]).ok_or_else(bad)?;
        let body = bytes.get(data_at..add(&[data_at, csize]).ok_or_else(bad)?).ok_or_else(bad)?;
        if usize_ > each || usize_ > budget {
            // Its expanded size, and the bound it passed: the most one member may hold, or else the
            // archive's budget left (which follows the computer's memory where the caller's does).
            let (bound, what) = if usize_ > each { (each, "a member may expand to") } else { (budget, "left to expand from this archive") };
            let msg = format!(
                "{name} is too large: it expands to {}, past the {} {what}",
                crate::io::size_said(usize_ as u64, true),
                crate::io::size_said(bound as u64, false)
            );
            if usize_ > budget && usize_ <= each && initial_budget < MAX_TOTAL {
                return Err(ZipFailure::Budget(msg));
            }
            return Err(ZipFailure::Member(msg));
        }
        let data = inflated(&name, method, body, usize_, crc).map_err(ZipFailure::Member)?;
        budget -= data.len();
        out.push((name, data));
    }
    Ok(out)
}

/// A member's `body` as it is stored (`method` 0) or deflated (8), inflated to no more than the
/// `size` its directory gives and checked against its `crc`; what is wrong said by its `name`.
fn inflated(name: &str, method: usize, body: &[u8], size: usize, crc: usize) -> Result<Vec<u8>, String> {
    let data = match method {
        0 if body.len() != size => return Err(format!("{name} is damaged (wrong size)")),
        0 => body.to_vec(),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(body, size).map_err(|_| format!("{name} is damaged"))?,
        m => return Err(format!("{name} uses an unsupported compression ({m})")),
    };
    if data.len() != size {
        return Err(format!("{name} is damaged (wrong size)"));
    }
    if crc32(&data) as usize != crc {
        return Err(format!("{name} is damaged (checksum mismatch)"));
    }
    Ok(data)
}

/// An archive the layers of a zip are read from, a piece at a time: its bytes, or on the desktop its
/// file. Each reader seeks before it reads, so several may share one file.
pub(crate) trait Source {
    type Reader<'a>: std::io::Read + Seek
    where
        Self: 'a;
    fn reader(&self) -> Self::Reader<'_>;
}

impl Source for [u8] {
    type Reader<'a> = std::io::Cursor<&'a [u8]>;
    fn reader(&self) -> Self::Reader<'_> {
        std::io::Cursor::new(self)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Source for std::fs::File {
    type Reader<'a> = &'a std::fs::File;
    fn reader(&self) -> Self::Reader<'_> {
        self
    }
}

/// A member of an archive as its central directory describes it, found without inflating it
/// ([`entries`]): [`Member`] reads it as a stream, [`inflate`] whole.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub name: String,
    /// Whether bytes that aren't UTF-8 were replaced in `name`.
    pub garbled: bool,
    method: usize,
    crc: usize,
    csize: u64,
    /// What it inflates to, as the directory gives it.
    pub size: u64,
    /// Where its data starts in the archive.
    data_at: u64,
}

#[cfg(test)]
impl Entry {
    /// Byte range of the entry's compressed payload inside the archive.
    pub(crate) fn compressed_range(&self) -> std::ops::Range<u64> {
        self.data_at..self.data_at + self.csize
    }
}

/// `n` bytes of `src` from `at`; `None` past its end.
fn read_at(src: &mut (impl std::io::Read + Seek), at: u64, n: usize) -> Option<Vec<u8>> {
    src.seek(SeekFrom::Start(at)).ok()?;
    let mut bytes = vec![0; n];
    src.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// Whether a valid ZIP64 locator sits just before the end record at `eocd` ([`zip64_end`]), read
/// from `src`.
fn zip64_end_in(src: &mut (impl std::io::Read + Seek), eocd: u64) -> bool {
    let Some(locator) = eocd.checked_sub(20) else { return false };
    let Some(l) = read_at(src, locator, 20) else { return false };
    if u32_at(&l, 0) != Some(0x0706_4B50) || u32_at(&l, 4) != Some(0) || u32_at(&l, 16) != Some(1) {
        return false;
    }
    let Some(record) = u64_at(&l, 8) else { return false };
    let Some(r) = read_at(src, record as u64, 12) else { return false };
    let Some(size) = u64_at(&r, 4) else { return false };
    u32_at(&r, 0) == Some(0x0606_4B50) && size >= 44 && add(&[record, 12, size]).is_some_and(|end| end as u64 == locator)
}

/// Visits the entries of the archive `src` whose names pass `want` (folders aren't offered),
/// reading the central directory a record at a time without retaining all matching entries.
/// Returns the archive's total length in bytes; resolve any kept entry's `data_at` with
/// [`resolve_entry`].
pub(crate) fn visit_entries(
    src: &mut (impl std::io::Read + Seek),
    mut want: impl FnMut(&str) -> bool,
    mut visit: impl FnMut(Entry, u64) -> Result<(), String>,
) -> Result<u64, String> {
    use std::io::Read;
    let bad = || "not a zip archive (or a damaged one)".to_string();
    let len = src.seek(SeekFrom::End(0)).map_err(|_| bad())?;
    // The ZIP end record is in the last 64 KiB + 22 bytes.
    let tail_at = len.saturating_sub(65_557);
    let tail = read_at(src, tail_at, usize::try_from(len - tail_at).map_err(|_| bad())?).ok_or_else(bad)?;
    let at = (0..tail.len().saturating_sub(21)).rev().find(|&i| u32_at(&tail, i) == Some(0x0605_4B50)).ok_or_else(bad)?;
    // ZIP64 puts its 20-byte locator immediately before the ordinary end record.
    // Its count may be a sentinel even when all individual entries fit plain ZIP.
    if zip64_end_in(src, tail_at + at as u64) || u32_at(&tail, at + 12) == Some(0xFFFF_FFFF) || u32_at(&tail, at + 16) == Some(0xFFFF_FFFF)
    {
        return Err("the archive uses ZIP64, which can't be read yet".into());
    }
    let count = u16_at(&tail, at + 10).ok_or_else(bad)?;
    if count > MAX_ENTRIES {
        return Err(format!("the archive holds {count} entries; at most {MAX_ENTRIES} can be read"));
    }
    let central = u32_at(&tail, at + 16).ok_or_else(bad)? as u64;
    let mut dir = std::io::BufReader::new(&mut *src);
    dir.seek(SeekFrom::Start(central)).map_err(|_| bad())?;
    for _ in 0..count {
        let mut h = [0u8; 46];
        dir.read_exact(&mut h).map_err(|_| bad())?;
        let field = |at: usize, wide: bool| if wide { u32_at(&h, at) } else { u16_at(&h, at) }.ok_or_else(bad);
        if field(0, true)? != 0x0201_4B50 {
            return Err(bad());
        }
        let (flags, method, crc, csize, size) = (field(8, false)?, field(10, false)?, field(16, true)?, field(20, true)?, field(24, true)?);
        let (nl, xl, cl, local) = (field(28, false)?, field(30, false)?, field(32, false)?, field(42, true)?);
        let mut raw = vec![0; nl];
        dir.read_exact(&mut raw).map_err(|_| bad())?;
        // A field said to run past the archive is read as far as it goes: it then changes no name.
        let mut extra = Vec::new();
        (&mut dir).take(xl as u64).read_to_end(&mut extra).map_err(|_| bad())?;
        dir.seek_relative(cl as i64).map_err(|_| bad())?;
        let (name, garbled) = member_name(flags, &raw, &extra);
        if name.ends_with('/') || !want(&name) {
            continue;
        }
        // Say what's wrong first: an encrypted entry or a ZIP64 one isn't damaged data.
        if flags & 1 != 0 {
            return Err(format!("{name} is encrypted; its contents can't be read"));
        }
        if csize == 0xFFFF_FFFF || size == 0xFFFF_FFFF || local == 0xFFFF_FFFF {
            return Err("the archive uses ZIP64, which can't be read yet".into());
        }
        visit(Entry { name, garbled, method, crc, csize: csize as u64, size: size as u64, data_at: 0 }, local as u64)?;
    }
    Ok(len)
}

/// Resolves an entry's `data_at` from its local header at `local` within an archive of `len` bytes.
pub(crate) fn resolve_entry(src: &mut (impl std::io::Read + Seek), len: u64, mut entry: Entry, local: u64) -> Result<Entry, String> {
    let bad = || "not a zip archive (or a damaged one)".to_string();
    let header = read_at(src, local, 30).ok_or_else(bad)?;
    let (lnl, lxl) = (u16_at(&header, 26).ok_or_else(bad)?, u16_at(&header, 28).ok_or_else(bad)?);
    entry.data_at = local + 30 + lnl as u64 + lxl as u64;
    if entry.data_at.checked_add(entry.csize).is_none_or(|end| end > len) {
        return Err(bad());
    }
    Ok(entry)
}

/// The entries of the archive `src` whose names pass `want` (folders aren't offered), with nothing
/// inflated: the directory [`read_matching`] reads, refused as it refuses it (not a zip or a
/// damaged one, ZIP64, too many entries, an encrypted member), read from `src` a record at a time,
/// so an archive on disk isn't read into memory. `want` sees each name in the directory's order.
pub(crate) fn entries(src: &mut (impl std::io::Read + Seek), want: impl FnMut(&str) -> bool) -> Result<Vec<Entry>, String> {
    let mut wanted = Vec::new();
    let len = visit_entries(src, want, |entry, local| {
        wanted.push((entry, local));
        Ok(())
    })?;
    wanted.into_iter().map(|(entry, local)| resolve_entry(src, len, entry, local)).collect()
}

/// A selected member of an in-memory archive. The compressed bytes stay in the
/// archive, so a table can be read again without retaining its expanded contents.
pub struct StreamEntry<'a> {
    bytes: &'a [u8],
    entry: Entry,
}

impl<'a> StreamEntry<'a> {
    pub fn name(&self) -> &str {
        &self.entry.name
    }

    /// Read to EOF to verify the expanded size and checksum. Empty members
    /// have no final window to check, so verify those immediately.
    pub fn open(&self) -> Result<impl std::io::Read + 'a + use<'a>, String> {
        let mut member = Member::new(std::io::Cursor::new(self.bytes), self.entry.clone())?;
        if self.entry.size == 0 {
            member.finish()?;
        }
        Ok(member)
    }
}

/// Like [`read_matching`], but check the total expansion budget up front and
/// let the caller stream the selected members in any order.
pub fn streams(bytes: &[u8], want: impl FnMut(&str) -> bool) -> Result<Vec<StreamEntry<'_>>, String> {
    let mut budget = MAX_TOTAL;
    entries(&mut std::io::Cursor::new(bytes), want)?
        .into_iter()
        .map(|entry| {
            let size = usize::try_from(entry.size).unwrap_or(usize::MAX);
            check_expands(&entry, size, budget)?;
            budget -= size;
            Ok(StreamEntry { bytes, entry })
        })
        .collect()
}

/// `entry` of `src` inflated whole, as [`read_matching`] inflates a member: refused before anything
/// is read when it would expand past [`MAX_ENTRY`] or what is left of `budget` (which it then takes
/// from), or its method or sizes are wrong, and checked as it checks one. Its compressed bytes are
/// taken through a [`Member`], a window at a time, so only what it expands to is held. Cancel isn't
/// looked at while the member inflates (up to [`MAX_ENTRY`]), as [`read_all_within`] says.
pub(crate) fn inflate(src: impl std::io::Read + Seek, entry: &Entry, budget: &mut usize) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let size = usize::try_from(entry.size).unwrap_or(usize::MAX);
    check_expands(entry, size, *budget)?;
    let mut member = Member::new(src, entry.clone())?;
    let mut data = Vec::new();
    // Reserved no larger than the compressed bytes could expand to, not what the directory claims;
    // `read_to_end` grows it if need be.
    let could = usize::try_from(could_expand_to(entry)).unwrap_or(usize::MAX);
    data.try_reserve_exact(size.min(could)).map_err(|_| format!("{} is too large to read (not enough memory)", entry.name))?;
    if let Err(e) = member.read_to_end(&mut data) {
        return Err(member.fault().map_or_else(|| format!("{}: {e}", entry.name), str::to_string));
    }
    member.finish()?;
    *budget -= size;
    Ok(data)
}

/// Checks `entry` of `src` is whole (its size and checksum) without holding it, a window at a time:
/// for a member the read doesn't use, which reading the archive whole checked too. It takes what the
/// member expands to from `budget`, as [`inflate`] does, and checks Cancel before each [`WINDOW`]
/// chunk.
pub(crate) fn check(src: impl std::io::Read + Seek, entry: &Entry, budget: &mut usize) -> crate::Result<()> {
    crate::progress::check()?;
    expands_within(entry, budget).map_err(crate::DataError::Format)?;
    Member::new(src, entry.clone()).map_err(crate::DataError::Format)?.finish_cancellable()
}

/// Takes what `entry` says it expands to from `budget`, refused as [`inflate`] refuses it: for a
/// [`Member`] read as a stream, which checks once read that it expanded to just that.
pub(crate) fn expands_within(entry: &Entry, budget: &mut usize) -> Result<(), String> {
    let size = usize::try_from(entry.size).unwrap_or(usize::MAX);
    check_expands(entry, size, *budget)?;
    *budget -= size;
    Ok(())
}

/// Why `entry` cannot be expanded within [`MAX_ENTRY`] and `budget` bytes remaining, if it
/// exceeds either limit; `None` when it fits.
pub(crate) fn over_limit(entry: &Entry, budget: usize) -> Option<String> {
    let size = usize::try_from(entry.size).unwrap_or(usize::MAX);
    check_expands(entry, size, budget).err()
}

/// Refuses a member that expands past [`MAX_ENTRY`] or what is left of `budget`.
fn check_expands(entry: &Entry, size: usize, budget: usize) -> Result<(), String> {
    if size > MAX_ENTRY || size > budget {
        let (bound, what) =
            if size > MAX_ENTRY { (MAX_ENTRY, "a member may expand to") } else { (budget, "left to expand from this archive") };
        return Err(format!(
            "{} is too large: it expands to {}, past the {} {what}",
            entry.name,
            crate::io::size_said(entry.size, true),
            crate::io::size_said(bound as u64, false)
        ));
    }
    Ok(())
}

/// The most a [`Member`] keeps inflated at once, and takes from the archive at a time.
const WINDOW: usize = 64 << 10;

/// The most a [`Member`] read in order holds: its window, the compressed bytes it took and the
/// next ones while they replace them, and the inflater's state, less than another window.
pub(crate) const STREAM_BYTES: usize = 4 * WINDOW;

/// The most `entry`'s compressed bytes could expand to: deflate's best is about 1032:1 (a window
/// to spare); a stored member is its bytes (`Member::new` refuses one whose sizes differ).
fn could_expand_to(entry: &Entry) -> u64 {
    if entry.method == 0 { entry.csize } else { entry.csize.saturating_mul(1032).saturating_add(WINDOW as u64) }
}

/// A member of an archive ([`entries`]) read as a stream from `src` (stored or deflated), inflated a
/// window at a time as it is read, so it is never held whole while it is read in order. It seeks:
/// within the window it holds, and forward by inflating up to the place. A read before the window
/// means the member is read out of order (a `.shx` whose offsets don't ascend): rather than inflate
/// it again from its start for each such read, it is inflated once more from its start and held
/// whole from then on (within what its directory says it expands to, which the caller has counted),
/// so it is never inflated more than twice. A seek takes effect only at the next read, so a reader
/// that returns to an earlier place before each jump forward (as `shapefile`'s returns to its header
/// after each shape) costs nothing. [`Member::start_again`] reads it again from its start, a window
/// at a time. Its checksum is checked once it has been inflated to its end ([`Member::finish`]
/// inflates what is left); one that doesn't match, inflates to another size than its directory says
/// or can't be inflated is said as [`read_matching`] says it, by its name, in the read's error and in
/// [`Member::finish`].
pub(crate) struct Member<R> {
    src: R,
    entry: Entry,
    /// Where the next read starts, as asked.
    want: u64,
    /// The inflated bytes from `win_at`, the last ones inflated.
    win: Vec<u8>,
    win_at: u64,
    /// The compressed bytes taken from the archive since the start, and those not yet inflated.
    taken: u64,
    input: Vec<u8>,
    used: usize,
    inflater: Option<Box<miniz_oxide::inflate::stream::InflateState>>,
    /// The checksum of what has been inflated since the start.
    crc: u32,
    /// The deflated stream's end has been reached.
    ended: bool,
    /// It is read out of order, so held whole once inflated again.
    whole: bool,
    /// The largest it may be to be held whole ([`Member::held_whole_up_to`]).
    may_hold: u64,
    /// What is wrong with the member, once found.
    fault: Option<String>,
}

impl<R: std::io::Read + Seek> Member<R> {
    pub(crate) fn new(src: R, entry: Entry) -> Result<Self, String> {
        let inflater = match entry.method {
            0 if entry.csize != entry.size => return Err(format!("{} is damaged (wrong size)", entry.name)),
            0 => None,
            8 => Some(miniz_oxide::inflate::stream::InflateState::new_boxed(miniz_oxide::DataFormat::Raw)),
            m => return Err(format!("{} uses an unsupported compression ({m})", entry.name)),
        };
        Ok(Member {
            src,
            entry,
            want: 0,
            win: Vec::new(),
            win_at: 0,
            taken: 0,
            input: Vec::new(),
            used: 0,
            inflater,
            crc: u32::MAX,
            ended: false,
            whole: false,
            may_hold: u64::MAX,
            fault: None,
        })
    }

    /// Holds it whole to read it out of order only when it inflates to `most` bytes or fewer: a
    /// read that counted that much for it, or none. Past that, reading it out of order fails.
    pub(crate) fn held_whole_up_to(mut self, most: u64) -> Self {
        self.may_hold = most;
        self
    }

    /// What it inflates to, as the archive's directory says.
    pub(crate) fn size(&self) -> u64 {
        self.entry.size
    }

    /// What is wrong with the member, found while it was read.
    pub(crate) fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    /// Reads it again from its start, a window at a time, its checksum counted again: what is read
    /// after is checked against its directory as the first read was.
    pub(crate) fn start_again(&mut self) {
        self.restart();
        // A member held whole lets it go.
        (self.want, self.whole, self.win) = (0, false, Vec::new());
    }

    /// Inflates what is left of the member, checking it is whole: its size and checksum.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.finish_after(|| Ok(())).map_err(|e| e.to_string())
    }

    /// Like [`Self::finish`], checking Cancel before each [`WINDOW`] chunk.
    pub(crate) fn finish_cancellable(&mut self) -> crate::Result<()> {
        self.finish_after(crate::progress::check)
    }

    /// Reads to the member's end, calling `before` ahead of each [`WINDOW`] chunk: a fault is a
    /// [`crate::DataError::Format`], an error of `before`'s ends it as it is.
    fn finish_after(&mut self, mut before: impl FnMut() -> crate::Result<()>) -> crate::Result<()> {
        while self.fault.is_none() && self.end() < self.entry.size {
            before()?;
            if self.refill().is_err() {
                break;
            }
        }
        // An empty member is never refilled: checked here.
        if self.fault.is_none() && self.entry.size == 0 {
            let _ = self.check_end();
        }
        match &self.fault {
            Some(fault) => Err(crate::DataError::Format(fault.clone())),
            None => Ok(()),
        }
    }

    /// The place after the last byte inflated.
    fn end(&self) -> u64 {
        self.win_at + self.win.len() as u64
    }

    fn failed(&mut self, what: &str) -> std::io::Error {
        let message = self.fault.get_or_insert_with(|| format!("{} {what}", self.entry.name)).clone();
        std::io::Error::new(std::io::ErrorKind::InvalidData, message)
    }

    /// Starts again from the member's start.
    fn restart(&mut self) {
        self.win.clear();
        (self.win_at, self.taken, self.used, self.crc, self.ended) = (0, 0, 0, u32::MAX, false);
        self.input.clear();
        if let Some(inflater) = &mut self.inflater {
            inflater.reset(miniz_oxide::DataFormat::Raw);
        }
    }

    /// Replaces the window with the next bytes of the member, up to [`WINDOW`] (all that is left
    /// once it is held whole); at its end checks it is whole.
    fn refill(&mut self) -> std::io::Result<()> {
        use miniz_oxide::{MZError, MZFlush, MZStatus};
        let start = self.end();
        let room = usize::try_from(self.entry.size - start).unwrap_or(usize::MAX).min(if self.whole { usize::MAX } else { WINDOW });
        // Held whole, it is first held to what its compressed bytes could expand to: a directory
        // that says more is wrong, refused before that much is set aside.
        if self.whole && self.entry.size > could_expand_to(&self.entry) {
            return Err(self.failed("is damaged (wrong size)"));
        }
        self.win.clear();
        if self.win.try_reserve_exact(room).is_err() {
            return Err(self.failed("is too large to hold to be read out of order (not enough memory)"));
        }
        self.win.resize(room, 0);
        self.win_at = start;
        let mut filled = 0;
        while filled < room {
            if self.inflater.is_none() {
                let at = self.entry.data_at + start;
                if self.src.seek(SeekFrom::Start(at)).and_then(|_| self.src.read_exact(&mut self.win)).is_err() {
                    return Err(self.failed("is damaged"));
                }
                filled = room;
                break;
            }
            self.take_input()?;
            let Some(inflater) = self.inflater.as_mut() else { break };
            let input = self.input.get(self.used..).unwrap_or_default();
            let out = self.win.get_mut(filled..).unwrap_or_default();
            let result = miniz_oxide::inflate::stream::inflate(inflater, input, out, MZFlush::None);
            self.used += result.bytes_consumed;
            filled += result.bytes_written;
            let stuck =
                result.bytes_consumed == 0 && result.bytes_written == 0 && (self.used < self.input.len() || self.taken == self.entry.csize);
            match result.status {
                Ok(MZStatus::StreamEnd) => {
                    self.ended = true;
                    if filled < room {
                        self.win.truncate(filled);
                        return Err(self.failed("is damaged (wrong size)"));
                    }
                }
                Ok(_) | Err(MZError::Buf) if !stuck => {}
                _ => {
                    self.win.truncate(filled);
                    return Err(self.failed("is damaged"));
                }
            }
        }
        self.crc = crc32_update(self.crc, self.win.get(..filled).unwrap_or_default());
        if self.end() == self.entry.size {
            self.check_end()?;
        }
        Ok(())
    }

    /// The next compressed bytes from the archive, once those taken are inflated.
    fn take_input(&mut self) -> std::io::Result<()> {
        if self.used == self.input.len() && self.taken < self.entry.csize {
            let n = usize::try_from(self.entry.csize - self.taken).unwrap_or(usize::MAX).min(WINDOW);
            let Some(bytes) = read_at(&mut self.src, self.entry.data_at + self.taken, n) else { return Err(self.failed("is damaged")) };
            (self.input, self.used, self.taken) = (bytes, 0, self.taken + n as u64);
        }
        Ok(())
    }

    /// At the member's end: the deflated stream ends there too, and the checksum matches.
    fn check_end(&mut self) -> std::io::Result<()> {
        use miniz_oxide::{MZFlush, MZStatus};
        while !self.ended && self.inflater.is_some() {
            self.take_input()?;
            let mut more = [0u8; 1];
            let Some(inflater) = self.inflater.as_mut() else { break };
            let result =
                miniz_oxide::inflate::stream::inflate(inflater, self.input.get(self.used..).unwrap_or_default(), &mut more, MZFlush::None);
            self.used += result.bytes_consumed;
            match result.status {
                // More than its directory says.
                _ if result.bytes_written > 0 => return Err(self.failed("is damaged")),
                Ok(MZStatus::StreamEnd) => self.ended = true,
                Ok(_) if result.bytes_consumed > 0 => {}
                _ => return Err(self.failed("is damaged")),
            }
        }
        if (self.crc ^ u32::MAX) as usize != self.entry.crc {
            return Err(self.failed("is damaged (checksum mismatch)"));
        }
        Ok(())
    }
}

impl<R: std::io::Read + Seek> std::io::Read for Member<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if let Some(fault) = &self.fault {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, fault.clone()));
        }
        if self.want < self.win_at {
            if self.entry.size > self.may_hold {
                return Err(self.failed("is read out of order, which holds it whole, past what the read counted for it"));
            }
            self.restart();
            self.whole = true;
        }
        while self.want >= self.end() {
            if self.end() >= self.entry.size {
                return Ok(0);
            }
            self.refill()?;
        }
        let from = usize::try_from(self.want - self.win_at).unwrap_or(usize::MAX);
        let held = self.win.get(from..).unwrap_or_default();
        let n = held.len().min(buf.len());
        buf.get_mut(..n).unwrap_or_default().copy_from_slice(held.get(..n).unwrap_or_default());
        self.want += n as u64;
        Ok(n)
    }
}

impl<R: std::io::Read + Seek> Seek for Member<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let place = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(k) => self.entry.size.checked_add_signed(k),
            SeekFrom::Current(k) => self.want.checked_add_signed(k),
        };
        self.want = place.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "a seek before the member's start"))?;
        Ok(self.want)
    }
}

/// A one-member archive whose stored name is `raw`, with a Unicode Path field giving `name`
/// for the name `of`.
#[cfg(test)]
pub(crate) fn with_unicode_path(raw: &[u8], of: &[u8], name: &str) -> Vec<u8> {
    // Written under a stand-in as long as `raw`, which needn't be UTF-8.
    let mut archive = write(&[("X".repeat(raw.len()), b"hello".to_vec())]).unwrap();
    while let Some(at) = archive.windows(raw.len()).position(|w| w.iter().all(|&b| b == b'X')) {
        archive[at..at + raw.len()].copy_from_slice(raw);
    }
    let end = archive.len() - 22;
    let central = u32_at(&archive, end + 16).unwrap();
    let mut extra = 0x7075u16.to_le_bytes().to_vec();
    extra.extend(((5 + name.len()) as u16).to_le_bytes());
    extra.push(1);
    extra.extend(crc32(of).to_le_bytes());
    extra.extend(name.as_bytes());
    archive[central + 30..central + 32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
    let size = (end - central + extra.len()) as u32;
    archive[end + 12..end + 16].copy_from_slice(&size.to_le_bytes());
    archive.splice(end..end, extra);
    // Stored names other tools wrote aren't called UTF-8.
    archive[central + 8..central + 10].copy_from_slice(&0u16.to_le_bytes());
    archive
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An archive that notes the largest piece offered to it.
    #[derive(Default)]
    struct Pieces {
        archive: std::io::Cursor<Vec<u8>>,
        largest: usize,
    }

    impl Write for Pieces {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.largest = self.largest.max(bytes.len());
            self.archive.write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Pieces {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.archive.seek(to)
        }
    }

    /// Many small entries make a large central directory: it is handed to the output a record at
    /// a time, so a limit on the output stops it there, and it is never held apart.
    #[test]
    fn the_central_directory_is_written_a_record_at_a_time() {
        let entries: Vec<(String, Vec<u8>)> = (0..500).map(|i| (format!("entry-{i:04}"), vec![b'x'])).collect();
        let mut out = Pieces::default();
        write_to(&entries, &mut out).unwrap();
        // A central record is 46 bytes and the 10 of its name; the directory is 28,000.
        assert_eq!(out.largest, 46 + entries[0].0.len());
        let archive = out.archive.into_inner();
        assert_eq!(read(&archive).unwrap(), entries);
        // Room for every entry and all but the last of the directory is refused.
        let held: usize = entries.iter().map(|(_, bytes)| bytes.capacity()).sum();
        let limit = Limit::new(held + archive.len() - 1);
        assert!(write_within(&entries, &limit).is_err() && limit.passed());
    }

    /// An entry's body is what deflating it in one call at level 6 gives when that is smaller,
    /// else the entry as it is, with the next record straight after: for entries shorter and
    /// longer than a piece, that deflate or not.
    #[test]
    fn entries_are_deflated_as_in_one_call_or_stored() {
        let mut state = 7u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .take(200_000)
        .collect();
        let halves: Vec<u8> = noise.iter().map(|b| b & 0x0f).collect();
        let text: Vec<u8> = b"the same words again. ".repeat(9_000);
        let whole = [Vec::new(), vec![7], b"abc".repeat(3), vec![0; 100_000], text, noise, halves];
        for data in &whole {
            let archive = write(&[("e".into(), data.clone())]).unwrap();
            let deflated = miniz_oxide::deflate::compress_to_vec(data, 6);
            let (method, body) = if deflated.len() < data.len() { (8, &deflated) } else { (0, data) };
            let end = 31 + body.len();
            assert_eq!(u16_at(&archive, 8), Some(method), "{} bytes", data.len());
            assert_eq!(u32_at(&archive, 18), Some(body.len()));
            assert_eq!(archive.get(31..end), Some(body.as_slice()));
            assert_eq!(u32_at(&archive, end), Some(0x0201_4B50));
            // Made a piece at a time, however the pieces fall, it is the same archive.
            for size in [1, 7, 4096, 65_537, 100_003] {
                let mut out = std::io::Cursor::new(Vec::new());
                let pieces = |sink: &mut dyn Write| data.chunks(size).try_for_each(|piece| sink.write_all(piece));
                let pieces: Make<'_, std::io::Error> = Box::new(pieces);
                write_streamed(vec![("e", data.len() as u64, pieces)], &mut out).unwrap();
                assert!(out.into_inner() == archive, "{} bytes in pieces of {size}", data.len());
            }
        }
        // An entry made longer or shorter than its length is an error.
        for made in [99, 101] {
            let mut out = std::io::Cursor::new(Vec::new());
            let entry = move |sink: &mut dyn Write| sink.write_all(&vec![b'x'; made]);
            let entry: Make<'_, std::io::Error> = Box::new(entry);
            assert!(write_streamed(vec![("e", 100, entry)], &mut out).is_err(), "{made}");
        }
        // A producer error on an incompressible entry is returned, not masked by dropping buffered
        // bytes into Deflating and replaying into Storing.
        let mut calls = 0usize;
        let noisy = whole.get(5).cloned().unwrap_or_default();
        let small_noisy = noisy.get(..1024).unwrap_or_default();
        let failing: Make<'_, std::io::Error> = Box::new(|sink: &mut dyn Write| {
            calls += 1;
            sink.write_all(small_noisy)?;
            Err(std::io::Error::other("producer failed"))
        });
        let mut out = std::io::Cursor::new(Vec::new());
        let err = write_streamed(vec![("e", 1024, failing)], &mut out).unwrap_err();
        assert_eq!(err.to_string(), "producer failed");
        assert_eq!(calls, 1);
        // Storing an incompressible entry writes to `out` in chunks of at most `PIECE` bytes.
        struct MaxWrite {
            inner: std::io::Cursor<Vec<u8>>,
            max_write: usize,
        }
        impl Write for MaxWrite {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.max_write = self.max_write.max(buf.len());
                self.inner.write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.inner.flush()
            }
        }
        impl Seek for MaxWrite {
            fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
                self.inner.seek(pos)
            }
        }
        let mut capped_out = MaxWrite { inner: std::io::Cursor::new(Vec::new()), max_write: 0 };
        let big: Make<'_, std::io::Error> = Box::new(|sink: &mut dyn Write| sink.write_all(&noisy));
        write_streamed(vec![("e", noisy.len() as u64, big)], &mut capped_out).unwrap();
        assert!(capped_out.max_write <= PIECE, "stored write {} exceeded PIECE {PIECE}", capped_out.max_write);
        let entries: Vec<(String, Vec<u8>)> = whole.into_iter().enumerate().map(|(i, d)| (i.to_string(), d)).collect();
        assert_eq!(read(&write(&entries).unwrap()).unwrap(), entries);
    }

    /// A member read as a stream gives its bytes wherever it is sought, deflated (larger than the
    /// window, so it starts again to go back) or stored, and says when it is damaged.
    #[test]
    fn members_read_as_streams_give_their_bytes_and_say_damage() {
        use std::io::{Cursor, Read};
        let text: Vec<u8> = (0..60_000u32).flat_map(|i| format!("{i} ").into_bytes()).collect();
        let mut state = 9u32;
        let noise: Vec<u8> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .take(150_000)
        .collect();
        let archive = write(&[("t".into(), text.clone()), ("n".into(), noise.clone()), ("e".into(), Vec::new())]).unwrap();
        let found = entries(&mut Cursor::new(archive.as_slice()), |_| true).unwrap();
        assert_eq!((found[0].method, found[1].method), (8, 0));
        let mut budget = MAX_TOTAL;
        for (entry, data) in found.iter().zip([&text, &noise, &Vec::new()]) {
            let mut member = Member::new(Cursor::new(archive.as_slice()), entry.clone()).unwrap();
            let mut all = Vec::new();
            member.read_to_end(&mut all).unwrap();
            assert_eq!(&all, data, "{}", entry.name);
            assert!(member.win.len() <= WINDOW, "{}", entry.name);
            // Read out of order, it is inflated once more and held whole, not again for each read.
            for at in [10, 140_000, 5, 70_000, 65_530, data.len().saturating_sub(3)].into_iter().filter(|at| at + 3 <= data.len()) {
                member.seek(SeekFrom::Start(at as u64)).unwrap();
                let mut three = [0; 3];
                member.read_exact(&mut three).unwrap();
                assert_eq!(&three, &data[at..at + 3], "{} at {at}", entry.name);
                assert!(member.whole && member.win_at == 0 && member.win.len() == data.len(), "{} at {at}", entry.name);
            }
            assert_eq!(member.seek(SeekFrom::End(0)).unwrap(), data.len() as u64);
            assert_eq!(member.read(&mut [0; 4]).unwrap(), 0);
            assert!(member.finish().is_ok() && member.fault().is_none());
            // Read again from its start, a window at a time, and checked again.
            member.start_again();
            let mut again = Vec::new();
            member.read_to_end(&mut again).unwrap();
            assert!(&again == data && !member.whole && member.win.len() <= WINDOW, "{}", entry.name);
            assert!(member.finish().is_ok());
            // Inflated whole, through the same reader.
            assert_eq!(&inflate(Cursor::new(archive.as_slice()), entry, &mut budget).unwrap(), data);
        }
        let read = |archive: &[u8], entry: &Entry| {
            let mut member = Member::new(Cursor::new(archive), entry.clone()).unwrap();
            let read = member.read_to_end(&mut Vec::new()).map(|_| ()).map_err(|e| e.to_string());
            (read, member.finish())
        };
        let t = &found[0];
        let mut flipped = archive.clone();
        flipped[t.data_at as usize + 1000] ^= 0x55;
        let (whole, finished) = read(&flipped, t);
        assert!(whole.as_ref().is_err_and(|e| e.starts_with("t is damaged")) && finished.is_err(), "{whole:?}");
        let mut wrong = t.clone();
        wrong.crc ^= 1;
        assert_eq!(
            read(&archive, &wrong),
            (Err("t is damaged (checksum mismatch)".into()), Err("t is damaged (checksum mismatch)".into()))
        );
        let mut longer = t.clone();
        longer.size += 10;
        assert_eq!(read(&archive, &longer).1, Err("t is damaged (wrong size)".into()));
        let mut shorter = t.clone();
        shorter.size -= 10;
        assert_eq!(read(&archive, &shorter).1, Err("t is damaged".into()));
        let mut empty = found[2].clone();
        empty.crc ^= 1;
        assert_eq!(read(&archive, &empty).1, Err("e is damaged (checksum mismatch)".into()));
        assert!(Member::new(Cursor::new(archive.as_slice()), Entry { size: 1, ..found[1].clone() }).is_err());
        // A stored member whose sizes differ is refused before its body is read, whole or checked.
        let mismatched = Entry { size: 1, ..found[1].clone() };
        assert_eq!(inflate(Cursor::new(archive.as_slice()), &mismatched, &mut budget), Err("n is damaged (wrong size)".into()));
        assert!(matches!(
            check(Cursor::new(archive.as_slice()), &mismatched, &mut budget),
            Err(crate::DataError::Format(ref s)) if s == "n is damaged (wrong size)"
        ));
        // One read out of order whose directory says it expands to more than its compressed bytes
        // could is refused before it is held whole, not set aside at the size it claims.
        let mut huge = Member::new(Cursor::new(archive.as_slice()), Entry { size: could_expand_to(t) + 1, ..t.clone() }).unwrap();
        huge.seek(SeekFrom::Start(70_000)).unwrap();
        huge.read_exact(&mut [0; 3]).unwrap();
        huge.seek(SeekFrom::Start(5)).unwrap();
        assert_eq!(huge.read_exact(&mut [0; 3]).map_err(|e| e.to_string()), Err("t is damaged (wrong size)".into()));
        assert!(huge.win.capacity() <= WINDOW && huge.finish().is_err());
        // A damaged member read whole says so as a member read as a stream does.
        assert!(inflate(Cursor::new(flipped.as_slice()), t, &mut budget).is_err_and(|e| e.starts_with("t is damaged")));
        assert!(matches!(
            check(Cursor::new(archive.as_slice()), &wrong, &mut budget),
            Err(crate::DataError::Format(ref s)) if s == "t is damaged (checksum mismatch)"
        ));
        // Cancel stops `check` between `WINDOW` chunks on a multi-window member.
        let probe = std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(2), ..Default::default() });
        let cancelled = {
            let _probe = crate::progress::install(Some(probe.clone()));
            check(Cursor::new(archive.as_slice()), t, &mut budget)
        };
        assert!(matches!(cancelled, Err(crate::DataError::Cancelled)), "{cancelled:?}");
        assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), 3);
    }

    /// Every way of reading a member whose stored name isn't UTF-8 gives its Unicode Path name
    /// (#4529). The stored name stays where it reads as it is, and where the field was written for
    /// another name, has another version or no name, or the header calls the name UTF-8.
    #[test]
    fn members_use_unicode_path_names() {
        let (raw, lossy, name) = (&b"\xA4\xA4.txt"[..], "\u{FFFD}\u{FFFD}.txt", "café.txt");
        let listed = |archive: &[u8]| {
            let names = |e: Vec<Entry>| e.into_iter().map(|e| e.name).collect::<Vec<_>>();
            (read(archive).unwrap()[0].0.clone(), names(entries(&mut std::io::Cursor::new(archive), |_| true).unwrap()))
        };
        let kept = |stored: &str| (stored.to_string(), vec![stored.to_string()]);
        let archive = with_unicode_path(raw, raw, name);
        assert!(matches!(read_all_within(&archive, 5), Ok(entries) if entries == [(name.into(), b"hello".to_vec())]));
        assert_eq!(listed(&archive), kept(name));

        assert_eq!(listed(&with_unicode_path(raw, b"renamed.txt", name)), kept(lossy));
        assert_eq!(listed(&with_unicode_path(raw, raw, "")), kept(lossy));

        // A name that reads as stored keeps it, though the spreadsheet reader takes the field's.
        let ascii = with_unicode_path(b"legacy.txt", b"legacy.txt", name);
        assert!(matches!(read_all_within(&ascii, 5), Ok(entries) if entries == [(name.into(), b"hello".to_vec())]));
        assert_eq!(listed(&ascii), kept("legacy.txt"));

        let central = u32_at(&archive, archive.len() - 22 + 16).unwrap();
        let mut utf8 = archive.clone();
        utf8[central + 8..central + 10].copy_from_slice(&0x800u16.to_le_bytes());
        assert_eq!(listed(&utf8), kept(lossy));

        let mut newer = archive.clone();
        newer[central + 46 + raw.len() + 4] = 2;
        assert_eq!(listed(&newer), kept(lossy));

        // An extra field said to run past the end still lists and reads the member.
        let mut long = archive.clone();
        long[central + 30..central + 32].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(listed(&long), kept(lossy));
    }

    #[test]
    fn spreadsheet_end_records_are_checked_before_accepting_an_empty_zip() {
        let empty = write(&[]).unwrap();
        assert!(matches!(read_all_within(&empty, 0), Ok(entries) if entries.is_empty()));
        let archive = write(&[("a.txt".into(), b"hello".to_vec())]).unwrap();
        assert!(matches!(
            read_all_within(&[archive.as_slice(), &empty].concat(), 5),
            Err(Failure::Layout(m)) if m.contains("ambiguous")
        ));
        for bad_field in [8, 20] {
            let mut invalid = empty.clone();
            invalid[bad_field] = 1;
            let archive = [archive.as_slice(), &invalid].concat();
            assert!(matches!(read_all_within(&archive, 5), Ok(entries) if entries[0].1 == b"hello"));
            // Its expanded size and the budget it passed.
            assert!(matches!(
                read_all_within(&archive, 4),
                Err(Failure::Member(m)) if m.contains("too large: it expands to 5 bytes, past the 4 bytes left to expand")
            ));
        }
    }

    #[test]
    fn only_spreadsheet_reads_infer_unrecorded_zip_preambles() {
        let entries = [("a.txt".to_string(), b"hello".to_vec())];
        let archive = write(&entries).unwrap();
        assert_eq!(read(&archive).unwrap(), entries);
        let prefixed = [b"preamble".as_slice(), &archive].concat();
        assert!(read(&prefixed).is_err());
        assert!(matches!(read_all_within(&prefixed, 5), Ok(actual) if actual == entries));
    }

    #[test]
    fn round_trip() {
        let big = "RustGIS ".repeat(1000).into_bytes();
        let entries = vec![("project.json".to_string(), big.clone()), ("data/x.bin".to_string(), vec![1, 2, 3])];
        let z = write(&entries).unwrap();
        assert!(z.len() < big.len(), "compressed");
        let back = read(&z).unwrap_or_default();
        assert_eq!(back, entries);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert!(read(b"not a zip").is_err());
        assert!(read(&z[..z.len() / 2]).is_err());
        // A flipped byte in stored data fails its checksum.
        let mut stored = write(&[("a.bin".to_string(), vec![7u8; 3])]).unwrap();
        if let Some(b) = stored.get_mut(30 + 5) {
            *b ^= 0xFF;
        }
        assert!(read(&stored).is_err());
        // Only the wanted entries are read.
        let only = read_matching(&z, |n| n.starts_with("data/")).unwrap();
        assert_eq!(only.len(), 1);
        // Offsets pointing past the end are refused, not followed.
        let mut far = z.clone();
        let eocd = far.len() - 22;
        far[eocd + 16..eocd + 20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&far).is_err());
    }

    #[test]
    fn encrypted_and_zip64_entries_say_what_they_are() {
        assert_eq!(MAX_ENTRIES, u16::MAX as usize, "plain zip's own entry limit");
        let z = write(&[("a.txt".to_string(), b"hi".to_vec())]).unwrap();
        // The central directory starts where the end-of-central-directory record says, and each
        // entry's header holds the general-purpose flags at +8, sizes at +20/+24 and its local
        // header's offset at +42.
        let central = |z: &[u8]| {
            let e = z.len() - 22;
            u32::from_le_bytes(z[e + 16..e + 20].try_into().unwrap()) as usize
        };
        let mut encrypted = z.clone();
        let fl = central(&encrypted) + 8;
        let f0 = u16::from_le_bytes(encrypted[fl..fl + 2].try_into().unwrap());
        encrypted[fl..fl + 2].copy_from_slice(&(f0 | 1).to_le_bytes());
        assert!(read(&encrypted).err().is_some_and(|e| e.contains("encrypted")));

        let mut zip64 = z.clone();
        let p = central(&zip64);
        zip64[p + 24..p + 28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&zip64).err().is_some_and(|e| e.contains("ZIP64")));

        let mut offset64 = z.clone();
        let p = central(&offset64);
        offset64[p + 42..p + 46].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&offset64).err().is_some_and(|e| e.contains("ZIP64")));
    }

    #[test]
    fn plain_zip_entry_limit_is_read_but_zip64_count_is_rejected() {
        let entries = vec![("a".to_string(), Vec::new()); MAX_ENTRIES];
        let mut z = write(&entries).unwrap();
        assert_eq!(read(&z).unwrap(), entries);

        // Add one central entry referencing the same empty local entry, taking the
        // count beyond plain ZIP. No entry needs ZIP64 sizes or offsets.
        let eocd = z.len() - 22;
        let central = u32_at(&z, eocd + 16).unwrap();
        let extra = z[central..central + 47].to_vec();
        z.splice(eocd..eocd, extra);
        let zip64_offset = eocd + 47;
        let central_size = (zip64_offset - central) as u64;
        let mut end = Vec::new();
        end.extend_from_slice(&0x0606_4B50u32.to_le_bytes());
        end.extend_from_slice(&44u64.to_le_bytes());
        end.extend_from_slice(&45u16.to_le_bytes());
        end.extend_from_slice(&45u16.to_le_bytes());
        end.extend_from_slice(&[0; 8]); // disk numbers
        end.extend_from_slice(&65_536u64.to_le_bytes());
        end.extend_from_slice(&65_536u64.to_le_bytes());
        end.extend_from_slice(&central_size.to_le_bytes());
        end.extend_from_slice(&(central as u64).to_le_bytes());
        end.extend_from_slice(&0x0706_4B50u32.to_le_bytes());
        end.extend_from_slice(&0u32.to_le_bytes());
        end.extend_from_slice(&(zip64_offset as u64).to_le_bytes());
        end.extend_from_slice(&1u32.to_le_bytes());
        z.splice(zip64_offset..zip64_offset, end);
        let eocd = z.len() - 22;
        z[eocd + 12..eocd + 16].copy_from_slice(&(central_size as u32).to_le_bytes());
        assert!(read(&z).unwrap_err().contains("ZIP64"));
        assert!(read_matching(&z, |_| false).unwrap_err().contains("ZIP64"));
    }

    #[test]
    fn entry_comment_with_zip64_locator_signature_is_plain_zip() {
        let entries = vec![("a".to_string(), Vec::new())];
        let mut z = write(&entries).unwrap();
        let eocd = z.len() - 22;
        let central = u32_at(&z, eocd + 16).unwrap();
        z[central + 32..central + 34].copy_from_slice(&20u16.to_le_bytes());
        let mut comment = vec![0; 20];
        comment[..4].copy_from_slice(&0x0706_4B50u32.to_le_bytes());
        // Even plausible disk fields do not make a comment into a locator.
        comment[16..20].copy_from_slice(&1u32.to_le_bytes());
        z.splice(eocd..eocd, comment);
        let size = (eocd - central + 20) as u32;
        z[eocd + 20 + 12..eocd + 20 + 16].copy_from_slice(&size.to_le_bytes());
        assert_eq!(read(&z).unwrap(), entries);
    }

    #[test]
    fn over_limit_checks_member_and_archive_bounds() {
        let entry = |name: &str, size: u64| Entry { name: name.into(), garbled: false, method: 0, crc: 0, csize: 0, size, data_at: 0 };
        let small = entry("stops.txt", 1024);
        assert_eq!(over_limit(&small, MAX_TOTAL), None);

        let too_big_member = entry("stop_times.txt", 1033u64 << 20);
        let msg = over_limit(&too_big_member, MAX_TOTAL).unwrap();
        assert!(msg.contains("stop_times.txt") && msg.contains("1033 MiB") && msg.contains("a member may expand to"), "{msg}");

        let too_big_archive = entry("routes.txt", 512u64 << 20);
        let msg = over_limit(&too_big_archive, 256 << 20).unwrap();
        assert!(
            msg.contains("routes.txt")
                && msg.contains("512 MiB")
                && msg.contains("256 MiB")
                && msg.contains("left to expand from this archive"),
            "{msg}"
        );
    }
}
