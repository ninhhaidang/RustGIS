//! Features handed to a plugin in a coordinate system it asks for (#1934): `host.features`'s
//! `crs` and a plugin tool's layer parameter's `crs` read the same text the same way, and give
//! the same answer, here, where both the engine and the plugins crate reach it.
//!
//! The text is `"layer"` (the layer's own system), `"map"` (the map's), `"engineering"` or an EPSG
//! code (`"EPSG:32637"` or `"32637"`). Never WKT or a PROJ string: reading one registers a system
//! in the process-wide table, which a plugin could fill, and the answer must name an EPSG code
//! anyway. Absent, null, empty or WGS 84 asks for the default answer, in longitude/latitude with no
//! GeoJSON `crs` member. Every refusal starts with `crs:`.

use serde_json::{Value, json};

use crate::raster::Crs;
use crate::{Dataset, Geometry};

/// How many features are reprojected between looks at Cancel.
const CANCEL_EVERY: usize = 512;

/// What a `crs` text asks for, before the layer and map it applies to are known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Asked {
    /// Absent, null or empty: the default answer.
    Default,
    /// `"layer"`: the layer's own system.
    Layer,
    /// `"map"`: the map's system.
    Map,
    /// `"engineering"`: a local engineering drawing's own metres (#1971).
    Engineering,
    /// An EPSG code, known to RustGIS.
    Epsg(Crs),
}

impl Asked {
    /// Reads a `crs` value: text, or null or absent for the default.
    ///
    /// Args:
    ///     v: the value given, `None` when absent.
    ///
    /// Returns:
    ///     What it asks for, or an error starting `crs:` for anything else, an unknown EPSG code
    ///     included.
    pub fn parse(v: Option<&Value>) -> Result<Asked, String> {
        match v {
            None | Some(Value::Null) => Ok(Asked::Default),
            Some(Value::String(t)) => Asked::parse_text(t),
            Some(_) => Err("crs: must be text: \"layer\", \"map\" or an EPSG code such as \"EPSG:32637\"".into()),
        }
    }

    /// Reads a `crs` text ([`Asked::parse`]), surrounding spaces and case aside.
    ///
    /// Args:
    ///     text: the text given.
    ///
    /// Returns:
    ///     What it asks for, or an error starting `crs:`.
    pub fn parse_text(text: &str) -> Result<Asked, String> {
        let text = text.trim();
        Ok(match text.to_ascii_lowercase().as_str() {
            "" => Asked::Default,
            "layer" => Asked::Layer,
            "map" => Asked::Map,
            "engineering" => Asked::Engineering,
            _ => {
                let digits = text.get(..5).filter(|p| p.eq_ignore_ascii_case("epsg:")).map_or(text, |_| text.get(5..).unwrap_or("").trim());
                match digits.parse::<u32>() {
                    Ok(code) if digits.chars().all(|c| c.is_ascii_digit()) => {
                        Asked::Epsg(Crs::from_epsg(code).ok_or_else(|| format!("crs: unknown coordinate system EPSG:{code}"))?)
                    }
                    _ => {
                        let shown: String = text.chars().take(40).collect();
                        return Err(format!("crs: '{shown}' isn't \"layer\", \"map\" or an EPSG code such as \"EPSG:32637\""));
                    }
                }
            }
        })
    }

    /// The system it names for a layer held in `held` ([`Dataset::coord_crs`]): `None` for the
    /// default answer (asked for, or WGS 84 named), else the system.
    ///
    /// Args:
    ///     name: the layer's name, for errors.
    ///     held: the system the layer holds its coordinates in.
    ///     layer: the layer's own system, asked only for [`Asked::Layer`].
    ///     map: the map's system, asked only for [`Asked::Map`].
    ///
    /// Returns:
    ///     The system, or an error starting `crs:` when it can't be had or a local engineering
    ///     drawing would cross into the globe or the other way (#1971).
    pub fn resolve(
        self,
        name: &str,
        held: Crs,
        layer: impl FnOnce() -> Result<Crs, String>,
        map: impl FnOnce() -> Result<Crs, String>,
    ) -> Result<Option<Crs>, String> {
        let crs = match self {
            Asked::Default => return Ok(None),
            Asked::Layer => layer().map_err(|e| format!("crs: {e}"))?,
            Asked::Map => map().map_err(|e| format!("crs: {e}"))?,
            Asked::Engineering => Crs::Engineering,
            Asked::Epsg(crs) => crs,
        };
        if let Some(e) = held.engineering_mismatch(crs) {
            return Err(format!("crs: {name}: {e}"));
        }
        Ok((crs != Crs::LonLat).then_some(crs))
    }

    /// How a tool's parameter help says it, for the schemas the Assistant and MCP read: `None`
    /// for the default answer.
    pub fn describe(self) -> Option<String> {
        match self {
            Asked::Default | Asked::Epsg(Crs::LonLat) => None,
            Asked::Layer => Some("the layer's own coordinate system".into()),
            Asked::Map => Some("the map's coordinate system".into()),
            Asked::Engineering => Some("a local engineering drawing's own coordinates".into()),
            Asked::Epsg(crs) => Some(format!("EPSG:{}", crs.epsg())),
        }
    }
}

/// The GeoJSON `crs` member naming `crs`, as `host.addLayer` reads it back.
pub fn member(crs: Crs) -> Value {
    let name = if crs == Crs::Engineering { "ENGINEERING".to_string() } else { format!("EPSG:{}", crs.epsg()) };
    json!({"type": "name", "properties": {"name": name}})
}

