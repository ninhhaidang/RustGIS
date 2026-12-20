//! A raster mosaic (#4543): a STAC ItemCollection (a GeoJSON FeatureCollection of items, as a STAC
//! search or `stac.download` gives) whose items' assets are GeoTIFF or cloud-optimised GeoTIFF
//! files on this computer, read as one raster. The list is small and nothing is copied: each tile
//! is read from its own file, at the detail one screen of the whole needs, and the tiles are laid
//! on one grid, the first listed winning where they overlap. Only the items' addresses are used
//! from the list; everything else comes from the tiles' own headers.
//!
//! This is the overview read: zooming in doesn't read the tiles again at full detail. The raster
//! says it is an overview of the full grid, so the notice every overview gets says so, and the
//! analysis tools see what they are given.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{GeoTransform, Part, Raster};
use crate::{DataError, Result};

/// The most bytes a list may take, and the most tiles it may name.
const MAX_LIST_BYTES: u64 = 64 << 20;
/// Tiles named in the notice of those left out; the rest are counted.
const NAMED: usize = 3;
/// Values (cells times bands) the whole is held at, at most: what a screen shows of it.
const TARGET_SAMPLES: usize = 16 << 20;
/// The least values a tile is read at, so a mosaic of very many tiles still shows each.
const TILE_FLOOR: usize = 1 << 12;
/// The most tiles a list may name: as many as the floor lets the whole budget hold, so the tiles
/// read together never take more than `TARGET_SAMPLES` values.
const MAX_TILES: usize = TARGET_SAMPLES / TILE_FLOOR;
/// About how many cells are placed between two looks at Cancel.
const PIECE: usize = 1 << 20;

/// A tile the list names.
struct Tile {
    /// Its file name, for notices.
    name: String,
    path: PathBuf,
}

/// A tile that isn't in the mosaic, and why.
struct LeftOut {
    name: String,
    why: String,
}

fn bad(name: &str, what: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("{name}: {what}"))
}

/// The file a tile's address names, relative to the list's folder. Writers give relative paths that
/// climb out of that folder, Windows separators and absolute paths, so all are taken; a web address
/// or a network path is not (opening one would send a request the user didn't ask for).
fn local(href: &str, folder: &Path) -> std::result::Result<PathBuf, &'static str> {
    if href.contains("://") {
        return Err("a web address, which isn't read yet: download the tile");
    }
    let mut start = href.chars().take(2);
    if start.next().is_some_and(|c| matches!(c, '/' | '\\')) && start.next().is_some_and(|c| matches!(c, '/' | '\\')) {
        return Err("a network path, which isn't opened from a list");
    }
    Ok(folder.join(href.replace('\\', "/")))
}

/// Whether an asset holds a GeoTIFF the part reader takes: by its address.
fn is_tiff(href: &str) -> bool {
    let lower = href.split(['?', '#']).next().unwrap_or(href).to_ascii_lowercase();
    lower.ends_with(".tif") || lower.ends_with(".tiff")
}

