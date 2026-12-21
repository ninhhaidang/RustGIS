//! Virtual point clouds (`.vpc`): a STAC-style FeatureCollection listing the LAS/LAZ tiles of one
//! dataset, as PDAL writes it (<https://github.com/PDAL/wrench/blob/main/vpc-spec.md>), read as one
//! point cloud. Each tile's coordinate system and point count come from its own header; of the
//! list only each tile's address is needed. Tiles are files on this computer: web and network
//! addresses aren't read.

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::lidar::{Cloud, MAX_POINTS};
use crate::loss::{LossCode, Note};
use crate::raster::Crs;
use crate::{DataError, Dataset, Field, FieldType, GeometryType, ReadReport, Result, Value};
use rustgis_geom::Coord;

/// What a `.vpc` given as bytes (an upload, a download) is told: its tiles aren't with it.
pub const NEEDS_ITS_TILES: &str = "a virtual point cloud (.vpc) names tile files on this computer, which an upload or a download doesn't bring: add the .vpc by its path (desktop, command line and Python)";

/// The most bytes a list may take, and the most tiles it may name.
const MAX_VPC_BYTES: u64 = 64 << 20;
const MAX_TILES: usize = 10_000;

/// Tiles named in the notice of those left out; the rest are counted.
const NAMED: usize = 3;

/// Whether a file name is a virtual point cloud's (`.vpc`).
pub fn is_vpc_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".vpc")
}

/// Whether a path is read as a point cloud: a LAS or LAZ file, or a list of them.
pub fn is_cloud_path(path: &str) -> bool {
    crate::lidar::is_lidar_name(path) || is_vpc_name(path)
}

/// A tile the list names.
struct Tile {
    /// Its file name, for notices.
    name: String,
    path: PathBuf,
    /// The list's point count, 0 when it gives none.
    listed: u64,
}

/// A tile that isn't shown, why, and how many points the list says it has (at least one, so the
/// cloud is never taken as read whole).
struct LeftOut {
    name: String,
    why: String,
    points: u64,
}

fn bad(name: &str, what: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("{name}: {what}"))
}

/// The file a tile's address names, relative to the list's folder. Writers give relative paths
/// that climb out of that folder, Windows separators and absolute paths, so all are taken; a web
/// address or a network path is not (opening one would send a request the user didn't ask for).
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

/// A list's features as they are parsed: only what [`tiles`] reads of each is kept, and no more
/// than [`MAX_TILES`] of them, so a hostile list can't grow a tree of values far past its size.
mod parse {
    use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
    use std::fmt;
    use std::marker::PhantomData;

    /// What a JSON object gives, field by field; anything else is taken as an empty one.
    pub(super) trait Keys: Default {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error>;
    }

    /// An object read through [`Keys`], or the default for a value that isn't one.
    pub(super) struct Lenient<T>(pub(super) T);

    /// A number, a string: `None` for a value of another kind.
    pub(super) struct Num(pub(super) Option<u64>);
    pub(super) struct Text(pub(super) Option<String>);

