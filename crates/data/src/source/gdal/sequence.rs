//! Heights missing on some vertices of a GeoJSON text sequence. GDAL gives them 0 where another
//! vertex of the shape has one, so it is given a copy of the file with [`MISSING`] in their place.
//! The file is read a byte at a time, never a record at a time: one can be any size.

use crate::Result;
use std::io::{Read, Write};
use std::path::Path;

/// The height given to a vertex without one: too small to move a place when GDAL converts between
/// systems, which gives it back as it was. A file that has these digits itself is refused.
pub(super) const MISSING: f64 = 7.301563248901277e-301;
const MARK: &[u8] = b"7.301563248901277e-301";

/// More brackets than a geometry nests: what is deeper isn't followed.
const DEEPEST: usize = 64;

/// Whether a shape in the sequence at `src` has heights on some of its vertices and not on others.
pub(super) fn some_vertices_lack_heights(src: &Path) -> Result<bool> {
    let mut record = Record::default();
    let mut found = (false, false);
    let mut mixed = false;
    each_byte(src, |byte, separator| {
        if separator {
            (record, found) = (Record::default(), (false, false));
        } else if let Some((numbers, _)) = record.position_ends(byte) {
            found.0 |= numbers > 2;
            found.1 |= numbers == 2;
            mixed = found == (true, true);
        }
        Ok(!mixed)
    })?;
    Ok(mixed)
}

/// Copies the sequence at `src` to `to`, giving every position of two numbers the height
/// [`MISSING`]. A shape without heights gets it on every vertex, and so has none once it is read.
pub(super) fn copy_with_missing_heights(src: &Path, to: &Path) -> Result<()> {
    let mut out = std::io::BufWriter::new(std::fs::File::create_new(to)?);
    let mut record = Record::default();
    let mut matched = 0;
    each_byte(src, |byte, separator| {
        // A number has one point, so a mark that starts within a failed one starts at this byte.
        matched = if MARK.get(matched) == Some(&byte) { matched + 1 } else { usize::from(MARK.first() == Some(&byte)) };
        if matched == MARK.len() {
            let mark = String::from_utf8_lossy(MARK);
            return Err(crate::DataError::Format(format!(
                "{} holds the number {mark}, which RustGIS uses for a missing height; change it in the file",
                src.display()
            )));
        }
        if separator {
            record = Record::default();
        } else if let Some((2, comma)) = record.position_ends(byte) {
            if !comma {
                out.write_all(b",")?;
            }
            out.write_all(MARK)?;
        }
        out.write_all(&[byte])?;
        Ok(true)
    })?;
    out.flush()?;
    Ok(())
}

/// Gives `each` the bytes of the sequence at `src`, and whether each separates records, until it
/// returns false. As GDAL does, a file starting with RFC 8142's separator is split at those, and
/// any other at line ends, so a record that isn't JSON doesn't change how the next is read.
fn each_byte(src: &Path, mut each: impl FnMut(u8, bool) -> Result<bool>) -> Result<()> {
    const RS: u8 = 0x1E;
    let mut file = std::fs::File::open(src)?;
    let mut buffer = vec![0u8; 1 << 16];
    let mut separator = None;
    loop {
        crate::progress::check()?;
        let n = match file.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        };
        for &byte in buffer.iter().take(n) {
            let separator = *separator.get_or_insert(if byte == RS { RS } else { b'\n' });
            if !each(byte, byte == separator)? {
                return Ok(());
            }
        }
    }
}

/// Where in a record the reader is. Only what can hold a geometry's positions is followed: a
/// feature's properties may have a `coordinates` of their own.
#[derive(Default)]
struct Record {
    open: Vec<Open>,
    /// How many brackets deep it is in something that isn't followed.
    skipped: usize,
    /// The quote that ends the string it is in, and whether it is after a backslash there. GDAL reads
    /// single quotes too.
    string: Option<(u8, bool)>,
    /// The last string: the key of what follows, until a comma.
    word: Word,
}

