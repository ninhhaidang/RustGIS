//! Virtual point clouds (`.vpc`): a STAC-style FeatureCollection listing the LAS/LAZ tiles of one
//! dataset, as PDAL writes it (<https://github.com/PDAL/wrench/blob/main/vpc-spec.md>), read as one
//! point cloud. Each tile's coordinate system and point count come from its own header; of the
//! list only each tile's address is needed. Tiles are files on this computer: web and network
//! addresses aren't read.

use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use crate::lidar::{Cloud, Given, LIST_DECOMPRESSED, MAX_POINTS, Points, Share};
use crate::loss::{LossCode, Note};
use crate::raster::Crs;
use crate::{DataError, Dataset, GeometryType, ReadReport, Result};
use rustgis_geom::Coord;

/// What a `.vpc` given as bytes (an upload, a download) is told: its tiles aren't with it.
pub const NEEDS_ITS_TILES: &str = "a virtual point cloud (.vpc) names tile files on this computer, which an upload or a download doesn't bring: add the .vpc by its path (desktop, command line and Python)";

/// The most bytes a list may take, and the most tiles it may name.
pub const MAX_VPC_BYTES: u64 = 64 << 20;
const MAX_TILES: usize = 10_000;

/// Tiles named in the notice of those left out; the rest are counted.
const NAMED: usize = 3;

/// What a GeoJSON FeatureCollection whose features name LAS or LAZ files among their assets is told
/// as it is read: a virtual point cloud's list under another name, or STAC items of point clouds.
pub const NAMES_POINT_CLOUDS: &str = "its features name LAS or LAZ files, as a virtual point cloud's list does: their outlines are shown, not their points (a list of tiles on this computer opens as points when it is named .vpc)";

/// Whether a GeoJSON feature names a LAS or LAZ file among its `assets` ([`NAMES_POINT_CLOUDS`]).
pub(crate) fn names_point_cloud(feature: &serde_json::Value) -> bool {
    feature.get("assets").and_then(serde_json::Value::as_object).is_some_and(|assets| {
        assets
            .values()
            .filter_map(|asset| asset.get("href").and_then(serde_json::Value::as_str))
            .any(|h| crate::lidar::is_lidar_name(h.split(['?', '#']).next().unwrap_or(h)))
    })
}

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
    /// The coordinate system the list gives for it.
    crs: Option<Crs>,
    /// What reading that system dropped or approximated, said by a tile that takes it; or, when
    /// the list gives one that can't be read, why, said by a tile that has none of its own.
    crs_notes: Vec<crate::loss::Note>,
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
    match remote(href) {
        Some(why) => Err(why),
        None => Ok(folder.join(href.replace('\\', "/"))),
    }
}

