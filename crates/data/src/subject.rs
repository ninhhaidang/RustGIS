//! The object a row that needs attention, or a diagnostic, refers to.

/// Stable references within the command's project and map.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Subject {
    Layer {
        id: u32,
    },
    /// A feature of a layer, by what a check read of it: its geometry's fingerprint. Rows move
    /// when features are added or deleted; the fingerprint stays with the shape.
    Feature {
        layer: u32,
        fingerprint: Fingerprint,
    },
}

/// What a check read of a feature, hashed: for a geometry check, its geometry
/// ([`crate::wkb::fingerprint`]). Written as 32 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint(pub u128);

impl Fingerprint {
    /// The version of how fingerprints are made ([`crate::wkb::fingerprint`]'s canonical bytes),
    /// for features a project saves by fingerprint, such as exclusions from Needs attention: saved
    /// beside them, it tells a fingerprint made by a later change of the canonical form apart from
    /// this one, so a saved one of another version is fingerprinted again rather than compared.
    /// Nothing is saved by fingerprint yet; the exclusions are next.
    pub const VERSION: u8 = 1;

    /// A geometry's fingerprint ([`crate::wkb::fingerprint`]).
    pub fn of_geometry(geometry: Option<&crate::Geometry>) -> Self {
        Self(crate::wkb::fingerprint(geometry))
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl std::str::FromStr for Fingerprint {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("a fingerprint is 32 hexadecimal digits, not '{text}'"));
        }
        u128::from_str_radix(text, 16).map(Self).map_err(|e| format!("a fingerprint is 32 hexadecimal digits: {e}"))
    }
}

impl serde::Serialize for Fingerprint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Fingerprint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::{Fingerprint, Subject};
    use crate::{Coord, Geometry};

    /// Equal shapes hash alike whatever zero or NaN they were written with; another shape doesn't.
    #[test]
    fn fingerprints_follow_the_shape_not_its_zeros_or_nans() {
        let of = |x: f64, y: f64| Fingerprint::of_geometry(Some(&Geometry::Point(Coord::new(x, y))));
        assert_eq!(of(0.0, 1.0), of(-0.0, 1.0));
        assert_eq!(of(f64::NAN, 1.0), of(-f64::NAN, 1.0));
        assert_ne!(of(0.0, 1.0), of(1.0, 0.0));
        let none = Fingerprint::of_geometry(None);
        assert_ne!(none, Fingerprint::of_geometry(Some(&Geometry::Point(Coord::new(0.0, 0.0)))));
    }

    #[test]
    fn a_feature_subject_is_written_with_its_fingerprint_in_hex() {
        let subject = Subject::Feature { layer: 3, fingerprint: Fingerprint(0xab) };
        let json = serde_json::to_value(&subject).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "feature", "layer": 3, "fingerprint": "000000000000000000000000000000ab"}));
        assert_eq!(serde_json::from_value::<Subject>(json).unwrap(), subject);
        assert!("xyz".parse::<Fingerprint>().is_err());
        assert!("+0000000000000000000000000000000".parse::<Fingerprint>().is_err());
    }
}