/// The tiles a list names, and those it names that can't be used. Each item gives the asset
/// `asset` names, or its `data` asset, or its first GeoTIFF by name.
fn tiles(text: &[u8], name: &str, folder: &Path, asset: Option<&str>) -> Result<(Vec<Tile>, Vec<LeftOut>)> {
    let doc: Value = serde_json::from_slice(text).map_err(|e| bad(name, format!("not a readable list ({e})")))?;
    let features = doc
        .get("features")
        .and_then(Value::as_array)
        .filter(|_| doc.get("type").and_then(Value::as_str) == Some("FeatureCollection"))
        .ok_or_else(|| bad(name, "not a STAC ItemCollection (it has no list of items)"))?;
    if features.len() > MAX_TILES {
        return Err(bad(name, format!("it lists {} items, more than the {MAX_TILES} read at once", features.len())));
    }
    let (mut found, mut left) = (Vec::new(), Vec::new());
    for (i, feature) in features.iter().enumerate() {
        let id = feature
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("item {}", i + 1), str::to_string);
        let href_of = |a: &Value| a.get("href").and_then(Value::as_str).map(str::trim).filter(|h| !h.is_empty()).map(str::to_string);
        let assets = feature.get("assets").and_then(Value::as_object);
        let href = match (assets, asset) {
            (Some(assets), Some(key)) => assets.get(key).and_then(href_of),
            // The one named `data`, else the first by name.
            (Some(assets), None) => assets
                .get("data")
                .and_then(href_of)
                .filter(|h| is_tiff(h))
                .or_else(|| assets.values().filter_map(href_of).find(|h| is_tiff(h))),
            (None, _) => None,
        };
        // Another GeoTIFF of an item whose data isn't one is often its preview: not read unasked.
        let data = assets.and_then(|a| a.get("data")).and_then(href_of);
        if asset.is_none() && data.is_some_and(|h| !is_tiff(&h)) {
            left.push(LeftOut { name: id, why: "its data asset is not a GeoTIFF: give asset to read another".into() });
            continue;
        }
        let Some(href) = href else {
            let why = match asset {
                Some(key) => format!("it has no {key} asset"),
                None => "it has no GeoTIFF asset".to_string(),
            };
            left.push(LeftOut { name: id, why });
            continue;
        };
        if !is_tiff(&href) {
            left.push(LeftOut { name: id, why: "its asset is not a GeoTIFF".into() });
            continue;
        }
        match local(&href, folder) {
            Ok(path) => found.push(Tile { name: id, path }),
            Err(why) => left.push(LeftOut { name: id, why: why.into() }),
        }
    }
    Ok((found, left))
}

/// What one tile gave: its raster, read at the shared detail, and the size of its whole image.
struct TileRead {
    name: String,
    raster: Raster,
    /// Its full image's size, in its own cells.
    full: (u32, u32),
}

/// Reads the tiles a list names as one raster, `asset` being the key of the asset taken from each
/// item (else its first GeoTIFF). A tile that can't be read is said and left out; tiles in
/// different coordinate systems, or whose bands, colours, no-data values or cell types differ, are
/// refused: the whole has one of each.
///
/// Cancel is looked at between tiles. The list's parse (up to `MAX_LIST_BYTES`) and one tile's read
/// are each a single step that isn't stopped part way.
pub(crate) fn read(path: &Path, asset: Option<&str>) -> Result<Raster> {
    read_within(path, asset, TARGET_SAMPLES.min(super::max_samples()))
}

