//! The members of a zip at a web address that Add Data's `"layer"` picks, fetched by HTTP range
//! instead of the whole archive (#5084): its end record from its last bytes, then its central
//! directory, then the records of the members asked for. What comes is put together as a zip of
//! those members alone, which the zip readers read (and inflate) as they read the whole archive.
//! A ZIP64 archive's directory is found by its ZIP64 end record, and a member's sizes and place
//! by its ZIP64 extra field; the zip put together is a plain one. Nothing is fetched here: the
//! caller fetches each part this asks for, and reads the archive whole, as before, wherever this
//! answers that only the whole archive tells.

/// How many of an archive's last bytes are asked for: its end record and the longest comment.
pub const TAIL: u64 = 22 + 65_535;

const END: u32 = 0x0605_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const LOCAL: u32 = 0x0403_4B50;
const LOCATOR64: u32 = 0x0706_4B50;
const END64: u32 = 0x0606_4B50;
/// The most a member's record may hold past its compressed data: its local header, a name and an
/// extra field of up to 64 KiB each, and a data descriptor.
const RECORD_EXTRA: u64 = 30 + 2 * 65_535 + 24;
/// The most members fetched by range for one layer, one request each: past it, the archive is
/// downloaded whole, as before.
pub const MAX_PARTS: usize = 64;
/// The largest central directory read by range: past it, the archive is downloaded whole, so a
/// huge remote ZIP64 directory can't exhaust memory before selection.
const MAX_DIRECTORY_BYTES: u64 = 64 << 20;
/// The most entries indexed from a central directory by range, bounding memory in both desktop
/// and browser builds.
const MAX_DIRECTORY_ENTRIES: usize = 256_000;
/// Digital signature header signature (`0x05054B50`) that may sit between the central directory
/// and the end record.
const DIGITAL_SIG: u32 = 0x0505_4B50;

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i.checked_add(8)?)?.try_into().ok()?))
}

/// An extra field's blocks, each its id and all its octets (its own header too), or `None` when
/// they don't add up to the field.
fn blocks(extra: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < extra.len() {
        let end = p.checked_add(4)?.checked_add(usize::from(u16_at(extra, p + 2)?))?;
        out.push((u16_at(extra, p)?, extra.get(p..end)?));
        p = end;
    }
    Some(out)
}

/// The data of an extra field's ZIP64 block (id 1), or `None` when it has none or its blocks
/// don't add up.
fn zip64_block(extra: &[u8]) -> Option<&[u8]> {
    blocks(extra)?.into_iter().find(|(id, _)| *id == 1).and_then(|(_, block)| block.get(4..))
}

/// What the ZIP64 end record that the locator at `locator` in `tail` points to says: how many
/// members, the directory's size and place, where in `tail` the record starts, and the record's
/// archive offset from the locator. `None` when the locator or the record isn't one, disagrees
/// with `tail`, or speaks of several disks.
fn end64(tail: &[u8], locator: usize) -> Option<(u64, u64, u64, usize, u64)> {
    if u32_at(tail, locator + 4)? != 0 || u32_at(tail, locator + 16)? != 1 {
        return None;
    }
    // The record ends where its locator starts: its size says how far back it starts.
    let record = (0..=locator.checked_sub(56)?).rev().find(|&at| {
        u32_at(tail, at) == Some(END64)
            && u64_at(tail, at + 4).is_some_and(|size| size >= 44 && u64::try_from(locator - at - 12) == Ok(size))
    })?;
    let record_offset = u64_at(tail, locator + 8)?;
    // The record's archive offset must be consistent with its position in `tail` and a valid u64
    // archive end (rejecting corrupted offsets such as u64::MAX).
    let tail_start = record_offset.checked_sub(record as u64)?;
    tail_start.checked_add(tail.len() as u64)?;
    let field64 = |at: usize| u64_at(tail, record + at);
    let (here, entries, size, offset) = (field64(24)?, field64(32)?, field64(40)?, field64(48)?);
    // The directory comes before the record, with nothing between them except an optional ZIP
    // digital signature (whose header must lie in `tail` so it can be verified).
    let cd_end = offset.checked_add(size)?;
    let gap = record_offset.checked_sub(cd_end)?;
    if gap > 0 {
        let sig = usize::try_from(gap).ok().and_then(|g| record.checked_sub(g))?;
        if u32_at(tail, sig) != Some(DIGITAL_SIG) || u16_at(tail, sig + 4).map(|n| u64::from(n) + 6) != Some(gap) {
            return None;
        }
    }
    (u32_at(tail, record + 16)? == 0 && u32_at(tail, record + 20)? == 0 && here == entries).then_some((
        entries,
        size,
        offset,
        record,
        record_offset,
    ))
}

