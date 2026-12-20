//! The members of a zip at a web address that Add Data's `"layer"` picks, fetched by HTTP range
//! instead of the whole archive (#5084): its end record from its last bytes, then its central
//! directory, then the records of the members asked for. What comes is put together as a zip of
//! those members alone, which the zip readers read (and inflate) as they read the whole archive.
//! Nothing is fetched here: the caller fetches each part this asks for, and reads the archive
//! whole, as before, wherever this answers that only the whole archive tells.

/// How many of an archive's last bytes are asked for: its end record and the longest comment.
pub const TAIL: u64 = 22 + 65_535;

const END: u32 = 0x0605_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const LOCAL: u32 = 0x0403_4B50;
const LOCATOR64: u32 = 0x0706_4B50;
/// The most a member's record may hold past its compressed data: its local header, a name and an
/// extra field of up to 64 KiB each, and a data descriptor.
const RECORD_EXTRA: u64 = 30 + 2 * 65_535 + 24;
/// The most members fetched by range for one layer, one request each: past it, the archive is
/// downloaded whole, as before.
pub const MAX_PARTS: usize = 64;

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

/// What an archive's last [`TAIL`] bytes say comes next.
#[derive(Debug)]
pub enum AfterTail {
    /// Fewer bytes came than were asked for: they are the whole archive.
    Whole,
    /// Its central directory was among them.
    Directory(Directory),
    /// Its central directory is at the octets `first..=last`: read with [`Directory::parse`].
    Fetch { first: u64, last: u64, entries: u16 },
    /// An archive not read by range (ZIP64, on several disks, without an end record): read whole,
    /// as before, which reads it or says why it can't.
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
    let locator = end.checked_sub(20).is_some_and(|at| u32_at(tail, at) == Some(LOCATOR64));
    if locator || entries == u16::MAX || size == u32::MAX || offset == u32::MAX {
        return AfterTail::Unsupported("ZIP64");
    }
    if disk != 0 || directory_disk != 0 || here != entries {
        return AfterTail::Unsupported("several disks");
    }
    if entries == 0 || size == 0 {
        return AfterTail::Unsupported("no members");
    }
    let size = size as usize;
    // The directory is just before its end record, unless something comes between (a signature).
    if let Some(start) = end.checked_sub(size).filter(|&s| u32_at(tail, s) == Some(CENTRAL))
        && let Some(bytes) = tail.get(start..end)
    {
        return match Directory::parse(bytes.to_vec(), u64::from(offset), entries) {
            Ok(directory) => AfterTail::Directory(directory),
            Err(why) => AfterTail::Unsupported(why),
        };
    }
    AfterTail::Fetch { first: u64::from(offset), last: u64::from(offset) + size as u64 - 1, entries }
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
    /// The directory of `entries` members in `bytes`, which start at the archive's octet `at`.
    pub fn parse(bytes: Vec<u8>, at: u64, entries: u16) -> Result<Directory, &'static str> {
        let mut found = Vec::with_capacity(usize::from(entries));
        let mut p = 0usize;
        for _ in 0..entries {
            let damaged = "a damaged directory";
            if u32_at(&bytes, p) != Some(CENTRAL) {
                return Err(damaged);
            }
            let field16 = |at: usize| u16_at(&bytes, p + at).map(usize::from).ok_or(damaged);
            let field32 = |at: usize| u32_at(&bytes, p + at).ok_or(damaged);
            let (compressed, expanded, local) = (field32(20)?, field32(24)?, field32(42)?);
            if [compressed, expanded, local].contains(&u32::MAX) {
                return Err("ZIP64");
            }
            let (name_len, extra_len, comment_len) = (field16(28)?, field16(30)?, field16(32)?);
            let end = p + 46 + name_len + extra_len + comment_len;
            let name = bytes.get(p + 46..p + 46 + name_len).filter(|_| end <= bytes.len()).ok_or(damaged)?;
            // As the zip reader names a member.
            let name = String::from_utf8_lossy(name).into_owned();
            found.push(Entry { name, record: p..end, local: u64::from(local), compressed: u64::from(compressed) });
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
                (end - e.local >= 30 + e.compressed).then(|| Part { entry, first: e.local, last: end - 1 })
            })
            .collect()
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

