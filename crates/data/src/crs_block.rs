//! A dataset's coordinate system block (`crs_block`, #1853 piece 7): what a dataset's
//! coordinate system says beyond the horizontal one it holds its geometry in
//! ([`crate::Dataset::held_in`]). It records the vertical system its heights are in, that they are
//! above the ellipsoid, or that it has heights in a vertical system the file didn't give.
//!
//! The horizontal system is never written here, so the block can't contradict `held_in`: a
//! compound system (`EPSG:25832+5783`) is `held_in` with this block's vertical part. The vertical
//! part is applied by [`crate::raster::heights`]: heights change only when converted to another
//! vertical system ([`crate::Dataset::convert_heights`]).
//! A project with a block requires `crs-block`.

use serde::{Deserialize, Serialize};

/// The longest vertical system definition used, as PROJJSON text (64 KiB): a vertical system
/// takes a few hundred bytes, so a longer one is a hand edit or damage, kept but not read.
pub const MAX_PROJJSON_BYTES: usize = 64 << 10;

/// What a dataset records of its heights' vertical coordinate system: its PROJJSON, or that the
/// file didn't give one. Saved as [`SavedCrsBlock`] reads it, from a borrow, so a save copies
/// nothing.
#[derive(Clone, Debug, Deserialize)]
#[serde(from = "SavedCrsBlock")]
pub struct CrsBlock(std::sync::Arc<Inner>);

impl Serialize for CrsBlock {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = s.serialize_struct("SavedCrsBlock", 1)?;
        match &self.0.vertical {
            Vertical::Unknown => st.serialize_field("vertical", &VerticalWord::Unknown)?,
            Vertical::Ellipsoidal => st.serialize_field("vertical", &VerticalWord::Ellipsoidal)?,
            Vertical::System(map) => st.serialize_field("vertical", map)?,
            Vertical::Unusable(saved) => st.serialize_field("vertical", saved)?,
        }
        st.end()
    }
}

/// Described as it is saved ([`SavedCrsBlock`]).
#[cfg(feature = "schema")]
impl schemars::JsonSchema for CrsBlock {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "CrsBlock".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        SavedCrsBlock::json_schema(generator)
    }
}

/// What a [`CrsBlock`] holds: shared, so a dataset without one pays a pointer and a copy of a
/// layer (an Undo step) shares it.
#[derive(Clone, Debug)]
struct Inner {
    vertical: Vertical,
    /// A vertical system the read couldn't use, not yet said ([`CrsBlock::unread`]).
    unread: bool,
}

/// The vertical part of a [`CrsBlock`].
#[derive(Clone, Debug, PartialEq)]
enum Vertical {
    /// The dataset has heights, in a vertical system the file didn't give.
    Unknown,
    /// The heights are above the ellipsoid of the dataset's own datum.
    Ellipsoidal,
    /// A PROJJSON `VerticalCRS`, kept as it was read.
    System(serde_json::Map<String, serde_json::Value>),
    /// A vertical system this version can't use (from a newer RustGIS, a hand edit), or a word
    /// other than `unknown` and `ellipsoidal`: taken as unknown, and saved again as it was read.
    Unusable(SavedVertical),
}

/// Two blocks are equal when they say the same, whether or not a read has said it yet.
impl PartialEq for CrsBlock {
    fn eq(&self, other: &Self) -> bool {
        self.0.vertical == other.0.vertical
    }
}

impl CrsBlock {
    fn of(vertical: Vertical, unread: bool) -> Self {
        Self(std::sync::Arc::new(Inner { vertical, unread }))
    }

    /// Heights in a vertical system the file didn't give.
    pub fn unknown() -> Self {
        Self::of(Vertical::Unknown, false)
    }

    /// Heights above the ellipsoid of the dataset's own datum, as GPS gives them: they have no
    /// vertical system of their own.
    pub fn ellipsoidal() -> Self {
        Self::of(Vertical::Ellipsoidal, false)
    }

    /// Whether its heights are above the ellipsoid ([`CrsBlock::ellipsoidal`]).
    pub fn is_ellipsoidal(&self) -> bool {
        self.0.vertical == Vertical::Ellipsoidal
    }

    /// Its heights in a message: the vertical system by its name, of which the first 80 characters.
    pub fn label(&self) -> String {
        self.full_label().chars().take(80).collect()
    }