    /// Reads past a value of another kind, keeping nothing.
    macro_rules! other_kinds {
        ($out:expr) => {
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok($out)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok($out)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok($out)
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok($out)
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok($out)
            }
        };
    }

    struct ObjectOf<T>(PhantomData<T>);

    impl<'de, T: Keys> Visitor<'de> for ObjectOf<T> {
        type Value = Lenient<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON value")
        }
        other_kinds!(Lenient(T::default()));
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Lenient(T::default()))
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Lenient(T::default()))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = T::default();
            while let Some(key) = map.next_key::<String>()? {
                out.take(&key, &mut map)?;
            }
            Ok(Lenient(out))
        }
    }

    impl<'de, T: Keys> Deserialize<'de> for Lenient<T> {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(ObjectOf(PhantomData))
        }
    }

    struct NumVisitor;

    impl<'de> Visitor<'de> for NumVisitor {
        type Value = Num;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON value")
        }
        other_kinds!(Num(None));
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Num(Some(v)))
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Num(None))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Num(None))
        }
    }

    impl<'de> Deserialize<'de> for Num {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(NumVisitor)
        }
    }

    struct TextVisitor;

    impl<'de> Visitor<'de> for TextVisitor {
        type Value = Text;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON value")
        }
        other_kinds!(Text(None));
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Text(None))
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Text(Some(v.trim().to_string())))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Text(None))
        }
    }

    impl<'de> Deserialize<'de> for Text {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(TextVisitor)
        }
    }

    /// The list: its features, if it has a list of them.
    #[derive(Default)]
    pub(super) struct Doc {
        pub(super) features: Option<Features>,
    }

    impl Keys for Doc {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            if key == "features" {
                self.features = map.next_value::<Option<Features>>()?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    /// The first [`super::MAX_TILES`] features, and how many there are in all.
    pub(super) struct Features {
        pub(super) kept: Vec<Feature>,
        pub(super) count: usize,
    }

    struct FeaturesVisitor;

    impl<'de> Visitor<'de> for FeaturesVisitor {
        type Value = Option<Features>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a JSON value")
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
            let mut kept = Vec::new();
            while kept.len() < super::MAX_TILES {
                match seq.next_element::<Lenient<Feature>>()? {
                    Some(f) => kept.push(f.0),
                    None => return Ok(Some(Features { count: kept.len(), kept })),
                }
            }
            // Past the limit the rest are only counted, for the refusal.
            let mut count = kept.len();
            while seq.next_element::<IgnoredAny>()?.is_some() {
                count = count.saturating_add(1);
            }
            Ok(Some(Features { kept, count }))
        }
    }

    impl<'de> Deserialize<'de> for Features {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(FeaturesVisitor)?.ok_or_else(|| serde::de::Error::custom("not a list"))
        }
    }

    /// Of one feature: the point count its properties give, and the address of its `data` asset
    /// and of the first asset that is a LAS or LAZ file.
    #[derive(Default)]
    pub(super) struct Feature {
        pub(super) listed: u64,
        pub(super) data: Option<String>,
        pub(super) lidar: Option<String>,
    }

    impl Keys for Feature {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            match key {
                "properties" => self.listed = map.next_value::<Lenient<Properties>>()?.0.listed,
                "assets" => {
                    let assets = map.next_value::<Lenient<Assets>>()?.0;
                    (self.data, self.lidar) = (assets.data, assets.lidar);
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub(super) struct Properties {
        listed: u64,
    }

    impl Keys for Properties {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            if key == "pc:count" {
                self.listed = map.next_value::<Num>()?.0.unwrap_or(0);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub(super) struct Assets {
        data: Option<String>,
        lidar: Option<String>,
    }

    impl Keys for Assets {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            // An empty address is none, so another asset that is a LAS or LAZ file stands in.
            let Some(href) = map.next_value::<Lenient<Asset>>()?.0.href.filter(|h| !h.is_empty()) else { return Ok(()) };
            // A LAS or LAZ asset is read before a `data` asset that isn't one (a web address, a
            // .json): `data` first among them.
            if crate::lidar::is_lidar_name(&href) && (key == "data" || self.lidar.is_none()) {
                self.lidar = Some(href.clone());
            }
            if key == "data" {
                self.data = Some(href);
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub(super) struct Asset {
        href: Option<String>,
    }

    impl Keys for Asset {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            if key == "href" {
                self.href = map.next_value::<Text>()?.0;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }
}

/// A tile's name for notices: the last part of its address, without a web address's query or
/// fragment (a presigned address's signature is in its query).
fn short_name(href: &str) -> String {
    let path = if href.contains("://") { href.split(['?', '#']).next().unwrap_or(href) } else { href };
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// The tiles a list names, and those it names that can't be opened. The list is parsed in one
/// step (at most [`MAX_VPC_BYTES`]) that doesn't look at Cancel.
fn tiles(text: &[u8], name: &str, folder: &Path) -> Result<(Vec<Tile>, Vec<LeftOut>)> {
    let doc: parse::Lenient<parse::Doc> = serde_json::from_slice(text).map_err(|e| bad(name, format!("not a readable .vpc ({e})")))?;
    let features = doc.0.features.ok_or_else(|| bad(name, "not a virtual point cloud (it has no list of features)"))?;
    if features.count > MAX_TILES {
        return Err(bad(name, format!("it lists {} tiles, more than the {MAX_TILES} read at once", features.count)));
    }
    let (mut found, mut left) = (Vec::new(), Vec::new());
    for (i, feature) in features.kept.into_iter().enumerate() {
        let listed = feature.listed;
        let Some(href) = feature.lidar.or(feature.data).filter(|h| !h.is_empty()) else {
            left.push(LeftOut { name: format!("tile {}", i + 1), why: "it names no file".into(), points: listed.max(1) });
            continue;
        };
        let short = short_name(&href);
        match local(&href, folder) {
            Ok(_) if !crate::lidar::is_lidar_name(&href) => {
                left.push(LeftOut { name: short, why: "not a LAS or LAZ file".into(), points: listed.max(1) });
            }
            Ok(path) => found.push(Tile { name: short, path, listed }),
            Err(why) => left.push(LeftOut { name: short, why: why.into(), points: listed.max(1) }),
        }
    }
    Ok((found, left))
}

/// Refuses a path that isn't a regular file, before it is opened: opening a named pipe waits for a
/// writer, and Cancel can't end that.
fn regular(path: &Path) -> Result<()> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(DataError::Format("not a file".into()));
    }
    Ok(())
}

/// A tile's header: its point count, and whether its points have colours.
fn header_of(path: &Path) -> Result<(u64, bool)> {
    regular(path)?;
    let mut head = Vec::with_capacity(375);
    std::fs::File::open(path)?.take(375).read_to_end(&mut head)?;
    let h = crate::lidar::header(&head)?;
    Ok((h.count, crate::lidar::has_colour(h.format)))
}

/// One kind of notice the tiles gave: the first tile's, and how many tiles gave it.
struct Said {
    loss: Option<LossCode>,
    /// The words without their numbers, which differ from tile to tile.
    kind: String,
    tile: String,
    text: String,
    tiles: usize,
}

fn keep(said: &mut Vec<Said>, tile: &str, note: Note) {
    let prefix = format!("{tile}: ");
    let text = note.text.strip_prefix(&prefix).map(str::to_string).unwrap_or(note.text);
    let kind: String = text.chars().filter(|c| !c.is_ascii_digit()).collect();
    match said.iter_mut().find(|s| s.loss == note.loss && s.kind == kind) {
        Some(s) => s.tiles += 1,
        None => said.push(Said { loss: note.loss, kind, tile: tile.to_string(), text, tiles: 1 }),
    }
}

/// Reads the tiles a `.vpc` lists as one display cloud, sharing [`MAX_POINTS`] among them by their
/// point counts. `crs` overrides every tile's own system. A tile that can't be read is said and
/// left out, a tile named again is read once, and tiles in different systems are refused.
pub(crate) fn read(path: &Path, name: &str, crs: Option<Crs>) -> Result<Cloud> {
    read_within(path, name, crs, MAX_POINTS)
}

/// [`read`], showing at most `max` points.
fn read_within(path: &Path, name: &str, crs: Option<Crs>, max: usize) -> Result<Cloud> {
    regular(path).map_err(|e| bad(name, e))?;
    let mut text = Vec::new();
    crate::provenance::open(path)?.take(MAX_VPC_BYTES + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MAX_VPC_BYTES {
        return Err(bad(name, format!("the list is past {} MB", MAX_VPC_BYTES >> 20)));
    }
    let (found, mut left) = tiles(&text, name, path.parent().unwrap_or(Path::new(".")))?;
    drop(text);
    let mut readable: Vec<(Tile, u64)> = Vec::with_capacity(found.len());
    let mut has_rgb = false;
    // A tile named twice is read once: its points would be shown, and counted, twice.
    let mut seen = std::collections::HashSet::new();
    let mut again: Vec<String> = Vec::new();
    for tile in found {
        crate::progress::check()?;
        if !seen.insert(std::fs::canonicalize(&tile.path).unwrap_or_else(|_| tile.path.clone())) {
            again.push(tile.name);
            continue;
        }
        // A run kept out of RustGIS's own folders is kept out of them for the tiles too: the
        // admission saw only the list. A refusal stops the read rather than leaving the tile out.
        crate::open_guard::check_named_by(&tile.path, path)?;
        match header_of(&tile.path) {
            Ok((count, rgb)) => {
                has_rgb |= rgb;
                readable.push((tile, count));
            }
            Err(e) => left.push(LeftOut { name: tile.name, why: e.to_string(), points: tile.listed.max(1) }),
        }
    }
    let total = readable.iter().fold(0u64, |sum, (_, n)| sum.saturating_add(*n));

    // The fields are known from the headers, so each tile's rows go straight into the layer's
    // columns: the sample isn't held twice.
    let mut fields = vec![
        Field::new("z", FieldType::Double),
        Field::new("intensity", FieldType::Integer),
        Field::new("classification", FieldType::Integer),
        Field::new("return", FieldType::Integer),
    ];
    if has_rgb {
        for c in ["red", "green", "blue"] {
            fields.push(Field::new(c, FieldType::Integer));
        }
    }
    let width = fields.len();
    let mut ds = Dataset::new(name, GeometryType::Point, fields);
    let mut shown = 0usize;
    let mut places: Option<Vec<Coord>> = None;
    let mut report = ReadReport::default();
    let mut said: Vec<Said> = Vec::new();
    // The first tile read, whose system every other has to match, and the first with points,
    // whose dataset says how they are held.
    let mut first: Option<(String, Option<Crs>)> = None;
    let mut held = None;
    let (mut counted, mut read_tiles, mut sampled) = (0u64, 0usize, false);
    // The brightest colour value over every tile read: whether the list's colours are 8-bit is
    // decided once, so one tile isn't scaled differently from the others.
    let mut brightest = 0u16;
    // Tiles with colours that never pass 255, which a brighter tile makes read as 16-bit.
    let mut dim: Vec<String> = Vec::new();
    let tile_count = readable.len();
    crate::progress::begin(tile_count);
    for (tile, count) in readable {
        crate::progress::check()?;
        let cap = if total <= max as u64 {
            max
        } else {
            usize::try_from(u128::from(count).saturating_mul(max as u128) / u128::from(total)).unwrap_or(max).max(1)
        };
        // The tile's own progress would restart the count: it still stops on Cancel.
        let read = crate::progress::without_counting(|| -> Result<Cloud> {
            crate::lidar::read_tile(BufReader::new(crate::provenance::open(&tile.path)?), &tile.name, crs, cap)
        });
        crate::progress::step(1)?;
        let cloud = match read {
            Ok(cloud) => cloud,
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => {
                left.push(LeftOut { name: tile.name, why: e.to_string(), points: count.max(1) });
                continue;
            }
        };
        match &first {
            Some((other, stated)) if *stated != cloud.stated => {
                return Err(bad(
                    name,
                    format!(
                        "its tiles are in different coordinate systems ({other} and {}), which isn't read yet: list tiles of one system",
                        tile.name
                    ),
                ));
            }
            Some(_) => {}
            None => first = Some((tile.name.clone(), cloud.stated)),
        }
        counted = counted.saturating_add(cloud.count);
        read_tiles += 1;
        sampled |= cloud.count > cap as u64;
        brightest = brightest.max(cloud.brightest);
        if (1..=255).contains(&cloud.brightest) {
            dim.push(tile.name.clone());
        }
        report.skipped += cloud.report.skipped;
        for note in cloud.report.messages {
            keep(&mut said, &tile.name, note);
        }
        if held.is_none() && !cloud.ds.features.is_empty() {
            held = Some((cloud.ds.crs, cloud.ds.held_in));
        }
        let rows = cloud.ds.features.into_vec();
        match (&mut places, cloud.places) {
            (Some(all), Some(own)) => all.extend(own),
            (Some(all), None) => all.extend(std::iter::repeat_n(Coord::new(f64::NAN, f64::NAN), rows.len())),
            (None, Some(own)) => {
                let mut all = vec![Coord::new(f64::NAN, f64::NAN); shown];
                all.extend(own);
                places = Some(all);
            }
            (None, None) => {}
        }
        for mut row in rows {
            row.id = shown as u64;
            // A tile without colours has none here, rather than black.
            row.attrs.resize(width, Value::Null);
            ds.features.push_row(row);
            shown += 1;
        }
    }
    if read_tiles == 0 {
        let why = left.first().map_or_else(|| "it lists no tiles".to_string(), |l| format!("{}: {}", l.name, l.why));
        return Err(bad(name, format!("none of its tiles can be read ({why})")));
    }

    // LAS colours are 16-bit by the standard, but some writers store 8-bit values: as for one
    // file, a list whose colours never pass 255 is taken as 8-bit.
    if has_rgb && brightest > 255 {
        let first = width - 3;
        for row in 0..shown {
            if row.is_multiple_of(4096) {
                crate::progress::check()?;
            }
            for field in first..width {
                if let crate::ValueRef::Int(v) = ds.features.value(row, field) {
                    ds.features.set_value(row, field, Value::Int(v >> 8));
                }
            }
        }
        // Alone, such a tile would be read as 8-bit: which it is can't be told, so it is said.
        if let Some(one) = dim.first() {
            let more = match dim.len() - 1 {
                0 => String::new(),
                1 => " (and 1 more tile)".to_string(),
                n => format!(" (and {n} more tiles)"),
            };
            report.messages.push(Note::loss(
                LossCode::AssumedColourDepth,
                format!(
                    "{name}: the colours of {one}{more} never pass 255 and are read as 16-bit, as its other tiles' are: if they are 8-bit, they show dark"
                ),
            ));
        }
    }

    if let Some((crs, held_in)) = held {
        ds.crs = crs;
        ds.held_in = held_in;
    }

    for s in said {
        let more = match s.tiles - 1 {
            0 => String::new(),
            1 => " (and 1 more tile like it)".to_string(),
            n => format!(" (and {n} more tiles like it)"),
        };
        report.messages.push(Note { text: format!("{name}: {}: {}{more}", s.tile, s.text), loss: s.loss, tally: None });
    }
    if sampled {
        report.messages.push(Note::loss(
            LossCode::DroppedOverLimit,
            format!("{name}: {shown} of the {counted} points in its {read_tiles} tiles are shown, evenly spread"),
        ));
    }
    if !left.is_empty() {
        let listed = read_tiles + left.len();
        let mut which = left.iter().take(NAMED).map(|l| format!("{} ({})", l.name, l.why)).collect::<Vec<_>>().join("; ");
        if left.len() > NAMED {
            which.push_str(&format!("; and {} more", left.len() - NAMED));
        }
        report
            .messages
            .push(Note::loss(LossCode::DroppedFeature, format!("{name}: {} of its {listed} tiles are not shown: {which}", left.len())));
    }
    if let Some(one) = again.first() {
        let more = match again.len() - 1 {
            0 => String::new(),
            1 => " (and 1 more)".to_string(),
            n => format!(" (and {n} more)"),
        };
        report.messages.push(Note::loss(
            LossCode::DroppedFeature,
            format!("{name}: it names {one}{more} again, read once: the repeats are not shown"),
        ));
    }
    // One notice for each kind of loss: the list's own and its tiles' of one code are said together.
    let mut merged: Vec<Note> = Vec::new();
    let prefix = format!("{name}: ");
    for note in std::mem::take(&mut report.messages) {
        match note.loss.and_then(|code| merged.iter_mut().find(|m| m.loss == Some(code))) {
            Some(m) => {
                m.text.push_str("; ");
                m.text.push_str(note.text.strip_prefix(&prefix).unwrap_or(&note.text));
            }
            None => merged.push(note),
        }
    }
    for note in merged {
        report.messages.push(note);
    }
    // The tiles left out count too, so a partial cloud is never taken as read whole.
    let count = left.iter().fold(counted, |sum, l| sum.saturating_add(l.points));
    Ok(Cloud { ds, report, count, places, stated: first.and_then(|(_, stated)| stated), brightest })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lidar::tests::las;
    use crate::source::{FeatureSource, lidar::LidarSource};
    use serde_json::json;

    /// A folder with a `tiles` folder of LAS files in it, removed when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(test: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rustgis-vpc-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(path.join("tiles")).unwrap();
            std::fs::create_dir_all(path.join("lists")).unwrap();
            Self(path)
        }

        fn tile(&self, name: &str, points: &[(f64, f64, f64, u8)], format: u8) {
            std::fs::write(self.0.join("tiles").join(name), las(2, format, points, None)).unwrap();
        }

        /// A list, in a folder beside the tiles', naming these addresses.
        fn list(&self, hrefs: &[&str]) -> PathBuf {
            let features: Vec<_> =
                hrefs.iter().map(|h| json!({"type": "Feature", "properties": {"pc:count": 5}, "assets": {"data": {"href": h}}})).collect();
            let path = self.0.join("lists").join("area.vpc");
            std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn losses(cloud: &Cloud) -> Vec<(LossCode, &str)> {
        cloud.report.messages.iter().filter_map(|n| Some((n.loss?, n.text.as_str()))).collect()
    }

    #[test]
    fn the_tiles_of_a_list_are_one_cloud() {
        let dir = Dir::new("one-cloud");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        dir.tile("b.las", &[(4.0, 5.0, 6.0, 6), (7.0, 8.0, 9.0, 6)], 2);
        // As PDAL writes on each system, and an absolute path.
        let absolute = dir.0.join("tiles").join("a.las");
        for hrefs in [["./../tiles/a.las", "./..\\tiles\\b.las"], [absolute.to_str().unwrap(), "../tiles/b.las"]] {
            let cloud = read(&dir.list(&hrefs), "area", None).unwrap();
            assert_eq!((cloud.ds.features.len(), cloud.count), (3, 3));
            assert_eq!(cloud.ds.features.rows().map(|f| f.id()).collect::<Vec<_>>(), [0, 1, 2]);
            assert!(losses(&cloud).is_empty(), "{:?}", losses(&cloud));
            // Colours from the tile that has them; none, not black, from the other.
            let red = cloud.ds.field_index("red").unwrap();
            assert_eq!(cloud.ds.features.row(0).unwrap().value(red), Value::Null);
            assert_ne!(cloud.ds.features.row(1).unwrap().value(red), Value::Null);
        }
        let source = LidarSource::open_vpc(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", None).unwrap();
        assert_eq!((source.info().format, source.info().count), ("LiDAR", Some(3)));
        assert!(crate::source::materialize(&source).is_ok());
    }

    #[test]
    fn a_tile_that_cant_be_read_is_said_and_the_rest_shown() {
        let dir = Dir::new("left-out");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        std::fs::write(dir.0.join("tiles").join("junk.las"), b"junk").unwrap();
        let list = dir.list(&[
            "../tiles/a.las",
            "../tiles/gone.las",
            "../tiles/junk.las",
            "https://example.com/web.las",
            "\\\\server\\share\\net.las",
            "../tiles/points.e57",
        ]);
        let cloud = read(&list, "area", None).unwrap();
        assert_eq!(cloud.ds.features.len(), 1);
        let said = losses(&cloud);
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].0, LossCode::DroppedFeature);
        assert!(said[0].1.contains("5 of its 6 tiles") && said[0].1.contains("and 2 more"), "{}", said[0].1);
        // What is left out keeps the cloud from being taken as whole.
        let source = LidarSource::open_vpc(&list, "area", None).unwrap();
        assert!(crate::source::materialize(&source).is_err());
    }

    #[test]
    fn a_list_with_nothing_to_read_is_refused_with_why() {
        let dir = Dir::new("refused");
        let why = |hrefs: &[&str]| read(&dir.list(hrefs), "area", None).err().unwrap().to_string();
        assert!(why(&["https://example.com/web.laz"]).contains("web address"));
        assert!(why(&["//server/share/a.laz"]).contains("network path"));
        assert!(why(&[]).contains("lists no tiles"));
        let path = dir.0.join("lists").join("bad.vpc");
        for text in ["not json", "{}", r#"{"features": 3}"#] {
            std::fs::write(&path, text).unwrap();
            assert!(read(&path, "bad", None).is_err(), "{text}");
        }
    }

    #[test]
    fn a_tile_that_isnt_a_regular_file_is_not_opened() {
        let dir = Dir::new("not-a-file");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        std::fs::create_dir(dir.0.join("tiles").join("folder.las")).unwrap();
        let cloud = read(&dir.list(&["../tiles/a.las", "../tiles/folder.las"]), "area", None).unwrap();
        let said = losses(&cloud);
        assert!(said.len() == 1 && said[0].1.contains("folder.las (not a file)"), "{said:?}");
    }

    #[test]
    fn a_list_that_isnt_a_regular_file_is_refused() {
        let dir = Dir::new("list-not-a-file");
        std::fs::create_dir(dir.0.join("lists").join("folder.vpc")).unwrap();
        let why = read(&dir.0.join("lists").join("folder.vpc"), "folder", None).err().unwrap().to_string();
        assert!(why.contains("not a file"), "{why}");
    }

    /// A guarded run that may read the list may not read, through it, a tile in a protected folder.
    #[test]
    fn a_tile_in_a_protected_folder_is_refused_under_a_guard() {
        let dir = Dir::new("guarded");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las"]);
        let protected = std::fs::canonicalize(dir.0.join("tiles")).unwrap();
        let guard = crate::open_guard::Guard::new(vec![protected], std::slice::from_ref(&list), "run it yourself");
        let why = crate::open_guard::with_guard(Some(guard), || read(&list, "area", None)).err().unwrap().to_string();
        assert!(why.contains("RustGIS's own settings"), "{why}");
        // Without the tiles' folder protected, the same run reads them.
        let open = crate::open_guard::Guard::new(vec![dir.0.join("elsewhere")], std::slice::from_ref(&list), "run it yourself");
        assert!(crate::open_guard::with_guard(Some(open), || read(&list, "area", None)).is_ok());
    }

    /// Whether colours are 8-bit is decided once for the list: a dark tile beside a 16-bit one is
    /// scaled as that one is, not taken as 8-bit on its own; and a tile without colours has none.
    #[test]
    fn colours_are_scaled_once_for_the_whole_list() {
        let dir = Dir::new("colours");
        // 16-bit colours (65280, 32768, 0) as the test writer gives them.
        dir.tile("bright.las", &[(1.0, 2.0, 3.0, 2)], 2);
        // Colours that never pass 255, in the same format.
        let mut dark = las(2, 2, &[(4.0, 5.0, 6.0, 2)], None);
        dark[227 + 20..227 + 26].copy_from_slice(&[200, 0, 100, 0, 50, 0]);
        std::fs::write(dir.0.join("tiles").join("dark.las"), dark).unwrap();
        dir.tile("plain.las", &[(7.0, 8.0, 9.0, 2)], 0);
        let colours = |cloud: &Cloud, row: usize| {
            let at = cloud.ds.field_index("red").unwrap();
            (at..at + 3).map(|f| Value::from(cloud.ds.features.value(row, f))).collect::<Vec<_>>()
        };
        let both = read(&dir.list(&["../tiles/bright.las", "../tiles/dark.las", "../tiles/plain.las"]), "area", None).unwrap();
        assert_eq!(colours(&both, 0), [Value::Int(255), Value::Int(128), Value::Int(0)]);
        assert_eq!(colours(&both, 1), [Value::Int(0), Value::Int(0), Value::Int(0)]);
        assert_eq!(colours(&both, 2), [Value::Null, Value::Null, Value::Null]);
        // Which the dark tile's colours are can't be told, so reading them as 16-bit is said.
        let said = losses(&both);
        assert!(said.len() == 1 && said[0].0 == LossCode::AssumedColourDepth && said[0].1.contains("dark.las"), "{said:?}");
        // By itself the dark tile's colours are 8-bit, kept as they are; nothing is assumed of a
        // list of bright tiles.
        let alone = read(&dir.list(&["../tiles/dark.las"]), "area", None).unwrap();
        assert_eq!(colours(&alone, 0), [Value::Int(200), Value::Int(100), Value::Int(50)]);
        assert!(losses(&alone).is_empty());
        assert!(losses(&read(&dir.list(&["../tiles/bright.las", "../tiles/plain.las"]), "area", None).unwrap()).is_empty());
    }

    /// A tile named twice is read once, and said; its points count once.
    #[test]
    fn a_tile_named_twice_is_read_once() {
        let dir = Dir::new("twice");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2), (1.5, 2.5, 3.5, 2)], 0);
        let list = dir.list(&["../tiles/a.las", "./../tiles/a.las"]);
        let cloud = read(&list, "area", None).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.count), (2, 2));
        let said = losses(&cloud);
        assert!(said.len() == 1 && said[0].0 == LossCode::DroppedFeature && said[0].1.contains("names a.las again"), "{said:?}");
        // The cloud is still read whole.
        assert!(crate::source::materialize(&LidarSource::open_vpc(&list, "area", None).unwrap()).is_ok());
    }

    /// One notice for each kind of loss: tiles left out and a tile named again are said together.
    #[test]
    fn a_list_gives_one_notice_for_each_kind() {
        let dir = Dir::new("one-notice");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let cloud = read(&dir.list(&["../tiles/a.las", "../tiles/gone.las", "../tiles/a.las"]), "area", None).unwrap();
        let said = losses(&cloud);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].0 == LossCode::DroppedFeature && said[0].1.contains("gone.las") && said[0].1.contains("names a.las again"),
            "{said:?}"
        );
        assert!(said[0].1.starts_with("area: ") && !said[0].1.contains("; area: "), "{said:?}");
    }

    /// A LAS or LAZ asset is read before a `data` asset that isn't one.
    #[test]
    fn a_las_asset_is_read_before_a_data_asset_that_isnt_one() {
        let dir = Dir::new("data-not-las");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let path = dir.0.join("lists").join("area.vpc");
        for data in ["../tiles/a.json", "https://example.com/tile"] {
            let feature = json!({"assets": {"data": {"href": data}, "points": {"href": "../tiles/a.las"}}});
            std::fs::write(&path, json!({"features": [feature]}).to_string()).unwrap();
            let cloud = read(&path, "area", None).unwrap();
            assert_eq!(cloud.ds.features.len(), 1, "{data}");
            assert!(losses(&cloud).is_empty(), "{data}: {:?}", losses(&cloud));
        }
    }

    /// An empty `data` address is none: a LAS or LAZ asset beside it is read.
    #[test]
    fn an_empty_data_address_gives_way_to_a_las_asset() {
        let dir = Dir::new("empty-data");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let path = dir.0.join("lists").join("area.vpc");
        let feature = json!({"assets": {"data": {"href": " "}, "points": {"href": "../tiles/a.las"}}});
        std::fs::write(&path, json!({"features": [feature]}).to_string()).unwrap();
        let cloud = read(&path, "area", None).unwrap();
        assert_eq!(cloud.ds.features.len(), 1);
        assert!(losses(&cloud).is_empty(), "{:?}", losses(&cloud));
    }

    /// A list past its points to show is sampled across its tiles, and says so; one within them
    /// doesn't.
    #[test]
    fn a_list_past_its_points_is_sampled_and_said() {
        let dir = Dir::new("sampled");
        let points = [(1.0, 2.0, 3.0, 2), (1.5, 2.5, 3.5, 2), (2.0, 3.0, 4.0, 2), (2.5, 3.5, 4.5, 2)];
        dir.tile("a.las", &points, 0);
        dir.tile("b.las", &points, 0);
        let list = dir.list(&["../tiles/a.las", "../tiles/b.las"]);
        let cloud = read_within(&list, "area", None, 4).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.count), (4, 8));
        let said = losses(&cloud);
        assert!(
            said.len() == 1 && said[0].0 == LossCode::DroppedOverLimit && said[0].1.contains("4 of the 8 points in its 2 tiles"),
            "{said:?}"
        );
        let whole = read_within(&list, "area", None, 8).unwrap();
        assert_eq!(whole.ds.features.len(), 8);
        assert!(losses(&whole).is_empty(), "{:?}", losses(&whole));
    }

    /// A list past [`MAX_TILES`] is refused as it is parsed: its features aren't kept as a tree.
    #[test]
    fn a_list_of_too_many_tiles_is_refused() {
        let dir = Dir::new("too-many");
        let path = dir.0.join("lists").join("many.vpc");
        let features = vec!["{}"; MAX_TILES + 1].join(",");
        std::fs::write(&path, format!(r#"{{"type": "FeatureCollection", "features": [{features}]}}"#)).unwrap();
        let why = read(&path, "many", None).err().unwrap().to_string();
        assert!(why.contains(&format!("it lists {} tiles", MAX_TILES + 1)), "{why}");
    }

    /// Features of other shapes are tiles that name no file, not a refusal of the list; values of
    /// other kinds are read past.
    #[test]
    fn features_of_other_shapes_are_left_out() {
        let dir = Dir::new("shapes");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let path = dir.0.join("lists").join("shapes.vpc");
        let text = r#"{"stac": [1, {"a": null}], "features": [
            3, "x", null, [1, 2],
            {"properties": "none", "assets": 7},
            {"properties": {"pc:count": "5"}, "assets": {"data": {"href": 4}}},
            {"properties": {"pc:count": 1, "other": {"deep": [true, 1.5, -2]}},
             "assets": {"thumb": {"href": "../tiles/a.png"}, "copc": {"title": "t", "href": " ../tiles/a.las "}}}
        ]}"#;
        std::fs::write(&path, text).unwrap();
        let cloud = read(&path, "shapes", None).unwrap();
        assert_eq!(cloud.ds.features.len(), 1);
        let said = losses(&cloud);
        assert!(said.len() == 1 && said[0].1.contains("6 of its 7 tiles"), "{said:?}");
        // A null list of features is no list.
        std::fs::write(&path, r#"{"features": null}"#).unwrap();
        assert!(read(&path, "shapes", None).err().unwrap().to_string().contains("no list of features"));
    }

    /// A web address's query, which holds a presigned address's signature, isn't in the notice.
    #[test]
    fn a_web_address_is_named_without_its_query() {
        assert_eq!(short_name("https://example.com/a/web.las?X-Amz-Signature=secret#f"), "web.las");
        // A file's name may hold either mark.
        assert_eq!(short_name("../tiles/tile#1?.las"), "tile#1?.las");
        let dir = Dir::new("query");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let cloud = read(&dir.list(&["../tiles/a.las", "https://example.com/web.las?X-Amz-Signature=secret"]), "area", None).unwrap();
        let said = losses(&cloud);
        assert!(said.len() == 1 && said[0].1.contains("web.las (a web address") && !said[0].1.contains("secret"), "{said:?}");
    }

    #[test]
    fn tiles_in_different_systems_are_refused() {
        let dir = Dir::new("systems");
        let wkt = |epsg: u32| Crs::from_epsg(epsg).unwrap().definition_text();
        for (name, epsg) in [("a.las", 32616), ("b.las", 32617)] {
            std::fs::write(dir.0.join("tiles").join(name), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], Some(&wkt(epsg)))).unwrap();
        }
        let list = dir.list(&["../tiles/a.las", "../tiles/b.las"]);
        let why = read(&list, "area", None).err().unwrap().to_string();
        assert!(why.contains("different coordinate systems") && why.contains("a.las"), "{why}");
        // An override is one system for every tile.
        assert_eq!(read(&list, "area", Crs::from_epsg(32616)).unwrap().ds.features.len(), 2);
    }
}