/// What an archive's last [`TAIL`] bytes say comes next.
#[derive(Debug)]
pub enum AfterTail {
    /// Fewer bytes came than were asked for: they are the whole archive.
    Whole,
    /// Its central directory was among them.
    Directory(Directory),
    /// Its central directory is at the octets `first..=last`: read with [`Directory::parse`].
    Fetch { first: u64, last: u64, entries: u64 },
    /// An archive not read by range (on several disks, without an end record, a ZIP64 one whose
    /// ZIP64 end record is damaged or isn't among the last bytes): read whole, as before, which
    /// reads it or says why it can't.
    Unsupported(&'static str),
}

/// What comes after an archive's last bytes, `tail`, of the `asked` last ones (at most [`TAIL`]):
/// fewer than asked are the whole archive.
pub fn after_tail(tail: &[u8], asked: u64) -> AfterTail {
    if (tail.len() as u64) < asked {
        return AfterTail::Whole;
    }
    // The end record is the last one, as the zip reader finds it.
    let Some(end) = (0..=tail.len().saturating_sub(22)).rev().find(|&i| u32_at(tail, i) == Some(END)) else {
        return AfterTail::Unsupported("no end record");
    };
    let field16 = |at: usize| u16_at(tail, end + at).unwrap_or(u16::MAX);
    let field32 = |at: usize| u32_at(tail, end + at).unwrap_or(u32::MAX);
    let (disk, directory_disk, here, entries) = (field16(4), field16(6), field16(8), field16(10));
    let (size, offset) = (field32(12), field32(16));
    // A ZIP64 archive's locator, just before its end record, points to its ZIP64 end record,
    // which says how many members there are and where the directory is.
    let locator = end.checked_sub(20).filter(|&at| u32_at(tail, at) == Some(LOCATOR64));
    let (entries, size, offset, before, zip64_tail_start) = if let Some(locator) = locator {
        match end64(tail, locator) {
            Some((entries, size, offset, record, record_offset)) => {
                let gap = record_offset - (offset + size);
                let before = usize::try_from(gap).ok().and_then(|g| record.checked_sub(g));
                (entries, size, offset, before, Some(record_offset - record as u64))
            }
            None => return AfterTail::Unsupported("a damaged ZIP64 end record"),
        }
    } else if entries == u16::MAX || size == u32::MAX || offset == u32::MAX {
        return AfterTail::Unsupported("ZIP64");
    } else if disk != 0 || directory_disk != 0 || here != entries {
        return AfterTail::Unsupported("several disks");
    } else {
        (u64::from(entries), u64::from(size), u64::from(offset), Some(end), None)
    };
    if entries == 0 || size == 0 {
        return AfterTail::Unsupported("no members");
    }
    if entries > MAX_DIRECTORY_ENTRIES as u64 || size > MAX_DIRECTORY_BYTES {
        return AfterTail::Unsupported("too large a directory");
    }
    // The directory is just before its end record (a ZIP64 archive's ZIP64 one), unless something
    // comes between (a signature). For ZIP64, if the locator places the directory inside `tail`,
    // those exact bytes must hold it.
    if let Some(tail_start) = zip64_tail_start
        && offset >= tail_start
    {
        let start = usize::try_from(offset - tail_start).ok();
        let cd_end = before;
        let Some(bytes) = start.zip(cd_end).filter(|&(s, _)| u32_at(tail, s) == Some(CENTRAL)).and_then(|(s, e)| tail.get(s..e)) else {
            return AfterTail::Unsupported("a damaged ZIP64 end record");
        };
        return match Directory::parse(bytes.to_vec(), offset, entries) {
            Ok(directory) => AfterTail::Directory(directory),
            Err(why) => AfterTail::Unsupported(why),
        };
    }
    if zip64_tail_start.is_none()
        && let Some(before) = before
        && let Some(start) =
            usize::try_from(size).ok().and_then(|size| before.checked_sub(size)).filter(|&s| u32_at(tail, s) == Some(CENTRAL))
        && let Some(bytes) = tail.get(start..before)
    {
        return match Directory::parse(bytes.to_vec(), offset, entries) {
            Ok(directory) => AfterTail::Directory(directory),
            Err(why) => AfterTail::Unsupported(why),
        };
    }
    match offset.checked_add(size - 1) {
        Some(last) => AfterTail::Fetch { first: offset, last, entries },
        None => AfterTail::Unsupported("a damaged ZIP64 end record"),
    }
}

/// A member as the central directory records it.
#[derive(Debug, Clone)]
struct Entry {
    name: String,
    /// Its record in the directory's bytes.
    record: std::ops::Range<usize>,
    /// Where its local header starts in the archive.
    local: u64,
    compressed: u64,
    expanded: u64,
    /// Whether its ZIP64 extra field gives its sizes or place.
    wide: bool,
}

/// A zip's central directory.
#[derive(Debug)]
pub struct Directory {
    bytes: Vec<u8>,
    /// Where it starts in the archive, as its end record says.
    at: u64,
    entries: Vec<Entry>,
}

/// A member's record to fetch, the octets `first..=last` of the archive: its local header, name,
/// extra field and data (and what follows, up to the next record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    entry: usize,
    pub first: u64,
    pub last: u64,
}

impl Part {
    /// How many octets it is.
    pub fn len(&self) -> u64 {
        self.last - self.first + 1
    }

    /// Never: a part holds at least a local header.
    pub fn is_empty(&self) -> bool {
        false
    }
}