    /// [`Self::label`] with the whole name, for a caller that redacts it before it is cut: what is
    /// left of a login cut in two isn't recognised.
    pub fn full_label(&self) -> String {
        match &self.0.vertical {
            Vertical::Ellipsoidal => "heights above the ellipsoid".into(),
            Vertical::System(map) => match map.get("name").and_then(serde_json::Value::as_str) {
                Some(name) => name.into(),
                None => "heights in an unnamed vertical coordinate system".into(),
            },
            Vertical::Unknown | Vertical::Unusable(_) => "heights in an unknown vertical coordinate system".into(),
        }
    }

    /// Heights in the vertical system `projjson` gives: a PROJJSON `VerticalCRS` terrio-crs reads,
    /// with a readable unit. Refused, saying why, otherwise. An EPSG code beside a unit or direction
    /// that EPSG's system of that code hasn't is left out: heights in feet aren't in one in metres.
    pub fn vertical(projjson: &str) -> Result<Self, String> {
        if projjson.len() > MAX_PROJJSON_BYTES {
            return Err(too_long());
        }
        let value: serde_json::Value = serde_json::from_str(projjson).map_err(|e| format!("not PROJJSON: {e}"))?;
        let serde_json::Value::Object(mut map) = value else { return Err("not a PROJJSON object".into()) };
        // Of a document of its own: here it is part of a project, as it is part of a compound system.
        map.remove("$schema");
        let axis = check(&map, projjson)?;
        Ok(Self::of(Vertical::System(with_its_code(map, &axis)), false))
    }

    /// Heights in the vertical system EPSG's `code` is, or, for a compound system (`EPSG:7415`),
    /// has as its vertical part. `None` for a system without one.
    pub fn of_epsg(code: u32) -> Option<Self> {
        let vertical = |code| terrio_crs::SpatialRef::from_epsg(code).ok()?.to_projjson().ok().and_then(|text| Self::vertical(&text).ok());
        vertical(code).or_else(|| vertical(terrio_crs::SpatialRef::from_epsg(code).ok()?.compound_parts()?.1))
    }

    /// What heights in EPSG's `code` are in: the vertical system [`CrsBlock::of_epsg`] gives, or above
    /// the ellipsoid of its own datum for a geographic 3D system (`EPSG:4979`). `None` for a system in
    /// x and y alone, and for a geocentric one, whose third number isn't a height.
    pub fn of_code(code: u32) -> Option<Self> {
        Self::of_epsg(code).or_else(|| {
            let system = terrio_crs::SpatialRef::from_epsg(code).ok()?;
            (system.has_height() && system.is_geographic() && system.compound_parts().is_none()).then(Self::ellipsoidal)
        })
    }

    /// What the system a PROJJSON `crs` gives says heights are in: its vertical part, or above the
    /// ellipsoid for one with a third axis of its own. `None` when it says nothing, and why when
    /// it can't be recorded. A bound system is read as its source, and a system given only by its
    /// EPSG code as the registry has it.
    pub(crate) fn of_projjson(crs: &serde_json::Value) -> Option<Result<Self, String>> {
        let crs = unbound(crs);
        let Some(parts) = crs.get("components").and_then(|c| c.as_array()) else {
            if let Some(height) = own_height_axis(crs) {
                return Some(height.map(|()| Self::ellipsoidal()));
            }
            let id =
                crs.get("id").filter(|id| id.get("authority").and_then(|a| a.as_str()).is_some_and(|a| a.eq_ignore_ascii_case("EPSG")))?;
            let code = id.get("code").and_then(|c| c.as_u64().or_else(|| c.as_str().and_then(|s| s.parse().ok())))?;
            return Self::of_code(u32::try_from(code).ok()?).map(Ok);
        };
        let vertical = parts.iter().map(unbound).find(|part| part.get("type").and_then(|t| t.as_str()) == Some("VerticalCRS"))?;
        Some(serde_json::to_string(vertical).map_err(|e| e.to_string()).and_then(|text| Self::vertical(&text)))
    }

    /// The block of a dataset whose rows are read again, or replaced by others, from its source:
    /// what the `read` found, as it is of the rows read, not what the dataset `held`. A value of a
    /// newer RustGIS this version can't use is kept unless the read found a system it can.
    pub fn read_again(held: Option<&Self>, read: Option<Self>) -> Option<Self> {
        match held {
            Some(held) if matches!(held.0.vertical, Vertical::Unusable(_)) && read.as_ref().is_none_or(Self::is_unknown) => {
                Some(held.clone())
            }
            _ => read,
        }
    }

