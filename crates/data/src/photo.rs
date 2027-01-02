//! Geotagged photos: the GPS position, direction, time and camera a JPEG's EXIF holds, and a small
//! thumbnail, as point features. EXIF is read here (a TIFF block of IFDs in the JPEG's APP1
//! segment); every offset and count comes from the file, so each is checked against the bytes.

use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, ReadReport, Value};
use base64::Engine;

/// The longest side of a photo's thumbnail, in pixels.
pub const THUMB_SIZE: u32 = 160;
/// Photos in one layer at most (each keeps a thumbnail of a few kilobytes).
pub const MAX_PHOTOS: usize = 2000;
/// The largest photo read.
pub const MAX_BYTES: usize = 64 << 20;
/// Entries read from one IFD at most.
const MAX_ENTRIES: usize = 1000;
/// JPEG segments looked at before the image data, at most.
const MAX_SEGMENTS: usize = 256;
/// The 35 mm frame's diagonal, used to derive the oriented horizontal frame width.
const FRAME_DIAGONAL_35_MM: f64 = 43.27;

/// What a photo's EXIF says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    /// Longitude and latitude (WGS 84), when it holds a GPS position.
    pub position: Option<(f64, f64)>,
    /// Metres above sea level (below, negative).
    pub altitude: Option<f64>,
    /// Which way the camera faced, degrees from north.
    pub direction: Option<f64>,
    /// Whether `direction` uses true or magnetic north.
    pub direction_ref: Option<String>,
    /// The 35 mm equivalent focal length, as `FocalLengthIn35mmFilm` says.
    pub focal_length_35mm: Option<u16>,
    /// When it was taken (`YYYY-MM-DD HH:MM:SS`, the camera's clock), else the GPS time (UTC).
    pub time: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// How the picture is turned (EXIF orientation 1–8).
    pub orientation: u16,
    /// Its EXIF holds a GPS position that can't be read: coordinates that give none (out of range, or malformed), or a GPS
    /// pointer that can't be followed. A 0, 0 fix (a camera with no fix) is not one.
    pub gps_unreadable: bool,
}

/// Whether a file name is a photo RustGIS reads (a JPEG).
pub fn is_photo_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".jpg") || lower.ends_with(".jpeg")
}

/// Whether a JPEG's EXIF holds a GPS position: a photo to map, not a picture to place.
pub fn has_position(bytes: &[u8]) -> bool {
    read_exif(bytes).is_some_and(|x| x.position.is_some())
}

/// Whether `bytes` are a JPEG (by its start, not its name; a world file is not one's to see) that holds no GPS position: a
/// picture to place. Anything else, a GeoTIFF under a `.jpg` name for one, is not said to lack one, so it keeps the route it
/// had, where it is refused by name.
pub fn jpeg_lacks_position(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8]) && !has_position(bytes)
}

/// [`jpeg_lacks_position`] for the file at `path`; the name and a world file beside it are the caller's to check. A file
/// that can't be read, isn't a regular file (a FIFO would block the open) or is one the run isn't admitted to
/// ([`crate::provenance::open`] checks the guard) is not said to lack one either, so it fails as it always has, where
/// the guarded read refuses it. It walks the segments as [`read_exif`] does and stops at the EXIF. Fill bytes are
/// skipped a buffer at a time and other segments are seeked over, but an APP1 segment is read whole (up to 64 KiB), and
/// the walk gives up past [`MAX_BYTES`] in all. The regular-file test and the open are two steps, as in `world::places`.
pub fn file_lacks_position(path: &str) -> bool {
    let path = std::path::Path::new(path);
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    // The guard's check and the run's record of its inputs are `provenance::open`'s: the file that decides the route is one.
    let Ok(file) = crate::provenance::open(path) else { return false };
    match exif_block_of(std::io::BufReader::with_capacity(8 << 10, file)) {
        Ok(Walk::Exif(b)) => !read_exif_block(&b).is_some_and(|x| x.position.is_some()),
        Ok(_) => true,
        // A JPEG cut short has no EXIF to find; not a JPEG, or any other failure, isn't an answer.
        Err(e) => e.kind() == std::io::ErrorKind::UnexpectedEof,
    }
}

/// Whether the GPS position of the JPEG read from `source` can't be read, which a picture opened
/// without coordinates says: its GPS block holds coordinates that give no position, or the walk to
/// the EXIF gave up (too many segments, a run of fill bytes past [`MAX_BYTES`], a malformed
/// segment, a file cut short). A source that isn't a JPEG, or fails with an I/O error other than end of file, is not said to be.
pub(crate) fn position_unreadable<R: std::io::BufRead + std::io::Seek>(source: R) -> bool {
    match exif_block_of(source) {
        // An EXIF block that doesn't parse may hold a position as well as not.
        Ok(Walk::Exif(b)) => read_exif_block(&b).is_none_or(|x| x.gps_unreadable),
        Ok(Walk::NoExif) => false,
        Ok(Walk::GaveUp) => true,
        Err(e) => e.kind() == std::io::ErrorKind::UnexpectedEof,
    }
}

/// How the walk over a JPEG's segments ended.
enum Walk {
    /// The EXIF block (a TIFF header and its IFDs).
    Exif(Vec<u8>),
    /// The picture starts with no EXIF before it.
    NoExif,
    /// The walk stopped before either: past a limit, or at a malformed segment.
    GaveUp,
}

/// Walks a JPEG's segments as they are read, to its EXIF. A file that doesn't start as a JPEG is
/// `InvalidData`; one cut short is `UnexpectedEof`.
fn exif_block_of<R: std::io::BufRead + std::io::Seek>(r: R) -> std::io::Result<Walk> {
    exif_block_within(r, MAX_BYTES)
}