impl Directory {
    /// The directory of `entries` members in `bytes`, which start at the archive's octet `at`. A
    /// member's sizes or place too large for their fields come from its ZIP64 extra field.
    pub fn parse(bytes: Vec<u8>, at: u64, entries: u64) -> Result<Directory, &'static str> {
        if bytes.len() as u64 > MAX_DIRECTORY_BYTES || entries > MAX_DIRECTORY_ENTRIES as u64 {
            return Err("too large a directory");
        }
        let damaged = "a damaged directory";
        // A record takes 46 octets at least: more than fit are a damaged count.
        let entries = usize::try_from(entries).ok().filter(|&n| n <= bytes.len() / 46).ok_or(damaged)?;
        let mut found = Vec::with_capacity(entries);
        let mut p = 0usize;
        for _ in 0..entries {
            if u32_at(&bytes, p) != Some(CENTRAL) {
                return Err(damaged);
            }
            let field16 = |at: usize| u16_at(&bytes, p + at).map(usize::from).ok_or(damaged);
            let field32 = |at: usize| u32_at(&bytes, p + at).map(u64::from).ok_or(damaged);
            let (mut expanded, mut compressed, mut local) = (field32(24)?, field32(20)?, field32(42)?);
            let (name_len, extra_len, comment_len) = (field16(28)?, field16(30)?, field16(32)?);
            let disk_start = u16_at(&bytes, p + 34).ok_or(damaged)?;
            if disk_start != 0 && disk_start != u16::MAX {
                return Err("several disks");
            }
            let end = p
                .checked_add(46)
                .and_then(|v| v.checked_add(name_len))
                .and_then(|v| v.checked_add(extra_len))
                .and_then(|v| v.checked_add(comment_len))
                .ok_or(damaged)?;
            let name = bytes.get(p + 46..p + 46 + name_len).filter(|_| end <= bytes.len()).ok_or(damaged)?;
            let full = u64::from(u32::MAX);
            let wide = [expanded, compressed, local].contains(&full) || disk_start == u16::MAX;
            if wide {
                let field = "a damaged ZIP64 extra field";
                let extra = bytes.get(p + 46 + name_len..p + 46 + name_len + extra_len).ok_or(damaged)?;
                let mut values = zip64_block(extra).ok_or(field)?;
                // In the format's order, each there only when its own field is full.
                for value in [&mut expanded, &mut compressed, &mut local] {
                    if *value == full {
                        *value = u64_at(values, 0).ok_or(field)?;
                        values = values.get(8..).unwrap_or_default();
                    }
                }
                if disk_start == u16::MAX && u32_at(values, 0).ok_or(field)? != 0 {
                    return Err("several disks");
                }
            }
            // As the zip reader names a member.
            let name = String::from_utf8_lossy(name).into_owned();
            found.push(Entry { name, record: p..end, local, compressed, expanded, wide });
            p = end;
        }
        Ok(Directory { bytes, at, entries: found })
    }

    /// How many members (not folders, not macOS resource forks) the archive holds.
    pub fn members(&self) -> usize {
        self.entries.iter().filter(|e| !e.name.ends_with('/') && !crate::io::is_resource_fork(&e.name)).count()
    }

    /// The records `want` (Add Data's `"layer"`) needs, in the directory's order, or `None` when
    /// only the whole archive tells ([`choose`]) or its records don't lie where the directory says.
    pub fn pick(&self, want: &str) -> Option<Vec<Part>> {
        let chosen = choose(self.entries.iter().map(|e| e.name.as_str()), want).filter(|c| c.len() <= MAX_PARTS)?;
        // A record runs to the next one, or to the directory.
        let mut starts: Vec<u64> = self.entries.iter().map(|e| e.local).chain([self.at]).collect();
        starts.sort_unstable();
        chosen
            .into_iter()
            .map(|entry| {
                let e = self.entries.get(entry)?;
                let next = *starts.iter().find(|&&s| s > e.local)?;
                let end = next.min(e.local.saturating_add(e.compressed).saturating_add(RECORD_EXTRA));
                let need = e.compressed.checked_add(30)?;
                (end - e.local >= need).then(|| Part { entry, first: e.local, last: end - 1 })
            })
            .collect()
    }

    /// Where the GeoTIFF `want` (Add Data's `"layer"`) lies in the archive, for a window of it read
    /// by range (#5084): one member named so, stored as it is (not compressed, not encrypted),
    /// with no world file, `.aux.xml`, overviews or mask beside it, which its whole read would take
    /// and a window doesn't. Otherwise why a window of it can't be read so.
    pub fn stored_geotiff(&self, want: &str) -> Result<Stored, String> {
        let want = want.trim();
        let leaf = |n: &str| n.rsplit('/').next().unwrap_or(n).to_ascii_lowercase();
        let named = leaf(want);
        let chosen = choose(self.entries.iter().map(|e| e.name.as_str()), want)
            .ok_or_else(|| format!("the archive holds no GeoTIFF named {want}"))?;
        let (tiffs, beside): (Vec<usize>, Vec<usize>) =
            chosen.into_iter().partition(|&i| self.entries.get(i).is_some_and(|e| leaf(&e.name) == named));
        let [entry] = tiffs[..] else {
            return Err(format!("{} members are named {want}: give \"layer\" with the folder of the one to read", tiffs.len()));
        };
        let e = self.entries.get(entry).ok_or_else(|| "a damaged directory".to_string())?;
        // What its whole read takes beside it, in its own folder: a world file (from
        // `raster::world::names`), a PAM sidecar (from `raster::pam::sidecar_paths`), or `.aux`,
        // overviews or a mask. Other files named after it change nothing a window reads.
        let folder = |n: &str| n.rsplit_once('/').map(|(f, _)| f.to_ascii_lowercase());
        let leaf_of = leaf(&e.name);
        let leaf_path = std::path::Path::new(&leaf_of);
        let mut taken: Vec<String> = crate::raster::world::names(leaf_path)
            .into_iter()
            .chain(crate::raster::pam::sidecar_paths(leaf_path))
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
            .collect();
        let (stem, _) = leaf_of.rsplit_once('.').unwrap_or((leaf_of.as_str(), ""));
        for kept in ["aux", "ovr", "msk"] {
            taken.extend([format!("{leaf_of}.{kept}"), format!("{stem}.{kept}")]);
        }
        let beside: Vec<usize> = beside
            .into_iter()
            .filter(|&i| self.entries.get(i).is_some_and(|b| folder(&b.name) == folder(&e.name) && taken.contains(&leaf(&b.name))))
            .collect();
        if !beside.is_empty() {
            let names: Vec<&str> = beside.iter().filter_map(|&i| self.entries.get(i).map(|b| b.name.as_str())).collect();
            return Err(format!(
                "{}: a window reads the GeoTIFF alone, and the archive holds {} beside it: leave out \"bbox\" to read the whole member with them",
                e.name,
                names.join(", ")
            ));
        }
        let record = self.bytes.get(e.record.clone()).ok_or_else(|| "a damaged directory".to_string())?;
        let (flags, method) = (u16_at(record, 8).unwrap_or(u16::MAX), u16_at(record, 10).unwrap_or(u16::MAX));
        if flags & 1 != 0 {
            return Err(format!("{} is encrypted in the archive: a window of it can't be read", e.name));
        }
        if method != 0 {
            let how = if method == 8 { "deflated" } else { "compressed" };
            return Err(format!(
                "{} is {how} in the archive, so a window of it can't be read by range: leave out \"bbox\" to read the whole member, or give a zip that stores it uncompressed",
                e.name
            ));
        }
        let name_len = u16_at(record, 28).map(usize::from).ok_or_else(|| "a damaged directory".to_string())?;
        let raw_name = record.get(46..46 + name_len).ok_or_else(|| "a damaged directory".to_string())?.to_vec();
        let fits = e
            .local
            .checked_add(Stored::HEADER)
            .and_then(|v| v.checked_add(raw_name.len() as u64))
            .and_then(|v| v.checked_add(e.expanded))
            .is_some_and(|end| end <= self.at);
        if e.compressed != e.expanded || !fits {
            return Err("a damaged directory".into());
        }
        Ok(Stored { name: e.name.clone(), local: e.local, size: e.expanded, directory: self.at, raw_name })
    }
}

/// A GeoTIFF member stored as it is ([`Directory::stored_geotiff`]): its octets are a run of the
/// archive's, which a window reads by range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// Its name in the archive.
    pub name: String,
    /// Where its local header starts.
    pub local: u64,
    /// How many octets it is.
    pub size: u64,
    /// Where the directory starts, which its octets end before.
    directory: u64,
    /// The member's raw name bytes from the central directory, verified against the local header.
    raw_name: Vec<u8>,
}

impl Stored {
    /// The fixed octets of a local header before its name.
    pub const HEADER: u64 = 30;

    /// The inclusive byte range `first..=last` of its local header, including its name, to fetch
    /// and pass to [`Stored::data_start`].
    pub fn header_range(&self) -> Option<(u64, u64)> {
        let len = Self::HEADER.checked_add(self.raw_name.len() as u64)?;
        let end = self.local.checked_add(len)?;
        (end <= self.directory).then_some((self.local, end - 1))
    }

    /// Where its octets start in the archive, from its local header's first
    /// `HEADER + name_len` octets ([`Stored::header_range`]): after the header's name and extra
    /// field. A header that isn't this stored member's, or octets that would run into the
    /// directory, are a damaged archive.
    pub fn data_start(&self, header: &[u8]) -> Result<u64, &'static str> {
        let damaged = "a damaged local header";
        let field = |at: usize| u16_at(header, at).map(u64::from).ok_or(damaged);
        if u32_at(header, 0) != Some(LOCAL) || field(6)? & 1 != 0 || field(8)? != 0 {
            return Err(damaged);
        }
        let name_len = field(26)?;
        let name_end = (Self::HEADER as usize).checked_add(self.raw_name.len()).ok_or(damaged)?;
        if name_len != self.raw_name.len() as u64 || header.get(Self::HEADER as usize..name_end) != Some(self.raw_name.as_slice()) {
            return Err(damaged);
        }
        let start = self.local.checked_add(Self::HEADER + name_len + field(28)?).ok_or(damaged)?;
        start.checked_add(self.size).filter(|&end| end <= self.directory).ok_or(damaged)?;
        Ok(start)
    }
}