    /// The vertical system's EPSG code, when its definition gives one.
    pub(crate) fn epsg(&self) -> Option<u32> {
        let Vertical::System(map) = &self.0.vertical else { return None };
        code(map).filter(|(authority, _)| authority == "EPSG").and_then(|(_, code)| code.parse().ok())
    }

    /// The vertical system's name (`NAVD88 height`), when one is known.
    pub fn name(&self) -> Option<&str> {
        match &self.0.vertical {
            Vertical::System(map) => map.get("name").and_then(serde_json::Value::as_str),
            Vertical::Unknown | Vertical::Ellipsoidal | Vertical::Unusable(_) => None,
        }
    }

    /// Whether the dataset has heights in a vertical system the file didn't give, or one this
    /// version can't use.
    pub fn is_unknown(&self) -> bool {
        matches!(self.0.vertical, Vertical::Unknown | Vertical::Unusable(_))
    }

    /// Whether it gives its vertical system's code, which tells it from another of the same definition.
    pub fn has_code(&self) -> bool {
        matches!(&self.0.vertical, Vertical::System(map) if code(map).is_some())
    }

    /// Whether the two give the same vertical system: both unknown, both above the ellipsoid (of one
    /// datum only when the two datasets are held in one: compare `held_in` too), one this version
    /// can't use saved alike in both, or known by one code (`EPSG:5703`) with the same unit and
    /// direction however each file's program wrote it out, or, when one gives no code, by one
    /// definition.
    pub fn same_system(&self, other: &Self) -> bool {
        let (Vertical::System(a), Vertical::System(b)) = (&self.0.vertical, &other.0.vertical) else {
            return self == other;
        };
        match (code(a), code(b)) {
            (Some(a), Some(b)) => a == b && self.vertical_axis().zip(other.vertical_axis()).is_none_or(|(x, y)| same_axis(&x, &y)),
            // `$schema` names the version of PROJJSON it is written in, for a document of its own,
            // and a code one of them gives is of the same definition, as is one inside it.
            _ => {
                let definition = |map: &serde_json::Map<String, serde_json::Value>| {
                    let mut map = map.clone();
                    map.retain(|k, _| k != "$schema" && k != "id");
                    map
                };
                same_members(&definition(a), &definition(b))
            }
        }
    }

    /// The vertical system as PROJJSON text, when one is known.
    pub fn projjson(&self) -> Option<String> {
        match &self.0.vertical {
            Vertical::System(map) => serde_json::to_string(map).ok(),
            Vertical::Unknown | Vertical::Ellipsoidal | Vertical::Unusable(_) => None,
        }
    }

    /// The unit and direction of the heights (metres per unit, whether they are depths), and
    /// the vertical system's EPSG code, when one is known.
    pub fn vertical_axis(&self) -> Option<terrio_crs::VerticalAxis> {
        terrio_crs::SpatialRef::from_projjson(&self.projjson()?).ok()?.vertical_axis()
    }

    /// Whether a read found a vertical system it can't use, which it takes as unknown and keeps
    /// unchanged: for the reader to say, once ([`CrsBlock::clear_unread`]).
    pub fn unread(&self) -> bool {
        self.0.unread
    }

    /// Marks the unread vertical system said.
    pub fn clear_unread(&mut self) {
        if self.0.unread {
            std::sync::Arc::make_mut(&mut self.0).unread = false;
        }
    }
}

/// The system a PROJJSON `BoundCRS` gives the source of, or `crs` itself when it isn't one.
pub(crate) fn unbound(mut crs: &serde_json::Value) -> &serde_json::Value {
    /// Bound systems around a system, at most: a file's text can nest them without end.
    const DEPTH: usize = 8;
    for _ in 0..DEPTH {
        match crs.get("source_crs").filter(|_| crs.get("type").and_then(|t| t.as_str()) == Some("BoundCRS")) {
            Some(source) => crs = source,
            None => break,
        }
    }
    crs
}