/// Why an address isn't a file on this computer, if it is a web address or a network path.
fn remote(href: &str) -> Option<&'static str> {
    if href.contains("://") {
        return Some("a web address, which isn't read yet: download the tile");
    }
    let mut start = href.chars().take(2);
    if start.next().is_some_and(|c| matches!(c, '/' | '\\')) && start.next().is_some_and(|c| matches!(c, '/' | '\\')) {
        return Some("a network path, which isn't opened from a list");
    }
    None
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

    /// A number (or a string of one), a string: `None` for a value of another kind.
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
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Num(v.trim().parse().ok()))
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

    /// Of one feature: the point count its properties give, the coordinate system they give for
    /// its tile, the address of its `data` asset, and of the LAS or LAZ asset to read (a local one
    /// before a web one, `data` first among each).
    #[derive(Default)]
    pub(super) struct Feature {
        pub(super) listed: u64,
        pub(super) crs: Listed,
        pub(super) data: Option<String>,
        pub(super) lidar: Option<String>,
    }

    impl Keys for Feature {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            match key {
                "properties" => {
                    let p = map.next_value::<Lenient<Properties>>()?.0;
                    (self.listed, self.crs) = (p.listed, p.crs);
                }
                "assets" => {
                    let assets = map.next_value::<Lenient<Assets>>()?.0;
                    (self.data, self.lidar) = (assets.data, assets.local.or(assets.web));
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }

    /// The coordinate system a feature's properties give for its tile, as STAC's projection
    /// extension writes it: WKT2, PROJJSON (its EPSG code), an EPSG code.
    #[derive(Default)]
    pub(super) struct Listed {
        pub(super) wkt2: Option<String>,
        pub(super) projjson: Option<u64>,
        pub(super) epsg: Option<u64>,
        /// The last system given by code or PROJJSON, as a notice names it when none can be used.
        pub(super) declared: Option<String>,
    }

    #[derive(Default)]
    pub(super) struct Properties {
        listed: u64,
        crs: Listed,
    }

    impl Keys for Properties {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            match key {
                "pc:count" => self.listed = map.next_value::<Num>()?.0.unwrap_or(0),
                "proj:wkt2" => self.crs.wkt2 = map.next_value::<Text>()?.0.filter(|w| !w.is_empty()),
                "proj:projjson" => {
                    let given = map.next_value::<Lenient<ProjJson>>()?.0;
                    if given.seen {
                        self.crs.declared = Some(match given.epsg {
                            Some(code) => format!("a PROJJSON definition naming EPSG:{code}"),
                            None => "a PROJJSON definition without an EPSG code".into(),
                        });
                    }
                    self.crs.projjson = given.epsg;
                }
                "proj:epsg" => {
                    let code = map.next_value::<Num>()?.0;
                    if let Some(code) = code {
                        self.crs.declared = Some(format!("EPSG:{code}"));
                    }
                    self.crs.epsg = self.crs.epsg.or(code);
                }
                "proj:code" => {
                    let code = map.next_value::<Text>()?.0.filter(|c| !c.trim().is_empty());
                    // The authority in any case ("epsg:32616" too).
                    let epsg = code
                        .as_deref()
                        .and_then(|c| c.split_once(':'))
                        .filter(|(authority, _)| authority.trim().eq_ignore_ascii_case("EPSG"))
                        .and_then(|(_, n)| n.trim().parse().ok());
                    if let Some(code) = code {
                        self.crs.declared = Some(code);
                    }
                    self.crs.epsg = epsg.or(self.crs.epsg);
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }

    /// Of a PROJJSON definition, its EPSG code.
    #[derive(Default)]
    pub(super) struct ProjJson {
        epsg: Option<u64>,
        /// It is an object: a definition was given.
        seen: bool,
    }

    impl Keys for ProjJson {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            self.seen = true;
            if key == "id" {
                let id = map.next_value::<Lenient<Id>>()?.0;
                if id.authority.as_deref().is_some_and(|a| a.eq_ignore_ascii_case("EPSG")) {
                    self.epsg = id.code;
                }
            } else {
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub(super) struct Id {
        authority: Option<String>,
        code: Option<u64>,
    }

    impl Keys for Id {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            match key {
                "authority" => self.authority = map.next_value::<Text>()?.0,
                "code" => self.code = map.next_value::<Num>()?.0,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }

    #[derive(Default)]
    pub(super) struct Assets {
        data: Option<String>,
        /// The LAS or LAZ asset on this computer, and the one at a web or network address, which
        /// is read only to say it isn't.
        local: Option<String>,
        web: Option<String>,
    }

    impl Keys for Assets {
        fn take<'de, A: MapAccess<'de>>(&mut self, key: &str, map: &mut A) -> Result<(), A::Error> {
            // An empty address is none, so another asset that is a LAS or LAZ file stands in.
            let Some(href) = map.next_value::<Lenient<Asset>>()?.0.href.filter(|h| !h.is_empty()) else { return Ok(()) };
            // A LAS or LAZ asset is read before a `data` asset that isn't one (a .json), and one
            // on this computer before one at a web address: `data` first among each.
            if crate::lidar::is_lidar_name(&href) {
                let kept = if super::remote(&href).is_some() { &mut self.web } else { &mut self.local };
                if key == "data" || kept.is_none() {
                    *kept = Some(href.clone());
                }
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
        return Err(bad(name, format!("it lists {} tiles, more than the {MAX_TILES} {}", features.count, crate::source::READ_AT_ONCE)));
    }
    let (mut found, mut left) = (Vec::new(), Vec::new());
    // A list gives every tile the same system, as a rule: each definition is read once.
    // Each list's system read once, found by its text (a list of thousands of tiles repeats one).
    let mut read_wkt: std::collections::HashMap<String, std::result::Result<(Crs, Vec<crate::loss::Note>), String>> =
        std::collections::HashMap::new();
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
            Ok(path) => {
                let (crs, crs_notes) = listed_crs(feature.crs, &mut read_wkt);
                found.push(Tile { name: short, path, listed, crs, crs_notes });
            }
            Err(why) => left.push(LeftOut { name: short, why: why.into(), points: listed.max(1) }),
        }
    }
    Ok((found, left))
}

/// The system a list gives for a tile: its WKT2, else its PROJJSON's EPSG code, else its EPSG
/// code, the first that RustGIS converts. Definitions already read are in `read`.
fn listed_crs(
    listed: parse::Listed,
    read: &mut std::collections::HashMap<String, std::result::Result<(Crs, Vec<crate::loss::Note>), String>>,
) -> (Option<Crs>, Vec<crate::loss::Note>) {
    let from_wkt = listed.wkt2.map(|wkt| {
        read.entry(wkt)
            .or_insert_with_key(|wkt| {
                if wkt.contains('[') {
                    crate::raster::wkt::read_wkt_noted(wkt)
                } else {
                    Crs::parse(wkt).map(|c| (c, Vec::new())).map_err(|e| e.to_string())
                }
            })
            .clone()
    });
    let epsg = |code: Option<u64>| code.and_then(|c| u32::try_from(c).ok()).and_then(Crs::from_epsg);
    match from_wkt {
        Some(Ok((crs, notes))) => (Some(crs), notes),
        unread => match epsg(listed.projjson).or_else(|| epsg(listed.epsg)) {
            // Its WKT2, when it can't be read, is said by a tile that takes the code's system instead.
            Some(crs) => (
                Some(crs),
                unread
                    .and_then(std::result::Result::err)
                    .map(|why| {
                        crate::loss::Note::loss(
                            crate::loss::LossCode::AssumedCrs,
                            format!("its WKT2 definition can't be read ({why}), so the one its code gives is taken"),
                        )
                    })
                    .into_iter()
                    .collect(),
            ),
            // Said by a tile that declares none of its own, which then has none (#5300).
            None => (
                None,
                unread
                    .and_then(std::result::Result::err)
                    .or_else(|| listed.declared.map(|code| format!("{code}, which isn't a system RustGIS knows")))
                    .map(|why| {
                        crate::loss::Note::loss(
                            crate::loss::LossCode::AssumedCrs,
                            format!("it declares no coordinate system, and the one its list gives can't be used ({why}): coordinates are kept as they are"),
                        )
                    })
                    .into_iter()
                    .collect(),
            ),
        },
    }
}

/// The tile paths alone, or `None` when the list can't be read. To open the same tiles,
/// use [`crate::source::lidar::LidarSource::open_vpc_ahead`] so the list is parsed once.
pub fn tile_paths(path: &Path) -> Option<Vec<PathBuf>> {
    // Checked as the reader checks it, under a run's guard (#5300).
    crate::open_guard::check(path).ok()?;
    regular(path).ok()?;
    let mut text = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_VPC_BYTES + 1).read_to_end(&mut text).ok()?;
    if text.len() as u64 > MAX_VPC_BYTES {
        return None;
    }
    let (found, _) = tiles(&text, "", path.parent().unwrap_or(Path::new("."))).ok()?;
    Some(found.into_iter().map(|tile| tile.path).collect())
}

/// The size and modification time of each of the tile files `paths` that `list` names
/// ([`tile_paths`]), by path: a tile that can't be looked at, or that a run's guard refuses as the
/// list would be refused, is left out, as a list's read leaves it out or refuses it too.
pub fn tile_stamps(list: &Path, paths: &[PathBuf]) -> Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)> {
    let stamps = paths.iter().filter_map(|path| {
        crate::open_guard::check_named_by(path, list).ok()?;
        let m = std::fs::metadata(path).ok()?;
        Some((path.clone().into_os_string(), m.len(), m.modified().ok()))
    });
    stamps.collect()
}

/// Refuses a path that isn't a regular file, before it is opened: opening a named pipe waits for a
/// writer, and Cancel can't end that.
fn regular(path: &Path) -> Result<()> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(DataError::Format("not a file".into()));
    }
    Ok(())
}

/// A tile file as its header was read: its length and when it was last changed.
type Stamp = (u64, Option<std::time::SystemTime>);

fn stamp_of(file: &std::fs::File) -> Result<Stamp> {
    let m = file.metadata()?;
    Ok((m.len(), m.modified().ok()))
}

/// A tile whose header was read.
struct Ready {
    tile: Tile,
    /// Its header's point count.
    count: u64,
    compressed: bool,
    /// The file as it was then.
    stamp: Stamp,
}

/// A tile's header: its point count, whether its points have colours, whether they are
/// compressed, and the file as it was then.
fn header_of(path: &Path) -> Result<(u64, bool, bool, Stamp)> {
    regular(path)?;
    let file = std::fs::File::open(path)?;
    let stamp = stamp_of(&file)?;
    let mut head = Vec::with_capacity(375);
    file.take(375).read_to_end(&mut head)?;
    let h = crate::lidar::header(&head)?;
    Ok((h.count, crate::lidar::has_colour(h.format), h.compressed, stamp))
}

/// Opens a tile for its points, refusing one changed since its header was read: the list's fields
/// and its share of the points were taken from that header.
fn open_unchanged(path: &Path, stamp: Stamp) -> Result<std::fs::File> {
    // Not a pipe, whose opening would wait with no Cancel; one swapped in after this look still can.
    regular(path)?;
    let file = crate::provenance::open(path)?;
    if stamp_of(&file)? != stamp {
        return Err(DataError::Format("it changed while the list was read: open the list again".into()));
    }
    Ok(file)
}

/// One kind of notice the tiles gave: the first [`NAMED`] tiles' own words, whose numbers differ
/// from tile to tile, and how many tiles gave it.
struct Said {
    loss: Option<LossCode>,
    /// The words without their numbers.
    kind: String,
    /// Each tile named, with its words.
    named: Vec<(String, String)>,
    tiles: usize,
}

fn keep(said: &mut Vec<Said>, tile: &str, note: Note) {
    let prefix = format!("{tile}: ");
    let text = note.text.strip_prefix(&prefix).map(str::to_string).unwrap_or(note.text);
    let kind: String = text.chars().filter(|c| !c.is_ascii_digit()).collect();
    match said.iter_mut().find(|s| s.loss == note.loss && s.kind == kind) {
        Some(s) => {
            s.tiles += 1;
            if s.named.len() < NAMED {
                s.named.push((tile.to_string(), text));
            }
        }
        None => said.push(Said { loss: note.loss, kind, named: vec![(tile.to_string(), text)], tiles: 1 }),
    }
}

/// Shares `max` among tiles of `counts` points in proportion to them: each tile with points gets
/// one first, and the rest goes by count, largest remainders first, so no tile gets more than it
/// has and the shares add up to `max` (to the tiles with points, when there are more of them than
/// `max`). Counts that add up to no more than `max` are their own shares.
fn allocate(counts: &[u64], max: u64) -> Vec<u64> {
    let total = counts.iter().fold(0u128, |sum, &c| sum + u128::from(c));
    if total <= u128::from(max) {
        return counts.to_vec();
    }
    let with_points = counts.iter().filter(|&&c| c > 0).count() as u64;
    let rest = u128::from(max.saturating_sub(with_points));
    // What is spread past each tile's first point; more than `rest`, as `total` is past `max`.
    let pool = total - u128::from(with_points);
    // Every tile with points has one: each keeps it, and there is nothing to spread.
    if pool == 0 {
        return counts.iter().map(|&c| u64::from(c > 0)).collect();
    }
    let mut remainders = Vec::with_capacity(counts.len());
    let mut shares: Vec<u64> = counts
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            if c == 0 {
                return 0;
            }
            let part = u128::from(c - 1) * rest;
            remainders.push((part % pool, i));
            1 + u64::try_from(part / pool).unwrap_or(0)
        })
        .collect();
    let given = shares.iter().fold(0u64, |sum, s| sum.saturating_add(*s));
    let short = usize::try_from(max.max(with_points).saturating_sub(given)).unwrap_or(0);
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for &(_, i) in remainders.iter().take(short) {
        if let Some(s) = shares.get_mut(i) {
            *s += 1;
        }
    }
    shares
}

