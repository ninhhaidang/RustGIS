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

/// The most bytes a list may take: what `stac.download` writes one to at most, so it reads back.
pub const MAX_LIST_BYTES: u64 = 64 << 20;
/// Tiles named in the notice of those left out; the rest are counted.
const NAMED: usize = 3;
/// Values (cells times bands) the whole is held at, at most: what a screen shows of it.
const TARGET_SAMPLES: usize = 16 << 20;
/// Values the whole grid may take, gaps between far-apart tiles included, at most (#4763): no more
/// than a raster may hold either ([`super::max_samples`]).
const MAX_WHOLE: usize = 120_000_000;
/// The least values a tile is read at, so a mosaic of very many tiles still shows each.
const TILE_FLOOR: usize = 1 << 12;
/// The most tiles a list may name: as many as the floor lets the whole budget hold, so the tiles
/// read together never take more than `TARGET_SAMPLES` values.
const MAX_TILES: usize = TARGET_SAMPLES / TILE_FLOOR;
/// Tiles from which they are read on several threads; fewer are read on one.
const THREADS_FROM: usize = 4;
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

/// What a list is parsed into: its type and, of each item, only its id and assets (#4747). An
/// item's geometry, properties and links are passed over, not held, and the items are counted as
/// they are parsed, so a list past [`MAX_TILES`] is refused before it is held.
mod parse {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use serde_json::{Map, Value};
    use std::fmt;

    #[derive(Default)]
    pub(super) struct Doc {
        pub(super) kind: Option<String>,
        pub(super) items: Option<Vec<Item>>,
        /// The "features" that stayed was past the most items.
        pub(super) over: bool,
    }

    /// An item's id and assets; another value than an object is an item with neither.
    #[derive(Default)]
    pub(super) struct Item {
        pub(super) id: Option<String>,
        pub(super) assets: Option<Map<String, Value>>,
    }

    /// The most items read before the list is refused.
    pub(super) struct Most(pub(super) usize);

    /// The error a list past its most items is refused with, told from a syntax error.
    pub(super) const TOO_MANY: &str = "more items than are read at once";

    pub(super) fn doc(text: &[u8], most: usize) -> serde_json::Result<Doc> {
        let mut de = serde_json::Deserializer::from_slice(text);
        let doc = de.deserialize_map(DocVisitor(Most(most)))?;
        de.end()?;
        if doc.over {
            return Err(serde::de::Error::custom(TOO_MANY));
        }
        Ok(doc)
    }

    struct DocVisitor(Most);

    impl<'de> Visitor<'de> for DocVisitor {
        type Value = Doc;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Doc, A::Error> {
            let mut doc = Doc::default();
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "type" => doc.kind = map.next_value::<Value>()?.as_str().map(str::to_string),
                    // The last "features" wins, as for a GeoJSON file read.
                    "features" => (doc.items, doc.over) = map.next_value_seed(Items(self.0.0))?,
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok(doc)
        }
    }

    /// The items, or `None` for a "features" that isn't a list.
    struct Items(usize);

    impl<'de> serde::de::DeserializeSeed<'de> for Items {
        type Value = (Option<Vec<Item>>, bool);
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    impl<'de> Visitor<'de> for Items {
        type Value = (Option<Vec<Item>>, bool);
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a list of items")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut items = Vec::new();
            // Past the most, the rest is counted and not kept: a later "features" may replace this
            // one, and only the one that stays is refused for its length.
            let mut over = false;
            loop {
                if items.len() == self.0 {
                    if seq.next_element::<IgnoredAny>()?.is_none() {
                        break;
                    }
                    over = true;
                } else {
                    match seq.next_element_seed(ItemSeed)? {
                        Some(item) => items.push(item),
                        None => break,
                    }
                }
            }
            if over {
                items = Vec::new();
            }
            Ok((Some(items), over))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok((None, false))
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok((None, false))
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok((None, false))
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok((None, false))
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok((None, false))
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok((None, false))
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok((None, false))
        }
    }

    struct ItemSeed;