/// The rows `rows` of `src` in `target` (longitude/latitude when `None`), ready for GeoJSON
/// ([`crate::io::to_geojson`]), with the `crs` member that names a target.
///
/// Its geometry is converted to longitude/latitude and from there to the target, unless the
/// target is the system `src` holds its coordinates in, which is given as held, exactly.
/// Refused with an error starting `crs:`, and nothing given, for a target GeoJSON can't name
/// (no EPSG code), a geocentric one, one of another body's ellipsoid ([`crate::export_error`]),
/// and features that can't be placed in it (outside its area, or beyond Web Mercator's latitude,
/// which would be clamped), with their count and the first one's id. Both the conversion to
/// longitude/latitude and the one to the target look at Cancel ([`crate::progress::check`])
/// every 512 features.
///
/// Args:
///     src: the layer's dataset.
///     rows: the rows to give, in order; one `src` hasn't is left out.
///     target: the system to give them in.
///
/// Returns:
///     The dataset (its `crs` the one `src` was read in), and the member when there is a target.
pub fn features_in(src: &Dataset, rows: &[usize], target: Option<Crs>) -> Result<(Dataset, Option<Value>), String> {
    // As the layer holds them when the target is that system, with no conversion there and back
    // (#2032 C2e-5).
    let own = target.is_some_and(|crs| src.coord_crs().to(crs).is_ok_and(|to| to.is_identity()));
    let mut features = crate::Features::default();
    // Its heights go straight to the system they are given in.
    let heights = (!own).then(|| src.heights_to(target.unwrap_or(Crs::LonLat)));
    // Made at the first feature with a geometry, once for the layer.
    let mut conversion = None;
    for (k, r) in rows.iter().filter_map(|&i| src.features.row(i)).enumerate() {
        if k % CANCEL_EVERY == 0 {
            crate::progress::check().map_err(|_| "crs: cancelled".to_string())?;
        }
        let n = features.len();
        features.push_row(r.to_feature());
        let Some(g) = r.geometry().filter(|_| !own) else { continue };
        let failed = |e: String| format!("{}: feature {}: {e}", src.name, r.id());
        if let Some(heights) = &heights
            && let Some(zm) = heights.of(&g, r.zm().as_deref()).map_err(failed)?
        {
            let shape = crate::Shape::with_zm(Geometry::clone(&g), zm).map_err(|e| failed(e.to_string()))?;
            features.set_shape(n, Some(shape), &mut crate::ZmDrops::default());
        }
        let to = match &mut conversion {
            Some(to) => &*to,
            slot @ None => slot.insert(src.lonlat_conversion().map_err(failed)?),
        };
        if let std::borrow::Cow::Owned(g) = Dataset::geometry_to_lonlat_by(to, &g).map_err(failed)? {
            // Converted vertex for vertex: the row keeps its heights and measures, and nothing
            // is counted.
            features.move_geometry(n, g, &mut crate::ZmDrops::default());
        }
    }
    // Its geometry is longitude/latitude, or the layer's own (above); `crs` stays the layer's, as
    // the system it was read in, which `export_error` reads.
    let mut ds = Dataset {
        name: src.name.clone(),
        geometry_type: src.geometry_type,
        fields: src.fields.clone(),
        features,
        source: None,
        dbf_encoding: None,
        crs: src.crs,
        crs_incomplete: false,
        zm_dropped: false,
        windowed: false,
        held_in: if own { src.coord_crs() } else { Crs::LonLat },
        crs_block: None,
        shown_in: None,
        polygon_on_left: src.polygon_on_left,
    };
    let Some(crs) = target else { return Ok((ds, None)) };
    // Only a system `host.addLayer` can read back is named, so a round trip works.
    let engineering = crs == Crs::Engineering;
    if crs.epsg() == 0 && !engineering {
        return Err(format!("crs: {} isn't a coordinate system RustGIS can name in GeoJSON; use an EPSG code", crs.label()));
    }
    if crs.is_geocentric() {
        return Err(format!(
            "crs: {} is geocentric; a response holds two coordinates per point, so it can't carry this system",
            crs.label()
        ));
    }
    if let Some(e) = crate::export_error(&ds, crs) {
        return Err(format!("crs: {e}"));
    }
    let t = crs.transformer().map_err(|e| format!("crs: {e}"))?;
    let (mut failed, mut first) = (0usize, None);
    // Web Mercator clamps a latitude past its limit, which would move the point unsaid.
    let mercator = crs == Crs::WebMercator;
    for n in 0..ds.features.len() {
        if n % CANCEL_EVERY == 0 {
            crate::progress::check().map_err(|_| "crs: cancelled".to_string())?;
        }
        let Some(f) = ds.features.row(n) else { continue };
        let Some(g) = f.geometry() else { continue };
        let mut ok = true;
        // As the layer holds it when that is the system asked for: refused only for a missing
        // coordinate, as a conversion refuses one.
        if mercator && !own {
            g.for_each_coord(|c| ok &= c.y.abs() <= rustgis_geom::MAX_LAT || !c.y.is_finite());
        }
        let projected = (ok && !own).then(|| g.map_coords(&|c| t.from_lonlat(c).unwrap_or(rustgis_geom::Coord::new(f64::NAN, f64::NAN))));
        projected.as_ref().unwrap_or(&g).for_each_coord(|c| ok &= c.is_finite());
        if !ok {
            failed += 1;
            first.get_or_insert(f.id());
        }
        if let Some(g) = projected {
            // Each coordinate mapped where it is, as above.
            ds.features.move_geometry(n, g, &mut crate::ZmDrops::default());
        }
    }
    if failed > 0 {
        return Err(format!(
            "crs: {failed} feature(s) of {} can't be placed in {} (the first is feature {}); nothing was returned",
            src.name,
            crs.label(),
            first.unwrap_or_default()
        ));
    }
    Ok((ds, Some(member(crs))))
}