/// Below this many points to read or decompress in all, a list's tiles are read on one thread.
const THREADS_FROM: u64 = 200_000;

/// The indices only the caller may take, those any thread may take, and the total
/// number of readers (including the caller).
fn tile_readers(shares: &[Share], threads: usize, scratch: usize) -> (Vec<usize>, Vec<usize>, usize) {
    // A LAZ decoder reads the chunk table before the first point. Its allocation isn't
    // bounded by the tile's share, so only the calling thread may create one. Other threads
    // can read LAS tiles alongside it. Once done the caller joins them, or does all their
    // work itself if the OS refused the threads.
    let mut caller = Vec::new();
    let mut parallel = Vec::new();
    let mut each = 0;
    for (i, share) in shares.iter().enumerate() {
        let bytes = crate::lidar::las_scratch(share.points);
        if share.decompress.is_some() || bytes > scratch {
            caller.push(i);
        } else {
            parallel.push(i);
            each = each.max(bytes);
        }
    }
    // The scratch limit covers allocations beyond those of one reader. If the caller
    // has tiles of its own, every plain tile can be assigned to an extra worker.
    let available = parallel.len() + usize::from(!caller.is_empty());
    let extra = scratch.checked_div(each).unwrap_or(0);
    let readers = threads.min(available).min(extra.saturating_add(1)).max(1);
    if readers == 1 {
        // Keep file and progress order on the serial path.
        caller.clear();
        caller.extend(0..shares.len());
        parallel.clear();
    }
    (caller, parallel, readers)
}