    impl<'de> serde::de::DeserializeSeed<'de> for ItemSeed {
        type Value = Item;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Item, D::Error> {
            d.deserialize_any(self)
        }
    }

    impl<'de> Visitor<'de> for ItemSeed {
        type Value = Item;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an item")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Item, A::Error> {
            let mut item = Item::default();
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "id" => item.id = map.next_value::<Value>()?.as_str().map(str::to_string),
                    "assets" => {
                        item.assets = match map.next_value::<Value>()? {
                            Value::Object(a) => Some(a),
                            _ => None,
                        }
                    }
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok(item)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Item, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(Item::default())
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Item, E> {
            Ok(Item::default())
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Item, E> {
            Ok(Item::default())
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Item, E> {
            Ok(Item::default())
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Item, E> {
            Ok(Item::default())
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Item, E> {
            Ok(Item::default())
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Item, E> {
            Ok(Item::default())
        }
    }
}

/// The tiles a list names, and those it names that can't be used. Each item gives the asset
/// `asset` names, or its `data` asset, or its one GeoTIFF: an item of several GeoTIFFs and no
/// `data` is left out, as which is its image isn't known (#4766).
fn tiles(text: &[u8], name: &str, folder: &Path, asset: Option<&str>) -> Result<(Vec<Tile>, Vec<LeftOut>)> {
    let doc = parse::doc(text, MAX_TILES).map_err(|e| {
        if e.to_string().starts_with(parse::TOO_MANY) {
            bad(name, format!("it lists more than the {MAX_TILES} items read at once"))
        } else {
            bad(name, format!("not a readable list ({e})"))
        }
    })?;
    let features = doc
        .items
        .filter(|_| doc.kind.as_deref() == Some("FeatureCollection"))
        .ok_or_else(|| bad(name, "not a STAC ItemCollection (it has no list of items)"))?;
    let (mut found, mut left) = (Vec::new(), Vec::new());
    for (i, feature) in features.into_iter().enumerate() {
        let id = feature.id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map_or_else(|| format!("item {}", i + 1), str::to_string);
        let href_of = |a: &Value| a.get("href").and_then(Value::as_str).map(str::trim).filter(|h| !h.is_empty()).map(str::to_string);
        let assets = feature.assets.as_ref();
        let data = assets.and_then(|a| a.get("data")).and_then(href_of);
        let href = match (assets, asset) {
            (Some(assets), Some(key)) => assets.get(key).and_then(href_of),
            // Another GeoTIFF of an item whose data isn't one is often its preview: not read unasked.
            (Some(_), None) if data.as_ref().is_some_and(|h| !is_tiff(h)) => {
                left.push(LeftOut { name: id, why: "its data asset is not a GeoTIFF: give asset to read another".into() });
                continue;
            }
            (Some(_), None) if data.is_some() => data,
            (Some(assets), None) => {
                let tiffs: Vec<(&String, String)> =
                    assets.iter().filter_map(|(key, a)| href_of(a).filter(|h| is_tiff(h)).map(|h| (key, h))).collect();
                if let [(_, href)] = tiffs.as_slice() {
                    Some(href.clone())
                } else if tiffs.len() > 1 {
                    let keys = tiffs.iter().take(NAMED).map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", ");
                    let why = format!("it has {} GeoTIFF assets ({keys}) and none named data: give asset to choose one", tiffs.len());
                    left.push(LeftOut { name: id, why });
                    continue;
                } else {
                    None
                }
            }
            (None, _) => None,
        };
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
/// item (else its `data` asset or its one GeoTIFF). A tile that can't be read is said and left out;
/// tiles in different coordinate systems, or whose bands, colours, no-data values, cell types, bit
/// depths, scales or band descriptions differ, are refused: the whole has one of each.
///
/// The tiles are read on several threads when there are enough of them, giving the same raster as
/// one thread. Cancel is looked at between tiles. The list's parse (up to `MAX_LIST_BYTES`) and one
/// tile's read are each a single step that isn't stopped part way.
pub(crate) fn read(path: &Path, asset: Option<&str>) -> Result<Raster> {
    read_within(path, asset, TARGET_SAMPLES.min(super::max_samples()))
}

pub(crate) fn read_within(path: &Path, asset: Option<&str>, budget: usize) -> Result<Raster> {
    read_on(path, asset, budget, None)
}

/// The threads to read `tiles` tiles on, each taking up to `each` values at a time: `asked` when
/// given, else one below [`THREADS_FROM`] tiles and the user's setting above. No more than the
/// scratch memory affords ([`crate::memory::thread_scratch`]) beyond the first thread's: a tile
/// read is held as 8-byte values while it is placed, whatever its cell type.
fn threads_for(tiles: usize, each: usize, asked: Option<usize>) -> usize {
    let wanted = asked.unwrap_or_else(|| if tiles < THREADS_FROM { 1 } else { crate::threads::for_items(tiles) });
    let scratch = each.saturating_mul(std::mem::size_of::<f64>());
    wanted.min(1 + crate::memory::thread_scratch() / scratch.max(1)).clamp(1, tiles.max(1))
}

/// [`read_within`] on `threads` threads, or as many as the tiles call for.
fn read_on(path: &Path, asset: Option<&str>, budget: usize, threads: Option<usize>) -> Result<Raster> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mosaic").to_string();
    crate::open_guard::check(path)?;
    // Not a pipe, whose opening would wait with no Cancel (#4766).
    if !std::fs::metadata(path)?.is_file() {
        return Err(bad(&name, "the list is not a regular file"));
    }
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
    let threads = threads_for(found.len(), each, threads);
    crate::progress::begin(found.len());
    let mut reads: Vec<TileRead> = Vec::with_capacity(found.len());
    for (tile, read) in found.iter().zip(read_tiles(&found, path, whole, each, threads)?) {
        match read {
            Ok(Some(part)) => reads.push(TileRead { name: tile.name.clone(), full: part.full, raster: part.raster }),
            Ok(None) => left.push(LeftOut { name: tile.name.clone(), why: "it is not a GeoTIFF this can read in parts".into() }),
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => left.push(LeftOut { name: tile.name.clone(), why: e.to_string() }),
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
        // The whole is drawn and described as the first tile is (#4766).
        if r.raster.sample_bits != first.raster.sample_bits {
            return Err(differs("bit depths (1-bit black and white in one and not in the other)"));
        }
        // Scales applied, and those given and not yet applied, which the whole keeps to apply.
        let pending = |r: &Raster| r.scales.iter().map(|s| s.as_ref().map(|(s, _)| *s)).collect::<Vec<_>>();
        if r.raster.in_physical_units != first.raster.in_physical_units
            || r.raster.applied_scales != first.raster.applied_scales
            || pending(&r.raster) != pending(&first.raster)
        {
            return Err(differs("scales or offsets for their values"));
        }
        let described = |b: &super::Band| (b.name.clone(), b.rgb_channel, b.wavelength.map(f64::to_bits), b.classes.clone());
        if r.raster.bands.iter().map(described).ne(first.raster.bands.iter().map(described)) {
            return Err(differs("band descriptions (names, colour channels, wavelengths or class names)"));
        }
    }
    join(&name, path, reads, left)
}

/// Reads each tile on up to `threads` threads, giving the reads in the order of the tiles
/// whichever finishes first, so the mosaic is the same on any number. Counts a tile as each is
/// read; a Cancel stops every thread. The threads carry the run's guard, which checks each tile as
/// the list would be (the list chooses them: #4795), and record the files they open as its inputs.
fn read_tiles(found: &[Tile], list: &Path, whole: Part, each: usize, threads: usize) -> Result<Vec<Result<Option<super::PartRead>>>> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<Result<Option<super::PartRead>>>>> = Mutex::new(found.iter().map(|_| None).collect());
    let inputs = Mutex::new(Vec::new());
    let (probe, guard, capture) = (crate::progress::current(), crate::open_guard::current(), crate::provenance::active());
    // Each tile's own decoding may start threads: they share the count with the tile threads.
    let share = (crate::threads::max() / threads.max(1)).max(1);
    let scratch = (crate::memory::thread_scratch() / threads.max(1)).max(1);
    let work_on_tiles = || {
        let _probe = crate::progress::install(probe.clone());
        crate::open_guard::with_guard(guard.clone(), || {
            let capture = capture.then(crate::provenance::Capture::start);
            while crate::progress::check().is_ok() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(tile) = found.get(i) else { break };
                // The tile's own progress would restart the count: it still stops on Cancel.
                let read = crate::progress::without_counting(|| -> Result<Option<super::PartRead>> {
                    crate::open_guard::check_named_by(&tile.path, list)?;
                    super::read_tile_part(&tile.path, list, whole, each)
                });
                let cancelled = matches!(read, Err(DataError::Cancelled));
                if let Ok(mut slots) = slots.lock()
                    && let Some(slot) = slots.get_mut(i)
                {
                    *slot = Some(read);
                }
                if cancelled || crate::progress::step(1).is_err() {
                    break;
                }
            }
            if let (Some(capture), Ok(mut all)) = (capture, inputs.lock()) {
                all.extend(capture.inputs());
            }
        });
    };
    let work = || crate::threads::within_share(share, scratch, work_on_tiles);
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        work();
        for h in others {
            if let Err(p) = h.join() {
                std::panic::resume_unwind(p);
            }
        }
    });
    crate::provenance::record(inputs.into_inner().unwrap_or_default());
    // A Cancel that came after the last tile was taken, which no thread may have seen.
    crate::progress::check()?;
    let slots = slots.into_inner().map_err(|_| DataError::Format("a tile's read was lost (a thread failed)".into()))?;
    Ok(slots.into_iter().map(|s| s.unwrap_or_else(|| Err(DataError::Format("its read was lost (a thread failed)".into())))).collect())
}

/// How many cells of `cell` cover `extent`. A millionth of a cell over a whole number is the
/// arithmetic's, not a cell: -125 + 3 × 0.01, less -125, over 0.01 is 3.0000000000001137.
fn cells(extent: f64, cell: f64) -> f64 {
    (extent / cell - 1e-6).ceil()
}

/// The tiles read, laid on one grid: the coarsest cell size any was read at, from the top-left
/// corner of the tiles' union; the first tile with a value in a cell gives it. A tile no cell's
/// centre lands in, much smaller than the cells, is named with those left out (#4766).
fn join(name: &str, path: &Path, reads: Vec<TileRead>, mut left: Vec<LeftOut>) -> Result<Raster> {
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
    let limit = MAX_WHOLE.min(super::max_samples());
    if !(w >= 1.0 && h >= 1.0 && w <= f64::from(u32::MAX) && h <= f64::from(u32::MAX) && w * h * bands as f64 <= limit as f64) {
        return Err(bad(
            name,
            format!(
                "the tiles span {w} × {h} cells of {cw}, past the {limit} values a mosaic holds at once: list fewer tiles, or tiles nearer together"
            ),
        ));
    }
    let (w, h) = (w as u32, h as u32);
    let nodata = first.nodata;
    let fill = nodata.map_or(f32::NAN, |v| v as f32);
    let mut out: Vec<Vec<f32>> = (0..bands).map(|_| super::filled(w as usize, h as usize, fill)).collect::<Result<_>>()?;
    let rows_per_look = (PIECE / (w as usize).max(1)).max(1);
    // Values of later tiles that differ from the one already in their cell, and so aren't shown.
    let mut covered = 0u64;
    crate::progress::begin(reads.len().saturating_mul(h as usize));
    let mut shown = vec![false; reads.len()];
    for (((r, g), b), shown) in reads.iter().zip(&grids).zip(&bounds).zip(shown.iter_mut()) {
        // The rows and columns of the whole this tile covers.
        let c_from = (((g.origin_x - x0) / cw).floor().max(0.0) as usize).min(w as usize);
        let c_to = (((g.origin_x + f64::from(r.raster.width) * g.pixel_width - x0) / cw).ceil().max(0.0) as usize).min(w as usize);
        let r_from = (((y0 - g.origin_y) / ch).floor().max(0.0) as usize).min(h as usize);
        let r_to = (((y0 - (g.origin_y + f64::from(r.raster.height) * g.pixel_height)) / ch).ceil().max(0.0) as usize).min(h as usize);
        // A cell the tile's alpha draws see-through has no value in its colour and alpha bands, as in
        // Mosaic Rasters, so it doesn't cover the tiles below (#6402).
        let hidden = r.raster.color.alpha(bands).and_then(|(a, colour)| Some((a, r.raster.see_through_cells(colour.start)?, colour)));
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
                    *shown = true;
                    let (at, from) = (row * w as usize + col, src_row * r.raster.width as usize + src_col as usize);
                    let clear = hidden.as_ref().filter(|(_, hidden, _)| hidden(from));
                    for (i, (o, b)) in out.iter_mut().zip(&r.raster.bands).enumerate() {
                        if clear.is_some_and(|(a, _, colour)| i == *a || colour.contains(&i)) {
                            continue;
                        }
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
    // As the tiles are, which agree (#4766): a 1-bit tile's black and white, and the scales applied.
    raster.sample_bits = first.sample_bits;
    raster.in_physical_units = first.in_physical_units;
    raster.applied_scales.clone_from(&first.applied_scales);
    raster.scales.clone_from(&first.scales);
    raster.say_unscaled();
    raster.source = Some(path.display().to_string());
    // These stay in `reads`: the count of items listed takes them out of one of the two.
    let hidden = shown.iter().filter(|shown| !**shown).count();
    for (r, _) in reads.iter().zip(&shown).filter(|(_, shown)| !**shown) {
        left.push(LeftOut { name: r.name.clone(), why: "it is smaller than one of the mosaic's cells, so no cell shows it".into() });
    }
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
            // Scales not applied are the whole's, said once by it.
            if r.raster.unscaled_said.contains(&note.text) {
                continue;
            }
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
        let listed = reads.len() + left.len() - hidden;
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

    /// The see-through collar of the first tile leaves its cells to the next, and isn't counted among
    /// the values that differ.
    #[test]
    fn a_see_through_cell_does_not_cover_the_tiles_below() {
        let dir = Dir::new("collar");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        for (name, red, alpha) in [("a.tif", [9.0, 0.0, 0.0], [255.0, 0.0, 0.0]), ("b.tif", [9.0, 7.0, 0.0], [255.0, 255.0, 0.0])] {
            let bands = vec![red.to_vec(), red.to_vec(), red.to_vec(), alpha.to_vec()];
            let r = Raster::new(name, 3, 1, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "UInt8").unwrap();
            std::fs::write(dir.0.join("tiles").join(name), geotiff::write(&r, 0).unwrap()).unwrap();
        }
        let r = read(&dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]), None).unwrap();
        assert_eq!((r.value(0, 0, 0), r.value(0, 1, 0), r.value(3, 1, 0)), (Some(9.0), Some(7.0), Some(255.0)));
        let hidden = r.see_through_cells(0).unwrap();
        assert_eq!([0, 1, 2].map(hidden), [false, false, true]);
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        // A file of it is 8-bit still, and as see-through there.
        let file = geotiff::read(std::io::Cursor::new(geotiff::write(&r, 0).unwrap()), "whole").unwrap();
        assert_eq!((file.data_type.as_str(), &file.bands[3].data[..]), ("UInt8", &[255.0, 255.0, 0.0][..]));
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
        // Two GeoTIFFs and no data asset: which is its image isn't known (#4766).
        let why = read(&list, None).unwrap_err().to_string();
        assert!(why.contains("2 GeoTIFF assets (nir, red) and none named data: give asset"), "{why}");
        let one = json!({"nir": {"href": "tiles/nir.tif"}, "thumbnail": {"href": "tiles/nir.png"}});
        assert_eq!(read(&dir.list(&[("a", one)]), None).unwrap().value(0, 0, 0), Some(9.0), "its one GeoTIFF");
        let named = json!({"nir": {"href": "tiles/nir.tif"}, "data": {"href": "tiles/red.tif"}});
        assert_eq!(read(&dir.list(&[("a", named)]), None).unwrap().value(0, 0, 0), Some(1.0), "data first");
        let why = read(&list, Some("swir")).unwrap_err().to_string();
        assert!(why.contains("no swir asset"), "{why}");
        // The key as given: " red " isn't red.
        let why = read(&list, Some(" red ")).unwrap_err().to_string();
        assert!(why.contains("no  red  asset"), "{why}");
    }

    /// A list that isn't a regular file is refused before it is opened: a pipe's opening would
    /// wait with no Cancel (#4766).
    #[test]
    fn a_list_that_is_not_a_regular_file_is_refused() {
        let dir = Dir::new("list-folder");
        let folder = dir.0.join("store.json");
        std::fs::create_dir_all(&folder).unwrap();
        let why = read(&folder, None).unwrap_err().to_string();
        assert!(why.contains("not a regular file"), "{why}");
    }

    /// Only the items' ids and assets are held: their geometry and properties are passed over, and
    /// a list of more items than are read is refused as it is parsed (#4747).
    #[test]
    fn a_list_is_parsed_for_its_items_ids_and_assets() {
        let dir = Dir::new("parse");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        let ring: Vec<_> = (0..1000).map(|i| json!([f64::from(i) * 0.001, 0.0])).collect();
        let list = json!({"type": "FeatureCollection", "stac_version": "1.0.0", "features": [
            {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [ring]}, "properties": {"datetime": null}, "links": [], "id": "a", "assets": data("tiles/a.tif")},
            "not an item"
        ], "links": []});
        let path = dir.0.join("big.json");
        std::fs::write(&path, list.to_string()).unwrap();
        let r = read(&path, None).unwrap();
        assert_eq!((r.width, r.height), (4, 4));
        assert!(r.lost.iter().any(|n| n.text.contains("1 of its 2 items") && n.text.contains("item 2")), "{:?}", r.lost);
        let many: Vec<_> = (0..=MAX_TILES).map(|_| json!({})).collect();
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": many}).to_string()).unwrap();
        let why = read(&path, None).unwrap_err().to_string();
        assert!(why.contains(&format!("more than the {MAX_TILES} items")), "{why}");
        // The last "features" wins.
        std::fs::write(
            &path,
            r#"{"features": [], "type": "FeatureCollection", "features": [{"id": "a", "assets": {"data": {"href": "tiles/a.tif"}}}]}"#,
        )
        .unwrap();
        assert!(read(&path, None).is_ok());
    }

