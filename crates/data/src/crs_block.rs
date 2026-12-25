//! A dataset's coordinate system block (`crs_block`, #1853 piece 7): what a dataset's
//! coordinate system says beyond the horizontal one it holds its geometry in
//! ([`crate::Dataset::held_in`]). It records the vertical system its heights are in, or that it
//! has heights in a vertical system the file didn't give.
//!
//! The horizontal system is never written here, so the block can't contradict `held_in`: a
//! compound system (`EPSG:25832+5783`) is `held_in` with this block's vertical part. The vertical
//! part is recorded, not applied: converting a dataset into another system leaves it as it is.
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
            Vertical::Unknown => st.serialize_field("vertical", &UnknownWord::Unknown)?,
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
    /// A PROJJSON `VerticalCRS`, kept as it was read.
    System(serde_json::Map<String, serde_json::Value>),
    /// A vertical system this version can't use (from a newer RustGIS, a hand edit), or a word
    /// other than `unknown`: taken as unknown, and saved again as it was read.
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

    /// Heights in the vertical system `projjson` gives: a PROJJSON `VerticalCRS` terrio-crs reads,
    /// with a readable unit. Refused, saying why, otherwise.
    pub fn vertical(projjson: &str) -> Result<Self, String> {
        if projjson.len() > MAX_PROJJSON_BYTES {
            return Err(too_long());
        }
        let value: serde_json::Value = serde_json::from_str(projjson).map_err(|e| format!("not PROJJSON: {e}"))?;
        let serde_json::Value::Object(map) = value else { return Err("not a PROJJSON object".into()) };
        check(&map, projjson)?;
        Ok(Self::of(Vertical::System(map), false))
    }

    /// Whether the dataset has heights in a vertical system the file didn't give, or one this
    /// version can't use.
    pub fn is_unknown(&self) -> bool {
        !matches!(self.0.vertical, Vertical::System(_))
    }

    /// Whether the two give the same vertical system: both unknown, one this version can't use saved
    /// alike in both, or known by one code (`EPSG:5703`)
    /// however each file's program wrote it out, or, when one gives no code, by one definition.
    pub fn same_system(&self, other: &Self) -> bool {
        let (Vertical::System(a), Vertical::System(b)) = (&self.0.vertical, &other.0.vertical) else {
            return self == other;
        };
        let id = |map: &serde_json::Map<String, serde_json::Value>| {
            let id = map.get("id")?;
            let code = id.get("code")?;
            let code = code.as_str().map_or_else(|| code.to_string(), str::to_string);
            Some((id.get("authority")?.as_str()?.to_ascii_uppercase(), code))
        };
        match (id(a), id(b)) {
            (Some(a), Some(b)) => a == b,
            // `$schema` names the version of PROJJSON it is written in, for a document of its own,
            // and a code one of them gives is of the same definition.
            _ => {
                let definition = |map: &serde_json::Map<String, serde_json::Value>| {
                    let mut map = map.clone();
                    map.retain(|k, _| k != "$schema" && k != "id");
                    map
                };
                definition(a) == definition(b)
            }
        }
    }

    /// The vertical system as PROJJSON text, when one is known.
    pub fn projjson(&self) -> Option<String> {
        match &self.0.vertical {
            Vertical::System(map) => serde_json::to_string(map).ok(),
            Vertical::Unknown | Vertical::Unusable(_) => None,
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

fn too_long() -> String {
    format!("its definition is longer than {} KiB", MAX_PROJJSON_BYTES >> 10)
}

/// Whether `map` (with `text`, its JSON) is a vertical system this version can use.
fn check(map: &serde_json::Map<String, serde_json::Value>, text: &str) -> Result<(), String> {
    if map.get("type").and_then(serde_json::Value::as_str) != Some("VerticalCRS") {
        return Err("not a PROJJSON VerticalCRS".into());
    }
    let sr = terrio_crs::SpatialRef::from_projjson(text).map_err(|e| e.to_string())?;
    if sr.vertical_axis().is_none() {
        return Err("its height unit can't be read".into());
    }
    Ok(())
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
    Unknown(UnknownWord),
    /// A PROJJSON `VerticalCRS` (PROJJSON v0.7).
    System(serde_json::Map<String, serde_json::Value>),
    /// A word a later release may give, kept as it is.
    Word(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
enum UnknownWord {
    /// Heights in a vertical system the file didn't give.
    Unknown,
}

impl From<SavedCrsBlock> for CrsBlock {
    /// A vertical system this version can't use (not a `VerticalCRS`, unreadable, longer than
    /// [`MAX_PROJJSON_BYTES`]) is taken as unknown, kept to be saved again unchanged (shared by the
    /// layer's copies), and marked [`CrsBlock::unread`] for the read to say.
    fn from(saved: SavedCrsBlock) -> Self {
        match saved.vertical {
            SavedVertical::Unknown(UnknownWord::Unknown) => Self::unknown(),
            SavedVertical::System(map) => {
                let text = serde_json::to_string(&map).ok().filter(|text| text.len() <= MAX_PROJJSON_BYTES);
                if text.is_some_and(|text| check(&map, &text).is_ok()) {
                    Self::of(Vertical::System(map), false)
                } else {
                    Self::of(Vertical::Unusable(SavedVertical::System(map)), true)
                }
            }
            word @ SavedVertical::Word(_) => Self::of(Vertical::Unusable(word), true),
        }
    }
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
    fn unknown_is_saved_as_a_word() {
        let saved = serde_json::to_value(CrsBlock::unknown()).unwrap();
        assert_eq!(saved, serde_json::json!({"vertical": "unknown"}));
        let back: CrsBlock = serde_json::from_value(saved).unwrap();
        assert!(back.is_unknown() && !back.unread());
        assert_eq!(back.projjson(), None);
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