/// [`exif_block_of`] with the budget of bytes given (a photo's size limit, [`MAX_BYTES`], but for the tests): every byte the
/// walk takes, the segment holding the EXIF included, counts against it, as the photo reader takes no file larger.
fn exif_block_within<R: std::io::BufRead + std::io::Seek>(mut r: R, budget: usize) -> std::io::Result<Walk> {
    let mut one = [0u8; 1];
    let mut two = [0u8; 2];
    if r.read_exact(&mut two).is_err() || two != [0xFF, 0xD8] {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    // Every byte consumed so far (the start of the image first): the walk stops where the photo reader's limit would.
    let mut used = 2usize;
    for _ in 0..MAX_SEGMENTS {
        r.read_exact(&mut one)?;
        used = used.saturating_add(1);
        if one[0] != 0xFF {
            return Ok(Walk::GaveUp);
        }
        let marker = loop {
            let buffered = r.fill_buf()?;
            if buffered.is_empty() {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            let run = buffered.iter().take_while(|b| **b == 0xFF).count();
            let more = run == buffered.len();
            r.consume(run);
            used = used.saturating_add(run);
            if used > budget {
                return Ok(Walk::GaveUp);
            }
            if !more {
                r.read_exact(&mut one)?;
                used = used.saturating_add(1);
                break one[0];
            }
        };
        // Start of scan, or end of image: no EXIF before the picture.
        if marker == 0xDA || marker == 0xD9 {
            return Ok(Walk::NoExif);
        }
        // Markers without a length.
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        r.read_exact(&mut two)?;
        let len = u16::from_be_bytes(two);
        // The length counts its own two bytes. Checked before the segment is read, whether it holds the EXIF or not.
        used = used.saturating_add(usize::from(len));
        if len < 2 || used > budget {
            return Ok(Walk::GaveUp);
        }
        if marker == 0xE1 {
            let mut body = vec![0u8; usize::from(len) - 2];
            r.read_exact(&mut body)?;
            if body.starts_with(b"Exif\0\0") {
                return Ok(Walk::Exif(body.split_off(6)));
            }
        } else {
            r.seek(std::io::SeekFrom::Current(i64::from(len) - 2))?;
        }
    }
    Ok(Walk::GaveUp)
}

/// A TIFF block's byte order and bytes.
struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

impl<'a> Tiff<'a> {
    fn new(b: &'a [u8]) -> Option<Tiff<'a>> {
        let le = match b.get(..4)? {
            [b'I', b'I', 42, 0] => true,
            [b'M', b'M', 0, 42] => false,
            _ => return None,
        };
        Some(Tiff { b, le })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let s: [u8; 2] = self.b.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.le { u16::from_le_bytes(s) } else { u16::from_be_bytes(s) })
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let s: [u8; 4] = self.b.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.le { u32::from_le_bytes(s) } else { u32::from_be_bytes(s) })
    }

    /// Whether the IFD at `offset` can be read in full: its count and the entries it counts (up to [`MAX_ENTRIES`])
    /// lie in the block, and so do the values of those with a tag in `tags`, which [`Tiff::entries`] would drop unsaid.
    fn complete(&self, offset: usize, tags: &[u16]) -> bool {
        let Some(n) = self.u16(offset) else { return false };
        let n = usize::from(n);
        // Past the entries `entries` reads ([`MAX_ENTRIES`]), the rest would be dropped unsaid: not read in full.
        if n > MAX_ENTRIES {
            return false;
        }
        let fits = offset.checked_add(2).and_then(|e| e.checked_add(n * 12)).is_some_and(|end| end <= self.b.len());
        fits && (0..n).all(|i| {
            let e = offset + 2 + i * 12;
            let value = || {
                let (ty, count) = (self.u16(e + 2)?, usize::try_from(self.u32(e + 4)?).ok()?);
                let size = type_size(ty)?.checked_mul(count)?;
                let at = if size <= 4 { e + 8 } else { usize::try_from(self.u32(e + 8)?).ok()? };
                self.b.get(at..at.checked_add(size)?).map(|_| ())
            };
            !self.u16(e).is_some_and(|tag| tags.contains(&tag)) || value().is_some()
        })
    }

    /// An IFD's entries at `offset`: (tag, type, count, where the value is).
    fn entries(&self, offset: usize) -> Vec<Entry> {
        let Some(n) = self.u16(offset) else { return Vec::new() };
        (0..usize::from(n).min(MAX_ENTRIES))
            .filter_map(|i| {
                let e = offset.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
                let (tag, ty, count) = (self.u16(e)?, self.u16(e.checked_add(2)?)?, self.u32(e.checked_add(4)?)?);
                let size = type_size(ty)?.checked_mul(usize::try_from(count).ok()?)?;
                // Four bytes or fewer sit in the entry itself; more, at the offset it holds.
                let value = e.checked_add(8)?;
                let at = if size <= 4 { value } else { usize::try_from(self.u32(value)?).ok()? };
                self.b.get(at..at.checked_add(size)?)?;
                Some(Entry { tag, ty, count: usize::try_from(count).ok()?, at })
            })
            .collect()
    }

    fn rational(&self, e: &Entry, i: usize) -> Option<f64> {
        if !matches!(e.ty, 5 | 10) || i >= e.count {
            return None;
        }
        let at = e.at.checked_add(i.checked_mul(8)?)?;
        let (n, d) = (self.u32(at)?, self.u32(at.checked_add(4)?)?);
        let (n, d) = if e.ty == 10 { (f64::from(n as i32), f64::from(d as i32)) } else { (f64::from(n), f64::from(d)) };
        (d != 0.0).then_some(n / d).filter(|v| v.is_finite())
    }

    fn short(&self, e: &Entry) -> Option<u16> {
        match e.ty {
            3 => self.u16(e.at),
            1 | 7 => self.b.get(e.at).map(|&v| u16::from(v)),
            _ => None,
        }
    }

    fn ascii(&self, e: &Entry) -> Option<String> {
        if e.ty != 2 {
            return None;
        }
        let s = self.b.get(e.at..e.at.checked_add(e.count.min(256))?)?;
        let s = s.split(|&c| c == 0).next().unwrap_or(s);
        let t = String::from_utf8_lossy(s).trim().to_string();
        (!t.is_empty()).then_some(t)
    }

    fn pointer(&self, entries: &[Entry], tag: u16) -> Option<usize> {
        let e = entries.iter().find(|e| e.tag == tag && matches!(e.ty, 4 | 13))?;
        usize::try_from(self.u32(e.at)?).ok()
    }
}

#[derive(Clone, Copy)]
struct Entry {
    tag: u16,
    ty: u16,
    count: usize,
    at: usize,
}

/// The entry with `tag`, if there is one.
fn find(es: &[Entry], tag: u16) -> Option<&Entry> {
    es.iter().find(|e| e.tag == tag)
}

fn type_size(ty: u16) -> Option<usize> {
    Some(match ty {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

/// What a JPEG's EXIF says; `None` when it has no EXIF.
pub fn read_exif(bytes: &[u8]) -> Option<Exif> {
    match exif_block_of(std::io::Cursor::new(bytes)) {
        Ok(Walk::Exif(b)) => read_exif_block(&b),
        _ => None,
    }
}

/// What an EXIF block (a TIFF structure, after its `Exif` mark) says.
pub(crate) fn read_exif_block(block: &[u8]) -> Option<Exif> {
    let t = Tiff::new(block)?;
    let ifd0_at = usize::try_from(t.u32(4)?).ok()?;
    let ifd0 = t.entries(ifd0_at);
    let mut x = Exif { orientation: 1, ..Exif::default() };
    x.make = find(&ifd0, 0x010F).and_then(|e| t.ascii(e));
    x.model = find(&ifd0, 0x0110).and_then(|e| t.ascii(e));
    x.orientation = find(&ifd0, 0x0112).and_then(|e| t.short(e)).filter(|o| (1..=8).contains(o)).unwrap_or(1);
    let tidy =
        |s: String| (s.len() >= 19).then(|| format!("{} {}", s.get(..10).unwrap_or("").replace(':', "-"), s.get(11..19).unwrap_or("")));
    if let Some(exif) = t.pointer(&ifd0, 0x8769) {
        let es = t.entries(exif);
        x.time = find(&es, 0x9003).and_then(|e| t.ascii(e)).and_then(tidy);
        x.focal_length_35mm = find(&es, 0xA405).filter(|e| e.ty == 3 && e.count == 1).and_then(|e| t.short(e)).filter(|mm| *mm > 0);
    }
    if x.time.is_none() {
        x.time = find(&ifd0, 0x0132).and_then(|e| t.ascii(e)).and_then(tidy);
    }
    // An IFD0 not readable in full, or a GPS pointer that can't be followed, leaves a position that may be there unread.
    x.gps_unreadable = !t.complete(ifd0_at, &[0x8825]) || (find(&ifd0, 0x8825).is_some() && t.pointer(&ifd0, 0x8825).is_none());
    if let Some(gps) = t.pointer(&ifd0, 0x8825) {
        let es = t.entries(gps);
        x.gps_unreadable |= !t.complete(gps, &[0x0001, 0x0002, 0x0003, 0x0004]);
        let dms = |tag: u16| {
            let e = find(&es, tag)?;
            let (d, m, s) = (t.rational(e, 0)?, t.rational(e, 1).unwrap_or(0.0), t.rational(e, 2).unwrap_or(0.0));
            Some(d + m / 60.0 + s / 3600.0)
        };
        let reference = |tag: u16| find(&es, tag).and_then(|e| t.ascii(e)).unwrap_or_default().to_ascii_uppercase();
        let mut no_fix = false;
        if let (Some(lat), Some(lon)) = (dms(0x0002), dms(0x0004)) {
            let lat = if reference(0x0001).starts_with('S') { -lat } else { lat };
            let lon = if reference(0x0003).starts_with('W') { -lon } else { lon };
            // 0, 0 is what some cameras write before they have a fix.
            no_fix = (lat, lon) == (0.0, 0.0);
            if (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && !no_fix {
                x.position = Some((lon, lat));
            }
        }
        // A camera with no fix may write 0/0 as the degrees of both coordinates: as silent as a 0, 0 fix.
        let blank = |tag: u16| {
            find(&es, tag).is_some_and(|e| {
                matches!(e.ty, 5 | 10) && e.at.checked_add(4).and_then(|b| Some((t.u32(e.at)?, t.u32(b)?))) == Some((0, 0))
            })
        };
        no_fix |= blank(0x0002) && blank(0x0004);
        // Coordinates written that give no position, a 0, 0 no-fix aside: a GPS block with only its version has none to read.
        x.gps_unreadable |= (find(&es, 0x0002).is_some() || find(&es, 0x0004).is_some()) && x.position.is_none() && !no_fix;
        x.altitude = find(&es, 0x0006).and_then(|e| t.rational(e, 0)).map(|a| {
            let below = find(&es, 0x0005).and_then(|e| t.short(e)) == Some(1);
            if below { -a } else { a }
        });
        x.direction_ref =
            find(&es, 0x0010).filter(|e| e.ty == 2 && e.count == 2).and_then(|e| match block.get(e.at..e.at.checked_add(2)?)? {
                b"T\0" => Some("true".to_string()),
                b"M\0" => Some("magnetic".to_string()),
                _ => None,
            });
        x.direction = find(&es, 0x0011).and_then(|e| t.rational(e, 0)).filter(|d| (0.0..=360.0).contains(d));
        if x.time.is_none() {
            let date = find(&es, 0x001D).and_then(|e| t.ascii(e));
            let hms = find(&es, 0x0007).and_then(|e| Some((t.rational(e, 0)?, t.rational(e, 1)?, t.rational(e, 2)?)));
            if let (Some(d), Some((h, m, s))) = (date, hms) {
                x.time = Some(format!("{} {:02}:{:02}:{:02} UTC", d.replace(':', "-"), h as u32, m as u32, s as u32));
            }
        }
    }
    Some(x)
}

/// A JPEG's thumbnail, at most [`THUMB_SIZE`] pixels a side and turned as its EXIF says, as a
/// `data:image/jpeg;base64,…` address (kept with the feature, so a project needs no other file).
pub fn thumbnail(bytes: &[u8], orientation: u16) -> crate::Result<String> {
    thumbnail_with_dimensions(bytes, orientation).map(|(thumbnail, _)| thumbnail)
}

/// A photo's thumbnail and its stored pixel dimensions, before EXIF orientation.
fn thumbnail_with_dimensions(bytes: &[u8], orientation: u16) -> crate::Result<(String, (u32, u32))> {
    let bad = |e: image::ImageError| crate::DataError::Format(format!("the photo: {e}"));
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    // A photo is decoded whole to make its thumbnail: bounded so a hostile file can't take more
    // than a large camera photo needs (a 50 MP JPEG fits), and less on the web, where running out
    // of memory aborts the app.
    let (side, alloc) = if cfg!(target_arch = "wasm32") { (8192, 160 << 20) } else { (16384, 256 << 20) };
    limits.max_image_width = Some(side);
    limits.max_image_height = Some(side);
    limits.max_alloc = Some(alloc);
    reader.limits(limits);
    let (img, dimensions) = {
        let original = reader.decode().map_err(bad)?;
        (original.thumbnail(THUMB_SIZE, THUMB_SIZE), (original.width(), original.height()))
    };
    let img = match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    };
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&img.to_rgb8()).map_err(bad)?;
    Ok((format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out)), dimensions))
}

/// Horizontal field of view from the 35 mm equivalent focal length and oriented frame width.
/// The 35 mm frame's 43.27 mm diagonal is scaled by the photo's oriented width-to-diagonal ratio.
fn horizontal_view_angle(focal_length_35mm: Option<u16>, orientation: u16, dimensions: (u32, u32)) -> Option<f64> {
    let focal_length = f64::from(focal_length_35mm.filter(|mm| *mm > 0)?);
    let (mut width, mut height) = dimensions;
    if matches!(orientation, 5..=8) {
        std::mem::swap(&mut width, &mut height);
    }
    if width == 0 || height == 0 {
        return None;
    }
    let width = f64::from(width);
    let height = f64::from(height);
    let frame_width = FRAME_DIAGONAL_35_MM * width / width.hypot(height);
    let angle = 2.0 * (frame_width / (2.0 * focal_length)).atan().to_degrees();
    (0.0..180.0).contains(&angle).then_some(angle)
}

/// The columns added when another photo joins a layer saved without view metadata.
pub const VIEW_FIELDS: [(&str, FieldType); 2] = [("view_angle", FieldType::Double), ("direction_ref", FieldType::Text)];

/// The fields of a photo layer.
pub fn fields() -> Vec<Field> {
    let mut fields = vec![
        Field::new("name", FieldType::Text),
        Field::new("file", FieldType::Text),
        Field::new("time", FieldType::Text),
        Field::new("altitude", FieldType::Double),
        Field::new("direction", FieldType::Double),
        Field::new("camera", FieldType::Text),
        Field::new("thumbnail", FieldType::Text),
    ];
    fields.extend(VIEW_FIELDS.map(|(name, ty)| Field::new(name, ty)));
    fields
}

/// Only the complete current or pre-view schema can take another photo.
pub fn is_photo_layer(ds: &Dataset) -> bool {
    if ds.geometry_type != GeometryType::Point {
        return false;
    }
    let mut expected = fields();
    if ds.fields.len() < expected.len() {
        expected.truncate(expected.len().saturating_sub(VIEW_FIELDS.len()));
    }
    ds.fields == expected
}

/// A photo as a feature of a photo layer, or why it isn't one (no GPS position, unreadable).
pub fn feature(file: &str, bytes: &[u8], id: u64) -> std::result::Result<Feature, String> {
    if bytes.len() > MAX_BYTES {
        return Err(format!("{file}: larger than {} MB", MAX_BYTES >> 20));
    }
    let x = read_exif(bytes).ok_or_else(|| format!("{file}: no EXIF (not a camera's JPEG)"))?;
    let (lon, lat) = x.position.ok_or_else(|| {
        let why = if x.gps_unreadable { "its GPS position could not be read" } else { "no GPS position" };
        format!("{file}: {why}")
    })?;
    let (thumb, dimensions) = thumbnail_with_dimensions(bytes, x.orientation).map_err(|e| format!("{file}: {e}"))?;
    let view_angle = horizontal_view_angle(x.focal_length_35mm, x.orientation, dimensions);
    let leaf = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let stem = leaf.rsplit_once('.').map(|(s, _)| s).unwrap_or(leaf);
    let camera = match (&x.make, &x.model) {
        // The model often repeats the make ("Canon" "Canon EOS 40D").
        (Some(m), Some(n)) if n.to_ascii_lowercase().starts_with(&m.to_ascii_lowercase()) => Some(n.clone()),
        (Some(m), Some(n)) => Some(format!("{m} {n}")),
        (m, n) => m.clone().or_else(|| n.clone()),
    };
    let text = |s: Option<String>| s.map(Value::Text).unwrap_or(Value::Null);
    let num = |v: Option<f64>| v.map(Value::Float).unwrap_or(Value::Null);
    Ok(Feature::new(
        id,
        Some(Geometry::Point(Coord::new(lon, lat))),
        vec![
            Value::Text(stem.to_string()),
            Value::Text(file.to_string()),
            text(x.time),
            num(x.altitude),
            num(x.direction),
            text(camera),
            Value::Text(thumb),
            num(view_angle),
            text(x.direction_ref),
        ],
    ))
}

/// Builds a photo layer one photo at a time, so only one file's bytes need be held at once.
/// Photos without a GPS position (or unreadable) are left out and named in the report.
pub struct Reader {
    ds: Dataset,
    report: ReadReport,
    left_out: Vec<String>,
    room: usize,
    over: bool,
}

impl Reader {
    /// A reader for a layer named `name` that takes at most `room` photos (and never more than
    /// [`MAX_PHOTOS`]).
    pub fn new(name: &str, room: usize) -> Reader {
        Reader {
            ds: Dataset::new(name, GeometryType::Point, fields()),
            report: ReadReport::default(),
            left_out: Vec::new(),
            room: room.min(MAX_PHOTOS),
            over: false,
        }
    }

    /// Whether the layer is full: further photos would be left out.
    pub fn is_full(&self) -> bool {
        self.ds.features.len() >= self.room
    }

    /// Reads one photo (its file name and contents).
    pub fn add(&mut self, file: &str, bytes: &[u8]) {
        if self.is_full() {
            self.left_over(1);
            return;
        }
        match feature(file, bytes, self.ds.features.len() as u64) {
            Ok(f) => self.ds.features.push_row(f),
            Err(e) => self.leave_out(e),
        }
    }

    /// A photo that could not be read at all (`why` names it).
    pub fn leave_out(&mut self, why: String) {
        self.report.skipped += 1;
        self.left_out.push(why);
    }

    /// `n` photos left out because the layer is full.
    pub fn left_over(&mut self, n: usize) {
        self.report.skipped += n;
        self.over |= n > 0;
    }

    /// The layer and its report.
    pub fn finish(mut self) -> (Dataset, ReadReport) {
        let left_out = &self.left_out;
        if !left_out.is_empty() {
            let shown: Vec<&str> = left_out.iter().take(10).map(String::as_str).collect();
            let more = if left_out.len() > 10 { format!(" (and {} more)", left_out.len() - 10) } else { String::new() };
            let what = if left_out.len() == 1 { "1 photo".to_string() } else { format!("{} photos", left_out.len()) };
            self.report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                format!("{what} left out: {}{more}", shown.join("; ")),
            ));
        }
        if self.over {
            self.report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!("a photo layer holds up to {MAX_PHOTOS} photos; the rest were left out"),
            ));
        }
        (self.ds, self.report)
    }
}