    /// Tiles whose bit depths, scales or band descriptions differ are refused; tiles that share a
    /// scale not yet applied give it to the whole, which applies it as a tile would (#4766).
    #[test]
    fn tiles_whose_scales_or_band_descriptions_differ_are_refused() {
        let dir = Dir::new("scales");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("b.tif", (4.0, 4.0), 4, 1.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]);
        let side = |name: &str, band: &str| {
            std::fs::write(
                dir.0.join("tiles").join(format!("{name}.aux.xml")),
                format!("<PAMDataset><PAMRasterBand band=\"1\">{band}</PAMRasterBand></PAMDataset>"),
            )
            .unwrap();
        };
        side("a.tif", "<Scale>2</Scale>");
        side("b.tif", "<Scale>2</Scale>");
        let mut r = read(&list, None).unwrap();
        assert_eq!(r.pending_scales().iter().flatten().count(), 1);
        assert_eq!(
            r.lost.iter().filter(|n| n.text.contains("not applied") || n.text.contains("isn't applied")).count(),
            1,
            "said once: {:?}",
            r.lost
        );
        r.to_physical();
        assert_eq!(r.value(0, 0, 0), Some(2.0));
        side("b.tif", "<Scale>3</Scale>");
        let why = read(&list, None).unwrap_err().to_string();
        assert!(why.contains("scales or offsets"), "{why}");
        side("a.tif", "<Description>red</Description>");
        side("b.tif", "<Description>green</Description>");
        let why = read(&list, None).unwrap_err().to_string();
        assert!(why.contains("band descriptions"), "{why}");
    }