enum Open {
    Object,
    Geometries,
    /// How many numbers it holds, whether it holds anything else, whether one is being read, and
    /// whether a comma came last, which GDAL allows at the end.
    Coordinates {
        numbers: usize,
        others: bool,
        reading: bool,
        comma: bool,
    },
}

/// A string's first bytes as written, enough for the longest key looked for with every letter
/// escaped, and its length.
struct Word {
    bytes: [u8; 66],
    len: usize,
}

impl Default for Word {
    fn default() -> Self {
        Self { bytes: [0; 66], len: 0 }
    }
}

impl Word {
    fn push(&mut self, byte: u8) {
        if let Some(at) = self.bytes.get_mut(self.len) {
            *at = byte;
        }
        self.len = self.len.saturating_add(1);
    }
    /// Whether it is `key`, in any case, as GDAL takes it.
    fn is(&self, key: &str) -> bool {
        let Some(word) = self.bytes.get(..self.len).and_then(|word| std::str::from_utf8(word).ok()) else { return false };
        if word.contains('\\') {
            return serde_json::from_str::<String>(&format!("\"{word}\"")).is_ok_and(|word| word.eq_ignore_ascii_case(key));
        }
        word.eq_ignore_ascii_case(key)
    }
}

impl Record {
    /// Reads the next byte; at the bracket that ends a position, how many numbers it holds and
    /// whether a comma follows the last.
    fn position_ends(&mut self, byte: u8) -> Option<(usize, bool)> {
        if let Some((quote, escaped)) = self.string {
            if byte == quote && !escaped {
                self.string = None;
                return None;
            }
            self.string = Some((quote, byte == b'\\' && !escaped));
            self.word.push(byte);
            return None;
        }
        match byte {
            b'"' | b'\'' => {
                self.string = Some((byte, false));
                self.word = Word::default();
                self.holds_other();
            }
            b'{' | b'[' => {
                let next = if self.skipped > 0 || self.open.len() >= DEEPEST { None } else { self.opens(byte == b'{') };
                self.holds_other();
                match next {
                    Some(next) => self.open.push(next),
                    None => self.skipped = self.skipped.saturating_add(1),
                }
                self.word = Word::default();
            }
            b'}' | b']' if self.skipped > 0 => self.skipped -= 1,
            b'}' | b']' => {
                if let Some(Open::Coordinates { numbers, others: false, comma, .. }) = self.open.pop() {
                    return Some((numbers, comma));
                }
            }
            b',' => {
                self.word = Word::default();
                self.between();
                if let (0, Some(Open::Coordinates { comma, .. })) = (self.skipped, self.open.last_mut()) {
                    *comma = true;
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => self.between(),
            _ => {
                if let (0, Some(Open::Coordinates { numbers, others, reading, comma })) = (self.skipped, self.open.last_mut())
                    && !std::mem::replace(reading, true)
                {
                    *comma = false;
                    // GDAL reads NaN and Infinity as well.
                    if matches!(byte, b'-' | b'N' | b'I') || byte.is_ascii_digit() {
                        *numbers = numbers.saturating_add(1);
                    } else {
                        *others = true;
                    }
                }
            }
        }
        None
    }

    /// What a bracket opens here, when it can hold positions.
    fn opens(&self, object: bool) -> Option<Open> {
        let coordinates = Open::Coordinates { numbers: 0, others: false, reading: false, comma: false };
        match (self.open.last(), object) {
            (None | Some(Open::Geometries), true) => Some(Open::Object),
            (Some(Open::Object), true) if self.word.is("geometry") => Some(Open::Object),
            (Some(Open::Object), false) if self.word.is("coordinates") => Some(coordinates),
            (Some(Open::Object), false) if self.word.is("geometries") => Some(Open::Geometries),
            (Some(Open::Coordinates { .. }), false) => Some(coordinates),
            _ => None,
        }
    }

    /// The list being read holds something that isn't a number.
    fn holds_other(&mut self) {
        if let (0, Some(Open::Coordinates { others, .. })) = (self.skipped, self.open.last_mut()) {
            *others = true;
        }
    }

    fn between(&mut self) {
        if let (0, Some(Open::Coordinates { reading, .. })) = (self.skipped, self.open.last_mut()) {
            *reading = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copied(text: &str) -> (bool, String) {
        let dir = tempfile::tempdir().unwrap();
        let (src, to) = (dir.path().join("a.geojsonl"), dir.path().join("b.geojsonl"));
        std::fs::write(&src, text).unwrap();
        copy_with_missing_heights(&src, &to).unwrap();
        (some_vertices_lack_heights(&src).unwrap(), std::fs::read_to_string(&to).unwrap())
    }

    /// Only a geometry's own positions of two numbers get the mark: not a property's, a box's, or
    /// one with a height.
    #[test]
    fn only_positions_without_a_height_are_marked() {
        let line = r#"{"type":"Feature","bbox":[0,0],"properties":{"coordinates":[1,2],"geometry":{"coordinates":[3,4]},"s":"\"coordinates\":[5,6]"},"geometry":{"type":"LineString","coordinates":[[0,0,9],[ -1 , 1e2 ],[2,2,0]]}}"#;
        let (mixed, copy) = copied(line);
        assert!(mixed);
        assert_eq!(copy, line.replace("[ -1 , 1e2 ]", &format!("[ -1 , 1e2 ,{MISSING:e}]")));
        let collection = r#"{"type":"GeometryCollection","geometries":[{"coordinates":[[[1,2],[3,4,5]]],"type":"Polygon"},{"type":"Point","coordinates":[6,7]}]}"#;
        let (mixed, copy) = copied(collection);
        assert!(mixed);
        assert_eq!(copy, collection.replace("[1,2]", &format!("[1,2,{MISSING:e}]")).replace("[6,7]", &format!("[6,7,{MISSING:e}]")));
        assert!(copied(r#"{"type":"LineString","coordinates":[[1,2,NaN],[3,4]]}"#).0);
        // A null isn't a height, nor a place GDAL reads.
        assert!(!copied(r#"{"type":"LineString","coordinates":[[1,2,null],[3,4,5]]}"#).0);
        assert_eq!(MARK, format!("{MISSING:e}").as_bytes());
        // A file that already has the mark is refused, whatever digits come before it.
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own.geojsonl");
        std::fs::write(&own, format!(r#"{{"type":"LineString","coordinates":[[1,2],[77.3,4,7{MISSING:e}]]}}"#)).unwrap();
        let refused = copy_with_missing_heights(&own, &dir.path().join("own.copy")).unwrap_err().to_string();
        assert!(refused.contains("change it in the file"), "{refused}");
        // Forms GDAL reads besides: a comma at the end, a key with escapes or capitals, single quotes.
        let (mixed, copy) = copied(r#"{"co\u006frdinates":[[1,1, ],[3,4,5]]}"#);
        assert_eq!((mixed, copy), (true, format!(r#"{{"co\u006frdinates":[[1,1, {MISSING:e}],[3,4,5]]}}"#)));
        assert!(copied(r#"{"GEOMETRY":{"Coordinates":[[1,1],[3,4,5]]}}"#).0 && copied("{'coordinates':[[1,1],[3,4,5]]}").0);
    }

    /// One shape with heights and another without isn't a mix, and what isn't JSON ends with its line,
    /// or with its record where those have separators.
    #[test]
    fn each_record_is_read_on_its_own() {
        let (flat, high) = (r#"{"type":"Point","coordinates":[1,2]}"#, r#"{"type":"Point","coordinates":[1,2,3]}"#);
        let mixed = r#"{"type":"LineString","coordinates":[[1,2],[3,4,5]]}"#;
        assert!(!copied(&format!("{flat}\n{high}\n")).0);
        for broken in ["{\"a\":\"", "[[[[", "]]}}", &"[".repeat(1000), "{\"coordinates\":[[1,2],"] {
            assert!(copied(&format!("{broken}\n{mixed}\n")).0, "{broken}");
            assert!(!copied(&format!("{broken}\n{high}\n")).0, "{broken}");
            assert!(copied(&format!("\u{1e}{broken}\n\u{1e}{}\n", mixed.replace(',', ",\n"))).0, "{broken}");
        }
        assert_eq!(copied(""), (false, String::new()));
    }
}