/// The members a zip's `names` hold that `want` (Add Data's `"layer"`) needs, by their place, or
/// `None` when only the whole archive tells which layers `want` picks.
///
/// A GeoTIFF (`want` ending in `.tif` or `.tiff`, read by `io::read_zip_geotiff`): every member
/// named as it is (in its folder, when `want` gives one) with its sidecars, world files and
/// overviews beside it, which that reader reads or names. Another layer, picked by its name among
/// the layers the archive gives: the members whose names give that layer (its file name without
/// the extension, or that name's last word), with every file of theirs that the reader joins
/// (a Shapefile's `.dbf`, `.prj`, `.cpg`); only a member the zip reader reads as a layer
/// (`io::gives_zip_layer`) names one. Not when a member could give layers of other names (a
/// file of several layers, a city model, a nested zip, vector tiles), nor for `want` naming a
/// folder or a layer split by geometry (`points`, `lines`, `polygons`).
pub fn choose<'a>(names: impl Iterator<Item = &'a str>, want: &str) -> Option<Vec<usize>> {
    let want = want.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    // A macOS resource fork, which the whole archive's reader skips, is kept as a folder: no member.
    let names: Vec<String> = names.map(|n| if crate::io::is_resource_fork(n) { "/".to_string() } else { n.to_ascii_lowercase() }).collect();
    let leaf = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let folder = |n: &str| n.rsplit_once('/').map(|(f, _)| f.to_string());
    let member = |n: &str| !n.ends_with('/');
    if crate::io::is_zip_geotiff_layer(&want) {
        let named = leaf(&want);
        let stem = named.rsplit_once('.').map_or(named.as_str(), |(s, _)| s).to_string();
        let place = folder(&want);
        let chosen: Vec<usize> = names
            .iter()
            .enumerate()
            .filter(|(_, n)| member(n) && (place.is_none() || folder(n) == place))
            .filter(|(_, n)| {
                let l = leaf(n);
                l == stem || l.starts_with(&format!("{stem}."))
            })
            .map(|(i, _)| i)
            .collect();
        // No member is the GeoTIFF: the whole archive's read says which there are.
        return chosen.iter().any(|&i| leaf(&names[i]) == named).then_some(chosen);
    }
    if want.contains('/') || ["points", "lines", "polygons"].contains(&want.as_str()) {
        return None;
    }
    let ext = |n: &str| leaf(n).rsplit_once('.').map(|(_, e)| e.to_string()).unwrap_or_default();
    let sidecar = |n: &str| n.ends_with(".aux.xml") || n.ends_with(".shp.xml");
    // A file of several layers names them itself (a metadata sidecar, by its name, is none), and
    // a geodatabase is a folder of them.
    let several = |n: &str| {
        !sidecar(n)
            && (crate::io::is_multi_layer_name(n)
                || matches!(
                    ext(n).as_str(),
                    "json" | "gml" | "xml" | "zip" | "pbf" | "mvt" | "osm" | "gpkg" | "sqlite" | "mbtiles" | "pmtiles"
                )
                || n.split('/').any(|part| part.ends_with(".gdb")))
    };
    if names.iter().any(|n| member(n) && several(n)) {
        return None;
    }
    // The layer a member gives is named by its file name without the extension. A member the zip
    // reader doesn't read as a layer (a picture, a PDF, a raster) names none: asked for, the whole
    // archive's read says which layers there are, as before.
    let picks = |stem: &str| {
        stem == want
            || stem.rsplit(' ').next() == Some(want.as_str())
            || ["points", "lines", "polygons"].iter().any(|k| want == format!("{stem} {k}"))
    };
    let mut stems: Vec<String> = names
        .iter()
        .filter(|n| member(n) && crate::io::gives_zip_layer(n))
        .filter_map(|n| {
            let (path, _) = n.rsplit_once('.')?;
            picks(&leaf(path)).then(|| path.to_string())
        })
        .collect();
    if stems.is_empty() {
        return None;
    }
    stems.sort();
    stems.dedup();
    // Past MAX_PARTS stems, past MAX_PARTS members: the whole archive.
    if stems.len() > MAX_PARTS {
        return None;
    }
    // The members named `stem` or `stem.<anything>`: each name against the few stems.
    let mut chosen = std::collections::BTreeSet::new();
    for (i, n) in names.iter().enumerate().filter(|(_, n)| member(n)) {
        if stems.iter().any(|stem| n.strip_prefix(stem.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))) {
            chosen.insert(i);
            if chosen.len() > MAX_PARTS {
                return None;
            }
        }
    }
    (!chosen.is_empty()).then(|| chosen.into_iter().collect())
}

/// The most a member is inflated to: the whole archive's reader's limit for one member.
const MOST_EXPANDED: u64 =
    (if crate::zip::MAX_ENTRY < crate::zip::MAX_TOTAL { crate::zip::MAX_ENTRY } else { crate::zip::MAX_TOTAL }) as u64;

/// Whether a member's stored data `body` (stored, method 0, or Deflate, 8) expands to `expanded`
/// octets whose CRC-32 is `crc`: inflated a piece at a time, never held, and no further than
/// `expanded` and one more octet. A member said to expand past `most` isn't inflated and isn't;
/// nor is another method, or data that doesn't inflate. Inflating one member can't be
/// interrupted.
fn holds(method: u16, body: &[u8], crc: u32, expanded: u64, most: u64) -> bool {
    if expanded > most {
        return false;
    }
    match method {
        0 => body.len() as u64 == expanded && crate::zip::crc32(body) == crc,
        8 => {
            use std::io::Read;
            let mut inflate = flate2::read::DeflateDecoder::new(body);
            let mut piece = vec![0u8; 64 << 10];
            let (mut c, mut n) = (u32::MAX, 0u64);
            loop {
                match inflate.read(&mut piece) {
                    Ok(0) => return n == expanded && !c == crc,
                    Ok(k) => {
                        let Some(got) = piece.get(..k) else { return false };
                        c = crate::zip::crc32_update(c, got);
                        n += k as u64;
                        if n > expanded {
                            return false;
                        }
                    }
                    Err(_) => return false,
                }
            }
        }
        _ => false,
    }
}

/// `central`, the directory record of `e`, whose ZIP64 extra field gives its sizes or place, as a
/// plain zip's: its sizes in their own fields and the ZIP64 block taken out of its extra field
/// (its place is written by [`Assembly::add`]). `None` when its sizes don't fit those fields.
fn plain(central: &[u8], e: &Entry) -> Option<Vec<u8>> {
    let name_end = 46 + usize::from(u16_at(central, 28)?);
    let extra_end = name_end + usize::from(u16_at(central, 30)?);
    let kept: Vec<u8> =
        blocks(central.get(name_end..extra_end)?)?.into_iter().filter(|(id, _)| *id != 1).flat_map(|(_, b)| b.iter().copied()).collect();
    let field = |n: u64| u32::try_from(n).ok().filter(|&n| n != u32::MAX).map(u32::to_le_bytes);
    let mut out = central.get(..name_end)?.to_vec();
    out.extend_from_slice(&kept);
    out.extend_from_slice(central.get(extra_end..)?);
    out.get_mut(20..24)?.copy_from_slice(&field(e.compressed)?);
    out.get_mut(24..28)?.copy_from_slice(&field(e.expanded)?);
    out.get_mut(30..32)?.copy_from_slice(&u16::try_from(kept.len()).ok()?.to_le_bytes());
    // Its first disk, which a full field leaves to the ZIP64 block, is the only one.
    out.get_mut(34..36)?.copy_from_slice(&[0, 0]);
    Some(out)
}

