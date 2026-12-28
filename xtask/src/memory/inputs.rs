//! Inputs `cargo xtask memory` writes itself: a map package (7z), a File Geodatabase and
//! GeoTIFFs, so that measuring them needs no GDAL (#5088).

use std::io::Write as _;
use std::path::Path;

use super::Rng;

/// The map package [`write_package`] writes.
pub(super) const PACKAGE: &str = "p.mpkx";

/// Writes [`PACKAGE`] into `dir`: a map package holding the `rows.fgb` and `join.csv` there,
/// compressed as `sevenz-rust2` compresses by default (LZMA2).
pub(super) fn write_package(dir: &Path) -> Result<(), String> {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
    const INFO: &[u8] = b"<pkinfo><name>memory</name><version>3.1</version><type>Map Package</type></pkinfo>";
    let path = dir.join(PACKAGE);
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut w = ArchiveWriter::create(&path).map_err(|e| failed(&e))?;
    w.push_archive_entry(ArchiveEntry::new_file("esriinfo/item.pkinfo"), Some(INFO)).map_err(|e| failed(&e))?;
    for name in ["rows.fgb", "join.csv"] {
        let file = std::fs::File::open(dir.join(name)).map_err(|e| format!("{name}: {e}"))?;
        w.push_archive_entry(ArchiveEntry::new_file(&format!("p30/{name}")), Some(file)).map_err(|e| failed(&e))?;
    }
    w.finish().map_err(|e| failed(&e))?;
    Ok(())
}

/// The coordinate system of the geodatabase's points: WGS 84 longitude and latitude, as ArcGIS
/// writes it.
const LONLAT: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
/// Where stored coordinates count from, and how many units a degree has: ArcGIS's values for
/// longitude and latitude.
const ORIGIN: f64 = -400.0;
const SCALE: f64 = 1e9;

/// What a column of the generated tables holds.
#[derive(Clone, Copy)]
enum Kind {
    Text,
    Int,
    Double,
}

fn varuint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn utf16(s: &str) -> impl Iterator<Item = u8> + '_ {
    s.encode_utf16().flat_map(u16::to_le_bytes)
}

/// A field's name and its empty alias.
fn field_name(out: &mut Vec<u8>, name: &str) {
    out.push(u8::try_from(name.encode_utf16().count()).unwrap_or(u8::MAX));
    out.extend(utf16(name));
    out.push(0);
}

/// The object ID, which rows don't store.
fn object_id(out: &mut Vec<u8>) {
    field_name(out, "OBJECTID");
    out.extend([6, 4, 2]);
}

/// A nullable text, 32-bit integer or double field.
fn attribute(out: &mut Vec<u8>, name: &str, kind: Kind) {
    field_name(out, name);
    match kind {
        Kind::Text => {
            out.push(4);
            out.extend(255i32.to_le_bytes());
            out.extend([5, 0]);
        }
        Kind::Int => out.extend([1, 4, 5, 0]),
        Kind::Double => out.extend([3, 8, 5, 0]),
    }
}

/// The geometry field of a 2D point feature class.
fn shape(out: &mut Vec<u8>) {
    field_name(out, "SHAPE");
    out.extend([7, 0, 7]);
    let wkt: Vec<u8> = utf16(LONLAT).collect();
    out.extend(u16::try_from(wkt.len()).unwrap_or(u16::MAX).to_le_bytes());
    out.extend(wkt);
    out.push(1);
    // The origin and scale, the tolerance, then the extent the generated points lie in.
    for v in [ORIGIN, ORIGIN, SCALE, 1e-8, -93.5, 44.8, -93.1, 45.2] {
        out.extend(v.to_le_bytes());
    }
    out.push(0);
    out.extend(1u32.to_le_bytes());
    out.extend(10.0f64.to_le_bytes());
}