/// Reads each tile's sample on up to `threads` threads, giving them in the order of the tiles
/// whichever finishes first, so the cloud is the same on any number. Counts a tile as each is
/// read; a Cancel stops every thread. The threads carry the run's guard and record the files they
/// open as its inputs.
fn read_tiles(ready: &[Ready], shares: &[Share], over: Option<Crs>, threads: usize) -> Result<Vec<Result<Points>>> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (caller, parallel, readers) = tile_readers(shares, threads, crate::memory::thread_scratch());
    // A WKT parse, LAZ decoder or oversized sample can use the one reader outside the
    // scratch budget. None of those can overlap, even when the caller joins the LAS queue.
    let unrestricted = Mutex::new(());
    let borrow = || unrestricted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<Result<Points>>>> = Mutex::new(ready.iter().map(|_| None).collect());
    let inputs = Mutex::new(Vec::new());
    let (probe, guard, capture) = (crate::progress::current(), crate::open_guard::current(), crate::provenance::active());
    let work = |only: &[usize]| {
        let mut own = only.iter().copied();
        let _probe = crate::progress::install(probe.clone());
        crate::open_guard::with_guard(guard.clone(), || {
            let capture = capture.then(crate::provenance::Capture::start);
            while crate::progress::check().is_ok() {
                let exclusive = own.next();
                let Some(i) = exclusive.or_else(|| parallel.get(next.fetch_add(1, Ordering::Relaxed)).copied()) else { break };
                let (Some(r), Some(share)) = (ready.get(i), shares.get(i)) else { break };
                // The tile's own progress would restart the count: it still stops on Cancel.
                let read = crate::progress::without_counting(|| -> Result<Points> {
                    let _slot = exclusive.map(|_| borrow());
                    let given = Given {
                        over,
                        listed: r.tile.crs,
                        listed_notes: &r.tile.crs_notes,
                        wkt_slot: exclusive.is_none().then_some(&borrow),
                    };
                    crate::lidar::read_tile(BufReader::new(open_unchanged(&r.tile.path, r.stamp)?), &r.tile.name, given, *share)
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
    std::thread::scope(|scope| {
        let others: Vec<_> = (1..readers).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, || work(&[])).ok()).collect();
        work(&caller);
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
    // Every tile was taken, as nothing was cancelled.
    Ok(slots.into_iter().map(|s| s.unwrap_or_else(|| Err(DataError::Format("its read was lost (a thread failed)".into())))).collect())
}

/// What a tile's coordinate system is taken as, for the check that a list's tiles share one: the
/// system read, or the declaration as the file gives it when it can't be read (two tiles giving
/// the same text are in the same system, whatever it is). A tile that declares none is read as
/// longitude/latitude.
#[derive(Clone, PartialEq)]
enum System {
    Read(Crs),
    Unread(String),
}

impl System {
    fn of(points: &Points) -> System {
        match (points.stated, &points.declared) {
            (Some(c), _) => System::Read(c),
            (None, Some(raw)) => System::Unread(raw.clone()),
            (None, None) => System::Read(Crs::LonLat),
        }
    }
}

/// Reads the tiles a `.vpc` lists as one display cloud, sharing [`MAX_POINTS`] among them by their
/// point counts. `crs` overrides every tile's own system, and the list's for a tile stands in for
/// one the tile can't give. A tile that can't be read is said and left out, a tile named again is
/// read once, and tiles in different systems are refused.
/// With `colours` (a saved layer that had them), the colour fields are kept, empty when no tile has
/// colours now, and said.
pub(crate) fn read(path: &Path, name: &str, crs: Option<Crs>, colours: bool) -> Result<Cloud> {
    read_within(path, name, crs, Limits { colours, ..Limits::READ })
}

/// What a list's read may take: the points it shows, the points its LAZ tiles decompress, and its
/// threads (by the work and the setting when not given); and whether it keeps the colour fields.
#[derive(Clone, Copy)]
struct Limits {
    points: usize,
    decompress: u64,
    threads: Option<usize>,
    colours: bool,
}

impl Limits {
    const READ: Limits = Limits { points: MAX_POINTS, decompress: LIST_DECOMPRESSED, threads: None, colours: false };
}

/// [`read`] within `limits`.
fn read_within(path: &Path, name: &str, crs: Option<Crs>, limits: Limits) -> Result<Cloud> {
    read_list(path, name, crs, limits, None)
}

/// Gives the worker the tile paths after parsing the list, before reading the first header.
pub(crate) fn read_ahead(path: &Path, name: &str, crs: Option<Crs>, mut stamp: impl FnMut(Vec<PathBuf>)) -> Result<Cloud> {
    read_list(path, name, crs, Limits::READ, Some(&mut stamp))
}

fn read_list(path: &Path, name: &str, crs: Option<Crs>, limits: Limits, stamp: Option<&mut dyn FnMut(Vec<PathBuf>)>) -> Result<Cloud> {
    crate::open_guard::check(path)?;
    regular(path).map_err(|e| bad(name, e))?;
    let mut text = Vec::new();
    crate::provenance::open(path)?.take(MAX_VPC_BYTES + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MAX_VPC_BYTES {
        return Err(bad(name, format!("the list is past {} MB", MAX_VPC_BYTES >> 20)));
    }
    let (found, mut left) = tiles(&text, name, path.parent().unwrap_or(Path::new(".")))?;
    drop(text);
    if let Some(stamp) = stamp {
        stamp(found.iter().map(|tile| tile.path.clone()).collect());
    }
    let mut readable: Vec<Ready> = Vec::with_capacity(found.len());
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
            Ok((count, rgb, compressed, stamp)) => {
                has_rgb |= rgb;
                readable.push(Ready { tile, count, compressed, stamp });
            }
            Err(e) => left.push(LeftOut { name: tile.name, why: e.to_string(), points: tile.listed.max(1) }),
        }
    }

    // Each tile's share of the points shown, and a LAZ tile's of the points decompressed.
    let shown_shares = allocate(&readable.iter().map(|r| r.count).collect::<Vec<_>>(), limits.points as u64);
    let laz: Vec<u64> = readable.iter().map(|r| if r.compressed { r.count } else { 0 }).collect();
    let laz_total = laz.iter().fold(0u64, |sum, n| sum.saturating_add(*n));
    let budget = allocate(&laz, limits.decompress);
    let shares: Vec<Share> = readable
        .iter()
        .zip(shown_shares.iter().zip(&budget))
        .map(|(r, (&points, &decompress))| Share { points, decompress: r.compressed.then_some(decompress) })
        .collect();
    let work = shares.iter().fold(0u64, |sum, s| sum.saturating_add(s.decompress.unwrap_or(s.points)));
    let threads = limits.threads.unwrap_or_else(|| if work < THREADS_FROM { 1 } else { crate::threads::for_items(readable.len()) });
    crate::progress::begin(readable.len());
    let reads = read_tiles(&readable, &shares, crs, threads)?;

    // LAS colours are 16-bit by the standard, but some writers store 8-bit values: as for one
    // file, a list whose colours never pass 255 in the points read is taken as 8-bit, decided
    // once from every tile so one isn't scaled differently from the others.
    let mut brightest = 0u16;
    // Tiles with colours that never pass 255, which a brighter tile makes read as 16-bit.
    let mut dim: Vec<String> = Vec::new();
    for (r, read) in readable.iter().zip(&reads) {
        if let Ok(p) = read
            && !p.points.is_empty()
        {
            brightest = brightest.max(p.brightest);
            if (1..=255).contains(&p.brightest) {
                dim.push(r.tile.name.clone());
            }
        }
    }
    let wide = has_rgb && brightest > 255;
    // A saved layer's colour fields, which no tile it lists now gives.
    let emptied = limits.colours && !has_rgb;
    let has_rgb = has_rgb || limits.colours;

    let mut ds = Dataset::new(name, GeometryType::Point, crate::lidar::fields(has_rgb));
    let mut shown = 0u64;
    let mut places: Option<Vec<Coord>> = None;
    let mut report = ReadReport::default();
    let mut said: Vec<Said> = Vec::new();
    // The first tile with points, whose system every other with points has to match, and how its
    // points are held (the first tile read's when none has points, so a `crs` given for a list of
    // empty tiles is kept).
    let mut first: Option<(String, System)> = None;
    let (mut held, mut held_first) = (None, None);
    let (mut counted, mut unread, mut read_tiles, mut sampled) = (0u64, 0u64, 0usize, false);
    for (r, read) in readable.into_iter().zip(reads) {
        crate::progress::check()?;
        let Ready { tile, count, .. } = r;
        let p = match read {
            Ok(p) => p,
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(e) => {
                left.push(LeftOut { name: tile.name, why: e.to_string(), points: count.max(1) });
                continue;
            }
        };
        // A tile that fails before its first point is left out, as one that can't be opened: its
        // header alone doesn't say it is in another system.
        if p.count > 0 && p.points.is_empty() {
            left.push(LeftOut { name: tile.name, why: "none of its points can be read".into(), points: count.max(1) });
            continue;
        }
        let held_here = p.held.unwrap_or((None, Crs::LonLat));
        held_first.get_or_insert(held_here);
        if !p.points.is_empty() {
            let system = System::of(&p);
            match &first {
                Some((other, before)) if *before != system => {
                    let why = match (before, &system) {
                        (System::Unread(_), System::Unread(_)) => format!(
                            "its tiles declare different coordinate systems that can't be read ({other} and {}): give the list's system with crs",
                            tile.name
                        ),
                        _ => format!(
                            "its tiles are in different coordinate systems ({other} and {}), which isn't read yet: list tiles of one system",
                            tile.name
                        ),
                    };
                    return Err(bad(name, why));
                }
                Some(_) => {}
                None => first = Some((tile.name.clone(), system)),
            }
            held.get_or_insert(held_here);
        }
        counted = counted.saturating_add(p.count);
        unread = unread.saturating_add(p.unread);
        read_tiles += 1;
        sampled |= (p.points.len() as u64) < p.count;
        report.skipped += p.report.skipped;
        for note in p.report.messages {
            keep(&mut said, &tile.name, note);
        }
        let before = usize::try_from(shown).unwrap_or(usize::MAX);
        let added = crate::lidar::push_rows(&mut ds, p.points, crate::lidar::Ids::From(shown), has_rgb, wide, false)?;
        shown += added;
        match (&mut places, p.places) {
            (Some(all), Some(own)) => all.extend(own),
            (Some(all), None) => all.extend(std::iter::repeat_n(Coord::new(f64::NAN, f64::NAN), added as usize)),
            (None, Some(own)) => {
                let mut all = vec![Coord::new(f64::NAN, f64::NAN); before];
                all.extend(own);
                places = Some(all);
            }
            (None, None) => {}
        }
    }
    // The last tile's points are in: a Cancel since then still stops the read.
    crate::progress::check()?;
    if read_tiles == 0 {
        let why = left.first().map_or_else(|| "it lists no tiles".to_string(), |l| format!("{}: {}", l.name, l.why));
        return Err(bad(name, format!("none of its tiles can be read ({why})")));
    }

    // Alone, a dim tile would be read as 8-bit: which it is can't be told, so it is said.
    if wide && let Some(one) = dim.first() {
        let more = match dim.len() - 1 {
            0 => String::new(),
            1 => " (and 1 more tile)".to_string(),
            n => format!(" (and {n} more tiles)"),
        };
        report.messages.push(Note::loss(
            LossCode::AssumedColourDepth,
            format!(
                "{name}: the colours of {one}{more} never pass 255 in the points read and are read as 16-bit, as its other tiles' are: if they are 8-bit, they show dark"
            ),
        ));
    }

    if let Some((crs, held_in)) = held.or(held_first) {
        ds.crs = crs;
        ds.held_in = held_in;
    }
    if emptied {
        report.messages.push(Note::plain(format!(
            "{name}: none of the tiles it lists now has colours: its red, green and blue fields are kept, empty"
        )));
    }

    for s in said {
        let more = match s.tiles.saturating_sub(s.named.len()) {
            0 => String::new(),
            1 => " (and 1 more tile like it)".to_string(),
            n => format!(" (and {n} more tiles like it)"),
        };
        let each = s.named.iter().map(|(tile, text)| format!("{tile}: {text}")).collect::<Vec<_>>().join("; ");
        report.messages.push(Note { text: format!("{name}: {each}{more}"), loss: s.loss, tally: None });
    }
    if laz_total > limits.decompress {
        let tiles = laz.iter().filter(|&&n| n > 0).count();
        report.messages.push(Note::loss(
            LossCode::DroppedOverLimit,
            format!(
                "{name}: its {tiles} LAZ tiles have {laz_total} points, more than the {} decompressed for one list: only the first part of each tile, by its size, is read (list fewer tiles for the rest)",
                limits.decompress
            ),
        ));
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
    Ok(Cloud { ds, report, count, unread, places })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    /// A list's read, as for a layer added anew.
    fn read(path: &Path, name: &str, crs: Option<Crs>) -> Result<Cloud> {
        super::read(path, name, crs, false)
    }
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
        let source = LidarSource::open_vpc(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", None, false).unwrap();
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
        let source = LidarSource::open_vpc(&list, "area", None, false).unwrap();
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
        assert!(crate::source::materialize(&LidarSource::open_vpc(&list, "area", None, false).unwrap()).is_ok());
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
        let cloud = read_within(&list, "area", None, Limits { points: 4, ..Limits::READ }).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.count), (4, 8));
        let said = losses(&cloud);
        assert!(
            said.len() == 1 && said[0].0 == LossCode::DroppedOverLimit && said[0].1.contains("4 of the 8 points in its 2 tiles"),
            "{said:?}"
        );
        let whole = read_within(&list, "area", None, Limits { points: 8, ..Limits::READ }).unwrap();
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

    /// Tiles giving one kind of notice with different numbers each keep their own: the notice
    /// doesn't show the first tile's count as if it were every tile's (#5004).
    #[test]
    fn a_notice_of_one_kind_keeps_each_tiles_numbers() {
        let dir = Dir::new("each-count");
        // Past the edge of Web Mercator, so their places come out beyond longitude/latitude.
        let far = |n: usize| (0..n).map(|i| (20_500_000.0 + i as f64 * 1000.0, 0.0, 1.0, 2)).collect::<Vec<_>>();
        dir.tile("a.las", &far(2), 0);
        dir.tile("b.las", &far(3), 0);
        let cloud = read(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", Crs::from_epsg(3857)).unwrap();
        let said: Vec<_> =
            cloud.report.messages.iter().map(|n| n.text.as_str()).filter(|t| t.contains("beyond longitude/latitude")).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("a.las: 2 points") && said[0].contains("b.las: 3 points"), "{said:?}");
        assert!(!said[0].contains("more tile"), "{said:?}");
    }

    /// A `crs` given for a list whose tiles hold no points is the layer's system still (#5004).
    #[test]
    fn a_crs_given_for_tiles_without_points_is_kept() {
        let dir = Dir::new("empty-crs");
        dir.tile("a.las", &[], 0);
        dir.tile("b.las", &[], 0);
        let utm = Crs::from_epsg(32616);
        let cloud = read(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", utm).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.ds.crs, Some(cloud.ds.held_in)), (0, utm, utm));
    }

    /// Cancel after the last tile's points are counted still stops the read: it doesn't hand
    /// back the whole cloud (#5004).
    #[test]
    fn a_cancel_after_the_last_tile_stops_the_read() {
        let dir = Dir::new("cancel-last");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        dir.tile("b.las", &[(1.5, 2.5, 3.5, 2)], 0);
        let list = dir.list(&["../tiles/a.las", "../tiles/b.las"]);
        assert!(read(&list, "area", None).is_ok());
        let _probe = crate::progress::install(Some(crate::progress::tests::Counted::cancelling_after(2)));
        assert!(matches!(read(&list, "area", None), Err(DataError::Cancelled)));
    }

    /// A tile changed after its header was read is refused when its points are opened: the list's
    /// fields and its share of the points came from the header (#5004).
    #[test]
    fn a_tile_changed_since_its_header_was_read_is_refused() {
        let dir = Dir::new("changed");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let path = dir.0.join("tiles").join("a.las");
        let (_, _, _, stamp) = header_of(&path).unwrap();
        assert!(open_unchanged(&path, stamp).is_ok());
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2), (1.5, 2.5, 3.5, 2)], 6);
        let why = open_unchanged(&path, stamp).err().unwrap().to_string();
        assert!(why.contains("changed while the list was read"), "{why}");
    }
    /// A list of these features, beside the tiles' folder.
    fn list_of(dir: &Dir, features: Vec<serde_json::Value>) -> PathBuf {
        let path = dir.0.join("lists").join("area.vpc");
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        path
    }

    /// The shares add up to the cap and no tile gets more than it has; each tile with points gets
    /// one (#5004).
    #[test]
    fn shares_add_up_to_the_cap_and_no_tile_gets_more_than_it_has() {
        assert_eq!(allocate(&[1_999_999, 2], 2_000_000), [1_999_998, 2]);
        let mut many = vec![1u64; 10_000];
        many.insert(0, 2_000_000);
        let shares = allocate(&many, 2_000_000);
        assert_eq!(shares.iter().sum::<u64>(), 2_000_000);
        assert_eq!((shares[0], shares[1..].iter().all(|&s| s == 1)), (1_990_000, true));
        assert_eq!(allocate(&[3, 0, 4], 10), [3, 0, 4]);
        assert_eq!(allocate(&[7, 0, 5], 4), [2, 0, 2]);
        // More tiles than the cap: one each.
        assert_eq!(allocate(&[5, 5, 5], 2), [1, 1, 1]);
        // Tiles of one point each, past the cap: nothing to spread, and no division by it (#5300).
        assert_eq!(allocate(&[1, 0, 1, 1], 2), [1, 0, 1, 1]);
    }

    /// A tile's share is picked whole from its count: a share just under the count isn't halved
    /// by a stride rounded up (#5004).
    #[test]
    fn a_tiles_share_is_picked_whole() {
        let dir = Dir::new("whole-share");
        dir.tile("a.las", &(0..9).map(|i| (f64::from(i), 1.0, 1.0, 2)).collect::<Vec<_>>(), 0);
        dir.tile("b.las", &[(20.0, 1.0, 1.0, 2), (21.0, 1.0, 1.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las", "../tiles/b.las"]);
        let cloud = read_within(&list, "area", None, Limits { points: 10, ..Limits::READ }).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.count), (10, 11));
        assert!(losses(&cloud).iter().any(|(code, text)| *code == LossCode::DroppedOverLimit && text.contains("10 of the 11")));
    }

    /// A LAZ tile is decompressed past its last kept point, so a colour past it decides the
    /// list's colour depth (#5004).
    #[test]
    fn a_laz_tile_is_read_past_its_share_for_its_colours() {
        let dir = Dir::new("laz-colours");
        let points: Vec<_> = (0..10).map(|i| (f64::from(i), 1.0, 1.0, 2)).collect();
        let mut plain = las(2, 2, &points, None);
        for i in 0..10 {
            crate::lidar::tests::colour(&mut plain, i, [100, 100, 100]);
        }
        // Only the last point, which a share of 3 doesn't keep, is past 255.
        crate::lidar::tests::colour(&mut plain, 9, [1000, 1000, 1000]);
        std::fs::write(dir.0.join("tiles").join("a.laz"), crate::lidar::tests::laz(&plain, 50_000)).unwrap();
        let cloud = read_within(&dir.list(&["../tiles/a.laz"]), "area", None, Limits { points: 3, ..Limits::READ }).unwrap();
        assert_eq!(cloud.ds.features.len(), 3);
        let red = cloud.ds.fields.iter().position(|f| f.name == "red").unwrap();
        // Read as 16-bit: 100 is 0 in 8 bits.
        assert_eq!(cloud.ds.features.value(0, red), crate::ValueRef::Int(0));
    }

    /// A list's LAZ tiles share one decompression budget, each by its size, and say so (#4966).
    #[test]
    fn a_lists_laz_tiles_share_one_decompression_budget() {
        let dir = Dir::new("laz-budget");
        for name in ["a.laz", "b.laz"] {
            let points: Vec<_> = (0..10).map(|i| (f64::from(i), 1.0, 1.0, 2)).collect();
            std::fs::write(dir.0.join("tiles").join(name), crate::lidar::tests::laz(&las(2, 0, &points, None), 50_000)).unwrap();
        }
        let list = dir.list(&["../tiles/a.laz", "../tiles/b.laz"]);
        let cloud = read_within(&list, "area", None, Limits { decompress: 6, ..Limits::READ }).unwrap();
        assert_eq!(cloud.ds.features.len(), 6);
        let said = losses(&cloud);
        assert!(
            said.iter()
                .any(|(code, text)| *code == LossCode::DroppedOverLimit && text.contains("2 LAZ tiles have 20 points, more than the 6")),
            "{said:?}"
        );
        // Within the budget, nothing is said of it.
        let whole = read_within(&list, "area", None, Limits { decompress: 20, ..Limits::READ }).unwrap();
        assert_eq!((whole.ds.features.len(), losses(&whole).len()), (20, 0));
    }

    #[test]
    fn only_plain_tiles_that_fit_the_extra_scratch_go_to_workers() {
        let las = Share { points: 100, decompress: None };
        let laz = Share { points: 0, decompress: Some(0) };
        let large = Share { points: 300, decompress: None };
        let each = crate::lidar::las_scratch(100);
        let mixed = [las, laz, large, las];
        assert_eq!(tile_readers(&mixed, 4, each - 1), (vec![0, 1, 2, 3], vec![], 1));
        assert_eq!(tile_readers(&mixed, 4, each), (vec![1, 2], vec![0, 3], 2));
        assert_eq!(tile_readers(&[laz; 3], 4, usize::MAX), (vec![0, 1, 2], vec![], 1));
        assert_eq!(tile_readers(&[las; 4], 4, 2 * each - 1).2, 2);
        assert_eq!(tile_readers(&[las; 4], 4, 2 * each).2, 3);
        assert_eq!(tile_readers(&[las; 4], 2, usize::MAX).2, 2);
        assert_eq!(tile_readers(&[las; 2], 4, usize::MAX).2, 2);
        assert_eq!(tile_readers(&[las, laz], 4, each).2, 2);
        assert_eq!(tile_readers(&mixed, 1, usize::MAX), (vec![0, 1, 2, 3], vec![], 1));
        assert_eq!(tile_readers(&[], 4, 0).2, 1);
    }

    /// The tiles read on several threads give the same cloud, notices and places as on one (#4966).
    #[test]
    fn the_threads_read_the_same_cloud_as_one() {
        let dir = Dir::new("threads");
        let mut hrefs = Vec::new();
        for t in 0..6u32 {
            let points: Vec<_> = (0..20 + t * 7).map(|i| (500_000.0 + f64::from(i * 10 + t), 4_200_000.0, 1.0, 2)).collect();
            // Both the caller's LAZ tiles and workers' LAS tiles read a CRS record.
            let plain = las(2, if t % 2 == 0 { 2 } else { 0 }, &points, Some("EPSG:32616"));
            let (name, bytes) =
                if t % 3 == 0 { (format!("t{t}.laz"), crate::lidar::tests::laz(&plain, 8)) } else { (format!("t{t}.las"), plain) };
            std::fs::write(dir.0.join("tiles").join(&name), bytes).unwrap();
            hrefs.push(format!("../tiles/{name}"));
        }
        hrefs.push("../tiles/gone.las".into());
        let list = dir.list(&hrefs.iter().map(String::as_str).collect::<Vec<_>>());
        let on = |threads| {
            read_within(&list, "area", None, Limits { points: 60, decompress: 100, threads: Some(threads), colours: false }).unwrap()
        };
        let (one, four) = (on(1), on(4));
        assert_eq!(one.ds.crs, Crs::from_epsg(32616));
        assert_eq!(one.ds.features, four.ds.features);
        assert_eq!(one.report.messages, four.report.messages);
        assert_eq!(one.places, four.places);
        assert_eq!(one.count, four.count);
        assert_eq!(one.places.as_ref().map(Vec::len), Some(60));
        assert!(
            losses(&one).iter().any(|(code, text)| *code == LossCode::DroppedFeature && text.contains("gone.las")),
            "{:?}",
            losses(&one)
        );
        assert_eq!(one.ds.features.len(), 60);
    }

    /// A LAS-only list gives the same features, notices and places with several workers.
    #[test]
    fn las_only_tiles_read_the_same_cloud_as_one() {
        let dir = Dir::new("las-threads");
        let mut hrefs = Vec::new();
        for t in 0..6u32 {
            let points: Vec<_> = (0..20 + t * 7).map(|i| (500_000.0 + f64::from(i * 10 + t), 4_200_000.0, 1.0, 2)).collect();
            let name = format!("t{t}.las");
            let format = if t % 2 == 0 { 2 } else { 0 };
            std::fs::write(dir.0.join("tiles").join(&name), las(2, format, &points, None)).unwrap();
            hrefs.push(format!("../tiles/{name}"));
        }
        let list = dir.list(&hrefs.iter().map(String::as_str).collect::<Vec<_>>());
        let utm = Crs::from_epsg(32616);
        let on = |threads| {
            read_within(&list, "area", utm, Limits { points: 60, decompress: 100, threads: Some(threads), colours: false }).unwrap()
        };
        let (one, four) = (on(1), on(4));
        assert_eq!(one.ds.features, four.ds.features);
        assert_eq!(one.report.messages, four.report.messages);
        assert_eq!(one.places, four.places);
        assert_eq!(one.count, four.count);
        assert_eq!(one.places.as_ref().map(Vec::len), Some(60));
        assert!(losses(&one).iter().any(|(code, _)| *code == LossCode::DroppedOverLimit), "{:?}", losses(&one));
        assert_eq!(one.ds.features.len(), 60);
    }

    /// A tile on this computer is read before a web address in the list's `data` asset (#5004).
    #[test]
    fn a_local_las_asset_is_read_before_a_web_data_asset() {
        let dir = Dir::new("local-first");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let assets = json!({"data": {"href": "https://example.com/a.laz"}, "copy": {"href": "../tiles/a.las"}});
        let cloud = read(&list_of(&dir, vec![json!({"type": "Feature", "assets": assets})]), "area", None).unwrap();
        assert_eq!((cloud.ds.features.len(), losses(&cloud).len()), (1, 0));
        // With only the web address, it is named as one.
        let web = json!({"data": {"href": "https://example.com/a.laz"}});
        let why = read(&list_of(&dir, vec![json!({"type": "Feature", "assets": web})]), "area", None).err().unwrap().to_string();
        assert!(why.contains("web address"), "{why}");
    }

    /// A tile with a header but no point that can be read is left out as unreadable, rather than
    /// refusing the list for the system its header names (#5004).
    #[test]
    fn a_tile_that_fails_before_its_first_point_is_left_out() {
        let dir = Dir::new("no-points");
        let wkt = |epsg: u32| Crs::from_epsg(epsg).unwrap().definition_text();
        std::fs::write(dir.0.join("tiles").join("a.las"), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], Some(&wkt(32616)))).unwrap();
        let mut cut = las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], Some(&wkt(32617)));
        cut.truncate(cut.len() - usize::from(crate::lidar::header(&cut).unwrap().record_len));
        std::fs::write(dir.0.join("tiles").join("b.las"), cut).unwrap();
        let cloud = read(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", None).unwrap();
        assert_eq!((cloud.ds.features.len(), cloud.ds.crs), (1, Crs::from_epsg(32616)));
        let said = losses(&cloud);
        assert!(
            said.iter().any(|(code, text)| *code == LossCode::DroppedFeature && text.contains("b.las (none of its points")),
            "{said:?}"
        );
    }

    /// Tiles whose systems can't be read are one system when they declare the same text, and the
    /// list is refused, asking for its system, when they don't (#5004).
    #[test]
    fn systems_that_cant_be_read_are_compared_by_their_text() {
        let dir = Dir::new("unread");
        let write = |name: &str, wkt: &str| {
            std::fs::write(dir.0.join("tiles").join(name), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], Some(wkt))).unwrap();
        };
        let (one, other) =
            ("PROJCS[\"made up\",PROJECTION[\"Nothing_Like_It\"]]", "PROJCS[\"made up too\",PROJECTION[\"Nothing_Like_It\"]]");
        write("a.las", one);
        write("b.las", one);
        write("c.las", other);
        let same = read(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", None).unwrap();
        assert_eq!(same.ds.features.len(), 2);
        assert!(losses(&same).iter().any(|(code, _)| *code == LossCode::AssumedCrs));
        let why = read(&dir.list(&["../tiles/a.las", "../tiles/c.las"]), "area", None).err().unwrap().to_string();
        assert!(why.contains("can't be read") && why.contains("crs"), "{why}");
    }

    /// A tile naming longitude/latitude and one naming nothing are one system, as the one naming
    /// nothing is read as longitude/latitude (#5004).
    #[test]
    fn a_tile_naming_longitude_latitude_matches_one_naming_none() {
        let dir = Dir::new("lonlat-none");
        let wgs84 = Crs::LonLat.definition_text();
        std::fs::write(dir.0.join("tiles").join("a.las"), las(4, 6, &[(1.0, 2.0, 3.0, 2)], Some(&wgs84))).unwrap();
        dir.tile("b.las", &[(1.5, 2.5, 3.0, 2)], 6);
        assert_eq!(read(&dir.list(&["../tiles/a.las", "../tiles/b.las"]), "area", None).unwrap().ds.features.len(), 2);
    }

    /// A tile whose own system can't be read takes the one its list gives for it (WKT2, PROJJSON,
    /// an EPSG code), and says so; an override still wins (#4998).
    #[test]
    fn a_list_gives_the_system_a_tile_cant() {
        let dir = Dir::new("listed-crs");
        let bogus = "PROJCS[\"made up\",PROJECTION[\"Nothing_Like_It\"]]";
        std::fs::write(dir.0.join("tiles").join("a.las"), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], Some(bogus))).unwrap();
        let utm = Crs::from_epsg(32616);
        let wkt2 = r#"PROJCRS["WGS 84 / UTM zone 16N",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563]]],CONVERSION["UTM zone 16N",METHOD["Transverse Mercator"]],CS[Cartesian,2],ID["EPSG",32616]]"#;
        for properties in [
            json!({"proj:wkt2": wkt2}),
            json!({"proj:projjson": {"type": "ProjectedCRS", "id": {"authority": "EPSG", "code": 32616}}}),
            json!({"proj:epsg": 32616}),
            json!({"proj:code": "EPSG:32616"}),
            json!({"proj:code": "epsg:32616"}),
        ] {
            let feature = json!({"type": "Feature", "properties": properties, "assets": {"data": {"href": "../tiles/a.las"}}});
            let list = list_of(&dir, vec![feature]);
            let cloud = read(&list, "area", None).unwrap();
            assert_eq!((cloud.ds.crs, Some(cloud.ds.held_in)), (utm, utm), "{properties}");
            // The list's system is assumed for the tile: said once, with a code (#5300).
            let assumed: Vec<_> = losses(&cloud).into_iter().filter(|(code, _)| *code == LossCode::AssumedCrs).collect();
            assert!(assumed.len() == 1 && assumed[0].1.contains("its list gives for it is taken"), "{properties}: {assumed:?}");
            let other = Crs::from_epsg(32617);
            assert_eq!(read(&list, "area", other).unwrap().ds.crs, other);
        }
    }

    /// A tile that declares no system, whose list gives one that can't be read, says its
    /// coordinates are kept as they are, with a code, as a single file does (#5300).
    #[test]
    fn a_list_system_that_cant_be_read_is_said_by_a_tile_without_one() {
        let dir = Dir::new("listed-crs-unread");
        std::fs::write(dir.0.join("tiles").join("a.las"), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], None)).unwrap();
        let bogus = r#"PROJCRS["made up",CONVERSION["none",METHOD["Nothing_Like_It"]]]"#;
        let feature = json!({"type": "Feature", "properties": {"proj:wkt2": bogus}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![feature]), "area", None).unwrap();
        assert!(
            losses(&cloud)
                .iter()
                .any(|(code, text)| *code == LossCode::AssumedCrs && text.contains("the one its list gives can't be used")),
            "{:?}",
            cloud.report.messages
        );
        // A code or definition this doesn't know is said too, whichever form gives it.
        for properties in [
            json!({"proj:epsg": 999_999}),
            json!({"proj:code": "ESRI:999999"}),
            json!({"proj:projjson": {"type": "ProjectedCRS", "name": "custom"}}),
        ] {
            let feature = json!({"type": "Feature", "properties": properties, "assets": {"data": {"href": "../tiles/a.las"}}});
            let cloud = read(&list_of(&dir, vec![feature]), "area", None).unwrap();
            let assumed: Vec<_> = losses(&cloud).into_iter().filter(|(code, _)| *code == LossCode::AssumedCrs).collect();
            assert!(assumed.len() == 1 && assumed[0].1.contains("isn't a system RustGIS knows"), "{properties}: {assumed:?}");
        }
        // A list that gives none says nothing of it ("proj:epsg": null is how STAC says so): only
        // that the tile says no system, once.
        let none = json!({"type": "Feature", "properties": {"proj:epsg": null}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![none]), "area", None).unwrap();
        let assumed: Vec<_> = losses(&cloud).into_iter().filter(|(code, _)| *code == LossCode::AssumedCrs).collect();
        assert!(assumed.len() == 1 && assumed[0].1.contains("doesn't say its coordinate system"), "{assumed:?}");
        // With an EPSG code beside it, the code is taken for the tile, which says so, with that the
        // list's definition couldn't be read.
        let coded = json!({"type": "Feature", "properties": {"proj:wkt2": bogus, "proj:epsg": 32616}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![coded]), "area", None).unwrap();
        let assumed: Vec<_> = losses(&cloud).into_iter().filter(|(code, _)| *code == LossCode::AssumedCrs).collect();
        assert!(assumed.iter().any(|(_, text)| text.contains("the one its code gives is taken")), "{assumed:?}");
        assert!(assumed.iter().any(|(_, text)| text.contains("its list gives for it is taken")), "{assumed:?}");
        // A readable definition beside the code: only that the tile takes it.
        let clean = json!({"type": "Feature", "properties": {"proj:wkt2": "EPSG:32616", "proj:epsg": 32616}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![clean]), "area", None).unwrap();
        let assumed: Vec<_> = losses(&cloud).into_iter().filter(|(code, _)| *code == LossCode::AssumedCrs).collect();
        assert!(assumed.len() == 1 && assumed[0].1.contains("its list gives for it is taken"), "{assumed:?}");
    }

    /// A tile that declares no system takes the one its list gives, and says so, with what reading
    /// the list's system lost: a grid shift it doesn't apply (#5300).
    #[test]
    fn a_tile_without_a_system_says_it_takes_its_lists() {
        use crate::raster::wkt::tests::BOUND_BY_A_GRID;
        let dir = Dir::new("listed-crs-none");
        std::fs::write(dir.0.join("tiles").join("a.las"), las(4, 6, &[(500_000.0, 4_200_000.0, 1.0, 2)], None)).unwrap();
        let feature =
            json!({"type": "Feature", "properties": {"proj:wkt2": BOUND_BY_A_GRID}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![feature]), "area", None).unwrap();
        let said = |what: &str| cloud.report.messages.iter().any(|n| n.text.contains(what));
        assert!(said("declares no coordinate system; the coordinate system its list gives for it is taken"), "{:?}", cloud.report.messages);
        assert!(
            losses(&cloud).iter().any(|(code, text)| *code == LossCode::ApproximatedTransformation && text.contains("conus")),
            "{:?}",
            cloud.report.messages
        );
        // A list that gives none says nothing of it.
        let bare = json!({"type": "Feature", "properties": {}, "assets": {"data": {"href": "../tiles/a.las"}}});
        let cloud = read(&list_of(&dir, vec![bare]), "area", None).unwrap();
        assert!(cloud.report.messages.iter().all(|n| !n.text.contains("its list gives")), "{:?}", cloud.report.messages);
    }
    /// A saved layer's colour fields are kept, empty and said, when the only tile with colours is
    /// gone: reopening it isn't refused as a changed schema (#5004).
    #[test]
    fn a_saved_layers_colours_are_kept_when_no_tile_has_them() {
        let dir = Dir::new("kept-colours");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las", "../tiles/gone.las"]);
        let cloud = super::read(&list, "area", None, true).unwrap();
        let names: Vec<_> = cloud.ds.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["z", "intensity", "classification", "return", "red", "green", "blue"]);
        assert_eq!(cloud.ds.features.value(0, 4), crate::ValueRef::Null);
        assert!(cloud.report.messages.iter().any(|n| n.loss.is_none() && n.text.contains("kept, empty")), "{:?}", cloud.report.messages);
        // Through the source, as a saved project opens it.
        let saved = crate::lidar::fields(true);
        let source = crate::source::open_path_for_fields(&list, None, &saved).unwrap();
        assert_eq!(source.info().fields.len(), 7);
        // A layer added anew has no colour fields to keep.
        assert_eq!(read(&list, "area", None).unwrap().ds.fields.len(), 4);
    }
    /// A list under another name is read as GeoJSON, its tiles' outlines, and said as a list of
    /// point clouds; GeoJSON without LAS or LAZ assets says nothing of it (#4998).
    #[test]
    fn a_list_read_as_geojson_is_said_to_name_point_clouds() {
        let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]});
        // Its first feature names no tile: a later one tells (#5300).
        let list = json!({"type": "FeatureCollection", "features": [
            {"type": "Feature", "geometry": square, "properties": {}},
            {"type": "Feature", "geometry": square, "properties": {}, "assets": {"data": {"href": "./a.laz?sig=1"}}}
        ]});
        let (ds, report) = crate::io::read_geojson(&list.to_string(), "list").unwrap();
        assert_eq!(ds.features.len(), 2);
        assert!(report.messages.iter().any(|n| n.loss.is_none() && n.text == NAMES_POINT_CLOUDS), "{:?}", report.messages);
        // Read in place, as a large file is.
        let dir = Dir::new("list-as-geojson");
        let path = dir.0.join("lists").join("area.json");
        std::fs::write(&path, list.to_string()).unwrap();
        let source = crate::source::geojson::GeoJsonSource::open_path(&path, "area").unwrap();
        assert!(source.info().notes.iter().any(|n| n.text == NAMES_POINT_CLOUDS), "{:?}", source.info().notes);
        let plain = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "geometry": square, "properties": {}}]});
        let (_, report) = crate::io::read_geojson(&plain.to_string(), "plain").unwrap();
        assert!(report.messages.iter().all(|n| n.text != NAMES_POINT_CLOUDS));
    }

    /// A list's tile stamps change when a tile does, so an opening made before isn't taken (#4998).
    #[test]
    fn a_lists_tile_stamps_follow_its_tiles() {
        let dir = Dir::new("tile-stamps");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las", "../tiles/gone.las"]);
        let paths = tile_paths(&list).unwrap();
        let before = tile_stamps(&list, &paths);
        assert_eq!((paths.len(), before.len()), (2, 1));
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2), (1.5, 2.5, 3.5, 2)], 0);
        assert_ne!(tile_stamps(&list, &paths), before);
        // A tile missing when the list was read and there now changes them too.
        let changed = tile_stamps(&list, &paths);
        dir.tile("gone.las", &[(1.0, 2.0, 3.0, 2)], 0);
        assert_ne!(tile_stamps(&list, &paths), changed);
    }

    /// Rewrite the list between stamping and reading its tiles. A second parse would fail.
    #[test]
    fn read_ahead_opens_the_tiles_it_stamped() {
        let dir = Dir::new("prepared");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las"]);
        let mut stamped = Vec::new();
        let source = LidarSource::open_vpc_ahead(&list, "area", None, |paths| {
            stamped.extend(tile_stamps(&list, &paths));
            std::fs::write(&list, "{}").unwrap();
        })
        .unwrap();
        assert_eq!(stamped.len(), 1);
        assert_eq!(source.info().count, Some(1));
    }

    /// Under a run's guard, a protected list isn't read for its tiles, and a protected tile isn't
    /// looked at for its stamp (#5300).
    #[test]
    fn stamps_are_taken_only_where_a_guarded_run_may_read() {
        let dir = Dir::new("guarded-stamps");
        dir.tile("a.las", &[(1.0, 2.0, 3.0, 2)], 0);
        let list = dir.list(&["../tiles/a.las"]);
        let tiles = std::fs::canonicalize(dir.0.join("tiles")).unwrap();
        let guarded = |protected: PathBuf, f: &dyn Fn() -> usize| {
            let guard = crate::open_guard::Guard::new(vec![protected], std::slice::from_ref(&list), "run it yourself");
            crate::open_guard::with_guard(Some(guard), f)
        };
        let paths = tile_paths(&list).unwrap();
        assert_eq!(guarded(tiles, &|| tile_stamps(&list, &paths).len()), 0);
        assert_eq!(guarded(dir.0.join("elsewhere"), &|| tile_stamps(&list, &paths).len()), 1);
        // A list in a protected folder isn't read for its tiles.
        let lists = std::fs::canonicalize(list.parent().unwrap()).unwrap();
        let guard = crate::open_guard::Guard::new(vec![lists], std::slice::from_ref(&list), "run it yourself");
        assert!(crate::open_guard::with_guard(Some(guard), || tile_paths(&list)).is_none());
    }
}
