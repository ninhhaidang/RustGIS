//! The coordinate system a file is written in: a horizontal one ([`Crs`]) with, for a layer that
//! knows the vertical system of its heights ([`crate::Dataset::crs_block`]), that one beside it, as
//! a compound system. The writers of the formats that hold heights and a definition (GeoPackage,
//! FlatGeobuf, GeoParquet) and what an export says it leaves out ([`crate::vertical_left_out_of`])
//! take it from here, so they agree.

use crate::Dataset;
use crate::crs_block::CrsBlock;
use crate::raster::{Crs, wkt};

/// A file's coordinate system: `crs`, with the definitions of a compound system of it.
#[derive(Clone, Debug)]
pub(crate) struct FileCrs {
    crs: Crs,
    /// For a system written as a compound one EPSG has no code for.
    compound: Option<Compound>,
}

#[derive(Clone, Debug)]
struct Compound {
    /// For the GeoPackage writer, which the browser hasn't.
    #[cfg(not(target_arch = "wasm32"))]
    name: String,
    wkt: String,
    /// `None` when the horizontal system has no EPSG code.
    projjson: Option<serde_json::Value>,
    vertical: CrsBlock,
}

impl From<Crs> for FileCrs {
    fn from(crs: Crs) -> Self {
        Self { crs, compound: None }
    }
}

impl FileCrs {
    /// What `layer` is written in when `crs` is asked for: `crs` with the vertical system of the
    /// layer's heights, as EPSG's compound system of the two when it has one. No height is
    /// converted, so it is the layer's own whatever `crs` is. `crs` alone when the layer knows none,
    /// when `crs` says one itself, and when a reader wouldn't find both in what is written.
    pub(crate) fn of(layer: &Dataset, crs: Crs) -> Self {
        layer.crs_block.as_ref().and_then(|block| Self::compound(crs, block)).unwrap_or_else(|| crs.into())
    }

    fn compound(crs: Crs, block: &CrsBlock) -> Option<Self> {
        let vertical = terrio_crs::SpatialRef::from_projjson(&block.projjson()?).ok()?;
        let code = u32::from(crs.epsg());
        if crs == Crs::Engineering || crs.is_planetary() || says_heights(code) {
            return None;
        }
        if code > 0
            && let Some(height) = block.epsg()
            && let Some(crs) = terrio_crs::compound_code(code, height, None).and_then(Crs::from_epsg)
        {
            return Some(crs.into());
        }
        let name = format!("{} + {}", terrio_name(crs), block.name()?);
        let vertical = vertical.to_wkt()?;
        // EPSG's own definition, with its code, where there is one. As a reader finds it.
        let catalog = terrio_crs::SpatialRef::from_epsg(code).ok().and_then(|system| system.to_wkt1_strict());
        let wkt = [catalog, wkt::to_wkt(crs)].into_iter().flatten().find_map(|horizontal| {
            let text = format!("COMPD_CS[\"{}\",{horizontal},{vertical}]", name.replace('"', "\"\""));
            let placed = wkt::read_wkt(&text).is_ok_and(|(read, _)| code == 0 || read == crs);
            let raised = wkt::vertical_recorded(&text, Some(crs), &mut Default::default()).is_some_and(|read| read.same_system(block));
            (placed && raised).then_some(text)
        })?;
        // GeoParquet takes a system by its EPSG code only.
        let projjson = if code > 0 { Some(compound_projjson(&name, code, block)?) } else { None };
        Some(Self {
            crs,
            compound: Some(Compound {
                #[cfg(not(target_arch = "wasm32"))]
                name,
                wkt,
                projjson,
                vertical: block.clone(),
            }),
        })
    }

    /// Its EPSG code, 0 for a system without one.
    pub(crate) fn epsg(&self) -> u16 {
        if self.compound.is_some() { 0 } else { self.crs.epsg() }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn label(&self) -> String {
        self.compound.as_ref().map_or_else(|| self.crs.label(), |c| c.name.clone())
    }

    /// Its WKT 1 ([`wkt::to_wkt`]).
    pub(crate) fn wkt(&self) -> Option<String> {
        self.compound.as_ref().map_or_else(|| wkt::to_wkt(self.crs), |c| Some(c.wkt.clone()))
    }

    /// The system the coordinates are in, without the vertical one beside it.
    pub(crate) fn crs(&self) -> Crs {
        self.crs
    }

    /// The PROJJSON of a compound system EPSG has no code for.
    pub(crate) fn compound_projjson(&self) -> Option<&serde_json::Value> {
        self.compound.as_ref()?.projjson.as_ref()
    }

    /// Whether a file written in it says the vertical system `block`.
    pub(crate) fn says(&self, block: &CrsBlock) -> bool {
        self.compound.as_ref().map_or_else(
            || CrsBlock::of_epsg(u32::from(self.crs.epsg())).is_some_and(|b| b.same_system(block)),
            |c| c.vertical.same_system(block),
        )
    }
}

/// Whether EPSG's `code` says what heights are in: a compound or a geographic 3D system.
fn says_heights(code: u32) -> bool {
    CrsBlock::of_epsg(code).is_some() || terrio_crs::SpatialRef::from_epsg(code).is_ok_and(|system| system.has_height())
}

/// The name EPSG gives `crs`, or its own label.
fn terrio_name(crs: Crs) -> String {
    let code = u32::from(crs.epsg());
    terrio_crs::SpatialRef::from_epsg(code).ok().filter(|_| code > 0).and_then(|sr| sr.name()).unwrap_or_else(|| crs.label())
}

/// The PROJJSON of the compound system `name` of EPSG's horizontal `code` and the vertical `block`.
fn compound_projjson(name: &str, code: u32, block: &CrsBlock) -> Option<serde_json::Value> {
    let part = |text: &str| serde_json::from_str::<serde_json::Value>(text).ok();
    let mut horizontal = part(&terrio_crs::SpatialRef::from_epsg(code).ok()?.to_projjson().ok()?)?;
    // Of the whole document, not of its parts.
    let schema = horizontal.as_object_mut()?.remove("$schema");
    let mut compound = serde_json::json!({"type": "CompoundCRS", "name": name, "components": [horizontal, part(&block.projjson()?)?]});
    if let (Some(schema), Some(compound)) = (schema, compound.as_object_mut()) {
        compound.insert("$schema".into(), schema);
    }
    Some(compound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compound_says_only_its_own_vertical_system() {
        let nap = CrsBlock::of_epsg(5709).unwrap();
        let navd88 = CrsBlock::of_epsg(5703).unwrap();
        let mut ds = Dataset::new("t", crate::GeometryType::Point, vec![]);
        ds.crs_block = Some(nap.clone());
        let file = FileCrs::of(&ds, Crs::LonLat);
        assert!(file.compound.is_some());
        assert!(file.says(&nap));
        assert!(!file.says(&navd88));
    }
}