/// The records fetched, put together as a zip of their own: each as it came, its directory record
/// as the archive's but for where it now starts and, for a member whose ZIP64 extra field gives
/// its sizes or place, those in their own fields ([`plain`]): a plain zip, which the zip readers
/// read.
#[derive(Debug)]
pub struct Assembly {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
    /// What the members checked expand to, together, and the most they may: the whole archive's
    /// reader's limit for all its members.
    inflated: u64,
    budget: u64,
}

impl Assembly {
    /// Room for `parts` of `directory` and their directory records, held once, as the zip will.
    pub fn new(directory: &Directory, parts: &[Part]) -> Assembly {
        let central: usize = parts.iter().filter_map(|p| directory.entries.get(p.entry)).map(|e| e.record.len()).sum();
        let records = parts.iter().map(|p| usize::try_from(p.len()).unwrap_or(usize::MAX)).fold(0usize, usize::saturating_add);
        Assembly {
            out: Vec::with_capacity(records.saturating_add(central).saturating_add(22)),
            central: Vec::with_capacity(central),
            count: 0,
            inflated: 0,
            budget: crate::zip::MAX_TOTAL as u64,
        }
    }

    /// Adds `record`, the octets fetched for `part` of `directory`, once it is the record the
    /// directory says (its local header, its name, its data's size and CRC-32, a member that
    /// expands within the whole reader's limits, for one and for all together). Inflating one
    /// member can't be interrupted.
    pub fn add(&mut self, directory: &Directory, part: &Part, record: Vec<u8>) -> Result<(), &'static str> {
        let wrong = "a member's record isn't where the directory says";
        let e = directory.entries.get(part.entry).ok_or(wrong)?;
        if record.len() as u64 != part.len() || u32_at(&record, 0) != Some(LOCAL) {
            return Err(wrong);
        }
        let central = directory.bytes.get(e.record.clone()).ok_or(wrong)?;
        let name_len = u16_at(central, 28).map(usize::from).ok_or(wrong)?;
        let (local_name, local_extra) = (u16_at(&record, 26).ok_or(wrong)?, u16_at(&record, 28).ok_or(wrong)?);
        if usize::from(local_name) != name_len || record.get(30..30 + name_len) != central.get(46..46 + name_len) {
            return Err(wrong);
        }
        let header = 30u64 + u64::from(local_name) + u64::from(local_extra);
        if header.checked_add(e.compressed).is_none_or(|need| need > record.len() as u64) {
            return Err(wrong);
        }
        // Its data is what the directory says, or the archive changed between the answers.
        let start = 30 + usize::from(local_name) + usize::from(local_extra);
        let body = usize::try_from(e.compressed).ok().and_then(|n| record.get(start..start.checked_add(n)?)).ok_or(wrong)?;
        let crc = u32_at(central, 16).ok_or(wrong)?;
        let (method, flags) = (u16_at(central, 10).ok_or(wrong)?, u16_at(central, 8).ok_or(wrong)?);
        let inflated = self.inflated.saturating_add(e.expanded);
        if inflated > self.budget || flags & 1 != 0 || !holds(method, body, crc, e.expanded, MOST_EXPANDED) {
            return Err("a member's data isn't what the directory says");
        }
        self.inflated = inflated;
        let at = u32::try_from(self.out.len()).map_err(|_| "too large for a zip")?;
        let mut central = if e.wide { plain(central, e).ok_or("too large for a zip")? } else { central.to_vec() };
        central.get_mut(42..46).ok_or(wrong)?.copy_from_slice(&at.to_le_bytes());
        self.out.extend_from_slice(&record);
        self.central.extend_from_slice(&central);
        self.count = self.count.checked_add(1).ok_or("too many members")?;
        Ok(())
    }

    /// The zip.
    pub fn finish(mut self) -> Result<Vec<u8>, &'static str> {
        let at = u32::try_from(self.out.len()).map_err(|_| "too large for a zip")?;
        let size = u32::try_from(self.central.len()).map_err(|_| "too large for a zip")?;
        self.out.append(&mut self.central);
        self.out.extend_from_slice(&END.to_le_bytes());
        self.out.extend_from_slice(&[0, 0, 0, 0]);
        self.out.extend_from_slice(&self.count.to_le_bytes());
        self.out.extend_from_slice(&self.count.to_le_bytes());
        self.out.extend_from_slice(&size.to_le_bytes());
        self.out.extend_from_slice(&at.to_le_bytes());
        self.out.extend_from_slice(&0u16.to_le_bytes());
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(names: &[&str], want: &str) -> Option<Vec<usize>> {
        choose(names.iter().copied(), want)
    }

    #[test]
    fn a_geotiff_takes_what_lies_beside_it() {
        let names = ["d/m.tif", "d/m.tif.aux.xml", "d/m.tfw", "d/other.tif", "e/m.tif", "__MACOSX/d/._m.tif", "d/"];
        assert_eq!(chosen(&names, "d/m.tif"), Some(vec![0, 1, 2]));
        assert_eq!(chosen(&names, "M.TIF"), Some(vec![0, 1, 2, 4]));
        // Not there: the whole archive says which GeoTIFFs it holds.
        assert_eq!(chosen(&names, "x.tif"), None);
        assert_eq!(chosen(&names, "f/m.tif"), None);
    }

    #[test]
    fn a_table_takes_its_own_files_and_nothing_that_could_name_it() {
        let names = ["INEP/DADOS.csv", "INEP/dicionario.xlsx", "INEP/leia.pdf", "roads.shp", "roads.dbf", "roads.shp.xml", "roads2.dbf"];
        assert_eq!(chosen(&names, "dados"), Some(vec![0]));
        assert_eq!(chosen(&names, "roads"), Some(vec![3, 4, 5]));
        assert_eq!(chosen(&names, "roads points"), Some(vec![3, 4, 5]));
        assert_eq!(chosen(&names, "nothing"), None);
        assert_eq!(chosen(&names, "points"), None);
        assert_eq!(chosen(&names, "INEP/DADOS"), None);
        // A file of several layers could give a layer of any name.
        assert_eq!(chosen(&["a.csv", "b.gpkg"], "a"), None);
        assert_eq!(chosen(&["a.csv", "model.json"], "a"), None);
        assert_eq!(chosen(&["a.csv", "b.gdb/a00000001.gdbtable"], "a"), None);
        // A name's last word picks it.
        assert_eq!(chosen(&["Escolas 2023.csv", "x.csv"], "2023"), Some(vec![0]));
        // A member that isn't read as a layer names none: the whole archive says which there are.
        assert_eq!(chosen(&["dados.csv", "mapa.tif"], "mapa"), None);
        // Thousands of members a layer's name gives: the whole archive, found without visiting
        // every name for each.
        let many: Vec<String> = (0..20_000).map(|i| format!("d{i:05}/x.csv")).collect();
        assert_eq!(choose(many.iter().map(String::as_str), "x"), None);
        // Names of thousands of dots each: looked at against the stems found, and nothing else.
        let mut dotted: Vec<String> = (0..300).map(|i| format!("{}{i}.aux.xml", "a.".repeat(8_192))).collect();
        dotted.extend(["x.csv".to_string(), "x.prj".into()]);
        assert_eq!(choose(dotted.iter().map(String::as_str), "x"), Some(vec![300, 301]));
        let few: Vec<String> = (0..3).map(|i| format!("d{i}/x.csv")).chain(["d0/x.prj".to_string(), "d0/x.csv.cst".into()]).collect();
        assert_eq!(choose(few.iter().map(String::as_str), "x"), Some(vec![0, 1, 2, 3, 4]));
    }

    /// A member as [`build`] writes it.
    struct Member {
        name: String,
        data: Vec<u8>,
        /// Sizes and checksum after the data (bit 3), zero in the local header.
        descriptor: bool,
        local_extra: u16,
        comment: u16,
        /// Sizes and place in ZIP64 extra fields (and a descriptor's sizes of 8 octets), their own
        /// fields full; the archive then ends with ZIP64 end records.
        wide: bool,
    }

    fn member(name: &str, data: Vec<u8>) -> Member {
        Member { name: name.to_string(), data, descriptor: false, local_extra: 0, comment: 0, wide: false }
    }

    /// A zip of stored `members`.
    fn build(members: &[Member]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
        let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
        let le64 = |v: &mut Vec<u8>, n: u64| v.extend_from_slice(&n.to_le_bytes());
        for m in members {
            let (crc, len, at) = (crate::zip::crc32(&m.data), m.data.len() as u32, out.len() as u32);
            let flags = if m.descriptor { 8 } else { 0 };
            let version = if m.wide { 45 } else { 20 };
            le32(&mut out, LOCAL);
            le16(&mut out, version);
            le16(&mut out, flags);
            le16(&mut out, 0);
            le32(&mut out, 0);
            let sizes = if m.wide { [u32::MAX, u32::MAX] } else { [len, len] };
            for v in if m.descriptor && !m.wide { [0, 0, 0] } else { [if m.descriptor { 0 } else { crc }, sizes[0], sizes[1]] } {
                le32(&mut out, v);
            }
            le16(&mut out, m.name.len() as u16);
            le16(&mut out, m.local_extra + if m.wide { 20 } else { 0 });
            out.extend_from_slice(m.name.as_bytes());
            if m.wide {
                // A local ZIP64 block gives both sizes; zero when a descriptor follows.
                le16(&mut out, 1);
                le16(&mut out, 16);
                let n = if m.descriptor { 0 } else { u64::from(len) };
                le64(&mut out, n);
                le64(&mut out, n);
            }
            out.extend(std::iter::repeat_n(0u8, usize::from(m.local_extra)));
            out.extend_from_slice(&m.data);
            if m.descriptor {
                le32(&mut out, 0x0807_4B50);
                le32(&mut out, crc);
                if m.wide {
                    le64(&mut out, u64::from(len));
                    le64(&mut out, u64::from(len));
                } else {
                    le32(&mut out, len);
                    le32(&mut out, len);
                }
            }
            le32(&mut central, CENTRAL);
            le16(&mut central, version);
            le16(&mut central, version);
            le16(&mut central, flags);
            le16(&mut central, 0);
            le32(&mut central, 0);
            for v in if m.wide { [crc, u32::MAX, u32::MAX] } else { [crc, len, len] } {
                le32(&mut central, v);
            }
            le16(&mut central, m.name.len() as u16);
            // Another block beside the ZIP64 one, kept as it is.
            le16(&mut central, if m.wide { 4 + 24 + 8 } else { 0 });
            le16(&mut central, m.comment);
            central.extend_from_slice(&[0; 8]);
            le32(&mut central, if m.wide { u32::MAX } else { at });
            central.extend_from_slice(m.name.as_bytes());
            if m.wide {
                le16(&mut central, 1);
                le16(&mut central, 24);
                le64(&mut central, u64::from(len));
                le64(&mut central, u64::from(len));
                le64(&mut central, u64::from(at));
                le16(&mut central, 0x7875);
                le16(&mut central, 4);
                le32(&mut central, 0x0403_0201);
            }
            central.extend(std::iter::repeat_n(b'c', usize::from(m.comment)));
        }
        let (at, size, n) = (out.len() as u32, central.len() as u32, members.len() as u16);
        out.extend_from_slice(&central);
        let wide = members.iter().any(|m| m.wide);
        if wide {
            let record = out.len() as u64;
            le32(&mut out, END64);
            le64(&mut out, 44);
            le16(&mut out, 45);
            le16(&mut out, 45);
            le32(&mut out, 0);
            le32(&mut out, 0);
            le64(&mut out, u64::from(n));
            le64(&mut out, u64::from(n));
            le64(&mut out, u64::from(size));
            le64(&mut out, u64::from(at));
            le32(&mut out, LOCATOR64);
            le32(&mut out, 0);
            le64(&mut out, record);
            le32(&mut out, 1);
        }
        le32(&mut out, END);
        le32(&mut out, 0);
        le16(&mut out, if wide { u16::MAX } else { n });
        le16(&mut out, if wide { u16::MAX } else { n });
        le32(&mut out, if wide { u32::MAX } else { size });
        le32(&mut out, if wide { u32::MAX } else { at });
        le16(&mut out, 0);
        out
    }

    /// What `want` reads of `archive` by range, as the parts asked for would come, read back.
    fn directory_of(archive: &[u8]) -> Directory {
        match after_tail(&archive[archive.len() - TAIL as usize..], TAIL) {
            AfterTail::Directory(d) => d,
            AfterTail::Fetch { first, last, entries } => {
                Directory::parse(archive[first as usize..=last as usize].to_vec(), first, entries).unwrap()
            }
            other => panic!("{other:?}"),
        }
    }

    fn by_range(archive: &[u8], want: &str) -> Option<Vec<(String, Vec<u8>)>> {
        let directory = directory_of(archive);
        let parts = directory.pick(want)?;
        let mut built = Assembly::new(&directory, &parts);
        for p in &parts {
            built.add(&directory, p, archive[p.first as usize..=p.last as usize].to_vec()).unwrap();
        }
        Some(crate::zip::read(&built.finish().unwrap()).unwrap())
    }

    fn filler() -> Member {
        member("filler.bin", vec![7; 70_000])
    }

    /// Members are checked only within the most inflated for all together: past it, the next one
    /// isn't inflated, and the whole archive is read.
    #[test]
    fn members_past_the_most_inflated_together_are_not_inflated() {
        let archive = build(&[member("a.csv", b"lon,lat\n1,2\n".repeat(10)), member("a.prj", vec![b'x'; 100]), filler()]);
        let directory = directory_of(&archive);
        let parts = directory.pick("a").unwrap();
        assert_eq!(parts.len(), 2);
        let added = |budget: u64| {
            let mut built = Assembly::new(&directory, &parts);
            built.budget = budget;
            parts.iter().map(|p| built.add(&directory, p, archive[p.first as usize..=p.last as usize].to_vec()).is_ok()).collect::<Vec<_>>()
        };
        // 120 and 100 octets.
        assert_eq!(added(220), [true, true]);
        assert_eq!(added(219), [true, false]);
    }

    /// A member is checked against its directory record only within the most inflated for one:
    /// past it, it isn't inflated, and the whole archive is read.
    #[test]
    fn a_member_past_the_most_inflated_is_not_inflated() {
        use std::io::Write;
        let data = vec![7u8; 100];
        let mut deflate = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        deflate.write_all(&data).unwrap();
        let body = deflate.finish().unwrap();
        let crc = crate::zip::crc32(&data);
        assert!(holds(8, &body, crc, 100, 100));
        assert!(holds(0, &data, crc, 100, 100));
        assert!(!holds(8, &body, crc, 100, 99));
        assert!(!holds(0, &data, crc, 100, 99));
        assert!(!holds(8, &body, crc, MOST_EXPANDED + 1, MOST_EXPANDED));
        assert!(!holds(8, &body, crc.wrapping_add(1), 100, 100));
    }

    /// A record whose sizes follow its data (bit 3) and whose local extra field isn't the
    /// directory's is taken whole, descriptor and all.
    #[test]
    fn a_record_with_a_data_descriptor_and_its_own_extra_field_reads() {
        let csv = b"a,b\n1,2\n".to_vec();
        let t = Member { descriptor: true, local_extra: 8, ..member("t.csv", csv.clone()) };
        let archive = build(&[filler(), t]);
        assert_eq!(by_range(&archive, "t"), Some(vec![("t.csv".to_string(), csv)]));
    }

    /// A directory longer than the last bytes asked for is asked for by its place.
    #[test]
    fn a_directory_past_the_tail_is_fetched_by_its_place() {
        let a = Member { comment: 40_000, ..member("a.csv", b"x\n1\n".to_vec()) };
        let b = Member { comment: 40_000, ..member("b.csv", b"y\n2\n".to_vec()) };
        let archive = build(&[a, b]);
        assert!(matches!(after_tail(&archive[archive.len() - TAIL as usize..], TAIL), AfterTail::Fetch { entries: 2, .. }));
        assert_eq!(by_range(&archive, "b"), Some(vec![("b.csv".to_string(), b"y\n2\n".to_vec())]));
    }

    /// More members than [`MAX_PARTS`] for one layer: the whole archive, not a request each.
    #[test]
    fn more_members_than_the_most_fetched_are_read_whole() {
        let mut members = vec![filler(), member("x.csv", b"v\n1\n".to_vec())];
        members.extend((0..MAX_PARTS).map(|i| member(&format!("x.{i}"), vec![1])));
        let archive = build(&members);
        assert_eq!(by_range(&archive, "x"), None);
        members.truncate(MAX_PARTS);
        assert!(by_range(&build(&members), "x").is_some());
    }

    #[test]
    fn a_short_answer_is_the_whole_archive_and_a_damaged_zip64_end_is_read_whole() {
        assert!(matches!(after_tail(b"PK", TAIL), AfterTail::Whole));
        // As many as were asked for (fewer than TAIL, the most a download may take) aren't the whole archive.
        let mut short = vec![0u8; 100];
        short[78..82].copy_from_slice(&END.to_le_bytes());
        assert!(!matches!(after_tail(&short, 100), AfterTail::Whole));
        let mut tail = vec![0u8; TAIL as usize];
        let n = tail.len();
        tail[n - 22..n - 18].copy_from_slice(&END.to_le_bytes());
        tail[n - 42..n - 38].copy_from_slice(&LOCATOR64.to_le_bytes());
        assert!(matches!(after_tail(&tail, TAIL), AfterTail::Unsupported("a damaged ZIP64 end record")));
        // Full fields and no locator: no ZIP64 end record to read them from.
        tail[n - 42..n - 38].fill(0);
        tail[n - 6..n - 2].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(after_tail(&tail, TAIL), AfterTail::Unsupported("ZIP64")));
    }

    fn wide(name: &str, data: Vec<u8>) -> Member {
        Member { wide: true, ..member(name, data) }
    }

    /// A ZIP64 archive (its end records, its members' ZIP64 fields in the directory and the local
    /// headers, a descriptor of 8-octet sizes) is read by range, as a plain zip the zip reader
    /// reads, though it refuses the archive itself. Before, it was read whole and refused.
    #[test]
    fn a_zip64_archive_is_read_by_range_as_a_plain_zip() {
        let csv = b"lon,lat\n1,2\n".to_vec();
        let streamed = Member { descriptor: true, local_extra: 6, ..wide("s.csv", b"x,y\n3,4\n".to_vec()) };
        let archive =
            build(&[wide("filler.bin", vec![7; 70_000]), wide("a.csv", csv.clone()), wide("a.prj", b"GEOGCS".to_vec()), streamed]);
        assert!(crate::zip::read(&archive).unwrap_err().contains("ZIP64"));
        assert!(matches!(after_tail(&archive[archive.len() - TAIL as usize..], TAIL), AfterTail::Directory(_)));
        let read = by_range(&archive, "a").unwrap();
        assert_eq!(read, [("a.csv".to_string(), csv), ("a.prj".to_string(), b"GEOGCS".to_vec())]);
        assert_eq!(by_range(&archive, "s"), Some(vec![("s.csv".to_string(), b"x,y\n3,4\n".to_vec())]));
        // A plain member beside them keeps its record as it is.
        let mixed = build(&[filler(), wide("a.csv", b"v\n1\n".to_vec()), member("a.cpg", b"UTF-8".to_vec())]);
        assert_eq!(by_range(&mixed, "a").unwrap().len(), 2);
        // A directory past the last bytes is fetched by the place the ZIP64 end record gives.
        let a = Member { comment: 40_000, ..wide("a.csv", b"x\n1\n".to_vec()) };
        let b = Member { comment: 40_000, ..wide("b.csv", b"y\n2\n".to_vec()) };
        let far = build(&[a, b]);
        assert!(matches!(after_tail(&far[far.len() - TAIL as usize..], TAIL), AfterTail::Fetch { entries: 2, .. }));
        assert_eq!(by_range(&far, "b"), Some(vec![("b.csv".to_string(), b"y\n2\n".to_vec())]));
    }

    /// A ZIP64 end record or field that isn't one: only the whole archive tells, and its read
    /// says why it can't, as before.
    #[test]
    fn a_damaged_zip64_archive_is_read_whole() {
        let archive = build(&[filler(), wide("a.csv", b"v\n1\n".to_vec())]);
        let n = archive.len();
        let (locator, record) = (n - 22 - 20, n - 22 - 20 - 56);
        let unsupported = |bytes: &[u8]| matches!(after_tail(&bytes[bytes.len() - TAIL as usize..], TAIL), AfterTail::Unsupported(_));
        assert!(!unsupported(&archive));
        let damaged = |at: usize, bytes: &[u8]| {
            let mut a = archive.clone();
            a[at..at + bytes.len()].copy_from_slice(bytes);
            a
        };
        // Several disks; a record that isn't one; members on this disk not all of them; a
        // directory said to lie past the record; a locator offset that disagrees with the record.
        assert!(unsupported(&damaged(locator + 16, &2u32.to_le_bytes())));
        assert!(unsupported(&damaged(record, &0u32.to_le_bytes())));
        assert!(unsupported(&damaged(record + 24, &1u64.to_le_bytes())));
        assert!(unsupported(&damaged(record + 48, &u64::MAX.to_le_bytes())));
        assert!(unsupported(&damaged(locator + 8, &u64::MAX.to_le_bytes())));
        let shifted = u64_at(&archive, locator + 8).unwrap() + 100;
        assert!(unsupported(&damaged(locator + 8, &shifted.to_le_bytes())));
        // A locator shifted past `record` in `tail` so any claimed signature can't be verified.
        let far_shifted = u64_at(&archive, locator + 8).unwrap() + 65_541;
        assert!(unsupported(&damaged(locator + 8, &far_shifted.to_le_bytes())));
        // A directory past the entry or byte cap is refused before fetching or indexing.
        let mut many = archive.clone();
        let too_many = (MAX_DIRECTORY_ENTRIES as u64) + 1;
        many[record + 24..record + 32].copy_from_slice(&too_many.to_le_bytes());
        many[record + 32..record + 40].copy_from_slice(&too_many.to_le_bytes());
        assert!(matches!(after_tail(&many[many.len() - TAIL as usize..], TAIL), AfterTail::Unsupported("too large a directory")));
        assert_eq!(Directory::parse(Vec::new(), 0, too_many).unwrap_err(), "too large a directory");
        // A full field the ZIP64 block doesn't give: its block cut short.
        let central = u64_at(&archive, record + 48).unwrap() as usize;
        let mut short = archive.clone();
        // The first record (the filler's, not wide) is 46 octets and its name; the second's block
        // size follows its own.
        let second = central + 46 + "filler.bin".len();
        assert_eq!(u32_at(&short, second), Some(CENTRAL));
        let block = second + 46 + "a.csv".len();
        short[block + 2..block + 4].copy_from_slice(&8u16.to_le_bytes());
        assert!(unsupported(&short));
        // A hostile ZIP64 member whose compressed size is u64::MAX: pick must refuse it without
        // overflowing `30 + compressed`.
        let mut huge = archive.clone();
        // In the ZIP64 extra field: header (4 bytes), expanded (8 bytes), compressed (8 bytes).
        huge[block + 12..block + 20].copy_from_slice(&u64::MAX.to_le_bytes());
        let directory = directory_of(&huge);
        assert_eq!(directory.pick("a"), None);
    }

    /// A GeoTIFF stored alone is placed by its local header, past its name and extra field, with a
    /// data descriptor or ZIP64 fields too (#5084); one beside its sidecars, named in two folders,
    /// pointing at a local header with a different name, or with an overflowing ZIP64 offset isn't,
    /// and says why.
    #[test]
    fn a_stored_geotiff_is_placed_where_its_octets_start() {
        let tiff = vec![9u8; 5_000];
        let described = Member { descriptor: true, local_extra: 12, ..member("d/scene.tif", tiff.clone()) };
        for m in [member("d/scene.tif", tiff.clone()), described, wide("d/scene.tif", tiff.clone())] {
            let archive = build(&[filler(), m]);
            let stored = directory_of(&archive).stored_geotiff("d/scene.tif").unwrap();
            let (first, last) = stored.header_range().unwrap();
            let header = &archive[first as usize..=last as usize];
            let at = usize::try_from(stored.data_start(header).unwrap()).unwrap();
            assert_eq!(&archive[at..at + tiff.len()], &tiff[..]);
            assert_eq!(stored.data_start(&header[..20]), Err("a damaged local header"));
            // Header without its name bytes, or with a mismatched local name, is refused.
            assert_eq!(stored.data_start(&header[..Stored::HEADER as usize]), Err("a damaged local header"));
            let mut wrong_name = header.to_vec();
            wrong_name[Stored::HEADER as usize] = b'x';
            assert_eq!(stored.data_start(&wrong_name), Err("a damaged local header"));
            let mut wrong_len = header.to_vec();
            wrong_len[26..28].copy_from_slice(&3u16.to_le_bytes());
            assert_eq!(stored.data_start(&wrong_len), Err("a damaged local header"));
        }
        // A hostile ZIP64 local-header offset near u64::MAX is refused without overflowing.
        let mut overflow = build(&[filler(), wide("d/scene.tif", tiff.clone())]);
        let record = overflow.len() - 22 - 20 - 56;
        let central = u64_at(&overflow, record + 48).unwrap() as usize;
        let second = central + 46 + "filler.bin".len();
        assert_eq!(u32_at(&overflow, second), Some(CENTRAL));
        let block = second + 46 + "d/scene.tif".len();
        // ZIP64 extra field: header (4 bytes), expanded (8 bytes), compressed (8 bytes), local (8 bytes).
        overflow[block + 20..block + 28].copy_from_slice(&(u64::MAX - 5).to_le_bytes());
        assert_eq!(directory_of(&overflow).stored_geotiff("d/scene.tif").unwrap_err(), "a damaged directory");
        for taken in
            ["d/scene.tfw", "d/SCENE.TIFW", "d/scene.wld", "d/scene.tif.aux.xml", "d/scene.aux", "d/scene.tif.ovr", "d/scene.tif.msk"]
        {
            let beside = build(&[filler(), member("d/scene.tif", tiff.clone()), member(taken, b"1".to_vec())]);
            assert_eq!(
                directory_of(&beside).stored_geotiff("d/scene.tif").unwrap_err(),
                format!(
                    "d/scene.tif: a window reads the GeoTIFF alone, and the archive holds {taken} beside it: leave out \"bbox\" to read the whole member with them"
                )
            );
        }
        // Files named after it that its whole read doesn't take, or in another folder, don't count.
        let others = ["scene.txt", "scene.png", "scene.tif.md5", "other/scene.tfw"].map(|n| member(n, b"1".to_vec()));
        let [a, b, c, d] = others;
        let beside = build(&[filler(), member("scene.tif", tiff.clone()), a, b, c, d]);
        assert_eq!(directory_of(&beside).stored_geotiff("scene.tif").map(|s| s.name), Ok("scene.tif".to_string()));
        let twice = build(&[filler(), member("a/scene.tif", tiff.clone()), member("b/scene.tif", tiff)]);
        let directory = directory_of(&twice);
        assert_eq!(
            directory.stored_geotiff("scene.tif").unwrap_err(),
            "2 members are named scene.tif: give \"layer\" with the folder of the one to read"
        );
        assert_eq!(directory.stored_geotiff("b/scene.tif").map(|s| s.name), Ok("b/scene.tif".to_string()));
        assert_eq!(directory.stored_geotiff("other.tif").unwrap_err(), "the archive holds no GeoTIFF named other.tif");
    }
}