/// A version 3 table and its row index: `flags` give the geometry type, `fields` are the
/// definitions of `count` fields, and each row is its null flags and values.
fn table(flags: u32, count: usize, fields: &[u8], rows: &[Vec<u8>]) -> Result<(Vec<u8>, Vec<u8>), String> {
    const HEADER: usize = 40;
    let too_large = |_| "the geodatabase table is too large".to_string();
    let mut description = Vec::new();
    description.extend(4i32.to_le_bytes());
    // 0x100: strings are UTF-8.
    description.extend((flags | 0x100).to_le_bytes());
    description.extend(u16::try_from(count).map_err(too_large)?.to_le_bytes());
    description.extend(fields);
    let mut body = Vec::new();
    body.extend(u32::try_from(description.len()).map_err(too_large)?.to_le_bytes());
    body.extend(description);
    let mut offsets = Vec::with_capacity(rows.len());
    for row in rows {
        offsets.push(u32::try_from(HEADER + body.len()).map_err(too_large)?);
        body.extend(u32::try_from(row.len()).map_err(too_large)?.to_le_bytes());
        body.extend(row);
    }
    let count = u32::try_from(rows.len()).map_err(too_large)?;
    let mut data = Vec::with_capacity(HEADER + body.len());
    for v in [3u32, count, 0, 5, 0, 0] {
        data.extend(v.to_le_bytes());
    }
    data.extend(((HEADER + body.len()) as u64).to_le_bytes());
    data.extend((HEADER as u64).to_le_bytes());
    data.extend(body);
    // The index holds whole blocks of 1024 offsets, then 16 zero bytes: no block is left out.
    let blocks = rows.len().div_ceil(1024).max(1);
    let mut index = Vec::new();
    for v in [3u32, u32::try_from(blocks).map_err(too_large)?, count, 4] {
        index.extend(v.to_le_bytes());
    }
    for offset in offsets.into_iter().chain(std::iter::repeat(0)).take(blocks * 1024) {
        index.extend(offset.to_le_bytes());
    }
    index.extend([0u8; 16]);
    Ok((data, index))
}

/// The files of a geodatabase holding one point feature class, `t`, made of the generated table
/// `csv` (`x,y` then attributes, no quoting): the system catalog, then the class. It has no
/// spatial or attribute indexes. The layout follows the File Geodatabase description
/// `crates/data/src/filegdb.rs` cites.
fn geodatabase(csv: &str) -> Result<Vec<(&'static str, Vec<u8>)>, String> {
    let mut lines = csv.lines();
    let names: Vec<&str> = lines.next().ok_or("an empty table")?.split(',').skip(2).collect();
    let first = lines.clone().next().ok_or("a table with no rows")?;
    let kinds: Vec<Kind> = first
        .split(',')
        .skip(2)
        .map(|v| {
            if v.parse::<i32>().is_ok() {
                Kind::Int
            } else if v.parse::<f64>().is_ok() {
                Kind::Double
            } else {
                Kind::Text
            }
        })
        .collect();
    let mut fields = Vec::new();
    object_id(&mut fields);
    shape(&mut fields);
    for (name, kind) in names.iter().zip(&kinds) {
        attribute(&mut fields, name, *kind);
    }
    let mut rows = Vec::new();
    for line in lines {
        let bad = || format!("unreadable row: {line}");
        let mut values = line.split(',');
        let mut coordinate = || values.next().and_then(|v| v.parse::<f64>().ok()).ok_or_else(bad);
        let (x, y) = (coordinate()?, coordinate()?);
        // Null flags, none set: one bit for the shape and each attribute.
        let mut row = vec![0u8; (1 + kinds.len()).div_ceil(8)];
        let mut point = Vec::new();
        varuint(&mut point, 1);
        for v in [x, y] {
            varuint(&mut point, ((v - ORIGIN) * SCALE).round() as u64 + 1);
        }
        varuint(&mut row, point.len() as u64);
        row.extend(point);
        for (value, kind) in values.zip(&kinds) {
            match kind {
                Kind::Text => {
                    varuint(&mut row, value.len() as u64);
                    row.extend(value.as_bytes());
                }
                Kind::Int => row.extend(value.parse::<i32>().map_err(|_| bad())?.to_le_bytes()),
                Kind::Double => row.extend(value.parse::<f64>().map_err(|_| bad())?.to_le_bytes()),
            }
        }
        rows.push(row);
    }
    let (class, class_index) = table(1, 2 + kinds.len(), &fields, &rows)?;

    let mut fields = Vec::new();
    object_id(&mut fields);
    attribute(&mut fields, "Name", Kind::Text);
    attribute(&mut fields, "FileFormat", Kind::Int);
    let entries: Vec<Vec<u8>> = ["GDB_SystemCatalog", "t"]
        .into_iter()
        .map(|name| {
            let mut row = vec![0u8];
            varuint(&mut row, name.len() as u64);
            row.extend(name.as_bytes());
            row.extend(0i32.to_le_bytes());
            row
        })
        .collect();
    let (catalog, catalog_index) = table(0, 3, &fields, &entries)?;
    Ok(vec![
        ("a00000001.gdbtable", catalog),
        ("a00000001.gdbtablx", catalog_index),
        ("a00000002.gdbtable", class),
        ("a00000002.gdbtablx", class_index),
    ])
}