/// The records fetched, put together as a zip of their own: each as it came, its directory record
/// as the archive's (but for where it now starts).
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
        if 30 + u64::from(local_name) + u64::from(local_extra) + e.compressed > record.len() as u64 {
            return Err(wrong);
        }
        // Its data is what the directory says, or the archive changed between the answers.
        let start = 30 + usize::from(local_name) + usize::from(local_extra);
        let body = usize::try_from(e.compressed).ok().and_then(|n| record.get(start..start.checked_add(n)?)).ok_or(wrong)?;
        let field = |at: usize| u32_at(central, at).ok_or(wrong);
        let (method, flags) = (u16_at(central, 10).ok_or(wrong)?, u16_at(central, 8).ok_or(wrong)?);
        let expanded = u64::from(field(24)?);
        let inflated = self.inflated.saturating_add(expanded);
        if inflated > self.budget || flags & 1 != 0 || !holds(method, body, field(16)?, expanded, MOST_EXPANDED) {
            return Err("a member's data isn't what the directory says");
        }
        self.inflated = inflated;
        let at = u32::try_from(self.out.len()).map_err(|_| "too large for a zip")?;
        let mut central = central.to_vec();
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
    }

    fn member(name: &str, data: Vec<u8>) -> Member {
        Member { name: name.to_string(), data, descriptor: false, local_extra: 0, comment: 0 }
    }

    /// A zip of stored `members`.
    fn build(members: &[Member]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
        let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
        for m in members {
            let (crc, len, at) = (crate::zip::crc32(&m.data), m.data.len() as u32, out.len() as u32);
            let flags = if m.descriptor { 8 } else { 0 };
            le32(&mut out, LOCAL);
            le16(&mut out, 20);
            le16(&mut out, flags);
            le16(&mut out, 0);
            le32(&mut out, 0);
            for v in if m.descriptor { [0, 0, 0] } else { [crc, len, len] } {
                le32(&mut out, v);
            }
            le16(&mut out, m.name.len() as u16);
            le16(&mut out, m.local_extra);
            out.extend_from_slice(m.name.as_bytes());
            out.extend(std::iter::repeat_n(0u8, usize::from(m.local_extra)));
            out.extend_from_slice(&m.data);
            if m.descriptor {
                for v in [0x0807_4B50, crc, len, len] {
                    le32(&mut out, v);
                }
            }
            le32(&mut central, CENTRAL);
            le16(&mut central, 20);
            le16(&mut central, 20);
            le16(&mut central, flags);
            le16(&mut central, 0);
            le32(&mut central, 0);
            for v in [crc, len, len] {
                le32(&mut central, v);
            }
            le16(&mut central, m.name.len() as u16);
            le16(&mut central, 0);
            le16(&mut central, m.comment);
            central.extend_from_slice(&[0; 8]);
            le32(&mut central, at);
            central.extend_from_slice(m.name.as_bytes());
            central.extend(std::iter::repeat_n(b'c', usize::from(m.comment)));
        }
        let (at, size, n) = (out.len() as u32, central.len() as u32, members.len() as u16);
        out.extend_from_slice(&central);
        le32(&mut out, END);
        le32(&mut out, 0);
        le16(&mut out, n);
        le16(&mut out, n);
        le32(&mut out, size);
        le32(&mut out, at);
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
    fn a_short_answer_is_the_whole_archive_and_zip64_is_read_whole() {
        assert!(matches!(after_tail(b"PK", TAIL), AfterTail::Whole));
        // As many as were asked for (fewer than TAIL, the most a download may take) aren't the whole archive.
        let mut short = vec![0u8; 100];
        short[78..82].copy_from_slice(&END.to_le_bytes());
        assert!(!matches!(after_tail(&short, 100), AfterTail::Whole));
        let mut tail = vec![0u8; TAIL as usize];
        let n = tail.len();
        tail[n - 22..n - 18].copy_from_slice(&END.to_le_bytes());
        tail[n - 42..n - 38].copy_from_slice(&LOCATOR64.to_le_bytes());
        assert!(matches!(after_tail(&tail, TAIL), AfterTail::Unsupported("ZIP64")));
    }
}