/// Whether a PROJJSON system that isn't a compound one has a height of its own, the third axis of a
/// geographic or projected 3D system: above the ellipsoid of its datum (ISO 19111). An error when it
/// isn't in metres and up, as heights above the ellipsoid are recorded. `None` in x and y alone and for
/// a geocentric system.
fn own_height_axis(crs: &serde_json::Value) -> Option<Result<(), String>> {
    let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|t| t.as_str()).unwrap_or_default().to_ascii_lowercase();
    let axes = crs.get("coordinate_system")?;
    let third = axes.get("axis")?.as_array()?.get(2)?;
    if text(crs, "type") != "projectedcrs" && text(axes, "subtype") != "ellipsoidal" {
        return None;
    }
    let unit = third.get("unit");
    let metres = unit.is_some_and(|u| {
        u.as_str() == Some("metre")
            || u.get("conversion_factor").and_then(serde_json::Value::as_f64).is_some_and(|f| (f - 1.0).abs() < 1e-9)
    });
    Some(if metres && text(third, "direction") == "up" {
        Ok(())
    } else {
        Err("heights above the ellipsoid that aren't in metres, up".into())
    })
}

/// The authority and code a system's definition gives (`EPSG`, `5703`).
fn code(map: &serde_json::Map<String, serde_json::Value>) -> Option<(String, String)> {
    let id = map.get("id")?;
    let code = id.get("code")?;
    let code = code.as_str().map_or_else(|| code.to_string(), str::to_string);
    Some((id.get("authority")?.as_str()?.to_ascii_uppercase(), code))
}

/// Whether two vertical axes share unit and direction, within PROJJSON's unit tolerance.
fn same_axis(a: &terrio_crs::VerticalAxis, b: &terrio_crs::VerticalAxis) -> bool {
    a.down == b.down && (a.to_meter - b.to_meter).abs() <= a.to_meter.abs().max(b.to_meter.abs()) * 1e-9
}

/// The vertical system `map` (with `own`, its vertical axis), without an EPSG code whose system is
/// in another unit or direction than it gives.
fn with_its_code(
    mut map: serde_json::Map<String, serde_json::Value>,
    own: &terrio_crs::VerticalAxis,
) -> serde_json::Map<String, serde_json::Value> {
    let named = code(&map).filter(|(authority, _)| authority == "EPSG").and_then(|(_, code)| code.parse().ok());
    let theirs = named.and_then(|code| terrio_crs::SpatialRef::from_epsg(code).ok()?.vertical_axis());
    if theirs.is_some_and(|theirs| !same_axis(&theirs, own)) {
        map.remove("id");
    }
    map
}

fn too_long() -> String {
    format!("its definition is longer than {} KiB", MAX_PROJJSON_BYTES >> 10)
}

/// Whether `map` (with `text`, its JSON) is a vertical system this version can use, returning its
/// vertical axis.
fn check(map: &serde_json::Map<String, serde_json::Value>, text: &str) -> Result<terrio_crs::VerticalAxis, String> {
    if map.get("type").and_then(serde_json::Value::as_str) != Some("VerticalCRS") {
        return Err("not a PROJJSON VerticalCRS".into());
    }
    let sr = terrio_crs::SpatialRef::from_projjson(text).map_err(|e| e.to_string())?;
    sr.vertical_axis().ok_or_else(|| "its height unit can't be read".into())
}

/// What a dataset records of its heights' vertical coordinate system: its PROJJSON, or that the
/// file didn't give one.
#[derive(Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
struct SavedCrsBlock {
    vertical: SavedVertical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(untagged)]
enum SavedVertical {
    Known(VerticalWord),
    /// A PROJJSON `VerticalCRS` (PROJJSON v0.7).
    System(serde_json::Map<String, serde_json::Value>),
    /// A word a later release may give, kept as it is.
    Word(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
enum VerticalWord {
    /// Heights in a vertical system the file didn't give.
    Unknown,
    /// Heights above the ellipsoid of the dataset's own datum.
    Ellipsoidal,
}

impl From<SavedCrsBlock> for CrsBlock {
    /// A vertical system this version can't use (not a `VerticalCRS`, unreadable, longer than
    /// [`MAX_PROJJSON_BYTES`]) is taken as unknown, kept to be saved again unchanged (shared by the
    /// layer's copies), and marked [`CrsBlock::unread`] for the read to say.
    fn from(saved: SavedCrsBlock) -> Self {
        match saved.vertical {
            SavedVertical::Known(VerticalWord::Unknown) => Self::unknown(),
            SavedVertical::Known(VerticalWord::Ellipsoidal) => Self::ellipsoidal(),
            SavedVertical::System(map) => {
                let axis = serde_json::to_string(&map)
                    .ok()
                    .filter(|text| text.len() <= MAX_PROJJSON_BYTES)
                    .and_then(|text| check(&map, &text).ok());
                match axis {
                    Some(axis) => Self::of(Vertical::System(with_its_code(map, &axis)), false),
                    None => Self::of(Vertical::Unusable(SavedVertical::System(map)), true),
                }
            }
            word @ SavedVertical::Word(_) => Self::of(Vertical::Unusable(word), true),
        }
    }
}

/// Whether two definitions say the same, a code (`id`) that only one of them gives aside. As deep as
/// what reads them allows.
fn same_definition(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => same_members(a, b),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_definition(a, b)),
        _ => a == b,
    }
}