/// Writes the geodatabase of [`geodatabase`] made of the table at `csv` into the new folder
/// `folder`.
pub(super) fn write_geodatabase(csv: &Path, folder: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(csv).map_err(|e| format!("{}: {e}", csv.display()))?;
    std::fs::create_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    for (name, bytes) in geodatabase(&text)? {
        std::fs::write(folder.join(name), bytes).map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

/// Writes an uncompressed GeoTIFF of `side` by `side` random pixels in longitude/latitude, `bands`
/// bytes or floats each, one row a strip (as GDAL writes rows this wide).
pub(super) fn write_geotiff(path: &Path, side: u32, bands: u16, float: bool) -> Result<(), String> {
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    const DOUBLE: u16 = 12;
    let shorts = |v: &[u16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let longs = |v: &[u32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let doubles = |v: &[f64]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let size: u16 = if float { 4 } else { 1 };
    let row_bytes = side * u32::from(bands) * u32::from(size);
    let each = |v: u16| shorts(&vec![v; usize::from(bands)]);
    let pixel = 0.4 / f64::from(side);
    let mut tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (256, LONG, 1, longs(&[side])),
        (257, LONG, 1, longs(&[side])),
        (258, SHORT, bands.into(), each(size * 8)),
        (259, SHORT, 1, shorts(&[1])),
        (262, SHORT, 1, shorts(&[if bands == 3 { 2 } else { 1 }])),
        // The strips' offsets, filled in once the data's start is known.
        (273, LONG, side, longs(&vec![0; side as usize])),
        (277, SHORT, 1, shorts(&[bands])),
        (278, LONG, 1, longs(&[1])),
        (279, LONG, side, longs(&vec![row_bytes; side as usize])),
        (284, SHORT, 1, shorts(&[1])),
        (339, SHORT, bands.into(), each(if float { 3 } else { 1 })),
        (33550, DOUBLE, 3, doubles(&[pixel, pixel, 0.0])),
        (33922, DOUBLE, 6, doubles(&[0.0, 0.0, 0.0, -93.5, 45.2, 0.0])),
        // GeoKeys: a geographic model, pixels as areas, EPSG:4326.
        (34735, SHORT, 16, shorts(&[1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326])),
    ];
    // The header, the directory, then the values too long to sit in it.
    let directory = 8 + 2 + 12 * tags.len() + 4;
    let start = directory + tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum::<usize>();
    let start = u32::try_from(start).map_err(|_| "the GeoTIFF's directory is too large".to_string())?;
    for tag in tags.iter_mut().filter(|t| t.0 == 273) {
        tag.3 = longs(&(0..side).map(|row| start + row * row_bytes).collect::<Vec<_>>());
    }
    let mut head = Vec::new();
    head.extend(b"II");
    head.extend(shorts(&[42]));
    head.extend(longs(&[8]));
    head.extend(shorts(&[tags.len() as u16]));
    let mut long_values = Vec::new();
    for (tag, kind, count, mut value) in tags {
        head.extend(shorts(&[tag, kind]));
        head.extend(longs(&[count]));
        if value.len() > 4 {
            head.extend(longs(&[(directory + long_values.len()) as u32]));
            long_values.append(&mut value);
        } else {
            value.resize(4, 0);
            head.append(&mut value);
        }
    }
    head.extend(longs(&[0]));
    head.append(&mut long_values);

    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut out = std::io::BufWriter::new(std::fs::File::create(path).map_err(failed)?);
    out.write_all(&head).map_err(failed)?;
    let mut rng = Rng(3);
    let mut row = Vec::with_capacity(row_bytes as usize);
    for _ in 0..side {
        row.clear();
        while row.len() < row_bytes as usize {
            if float {
                row.extend((rng.below(10_000_000) as f32 / 1000.0).to_le_bytes());
            } else {
                row.extend(rng.next().to_le_bytes());
            }
        }
        row.truncate(row_bytes as usize);
        out.write_all(&row).map_err(failed)?;
    }
    out.flush().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row index holds whole blocks of 1024, and the header counts the rows.
    #[test]
    fn the_geodatabase_tables_index_every_row() {
        let csv: String = std::iter::once("x,y,key\n".to_string()).chain((0..1025).map(|i| format!("-93.4,44.9,{i}\n"))).collect();
        let files = geodatabase(&csv).unwrap();
        let file = |name: &str| files.iter().find(|(n, _)| *n == name).map(|(_, b)| b.as_slice()).unwrap();
        let u32_at = |b: &[u8], at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        let (data, index) = (file("a00000002.gdbtable"), file("a00000002.gdbtablx"));
        assert_eq!((u32_at(data, 4), u32_at(index, 8)), (1025, 1025), "rows");
        assert_eq!(u32_at(index, 4), 2, "blocks");
        assert_eq!(index.len(), 16 + 2 * 1024 * 4 + 16);
        // The last row's offset leads to a row that ends the file.
        let last = u32_at(index, 16 + 1024 * 4) as usize;
        assert_eq!(last + 4 + u32_at(data, last) as usize, data.len());
    }
}