pub(crate) fn read_within(path: &Path, asset: Option<&str>, budget: usize) -> Result<Raster> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mosaic").to_string();
    crate::open_guard::check(path)?;
    let mut text = Vec::new();
    crate::provenance::open(path)?.take(MAX_LIST_BYTES + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MAX_LIST_BYTES {
        return Err(bad(&name, format!("the list is past {} MB", MAX_LIST_BYTES >> 20)));
    }
    let (found, mut left) = tiles(&text, &name, path.parent().unwrap_or(Path::new(".")), asset)?;
    drop(text);
    if found.is_empty() {
        let why = left.first().map_or_else(|| "it lists no items".to_string(), |l| format!("{}: {}", l.name, l.why));
        return Err(bad(&name, format!("none of its items can be read ({why})")));
    }
    let each = (budget / found.len()).max(TILE_FLOOR);
    let whole = Part::new(0.0, 0.0, 1.0, 1.0).ok_or_else(|| bad(&name, "no part to read"))?;
    let mut reads: Vec<TileRead> = Vec::with_capacity(found.len());
    crate::progress::begin(found.len());
    for tile in found {
        crate::progress::check()?;
        let read = crate::progress::without_counting(|| -> Result<Option<super::PartRead>> {
            crate::open_guard::check(&tile.path)?;
            super::read_path_part(&tile.path, whole, each, None)
        });
        crate::progress::step(1)?;
        match read {
            Ok(Some(part)) => reads.push(TileRead { name: tile.name, full: part.full, raster: part.raster }),
            Ok(None) => left.push(LeftOut { name: tile.name, why: "it is not a GeoTIFF this can read in parts".into() }),
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => left.push(LeftOut { name: tile.name, why: e.to_string() }),
        }
    }
    let Some(first) = reads.first() else {
        let why = left.first().map_or_else(|| "it lists no items".to_string(), |l| format!("{}: {}", l.name, l.why));
        return Err(bad(&name, format!("none of its tiles can be read ({why})")));
    };
    for r in reads.iter().skip(1) {
        if r.raster.crs != first.raster.crs {
            return Err(bad(
                &name,
                format!(
                    "its tiles are in different coordinate systems ({} and {}), which isn't read yet: list tiles of one system",
                    first.name, r.name
                ),
            ));
        }
        if r.raster.band_count() != first.raster.band_count() {
            return Err(bad(
                &name,
                format!(
                    "{} has {} bands and {} has {}: list tiles with the same bands",
                    first.name,
                    first.raster.band_count(),
                    r.name,
                    r.raster.band_count()
                ),
            ));
        }
        // The first tile's colour is taken for the whole: an alpha band or a colour table in one
        // tile would be read into another's data.
        let differs = |what: &str| bad(&name, format!("{} and {} have different {what}: list tiles that agree", first.name, r.name));
        if r.raster.color != first.raster.color {
            return Err(differs("band colours (transparency or a colour table)"));
        }
        if r.raster.white_is_zero != first.raster.white_is_zero {
            return Err(differs("grey directions (0 is white in one and black in the other)"));
        }
        // Gaps are found by the first tile's no-data value: under another's, its values would read as gaps.
        let same = match (r.raster.nodata, first.raster.nodata) {
            (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            return Err(differs("no-data values"));
        }
        if r.raster.data_type != first.raster.data_type {
            return Err(differs("cell types"));
        }
    }
    join(&name, path, reads, left)
}

/// How many cells of `cell` cover `extent`. A millionth of a cell over a whole number is the
/// arithmetic's, not a cell: -125 + 3 × 0.01, less -125, over 0.01 is 3.0000000000001137.
fn cells(extent: f64, cell: f64) -> f64 {
    (extent / cell - 1e-6).ceil()
}

/// The tiles read, laid on one grid: the coarsest cell size any was read at, from the top-left
/// corner of the tiles' union; the first tile with a value in a cell gives it.
fn join(name: &str, path: &Path, reads: Vec<TileRead>, left: Vec<LeftOut>) -> Result<Raster> {
    let Some(first) = reads.first().map(|r| &r.raster) else {
        return Err(bad(name, "none of its tiles can be read"));
    };
    let bands = first.band_count();
    let grids: Vec<GeoTransform> = reads.iter().map(|r| r.raster.transform).collect();
    if grids.iter().any(|g| !g.is_valid() || g.pixel_width < 0.0 || g.pixel_height > 0.0) {
        return Err(bad(name, "a tile isn't a north-up grid, which isn't read yet"));
    }
    let (cw, ch) = grids.iter().fold((0.0f64, 0.0f64), |(w, h), g| (w.max(g.pixel_width), h.max(-g.pixel_height)));
    // Each tile's own left, right, top and bottom: cells read every k-th pixel can reach past them.
    let bounds: Vec<(f64, f64, f64, f64)> = reads
        .iter()
        .zip(&grids)
        .map(|(r, g)| {
            let ((sx, sy), (ox, oy)) = (r.raster.file_pixels(), r.raster.file_origin());
            let (pw, ph) = (g.pixel_width / sx, g.pixel_height / sy);
            let (left, top) = (g.origin_x - ox * pw, g.origin_y - oy * ph);
            (left, left + f64::from(r.full.0) * pw, top, top + f64::from(r.full.1) * ph)
        })
        .collect();
    let mut edges = (f64::MAX, f64::MIN, f64::MIN, f64::MAX);
    for b in &bounds {
        edges = (edges.0.min(b.0), edges.1.max(b.1), edges.2.max(b.2), edges.3.min(b.3));
    }
    let (x0, x1, y0, y1) = edges;
    let (w, h) = (cells(x1 - x0, cw), cells(y0 - y1, ch));
    let limit = super::max_samples() as f64;
    if !(w >= 1.0 && h >= 1.0 && w <= f64::from(u32::MAX) && h <= f64::from(u32::MAX) && w * h * bands as f64 <= limit) {
        return Err(bad(name, format!("the tiles span {w} × {h} cells of {cw}, more than fit in memory: list fewer tiles")));
    }
    let (w, h) = (w as u32, h as u32);
    let nodata = first.nodata;
    let fill = nodata.map_or(f32::NAN, |v| v as f32);
    let mut out: Vec<Vec<f32>> = (0..bands).map(|_| super::filled(w as usize, h as usize, fill)).collect::<Result<_>>()?;
    let rows_per_look = (PIECE / (w as usize).max(1)).max(1);
    // Values of later tiles that differ from the one already in their cell, and so aren't shown.
    let mut covered = 0u64;
    crate::progress::begin(reads.len().saturating_mul(h as usize));
    for ((r, g), b) in reads.iter().zip(&grids).zip(&bounds) {
        // The rows and columns of the whole this tile covers.
        let c_from = (((g.origin_x - x0) / cw).floor().max(0.0) as usize).min(w as usize);
        let c_to = (((g.origin_x + f64::from(r.raster.width) * g.pixel_width - x0) / cw).ceil().max(0.0) as usize).min(w as usize);
        let r_from = (((y0 - g.origin_y) / ch).floor().max(0.0) as usize).min(h as usize);
        let r_to = (((y0 - (g.origin_y + f64::from(r.raster.height) * g.pixel_height)) / ch).ceil().max(0.0) as usize).min(h as usize);
        for start in (0..h as usize).step_by(rows_per_look) {
            let end = (start + rows_per_look).min(h as usize);
            for row in start.max(r_from)..end.min(r_to) {
                let y = y0 - (row as f64 + 0.5) * ch;
                let src_row = ((y - g.origin_y) / g.pixel_height).floor();
                if src_row < 0.0 || src_row >= f64::from(r.raster.height) || y > b.2 || y <= b.3 {
                    continue;
                }
                let src_row = src_row as usize;
                for col in c_from..c_to {
                    let x = x0 + (col as f64 + 0.5) * cw;
                    let src_col = ((x - g.origin_x) / g.pixel_width).floor();
                    if src_col < 0.0 || src_col >= f64::from(r.raster.width) || x < b.0 || x >= b.1 {
                        continue;
                    }
                    let (at, from) = (row * w as usize + col, src_row * r.raster.width as usize + src_col as usize);
                    for (o, b) in out.iter_mut().zip(&r.raster.bands) {
                        let (Some(d), Some(v)) = (o.get_mut(at), b.data.get(from)) else { continue };
                        // Earlier tiles keep their cells; later ones only fill the gaps.
                        if !r.raster.is_valid(*v) {
                            continue;
                        }
                        if *d == fill || d.is_nan() {
                            *d = *v;
                        } else if *d != *v {
                            covered += 1;
                        }
                    }
                }
            }
            crate::progress::step(end - start).map_err(|_| DataError::Cancelled)?;
        }
    }
    let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cw, pixel_height: -ch };
    let mut raster = Raster::new(name, w, h, out, gt, first.crs, nodata, first.color.clone(), first.data_type.clone())?;
    for (o, i) in raster.bands.iter_mut().zip(&first.bands) {
        o.copy_identity_from(i);
        o.classes.clone_from(&i.classes);
    }
    raster.white_is_zero = first.white_is_zero;
    raster.source = Some(path.display().to_string());
    // What reading each tile found is true of the whole: said once, with the tiles it is true of.
    raster.crs_assumed = reads.iter().any(|r| r.raster.crs_assumed);
    raster.crs_given = reads.iter().any(|r| r.raster.crs_given);
    raster.keep_rounded_marks(reads.iter().map(|r| &r.raster));
    let mut credits: Vec<&str> = Vec::new();
    let mut said: Vec<(crate::loss::Note, Vec<&str>)> = Vec::new();
    for r in &reads {
        if let Some(c) = r.raster.copyright.as_deref().filter(|c| !credits.contains(c)) {
            credits.push(c);
        }
        for note in r.raster.lost.clone().into_vec() {
            match said.iter_mut().find(|(n, _)| n.text == note.text && n.loss == note.loss) {
                Some((_, names)) => names.push(&r.name),
                None => said.push((note, vec![&r.name])),
            }
        }
    }
    raster.copyright = (!credits.is_empty()).then(|| credits.join("; "));
    if covered > 0 {
        raster.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverlap,
            format!("{covered} values where its tiles overlap differ between them: the first tile listed is shown"),
        ));
    }
    for (note, names) in said {
        let mut who = names.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
        if names.len() > NAMED {
            who.push_str(&format!(" and {} more", names.len() - NAMED));
        }
        raster.lost.push(note.prefixed(&who));
    }
    // Coarser than the tiles' own cells: an overview of the whole at their detail, which the notice
    // an added layer gets says.
    let native = |r: &TileRead, g: &GeoTransform| {
        let (sx, sy) = r.raster.file_pixels();
        (g.pixel_width / sx, -g.pixel_height / sy)
    };
    let (nw, nh) = reads.iter().zip(&grids).map(|(r, g)| native(r, g)).fold((f64::MAX, f64::MAX), |(w, h), (a, b)| (w.min(a), h.min(b)));
    if cw > nw * 1.0001 || ch > nh * 1.0001 {
        let size = |extent: f64, cell: f64| cells(extent, cell).min(f64::from(u32::MAX)) as u32;
        raster.overview = Some((size(x1 - x0, nw), size(y0 - y1, nh)));
    }
    if !left.is_empty() {
        let listed = reads.len() + left.len();
        let mut which = left.iter().take(NAMED).map(|l| format!("{} ({})", l.name, l.why)).collect::<Vec<_>>().join("; ");
        if left.len() > NAMED {
            which.push_str(&format!("; and {} more", left.len() - NAMED));
        }
        raster.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{} of its {listed} items are not in the mosaic: {which}", left.len()),
        ));
    }
    Ok(raster)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loss::LossCode;
    use crate::raster::{ColorHint, Crs, geotiff};
    use serde_json::json;

    /// A list is told by how its name ends: a file named only `.json` or `.geojson` is a list too.
    #[test]
    fn mosaic_list_names() {
        for (name, expected) in [
            ("a.json", true),
            ("A.GeoJSON", true),
            ("/tmp/.json", true),
            (".geojson", true),
            ("a.tif", false),
            ("json", false),
            ("a.json.tif", false),
        ] {
            assert_eq!(super::super::is_mosaic_list(Path::new(name)), expected, "{name}");
        }
        let store = tempfile::Builder::new().suffix(".json").tempdir().unwrap();
        assert!(!super::super::is_mosaic_list(store.path()), "a folder, such as a Zarr store, is not a list");
    }

    /// A folder with a `tiles` folder of GeoTIFFs in it, removed when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(test: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rustgis-mosaic-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("tiles")).unwrap();
            Self(path)
        }

        /// A tile of `n` × `n` cells of 1 unit, its top-left corner at `(x, y)`, every cell `value`.
        fn tile(&self, name: &str, (x, y): (f64, f64), n: u32, value: f32, crs: Crs) {
            let gt = GeoTransform { origin_x: x, origin_y: y, pixel_width: 1.0, pixel_height: -1.0 };
            let r =
                Raster::new(name, n, n, vec![vec![value; (n * n) as usize]], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
            std::fs::write(self.0.join("tiles").join(name), geotiff::write(&r, 0).unwrap()).unwrap();
        }

        /// A 4 × 4 tile of `bands` bands, with the colour, no-data value and cell type given.
        fn tile_as(&self, name: &str, bands: usize, color: ColorHint, nodata: Option<f64>, kind: &str) {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
            let r = Raster::new(name, 4, 4, vec![vec![1.0; 16]; bands], gt, Crs::LonLat, nodata, color, kind).unwrap();
            std::fs::write(self.0.join("tiles").join(name), geotiff::write(&r, 0).unwrap()).unwrap();
        }

        fn list(&self, items: &[(&str, Value)]) -> PathBuf {
            let features: Vec<_> = items.iter().map(|(id, assets)| json!({"type": "Feature", "id": id, "assets": assets})).collect();
            let path = self.0.join("area.json");
            std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data(href: &str) -> Value {
        json!({"data": {"href": href, "type": "image/tiff; application=geotiff"}})
    }

    #[test]
    fn tiles_side_by_side_are_one_raster_the_first_winning_where_they_overlap() {
        let dir = Dir::new("side-by-side");
        dir.tile("a.tif", (0.0, 8.0), 8, 1.0, Crs::LonLat);
        dir.tile("b.tif", (8.0, 8.0), 8, 2.0, Crs::LonLat);
        // c overlaps a's right half, and is listed after it.
        dir.tile("c.tif", (4.0, 8.0), 8, 3.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles\\b.tif")), ("c", data("tiles/c.tif"))]);
        let r = read(&list, None).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (16, 8, 1));
        assert_eq!((r.transform.origin_x, r.transform.origin_y, r.transform.pixel_width), (0.0, 8.0, 1.0));
        assert_eq!(r.overview, None, "every tile at its own detail");
        // c's values under a and b differ from theirs and aren't shown, which is said.
        let said: Vec<_> = r.lost.iter().collect();
        assert!(said.len() == 1 && said[0].loss == Some(LossCode::DroppedOverlap) && said[0].text.starts_with("64 values"), "{:?}", r.lost);
        assert_eq!((r.value(0, 0, 0), r.value(0, 7, 0), r.value(0, 8, 0), r.value(0, 15, 7)), (Some(1.0), Some(1.0), Some(2.0), Some(2.0)));
        assert_eq!(r.source.as_deref(), Some(list.to_str().unwrap()));
    }

    #[test]
    fn a_gap_between_tiles_is_no_data() {
        let dir = Dir::new("gap");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("b.tif", (8.0, 4.0), 4, 2.0, Crs::LonLat);
        let r = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap();
        assert_eq!((r.width, r.height), (12, 4));
        assert_eq!((r.value(0, 2, 1), r.value(0, 5, 1), r.value(0, 9, 1)), (Some(1.0), None, Some(2.0)));
    }

    #[test]
    fn a_budget_smaller_than_the_tiles_reads_them_coarser_and_says_so() {
        let dir = Dir::new("coarse");
        dir.tile("a.tif", (0.0, 128.0), 128, 1.0, Crs::LonLat);
        dir.tile("b.tif", (128.0, 128.0), 128, 2.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]);
        let r = read_within(&list, None, TILE_FLOOR).unwrap();
        // A file with no overviews reads every other cell, or fewer.
        assert!(r.width < 256 && r.height < 128, "{} × {}", r.width, r.height);
        assert_eq!(r.overview, Some((256, 128)));
        assert_eq!((r.value(0, 0, 0), r.value(0, i64::from(r.width) - 1, 0)), (Some(1.0), Some(2.0)));
    }

    #[test]
    fn what_cannot_be_used_is_named_and_the_rest_is_kept() {
        let dir = Dir::new("left-out");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        std::fs::write(dir.0.join("tiles").join("broken.tif"), b"not a tiff").unwrap();
        let list = dir.list(&[
            ("a", data("tiles/a.tif")),
            ("web", data("https://example.org/w.tif")),
            ("net", data("\\\\server\\share\\n.tif")),
            ("png", data("tiles/p.png")),
            ("none", json!({})),
            ("broken", data("tiles/broken.tif")),
            ("missing", data("tiles/missing.tif")),
        ]);
        let r = read(&list, None).unwrap();
        assert_eq!((r.width, r.height), (4, 4));
        let notes: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).collect();
        assert_eq!(notes.len(), 1, "{:?}", r.lost);
        assert!(
            notes[0].text.contains("6 of its 7 items") && notes[0].text.contains("web address") && notes[0].text.contains("and 3 more"),
            "{}",
            notes[0].text
        );
        // Nothing usable is an error, not an empty raster.
        let only = dir.list(&[("web", data("https://example.org/w.tif"))]);
        let why = read(&only, None).unwrap_err().to_string();
        assert!(why.contains("none of its items can be read") && why.contains("web address"), "{why}");
    }

    #[test]
    fn tiles_that_do_not_agree_are_refused() {
        let dir = Dir::new("disagree");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("b.tif", (500000.0, 4.0), 4, 2.0, Crs::WebMercator);
        let why = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap_err().to_string();
        assert!(why.contains("different coordinate systems") && why.contains('a') && why.contains('b'), "{why}");
    }

    #[test]
    fn tiles_whose_colours_no_data_or_cell_types_differ_are_refused() {
        let dir = Dir::new("differ");
        let rgba = ColorHint::Rgb { alpha: true };
        let rgb = ColorHint::Rgb { alpha: false };
        let gray = ColorHint::Gray;
        let cases = [
            ((4, rgba, None, "UInt8"), (4, rgb, None, "UInt8"), "band colours"),
            ((1, gray.clone(), Some(0.0), "Float32"), (1, gray.clone(), None, "Float32"), "no-data values"),
            ((1, gray.clone(), Some(0.0), "Float32"), (1, gray.clone(), Some(-9999.0), "Float32"), "no-data values"),
            ((1, gray.clone(), None, "UInt8"), (1, gray, None, "UInt16"), "cell types"),
        ];
        for (a, b, what) in cases {
            dir.tile_as("a.tif", a.0, a.1, a.2, a.3);
            dir.tile_as("b.tif", b.0, b.1, b.2, b.3);
            let why = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap_err().to_string();
            assert!(why.contains(what), "{what}: {why}");
        }
    }

    #[test]
    fn a_span_that_divides_a_hair_over_gets_no_extra_cells() {
        let dir = Dir::new("hair");
        // -125 + 3 × 0.01, less -125, over 0.01 is 3.0000000000001137.
        let gt = GeoTransform { origin_x: -125.0, origin_y: 40.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("a", 3, 3, vec![vec![1.0; 9]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        std::fs::write(dir.0.join("tiles").join("a.tif"), geotiff::write(&r, 0).unwrap()).unwrap();
        let r = read(&dir.list(&[("a", data("tiles/a.tif"))]), None).unwrap();
        assert_eq!((r.width, r.height, r.overview), (3, 3, None));
    }

    #[test]
    fn what_reading_the_tiles_said_is_said_of_the_mosaic() {
        use tiff::encoder::{TiffEncoder, colortype};
        use tiff::tags::Tag;
        let dir = Dir::new("tile-notes");
        // Georeferenced in degrees with no coordinate system: each is read as assumed WGS 84.
        for (name, x) in [("a.tif", 7.0f64), ("b.tif", 9.0)] {
            let mut out = std::io::Cursor::new(Vec::new());
            let mut enc = TiffEncoder::new(&mut out).unwrap();
            let mut img = enc.new_image::<colortype::Gray8>(2, 2).unwrap();
            img.encoder().write_tag(Tag::ModelPixelScaleTag, &[1.0, 1.0, 0.0][..]).unwrap();
            img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, x, 47.0, 0.0][..]).unwrap();
            img.write_data(&[1u8, 2, 3, 4]).unwrap();
            std::fs::write(dir.0.join("tiles").join(name), out.into_inner()).unwrap();
        }
        let r = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap();
        let said: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(LossCode::AssumedCrs)).collect();
        assert!(r.crs_assumed && said.len() == 1 && said[0].text.starts_with("a, b: "), "{:?}", r.lost);
        // A credit the tiles carry is kept, once.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut t = Raster::new("c", 4, 4, vec![vec![1.0; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        t.copyright = Some("(c) Survey".into());
        for name in ["a.tif", "b.tif"] {
            std::fs::write(dir.0.join("tiles").join(name), geotiff::write(&t, 0).unwrap()).unwrap();
        }
        let r = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap();
        assert_eq!(r.copyright.as_deref(), Some("(c) Survey"));
        assert!(!r.crs_assumed && r.lost.iter().next().is_none(), "clean tiles: {:?}", r.lost);
    }

    #[test]
    fn tiles_that_agree_where_they_overlap_say_nothing() {
        let dir = Dir::new("agree");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("b.tif", (2.0, 4.0), 4, 1.0, Crs::LonLat);
        let r = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap();
        assert!(r.lost.iter().next().is_none(), "{:?}", r.lost);
    }

    #[test]
    fn a_data_asset_that_is_not_a_geotiff_is_not_swapped_for_another() {
        let dir = Dir::new("data-not-tiff");
        dir.tile("preview.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        let assets = json!({"data": {"href": "tiles/full.jp2"}, "visual": {"href": "tiles/preview.tif"}});
        let list = dir.list(&[("a", assets)]);
        let why = read(&list, None).unwrap_err().to_string();
        assert!(why.contains("its data asset is not a GeoTIFF"), "{why}");
        assert!(read(&list, Some("visual")).is_ok(), "named, it is read");
    }

    #[test]
    fn a_coarse_read_past_a_tiles_edge_leaves_the_next_tile_its_cells() {
        // 130 cells read every fourth is 33 cells, the last reaching 2 cells past the tile.
        let dir = Dir::new("seam");
        dir.tile("a.tif", (-130.0, 80.0), 130, 1.0, Crs::LonLat);
        dir.tile("b.tif", (0.0, 80.0), 130, 2.0, Crs::LonLat);
        let r = read_within(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None, TILE_FLOOR).unwrap();
        assert_eq!((r.width, r.transform.pixel_width), (65, 4.0));
        assert_eq!((r.value(0, 31, 5), r.value(0, 32, 5)), (Some(1.0), Some(2.0)), "the cell centred at 0 is b's");
        assert!(!r.lost.iter().any(|n| n.loss == Some(LossCode::DroppedOverlap)), "the tiles don't overlap: {:?}", r.lost);
    }

    #[test]
    fn tiles_that_count_grey_in_opposite_directions_are_refused() {
        use tiff::encoder::{TiffEncoder, colortype};
        use tiff::tags::Tag;
        let dir = Dir::new("white-is-zero");
        for (name, white) in [("a.tif", false), ("b.tif", true)] {
            let mut out = std::io::Cursor::new(Vec::new());
            let mut enc = TiffEncoder::new(&mut out).unwrap();
            if white {
                let mut img = enc.new_image::<colortype::Gray8>(4, 4).unwrap();
                img.encoder().write_tag(Tag::PhotometricInterpretation, 0u16).unwrap();
                img.encoder().write_tag(Tag::ModelPixelScaleTag, &[1.0, 1.0, 0.0][..]).unwrap();
                img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 0.0, 4.0, 0.0][..]).unwrap();
                img.write_data(&[1u8; 16]).unwrap();
            } else {
                let mut img = enc.new_image::<colortype::Gray8>(4, 4).unwrap();
                img.encoder().write_tag(Tag::ModelPixelScaleTag, &[1.0, 1.0, 0.0][..]).unwrap();
                img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, 0.0, 4.0, 0.0][..]).unwrap();
                img.write_data(&[1u8; 16]).unwrap();
            }
            std::fs::write(dir.0.join("tiles").join(name), out.into_inner()).unwrap();
        }
        let why = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap_err().to_string();
        assert!(why.contains("grey"), "{why}");
    }

    #[test]
    fn the_asset_asked_for_is_the_one_read() {
        let dir = Dir::new("asset");
        dir.tile("red.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("nir.tif", (0.0, 4.0), 4, 9.0, Crs::LonLat);
        let both = json!({"red": {"href": "tiles/red.tif"}, "nir": {"href": "tiles/nir.tif"}});
        let list = dir.list(&[("a", both)]);
        assert_eq!(read(&list, Some("red")).unwrap().value(0, 0, 0), Some(1.0));
        assert_eq!(read(&list, None).unwrap().value(0, 0, 0), Some(9.0), "the first GeoTIFF by name");
        let named = json!({"nir": {"href": "tiles/nir.tif"}, "data": {"href": "tiles/red.tif"}});
        assert_eq!(read(&dir.list(&[("a", named)]), None).unwrap().value(0, 0, 0), Some(1.0), "data first");
        let why = read(&list, Some("swir")).unwrap_err().to_string();
        assert!(why.contains("no swir asset"), "{why}");
    }

    #[test]
    fn a_list_that_is_not_an_item_collection_is_refused() {
        let dir = Dir::new("not-a-list");
        for (name, body) in [
            ("geojson.json", r#"{"type": "FeatureCollection", "features": []}"#),
            ("point.json", r#"{"type": "Feature", "geometry": null, "properties": {}}"#),
            ("junk.json", "not json"),
        ] {
            let path = dir.0.join(name);
            std::fs::write(&path, body).unwrap();
            assert!(read(&path, None).is_err(), "{name}");
        }
        assert!(read(&dir.0.join("absent.json"), None).is_err());
    }
}