fn same_members(a: &serde_json::Map<String, serde_json::Value>, b: &serde_json::Map<String, serde_json::Value>) -> bool {
    let both = |(k, v): (&String, &serde_json::Value)| b.get(k).map_or(k == "id", |w| same_definition(v, w));
    a.iter().all(both) && b.keys().all(|k| k == "id" || a.contains_key(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NAVD88 height (ftUS), EPSG:6360, as terrio-crs writes it.
    fn navd88_ftus() -> String {
        terrio_crs::SpatialRef::from_epsg(6360).and_then(|s| s.to_projjson()).unwrap()
    }

    #[test]
    fn a_vertical_system_gives_its_unit_and_direction_and_reads_back() {
        let block = CrsBlock::vertical(&navd88_ftus()).unwrap();
        let axis = block.vertical_axis().unwrap();
        assert_eq!((axis.epsg, axis.down), (Some(6360), false));
        assert!((axis.to_meter - 1200.0 / 3937.0).abs() < 1e-15);
        let saved = serde_json::to_value(&block).unwrap();
        assert_eq!(saved["vertical"]["type"], "VerticalCRS");
        let back: CrsBlock = serde_json::from_value(saved).unwrap();
        assert_eq!(back, block);
        assert!(!back.unread());
    }

    /// The same system by its code, written with other keys or a code in quotes; without a code, by
    /// its definition, whatever PROJJSON version it names.
    #[test]
    fn a_system_written_two_ways_is_the_same() {
        let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&navd88_ftus()).unwrap();
        let block = |edit: &dyn Fn(&mut serde_json::Map<String, serde_json::Value>)| {
            let mut map = map.clone();
            edit(&mut map);
            CrsBlock::vertical(&serde_json::Value::Object(map).to_string()).unwrap()
        };
        let own = block(&|_| ());
        let other_name = |map: &mut serde_json::Map<String, serde_json::Value>| map.insert("name".into(), "NAVD88 (feet)".into());
        let coded = block(&|map| {
            other_name(map);
            map.insert("id".into(), serde_json::json!({"authority": "EPSG", "code": "6360"}));
        });
        assert!(own != coded && own.same_system(&coded));
        let uncoded = block(&|map| drop(map.remove("id")));
        let undated = block(&|map| drop((map.remove("id"), map.remove("$schema"))));
        let renamed = block(&|map| drop((map.remove("id"), other_name(map))));
        assert!(uncoded.same_system(&undated) && !uncoded.same_system(&renamed));
        // DuckDB writes the parts without codes too; two that give other ones aren't the same.
        let datum = |id: Option<u32>| {
            block(&|map| {
                map.remove("id");
                let datum = map["datum"].as_object_mut().unwrap();
                assert!(datum.remove("id").is_some());
                datum.extend(id.map(|code| ("id".into(), serde_json::json!({"authority": "EPSG", "code": code}))));
            })
        };
        assert!(own.same_system(&datum(None)) && datum(None).same_system(&own));
        assert!(!own.same_system(&datum(Some(1))) && datum(Some(1)).same_system(&datum(None)));
        // One with its code and one without.
        assert!(own.same_system(&uncoded) && uncoded.same_system(&own) && !own.same_system(&renamed));
        let depth = terrio_crs::SpatialRef::from_epsg(5715).and_then(|s| s.to_projjson()).unwrap();
        assert!(!own.same_system(&CrsBlock::vertical(&depth).unwrap()));
        assert!(CrsBlock::unknown().same_system(&CrsBlock::unknown()));
        assert!(!own.same_system(&CrsBlock::unknown()) && !CrsBlock::unknown().same_system(&own));
        // Two this version can't use may be two systems, and neither is just unknown.
        let newer =
            |name: &str| serde_json::from_value::<CrsBlock>(serde_json::json!({"vertical": {"type": "Newer", "name": name}})).unwrap();
        assert!(newer("a").same_system(&newer("a")) && !newer("a").same_system(&newer("b")));
        assert!(!newer("a").same_system(&CrsBlock::unknown()) && !newer("a").same_system(&own));
    }

    #[test]
    fn depths_say_they_point_down() {
        let msl_depth = terrio_crs::SpatialRef::from_epsg(5715).and_then(|s| s.to_projjson()).unwrap();
        assert!(CrsBlock::vertical(&msl_depth).unwrap().vertical_axis().unwrap().down);
    }

    #[test]
    fn a_system_gives_its_vertical_part() {
        // Amersfoort / RD New + NAP height, by its code alone, as a compound system and bound.
        let nap = CrsBlock::of_epsg(5709).unwrap();
        assert_eq!((nap.name(), CrsBlock::of_epsg(7415).as_ref()), (Some("NAP height"), Some(&nap)));
        assert!(CrsBlock::of_epsg(28992).is_none() && CrsBlock::of_epsg(4326).is_none() && CrsBlock::of_epsg(0).is_none());
        let compound = terrio_crs::SpatialRef::compound(28992, 5709).and_then(|s| s.to_projjson()).unwrap();
        let mut compound: serde_json::Value = serde_json::from_str(&compound).unwrap();
        assert_eq!(CrsBlock::of_projjson(&compound), Some(Ok(nap.clone())));
        let by_code = serde_json::json!({"id": {"authority": "EPSG", "code": 7415}});
        assert_eq!(CrsBlock::of_projjson(&by_code), Some(Ok(nap.clone())));
        let mut bound = serde_json::json!({"type": "BoundCRS", "source_crs": compound.clone()});
        assert_eq!(CrsBlock::of_projjson(&bound), Some(Ok(nap)));
        // No vertical part, one that can't be read, and more bound systems than are taken off.
        assert_eq!(CrsBlock::of_projjson(&compound["components"][0]), None);
        assert_eq!(CrsBlock::of_projjson(&serde_json::json!(null)), None);
        compound["components"][1] = serde_json::json!({"type": "VerticalCRS", "name": "x"});
        assert!(matches!(CrsBlock::of_projjson(&compound), Some(Err(_))));
        for _ in 0..20 {
            bound = serde_json::json!({"type": "BoundCRS", "source_crs": bound});
        }
        assert_eq!(CrsBlock::of_projjson(&bound), None);
    }

    /// A geographic 3D system's heights are above the ellipsoid, by its code or by its axes; a
    /// geocentric one has none. An axis that isn't in metres and up can't be recorded so.
    #[test]
    fn a_3d_system_gives_heights_above_the_ellipsoid() {
        for code in [4979, 4937, 6319] {
            assert_eq!(CrsBlock::of_code(code), Some(CrsBlock::ellipsoidal()), "{code}");
        }
        assert_eq!(CrsBlock::of_code(7415), CrsBlock::of_epsg(5709));
        for code in [4326, 28992, 4978, 4936, 0] {
            assert_eq!(CrsBlock::of_code(code), None, "{code}");
        }
        let projjson = |code| -> serde_json::Value {
            serde_json::from_str(&terrio_crs::SpatialRef::from_epsg(code).unwrap().to_projjson().unwrap()).unwrap()
        };
        let mut uncoded = projjson(4979);
        uncoded.as_object_mut().unwrap().remove("id");
        assert_eq!(CrsBlock::of_projjson(&uncoded), Some(Ok(CrsBlock::ellipsoidal())));
        let by_code = serde_json::json!({"id": {"authority": "EPSG", "code": 4979}});
        assert_eq!(CrsBlock::of_projjson(&by_code), Some(Ok(CrsBlock::ellipsoidal())));
        let mut projected = projjson(32631);
        projected.as_object_mut().unwrap().remove("id");
        assert_eq!(CrsBlock::of_projjson(&projected), None);
        let up = uncoded["coordinate_system"]["axis"][2].clone();
        projected["coordinate_system"]["axis"].as_array_mut().unwrap().push(up);
        assert_eq!(CrsBlock::of_projjson(&projected), Some(Ok(CrsBlock::ellipsoidal())));
        for (key, value) in [("unit", serde_json::json!("foot")), ("direction", serde_json::json!("down"))] {
            let mut other = uncoded.clone();
            other["coordinate_system"]["axis"][2][key] = value;
            assert!(matches!(CrsBlock::of_projjson(&other), Some(Err(_))), "{key}");
        }
        assert_eq!(CrsBlock::of_projjson(&projjson(4978)), None);
    }

    #[test]
    fn a_read_again_gives_its_own_vertical_system() {
        let (nap, navd88) = (CrsBlock::of_epsg(5709), CrsBlock::of_epsg(5703));
        assert!(nap.is_some() && navd88.is_some());
        let newer: CrsBlock = serde_json::from_value(serde_json::json!({"vertical": "newer"})).unwrap();
        for read in [navd88.clone(), Some(CrsBlock::unknown()), None] {
            assert_eq!(CrsBlock::read_again(nap.as_ref(), read.clone()), read);
            assert_eq!(CrsBlock::read_again(None, read.clone()), read);
        }
        assert_eq!(CrsBlock::read_again(Some(&newer), navd88.clone()), navd88);
        for read in [Some(CrsBlock::unknown()), None] {
            assert_eq!(CrsBlock::read_again(Some(&newer), read), Some(newer.clone()));
        }
    }

    #[test]
    fn unknown_is_saved_as_a_word() {
        let saved = serde_json::to_value(CrsBlock::unknown()).unwrap();
        assert_eq!(saved, serde_json::json!({"vertical": "unknown"}));
        let back: CrsBlock = serde_json::from_value(saved).unwrap();
        assert!(back.is_unknown() && !back.unread());
        assert_eq!(back.projjson(), None);
    }

    /// Heights above the ellipsoid are a word of their own, neither unknown nor a vertical system.
    #[test]
    fn heights_above_the_ellipsoid_are_saved_as_a_word() {
        let block = CrsBlock::ellipsoidal();
        let saved = serde_json::to_value(&block).unwrap();
        assert_eq!(saved, serde_json::json!({"vertical": "ellipsoidal"}));
        let back: CrsBlock = serde_json::from_value(saved).unwrap();
        assert!(back == block && back.is_ellipsoidal() && !back.is_unknown() && !back.unread());
        assert_eq!((back.name(), back.projjson(), back.vertical_axis()), (None, None, None));
        assert!(back.same_system(&block) && !back.same_system(&CrsBlock::unknown()));
        assert!(!CrsBlock::unknown().is_ellipsoidal() && !CrsBlock::of_epsg(5709).unwrap().is_ellipsoidal());
    }

    /// A file can give EPSG's code of a system in metres with a definition in feet: heights in feet
    /// aren't in the system the code is of.
    #[test]
    fn a_code_beside_another_unit_is_not_that_system() {
        let nap = CrsBlock::of_epsg(5709).unwrap();
        let mut projjson: serde_json::Value = serde_json::from_str(&nap.projjson().unwrap()).unwrap();
        projjson["name"] = "Dutch heights".into();
        let renamed = CrsBlock::vertical(&projjson.to_string()).unwrap();
        assert!(renamed.same_system(&nap) && renamed.epsg() == Some(5709));
        let mut depths = projjson.clone();
        depths["coordinate_system"]["axis"][0]["direction"] = "down".into();
        projjson["coordinate_system"]["axis"][0]["unit"] =
            serde_json::json!({"type": "LinearUnit", "name": "foot", "conversion_factor": 0.3048});
        for other in [projjson, depths] {
            let block = CrsBlock::vertical(&other.to_string()).unwrap();
            assert!(!block.same_system(&nap) && !nap.same_system(&block), "{other}");
            assert_eq!((block.epsg(), block.name()), (None, Some("Dutch heights")));
            // Nor is one saved in a project with that code.
            let saved: CrsBlock = serde_json::from_value(serde_json::json!({"vertical": other})).unwrap();
            assert_eq!(saved, block);
        }

        // For an EPSG code the bundled registry doesn't know, the id stays, so `same_system` still
        // requires unit and direction to match when comparing two definitions carrying that code.
        assert!(CrsBlock::of_epsg(999_999).is_none());
        let mut unreg: serde_json::Value = serde_json::from_str(&nap.projjson().unwrap()).unwrap();
        unreg["id"] = serde_json::json!({"authority": "EPSG", "code": 999_999});
        let unreg_m = CrsBlock::vertical(&unreg.to_string()).unwrap();
        let mut unreg_renamed = unreg.clone();
        unreg_renamed["name"] = "Future heights".into();
        let unreg_renamed = CrsBlock::vertical(&unreg_renamed.to_string()).unwrap();
        assert!(unreg_m.same_system(&unreg_renamed) && unreg_renamed.same_system(&unreg_m));
        assert_eq!((unreg_m.epsg(), unreg_renamed.epsg()), (Some(999_999), Some(999_999)));
        let mut unreg_depths = unreg.clone();
        unreg_depths["coordinate_system"]["axis"][0]["direction"] = "down".into();
        let mut unreg_feet = unreg;
        unreg_feet["coordinate_system"]["axis"][0]["unit"] =
            serde_json::json!({"type": "LinearUnit", "name": "foot", "conversion_factor": 0.3048});
        for other in [unreg_feet, unreg_depths] {
            let block = CrsBlock::vertical(&other.to_string()).unwrap();
            assert_eq!(block.epsg(), Some(999_999));
            assert!(!block.same_system(&unreg_m) && !unreg_m.same_system(&block), "{other}");
        }
    }

    #[test]
    fn only_a_vertical_system_is_taken() {
        // A horizontal or compound system belongs in `held_in`, so it can't contradict it.
        for code in [4326, 25832] {
            let horizontal = terrio_crs::SpatialRef::from_epsg(code).and_then(|s| s.to_projjson()).unwrap();
            assert_eq!(CrsBlock::vertical(&horizontal), Err("not a PROJJSON VerticalCRS".into()), "{code}");
        }
        let compound = terrio_crs::SpatialRef::compound(25832, 5783).and_then(|s| s.to_projjson()).unwrap();
        assert_eq!(CrsBlock::vertical(&compound), Err("not a PROJJSON VerticalCRS".into()));
        assert!(CrsBlock::vertical(&"x".repeat(MAX_PROJJSON_BYTES + 1)).unwrap_err().contains("longer than 64 KiB"));
    }

    #[test]
    fn a_saved_system_it_cant_use_is_unknown_said_and_kept_unchanged() {
        let long = format!(r#"{{"type":"VerticalCRS","name":"{}"}}"#, "x".repeat(MAX_PROJJSON_BYTES));
        let compound = terrio_crs::SpatialRef::compound(25832, 5783).and_then(|s| s.to_projjson()).unwrap();
        let junk = [
            r#"{"type":"VerticalCRS"}"#.to_string(),
            r#"{"type":"VerticalCRS","name":"h","datum":{"type":"VerticalReferenceFrame","name":"d"},"coordinate_system":{"subtype":"vertical","axis":[{"name":"h","abbreviation":"H","direction":"up","unit":{"type":"LinearUnit","name":"x","conversion_factor":-1}}]}}"#.to_string(),
            r#"{"type":"GeographicCRS","name":"x"}"#.to_string(),
            r#"{"type":["VerticalCRS"]}"#.to_string(),
            r#"{}"#.to_string(),
            r#""none""#.to_string(),
            compound,
            long,
        ];
        for text in junk {
            let saved = format!(r#"{{"vertical":{text}}}"#);
            let block: CrsBlock = serde_json::from_str(&saved).unwrap();
            assert!(block.is_unknown() && block.unread(), "{}", &saved[..saved.len().min(200)]);
            assert_eq!(block.projjson(), None);
            // Saved again as it was read (from a newer RustGIS, say).
            let read: serde_json::Value = serde_json::from_str(&saved).unwrap();
            assert_eq!(serde_json::to_value(&block).unwrap(), read);
            let mut said = block.clone();
            said.clear_unread();
            assert!(!said.unread());
            assert_eq!(said, block, "the same block, said or not");
        }
        // Within the limit, read and found unusable alike.
        let within = format!(r#"{{"type":"VerticalCRS","name":"{}"}}"#, "x".repeat(MAX_PROJJSON_BYTES - 40));
        let block: CrsBlock = serde_json::from_str(&format!(r#"{{"vertical":{within}}}"#)).unwrap();
        assert!(block.unread());
        assert_eq!(serde_json::to_value(&block).unwrap()["vertical"]["name"].as_str().map(str::len), Some(MAX_PROJJSON_BYTES - 40));
    }

    #[test]
    fn a_block_that_isnt_one_is_refused_by_the_read() {
        for text in [r#"{}"#, r#"{"vertical":7}"#, r#"{"vertical":null}"#, r#"[]"#, r#""unknown""#] {
            assert!(serde_json::from_str::<CrsBlock>(text).is_err(), "{text}");
        }
    }
}