/// Photos as a point layer named `name`: those without a GPS position (or unreadable) are left
/// out and named in the report.
pub fn read(name: &str, photos: &[(String, Vec<u8>)]) -> (Dataset, ReadReport) {
    let mut r = Reader::new(name, MAX_PHOTOS);
    for (file, bytes) in photos {
        r.add(file, bytes);
    }
    r.finish()
}

/// A small JPEG with an EXIF block, for tests: a little-endian or big-endian TIFF with IFD0 (make, model,
/// orientation, pointers), an Exif IFD (time and actual focal length) and a GPS IFD. It has no 35 mm equivalent or direction reference.
#[doc(hidden)]
pub fn example(le: bool, lat: (f64, &str), lon: (f64, &str)) -> Vec<u8> {
    example_with_camera(le, lat, lon, 1, None, None)
}

fn example_with_camera(
    le: bool,
    lat: (f64, &str),
    lon: (f64, &str),
    orientation: u16,
    focal_length_35mm: Option<(u16, u16)>,
    direction_ref: Option<char>,
) -> Vec<u8> {
    let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let mut t: Vec<u8> = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
    t.extend(w32(8));
    // Layout: IFD0 at 8 (6 entries), Exif IFD, GPS IFD, then the data area.
    let ifd0 = 8usize;
    let ifd0_len = 2 + 6 * 12 + 4;
    let exif = ifd0 + ifd0_len;
    let exif_len = 2 + (2 + focal_length_35mm.is_some() as usize) * 12 + 4;
    let gps = exif + exif_len;
    let gps_len = 2 + (7 + direction_ref.is_some() as usize) * 12 + 4;
    let mut data_at = gps + gps_len;
    let mut data: Vec<u8> = Vec::new();
    let mut put = |bytes: &[u8], data: &mut Vec<u8>| {
        let at = data_at;
        data.extend_from_slice(bytes);
        data_at += bytes.len();
        at as u32
    };
    let entry = |tag: u16, ty: u16, count: u32, value: [u8; 4]| {
        let mut e = Vec::new();
        e.extend(w16(tag));
        e.extend(w16(ty));
        e.extend(w32(count));
        e.extend(value);
        e
    };
    let make = put(b"NIKON\0", &mut data);
    let model = put(b"NIKON COOLPIX P6000\0", &mut data);
    let time = put(b"2008:10:22 16:29:49\0", &mut data);
    let rat = |v: &[(u32, u32)]| v.iter().flat_map(|(n, d)| [w32(*n), w32(*d)]).flatten().collect::<Vec<u8>>();
    let focal_length = put(&rat(&[(50, 10)]), &mut data);
    let dms = |deg: f64| {
        let d = deg.trunc();
        let m = ((deg - d) * 60.0).trunc();
        let s = ((deg - d) * 60.0 - m) * 60.0;
        rat(&[(d as u32, 1), (m as u32, 1), ((s * 1000.0).round() as u32, 1000)])
    };
    let la = put(&dms(lat.0), &mut data);
    let lo = put(&dms(lon.0), &mut data);
    let alt = put(&rat(&[(1234, 10)]), &mut data);
    let dir = put(&rat(&[(2705, 10)]), &mut data);
    let ref4 = |s: &str| {
        let mut v = [0u8; 4];
        v[0] = s.as_bytes().first().copied().unwrap_or(b'N');
        v
    };
    let mut ifd: Vec<u8> = Vec::new();
    ifd.extend(w16(6));
    ifd.extend(entry(0x010F, 2, 6, w32(make)));
    ifd.extend(entry(0x0110, 2, 20, w32(model)));
    let mut o = [0u8; 4];
    o[0] = w16(orientation)[0];
    o[1] = w16(orientation)[1];
    ifd.extend(entry(0x0112, 3, 1, o));
    ifd.extend(entry(0x8769, 4, 1, w32(exif as u32)));
    ifd.extend(entry(0x8825, 4, 1, w32(gps as u32)));
    ifd.extend(entry(0x9999, 1, 1, [0; 4]));
    ifd.extend(w32(0));
    ifd.extend(w16(2 + focal_length_35mm.is_some() as u16));
    ifd.extend(entry(0x9003, 2, 20, w32(time)));
    ifd.extend(entry(0x920A, 5, 1, w32(focal_length)));
    if let Some((mm, ty)) = focal_length_35mm {
        let mut value = [0; 4];
        value[..2].copy_from_slice(&w16(mm));
        ifd.extend(entry(0xA405, ty, 1, value));
    }
    ifd.extend(w32(0));
    ifd.extend(w16(7 + direction_ref.is_some() as u16));
    ifd.extend(entry(0x0001, 2, 2, ref4(lat.1)));
    ifd.extend(entry(0x0002, 5, 3, w32(la)));
    ifd.extend(entry(0x0003, 2, 2, ref4(lon.1)));
    ifd.extend(entry(0x0004, 5, 3, w32(lo)));
    ifd.extend(entry(0x0005, 1, 1, [0; 4]));
    ifd.extend(entry(0x0006, 5, 1, w32(alt)));
    if let Some(reference) = direction_ref {
        ifd.extend(entry(0x0010, 2, 2, ref4(&reference.to_string())));
    }
    ifd.extend(entry(0x0011, 5, 1, w32(dir)));
    ifd.extend(w32(0));
    t.extend(ifd);
    t.extend(data);
    // A real (tiny) JPEG with the EXIF segment after its SOI.
    let mut jpeg = Vec::new();
    let encoded =
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&image::RgbImage::from_pixel(64, 48, image::Rgb([200, 120, 40])));
    let _ = encoded;
    let mut seg = vec![0xFF, 0xE1];
    seg.extend(((t.len() + 8) as u16).to_be_bytes());
    seg.extend(b"Exif\0\0");
    seg.extend(t);
    let mut out = jpeg.get(..2).unwrap_or_default().to_vec();
    out.extend(seg);
    out.extend(jpeg.get(2..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gps_time_and_camera_in_both_byte_orders() {
        for le in [true, false] {
            let x = read_exif(&example(le, (43.467_157, "N"), (11.885_126, "E"))).unwrap();
            let (lon, lat) = x.position.unwrap();
            assert!((lat - 43.467_157).abs() < 1e-5 && (lon - 11.885_126).abs() < 1e-5, "{lon} {lat}");
            assert_eq!(x.altitude, Some(123.4));
            assert_eq!(x.direction, Some(270.5));
            assert_eq!(x.time.as_deref(), Some("2008-10-22 16:29:49"));
            assert_eq!((x.make.as_deref(), x.model.as_deref(), x.orientation), (Some("NIKON"), Some("NIKON COOLPIX P6000"), 1));
        }
        // South and west are negative.
        let x = read_exif(&example(true, (33.9, "S"), (151.2, "W"))).unwrap();
        let (lon, lat) = x.position.unwrap();
        assert!(lat < 0.0 && lon < 0.0);
    }

    #[test]
    fn reads_photo_view_angle_and_direction_reference() {
        for le in [true, false] {
            let bytes = example_with_camera(le, (43.4, "N"), (11.8, "E"), 1, Some((26, 3)), Some('T'));
            let photo = feature("camera.jpg", &bytes, 0).unwrap();
            assert!(matches!(photo.attrs.get(4), Some(Value::Float(270.5))), "direction remains as EXIF wrote it");
            assert!(
                matches!(photo.attrs.get(7), Some(Value::Float(angle)) if (*angle - 67.3).abs() < 0.2),
                "landscape 4:3 angle: {:?}",
                photo.attrs.get(7)
            );
            assert_eq!(photo.attrs.get(8), Some(&Value::Text("true".into())));
        }

        // EXIF orientations 2–4 retain the stored width; 5–8 turn the frame and use its former height.
        for (orientation, expected) in [(2, 67.3), (3, 67.3), (4, 67.3), (5, 53.1), (6, 53.1), (7, 53.1), (8, 53.1)] {
            let bytes = example_with_camera(true, (43.4, "N"), (11.8, "E"), orientation, Some((26, 3)), Some('M'));
            let photo = feature("camera.jpg", &bytes, 0).unwrap();
            assert!(
                matches!(photo.attrs.get(7), Some(Value::Float(angle)) if (*angle - expected).abs() < 0.2),
                "orientation {orientation}: {:?}",
                photo.attrs.get(7)
            );
            assert_eq!(photo.attrs.get(8), Some(&Value::Text("magnetic".into())), "orientation {orientation}");
        }
        let invalid_orientation = example_with_camera(true, (43.4, "N"), (11.8, "E"), 9, Some((26, 3)), None);
        let photo = feature("camera.jpg", &invalid_orientation, 0).unwrap();
        assert!(matches!(photo.attrs.get(7), Some(Value::Float(angle)) if (*angle - 67.3).abs() < 0.2));
    }

    #[test]
    fn missing_and_invalid_photo_tags_stay_empty() {
        // The fixture has an actual focal length but no 35 mm equivalent, so the angle isn't guessed.
        let missing = feature("missing.jpg", &example(true, (43.4, "N"), (11.8, "E")), 0).unwrap();
        assert_eq!(missing.attrs.get(7), Some(&Value::Null));
        assert_eq!(missing.attrs.get(8), Some(&Value::Null));

        // A two-byte reference without the terminating NUL is malformed, even with a valid first byte.
        let mut malformed = example_with_camera(true, (43.4, "N"), (11.8, "E"), 1, None, Some('T'));
        let entry = [0x10, 0, 2, 0, 2, 0, 0, 0, b'T', 0];
        let at = malformed.windows(entry.len()).position(|w| w == entry).unwrap();
        malformed[at + 9] = b' ';
        assert_eq!(read_exif(&malformed).unwrap().direction_ref, None);

        for (focal, reference, expected_reference) in
            [(Some((0, 3)), Some('T'), Some("true")), (Some((26, 4)), Some('X'), None), (None, Some('x'), None)]
        {
            let bytes = example_with_camera(true, (43.4, "N"), (11.8, "E"), 9, focal, reference);
            let photo = feature("invalid.jpg", &bytes, 0).unwrap();
            assert_eq!(photo.attrs.get(7), Some(&Value::Null), "focal tag {focal:?}");
            let expected_reference = expected_reference.map(|s| Value::Text(s.into())).unwrap_or(Value::Null);
            assert_eq!(photo.attrs.get(8), Some(&expected_reference), "direction reference {reference:?}");
            assert!(matches!(photo.attrs.get(4), Some(Value::Float(270.5))), "an invalid reference doesn't change direction");
        }
    }

    /// #4857: the budget of fill bytes is the walk's, not each marker's: three runs of 22 bytes before the picture add up
    /// (25 bytes each with their marker and length) past a budget of 60, so the walk gives up where each run alone would have passed.
    #[test]
    fn the_fill_budget_is_the_walks_in_all() {
        let walk = |runs: usize| {
            let mut jpeg = vec![0xFF, 0xD8];
            for _ in 0..runs {
                jpeg.extend(std::iter::repeat_n(0xFF, 22));
                jpeg.extend([0xE2, 0x00, 0x02]);
            }
            jpeg.extend([0xFF, 0xDA]);
            exif_block_within(std::io::Cursor::new(jpeg), 60)
        };
        assert!(matches!(walk(2), Ok(Walk::NoExif)), "two runs fit the budget");
        assert!(matches!(walk(3), Ok(Walk::GaveUp)), "three don't");
    }

    /// The length of the first APP1 segment of a JPEG, its own two bytes included.
    fn app1_len(jpeg: &[u8]) -> usize {
        let at = jpeg.windows(6).position(|w| w == b"Exif\0\0").unwrap();
        usize::from(u16::from_be_bytes([jpeg[at - 2], jpeg[at - 1]]))
    }

    /// #4857: every byte the walk takes counts against the budget, the segment holding the EXIF and the segments passed over
    /// before it: an EXIF that ends past the photo's size limit is not returned, as the photo reader refuses a file that large.
    #[test]
    fn every_byte_up_to_the_exif_counts_against_the_budget() {
        let jpeg = example(true, (43.467_157, "N"), (11.885_126, "E"));
        let len = app1_len(&jpeg);
        let after = |segments: usize| {
            // An APP2 segment of 22 bytes (20 of payload) each, before the EXIF.
            let lead = [&[0xFF, 0xE2, 0x00, 22][..], &[0u8; 20]].concat().repeat(segments);
            [&jpeg[..2], &lead, &jpeg[2..]].concat()
        };
        let walk = |segments: usize, budget: usize| exif_block_within(std::io::Cursor::new(after(segments)), budget);
        // The start of the image, each lead segment (its 0xFF, its marker and its 22), then the EXIF's own 0xFF, marker and length.
        let used = |segments: usize| 2 + 24 * segments + 2 + len;
        assert!(matches!(walk(2, used(2)), Ok(Walk::Exif(_))), "the whole walk is the budget");
        assert!(matches!(walk(2, used(2) - 1), Ok(Walk::GaveUp)), "one byte more than the budget");
        assert!(matches!(walk(3, used(2)), Ok(Walk::GaveUp)), "a third segment");
        assert!(matches!(walk(0, 3 + len), Ok(Walk::GaveUp)), "the EXIF alone, a byte short");
        assert!(matches!(walk(0, 4 + len), Ok(Walk::Exif(_))), "the EXIF alone");
    }

    /// #4857: an IFD that counts more entries than are read (a GPS pointer could sit past them) is said unreadable.
    #[test]
    fn an_ifd_with_more_entries_than_are_read_is_said_unreadable() {
        let jpeg = example(true, (43.467_157, "N"), (11.885_126, "E"));
        let at = jpeg.windows(6).position(|w| w == b"Exif\0\0").unwrap() + 6;
        let end = at - 8 + usize::from(u16::from_be_bytes([jpeg[at - 8], jpeg[at - 7]]));
        let mut block = jpeg[at..end].to_vec();
        assert!(read_exif_block(&block).is_some_and(|x| !x.gps_unreadable));
        let ifd0 = usize::try_from(u32::from_le_bytes([block[4], block[5], block[6], block[7]])).unwrap();
        for (count, said) in [(MAX_ENTRIES, false), (MAX_ENTRIES + 1, true)] {
            block[ifd0..ifd0 + 2].copy_from_slice(&u16::try_from(count).unwrap().to_le_bytes());
            // The block is too short to hold that many entries too, so pad it: only the count is under test.
            let mut padded = block.clone();
            padded.resize(ifd0 + 2 + count * 12 + 16, 0);
            assert_eq!(read_exif_block(&padded).is_some_and(|x| x.gps_unreadable), said, "{count} entries");
        }
    }

    /// #4857: cut an EXIF block anywhere and its GPS position is either still read or said unreadable, never dropped unsaid
    /// (a value past the block's end, an IFD past it, a count that doesn't fit).
    #[test]
    fn a_cut_exif_block_never_loses_its_position_unsaid() {
        let jpeg = example(true, (43.467_157, "N"), (11.885_126, "E"));
        let at = jpeg.windows(6).position(|w| w == b"Exif\0\0").unwrap();
        let end = at - 2 + usize::from(u16::from_be_bytes([jpeg[at - 2], jpeg[at - 1]]));
        let block = &jpeg[at + 6..end];
        assert!(read_exif_block(block).is_some_and(|x| x.position.is_some() && !x.gps_unreadable));
        let mut said = 0;
        for cut in 8..block.len() {
            // Under 8 bytes there is no TIFF header: the whole block fails to parse, which the walk says too.
            let x = read_exif_block(&block[..cut]).unwrap_or_else(|| panic!("a header and an offset parse at {cut}"));
            assert!(x.position.is_some() || x.gps_unreadable, "dropped unsaid at {cut} of {}", block.len());
            said += usize::from(x.gps_unreadable);
        }
        assert!(said > 0, "some cut leaves a value past the end");
    }

    /// #4857: the reason a photo is left out tells a position that can't be read from one that isn't there.
    #[test]
    fn a_photo_left_out_says_if_its_position_was_unreadable() {
        let said = |bytes: Vec<u8>| feature("a.jpg", &bytes, 0).err().unwrap_or_default();
        assert!(said(example(true, (95.0, "N"), (11.885_126, "E"))).contains("could not be read"));
        assert!(said(example(true, (0.0, "N"), (0.0, "E"))).contains("no GPS position"));
    }

    /// #4857: a GPS position that can't be read is told from one that isn't there.
    #[test]
    fn an_unreadable_position_is_told_from_an_absent_one() {
        let tagged = example(true, (43.467_157, "N"), (11.885_126, "E"));
        let after = |lead: Vec<u8>| [&tagged[..2], &lead, &tagged[2..]].concat();
        let unreadable = |bytes: &[u8]| position_unreadable(std::io::Cursor::new(bytes));
        // Said: coordinates out of range, and a walk that gave up before the EXIF (too many segments, a segment with no length).
        assert!(unreadable(&example(true, (95.0, "N"), (11.885_126, "E"))));
        assert!(unreadable(&example(false, (43.467_157, "N"), (200.0, "W"))));
        assert!(unreadable(&after([0xFF, 0xE2, 0x00, 0x04, 0, 0].repeat(300))));
        // Fill bytes before the EXIF count too: the budget is exactly what the walk takes (the image start, the 0xFF that starts
        // the marker, the fill, the marker byte and the segment).
        let fill = |n: usize| exif_block_within(std::io::Cursor::new(after(vec![0xFF; n])), 4 + 50 + app1_len(&tagged));
        assert!(matches!(fill(50), Ok(Walk::Exif(_))), "fill within the budget");
        assert!(matches!(fill(51), Ok(Walk::GaveUp)), "fill past it");
        assert!(unreadable(&after(vec![0xFF, 0xE2, 0x00, 0x00])));
        // A camera's no fix written as 0/0 in each rational (the 0, 0 fix's bytes, zeroed).
        let blank = {
            let mut b = example(true, (0.0, "N"), (0.0, "E"));
            let zero: Vec<u8> = [0u32, 1, 0, 1, 0, 1000].iter().flat_map(|v| v.to_le_bytes()).collect();
            let at: Vec<usize> = b.windows(24).enumerate().filter(|(_, w)| *w == zero.as_slice()).map(|(i, _)| i).collect();
            assert_eq!(at.len(), 2, "latitude and longitude");
            for i in at {
                b[i..i + 24].fill(0);
            }
            b
        };
        assert!(read_exif(&blank).is_some_and(|x| x.position.is_none()));
        // Not said: a position, a camera's 0, 0 with no fix, a JPEG with no EXIF, and what isn't a JPEG.
        for (name, bytes) in [
            ("blank", blank),
            ("tagged", tagged.clone()),
            ("nofix", example(true, (0.0, "N"), (0.0, "E"))),
            ("no-exif", b"\xFF\xD8\xFF\xD9".to_vec()),
            ("few-segments", after([0xFF, 0xE2, 0x00, 0x04, 0, 0].repeat(20))),
            ("not-a-jpeg", b"hello".to_vec()),
            ("empty", Vec::new()),
        ] {
            assert!(!unreadable(&bytes), "{name}");
        }
    }

    /// #4857: the check by path, which reads only up to the EXIF, answers as `has_position` does on the whole file.
    #[test]
    fn the_check_by_path_agrees_with_the_whole_file() {
        /// Removes the folder when the test ends, passing or not.
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let gone = Gone(std::env::temp_dir().join(format!("rustgis-photo-check-{}", std::process::id())));
        let dir = &gone.0;
        std::fs::create_dir_all(dir).unwrap();
        let tagged = example(true, (43.467_157, "N"), (11.885_126, "E"));
        let nofix = example(true, (0.0, "N"), (0.0, "E"));
        let after = |lead: Vec<u8>| [&tagged[..2], &lead, &tagged[2..]].concat();
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("tagged", tagged.clone()),
            ("nofix", nofix),
            ("far", after(vec![0xFF; (1 << 20) + 16])),
            ("segments", after([0xFF, 0xE2, 0x00, 0x04, 0, 0].repeat(300))),
            ("few-segments", after([0xFF, 0xE2, 0x00, 0x04, 0, 0].repeat(20))),
            ("cut", tagged[..20].to_vec()),
            ("empty", Vec::new()),
            ("no-exif", b"\xFF\xD8\xFF\xD9".to_vec()),
            ("not-a-jpeg", b"hello".to_vec()),
        ];
        for (name, bytes) in &cases {
            let path = dir.join(format!("{name}.jpg"));
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(file_lacks_position(&path.display().to_string()), jpeg_lacks_position(bytes), "{name}");
        }
        // A position far into the file or behind a few segments is found; 300 segments is more than the walk looks at.
        let has = |name: &str| has_position(&cases.iter().find(|(n, _)| *n == name).unwrap().1);
        assert!(has("tagged") && has("far") && has("few-segments"));
        assert!(!has("nofix") && !has("segments") && !has("cut") && !has("empty"));
        // Only a JPEG can lack a position: a file that isn't one keeps its old route.
        let lacks = |name: &str| jpeg_lacks_position(&cases.iter().find(|(n, _)| *n == name).unwrap().1);
        assert!(lacks("nofix") && lacks("segments") && lacks("cut") && lacks("no-exif"));
        assert!(!lacks("tagged") && !lacks("far") && !lacks("empty") && !lacks("not-a-jpeg"));
    }

    #[test]
    fn photos_become_points_with_thumbnails() {
        let photos = vec![
            ("trip/a.jpg".to_string(), example(true, (43.4, "N"), (11.8, "E"))),
            ("trip/b.jpeg".to_string(), b"\xFF\xD8\xFF\xD9".to_vec()),
            ("c.txt".to_string(), b"hello".to_vec()),
        ];
        let (ds, report) = read("Trip", &photos);
        assert_eq!(ds.features.len(), 1);
        assert!(is_photo_layer(&ds));
        let f = &ds.features[0];
        assert_eq!(f.attrs[0], Value::Text("a".into()));
        assert_eq!(f.attrs[5], Value::Text("NIKON COOLPIX P6000".into()));
        assert_eq!(f.attrs.get(7), Some(&Value::Null));
        assert_eq!(f.attrs.get(8), Some(&Value::Null));
        let Value::Text(thumb) = &f.attrs[6] else { panic!() };
        assert!(thumb.starts_with("data:image/jpeg;base64,") && thumb.len() < 40_000);
        assert_eq!(report.skipped, 2);
        assert!(report.messages[0].contains("b.jpeg") && report.messages[0].contains("c.txt"), "{:?}", report.messages);
    }

    #[test]
    fn every_truncation_and_junk_is_none_not_a_panic() {
        let full = example(false, (43.4, "N"), (11.8, "E"));
        for n in 0..full.len().min(700) {
            let _ = read_exif(&full[..n]);
            let _ = feature("x.jpg", &full[..n], 0);
        }
        // Offsets and counts pointing anywhere.
        let mut junk = full.clone();
        for i in (20..200).step_by(7) {
            if let Some(b) = junk.get_mut(i) {
                *b = 0xFF;
            }
        }
        let _ = read_exif(&junk);
        assert!(read_exif(b"not a jpeg").is_none());
        assert!(is_photo_name("A.JPG") && is_photo_name("b.jpeg") && !is_photo_name("c.png"));
    }

    #[test]
    fn offsets_near_the_top_of_the_address_space_are_none() {
        // Exif and GPS pointers and a value offset near u32::MAX: on 32-bit wasm, usize is u32,
        // so any unchecked addition would overflow.
        for le in [true, false] {
            let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
            let w32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
            let mut tiff = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
            tiff.extend(w32(8));
            tiff.extend(w16(3));
            for (tag, ty, count, value) in [(0x8769u16, 4u16, 1u32, u32::MAX - 3), (0x8825, 4, 1, u32::MAX), (0x010F, 2, 64, u32::MAX - 7)]
            {
                tiff.extend(w16(tag));
                tiff.extend(w16(ty));
                tiff.extend(w32(count));
                tiff.extend(w32(value));
            }
            let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
            jpeg.extend(u16::try_from(tiff.len() + 8).unwrap_or(0).to_be_bytes());
            jpeg.extend(b"Exif\0\0");
            jpeg.extend(&tiff);
            jpeg.extend([0xFF, 0xD9]);
            let x = read_exif(&jpeg).unwrap_or_default();
            assert!(x.position.is_none() && x.make.is_none() && x.time.is_none());
            let t = Tiff { b: &tiff, le };
            for top in [u32::MAX as usize, usize::MAX, usize::MAX - 1, usize::MAX - 11] {
                assert!(t.entries(top).is_empty() && t.u16(top).is_none() && t.u32(top).is_none());
                let e = Entry { tag: 2, ty: 5, count: 3, at: top };
                assert!(t.rational(&e, 0).is_none() && t.rational(&e, 2).is_none());
                assert!(t.ascii(&Entry { ty: 2, ..e }).is_none() && t.short(&Entry { ty: 1, ..e }).is_none());
                assert!(t.pointer(&[Entry { tag: 0x8825, ty: 4, count: 1, at: top }], 0x8825).is_none());
            }
        }
        // A JPEG segment length that would run past the end.
        assert!(read_exif(&[0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, b'E']).is_none());
    }
}