    /// A tile much smaller than the mosaic's cells, which no cell's centre lands in, is named with
    /// the tiles left out (#4766).
    #[test]
    fn a_tile_no_cell_shows_is_named() {
        let dir = Dir::new("tiny");
        dir.tile("big.tif", (0.0, 128.0), 128, 1.0, Crs::LonLat);
        // One cell, between the big tile's coarse cells' centres once it is read every few cells.
        let gt = GeoTransform { origin_x: 200.0, origin_y: 128.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("tiny", 1, 1, vec![vec![5.0]], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        std::fs::write(dir.0.join("tiles").join("tiny.tif"), geotiff::write(&r, 0).unwrap()).unwrap();
        let list = dir.list(&[("big", data("tiles/big.tif")), ("tiny", data("tiles/tiny.tif"))]);
        let r = read_within(&list, None, TILE_FLOOR).unwrap();
        assert!(
            r.lost
                .iter()
                .any(|n| n.loss == Some(LossCode::DroppedFeature) && n.text.contains("tiny (it is smaller than one of the mosaic's cells")),
            "{:?}",
            r.lost
        );
        // Said of the two items listed, not three.
        assert!(r.lost.iter().any(|n| n.text.contains("1 of its 2 items")), "{:?}", r.lost);
        // Tiles that each show leave nothing out.
        let r = read(&dir.list(&[("big", data("tiles/big.tif"))]), None).unwrap();
        assert!(r.lost.iter().next().is_none(), "{:?}", r.lost);
    }

    /// A list past the most items is refused only when the "features" that stays is: a later one
    /// replaces an earlier, as for a GeoJSON read.
    #[test]
    fn the_item_limit_applies_to_the_features_that_stay() {
        let long = r#"{"type":"FeatureCollection","features":[{},{},{}],"features":[{"id":"a"}]}"#;
        assert_eq!(parse::doc(long.as_bytes(), 2).unwrap().items.map(|i| i.len()), Some(1));
        let last = r#"{"type":"FeatureCollection","features":[{"id":"a"}],"features":[{},{},{}]}"#;
        assert!(parse::doc(last.as_bytes(), 2).err().is_some_and(|e| e.to_string().starts_with(parse::TOO_MANY)));
    }

    /// A `crs` given for a list is said to be ignored; none given, nothing said (#4763).
    #[test]
    fn a_crs_given_for_a_list_is_said_to_be_ignored() {
        let dir = Dir::new("crs-ignored");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif"))]);
        let said = |crs: Option<&str>| {
            let r = super::super::read_path_with_placing_in(&list, None, crs, false, false).unwrap();
            r.lost.iter().any(|n| n.text.contains("crs was ignored"))
        };
        // A blank asset is unset: the default is read, not a key of spaces.
        assert!(super::super::read_path_with_placing_in(&list, Some("  "), None, false, false).is_ok());
        assert!(said(Some("EPSG:3857")));
        assert!(!said(None) && !said(Some("  ")));
    }

    /// A tile with a world file beside it is read by its tags, with the world file compared; one
    /// placed only by its world file is left out with why (#4763).
    #[test]
    fn a_tile_with_a_world_file_is_read_and_its_world_file_compared() {
        let dir = Dir::new("world");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        dir.tile("b.tif", (4.0, 4.0), 4, 2.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif")), ("b", data("tiles/b.tif"))]);
        // b's world file agrees with its tags (centre of its top-left cell).
        std::fs::write(dir.0.join("tiles").join("b.tfw"), "1\n0\n0\n-1\n4.5\n3.5\n").unwrap();
        let r = read(&list, None).unwrap();
        assert_eq!((r.width, r.value(0, 5, 0)), (8, Some(2.0)));
        assert!(r.lost.iter().next().is_none(), "{:?}", r.lost);
        // One that places it elsewhere is said; its tags place it.
        std::fs::write(dir.0.join("tiles").join("b.tfw"), "1\n0\n0\n-1\n100.5\n3.5\n").unwrap();
        let r = read(&list, None).unwrap();
        assert_eq!(r.width, 8);
        assert!(r.lost.iter().any(|n| n.text.starts_with("b: ") && n.text.contains("places it differently")), "{:?}", r.lost);
    }

    /// The threads are held to the scratch memory: tiles that each take more than it affords are read
    /// one at a time, small ones on all the threads asked for, and never more than there are tiles.
    #[test]
    fn the_threads_are_held_to_the_scratch_memory() {
        let huge = 1usize << 31;
        assert_eq!(threads_for(100, huge, Some(8)), 1);
        assert_eq!(threads_for(100, 1000, Some(8)), 8);
        assert_eq!(threads_for(3, 1000, Some(8)), 3);
        assert_eq!(threads_for(0, 1000, Some(8)), 1);
        assert_eq!(threads_for(2, 1000, None), 1, "below the tile count threads start from, one thread");
    }

    /// The tiles read on several threads make the same mosaic as on one (#4747).
    #[test]
    fn the_threads_make_the_same_mosaic_as_one() {
        let dir = Dir::new("threads");
        let mut items = Vec::new();
        for i in 0..8 {
            let name = format!("t{i}.tif");
            dir.tile(&name, (f64::from(i) * 3.0, 8.0), 8, f32::from(u8::try_from(i).unwrap()), Crs::LonLat);
            items.push((format!("t{i}"), data(&format!("tiles/{name}"))));
        }
        let items: Vec<(&str, Value)> = items.iter().map(|(n, v)| (n.as_str(), v.clone())).collect();
        let list = dir.list(&items);
        let one = read_on(&list, None, TARGET_SAMPLES, Some(1)).unwrap();
        let four = read_on(&list, None, TARGET_SAMPLES, Some(4)).unwrap();
        assert_eq!((one.width, one.height), (four.width, four.height));
        assert_eq!(one.bands[0].data, four.bands[0].data);
        let said = |r: &Raster| r.lost.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        assert_eq!(said(&one), said(&four));
    }

    /// A run's guard checks each tile as it checks the list, which chooses them (#4795).
    #[test]
    fn a_guarded_run_checks_each_tile_as_the_list() {
        let dir = Dir::new("guarded");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        let list = dir.list(&[("a", data("tiles/a.tif"))]);
        let protected = std::fs::canonicalize(dir.0.join("tiles")).unwrap();
        let guard = crate::open_guard::Guard::new(vec![protected], std::slice::from_ref(&list), "run it yourself");
        let why = crate::open_guard::with_guard(Some(guard), || read(&list, None)).unwrap_err().to_string();
        assert!(why.contains("RustGIS's own settings"), "{why}");
        let open = crate::open_guard::Guard::new(vec![dir.0.join("elsewhere")], std::slice::from_ref(&list), "run it yourself");
        assert!(crate::open_guard::with_guard(Some(open), || read(&list, None)).is_ok());
    }

    /// A tile's world file that links into a protected folder is refused, as the list would be, and
    /// nothing of what it holds is said (#4795). A valid world file beside the refused one doesn't
    /// hide it.
    #[cfg(unix)]
    #[test]
    fn a_world_file_linked_into_a_protected_folder_is_refused_and_not_said() {
        let dir = Dir::new("world-guarded");
        dir.tile("a.tif", (0.0, 4.0), 4, 1.0, Crs::LonLat);
        let secret = dir.0.join("secret");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("w.txt"), "SECRETWORD is not a number\n").unwrap();
        let tiles = dir.0.join("tiles");
        std::os::unix::fs::symlink(secret.join("w.txt"), tiles.join("a.tfw")).unwrap();
        std::fs::write(tiles.join("a.wld"), "1\n0\n0\n-1\n0.5\n3.5\n").unwrap();
        let list = dir.list(&[("a", data("tiles/a.tif"))]);
        let guard =
            crate::open_guard::Guard::new(vec![std::fs::canonicalize(&secret).unwrap()], std::slice::from_ref(&list), "run it yourself");
        let why = crate::open_guard::with_guard(Some(guard), || read(&list, None)).unwrap_err().to_string();
        assert!(why.contains("RustGIS's own settings") && !why.contains("SECRETWORD"), "{why}");
        // Not guarded: the same tile reads, the world file saying what it is.
        let open = crate::open_guard::Guard::new(vec![dir.0.join("elsewhere")], std::slice::from_ref(&list), "run it yourself");
        assert!(crate::open_guard::with_guard(Some(open), || read(&list, None)).is_ok());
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
