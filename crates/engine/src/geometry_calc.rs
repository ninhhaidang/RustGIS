//! The attribute table's geometry calculator: stores each feature's area, perimeter, length or
//! X/Y coordinate, calculated from its WGS84 geometry, in a field. Area, perimeter and length are
//! geodesic on the WGS 84 ellipsoid, or planar in a projected system when `epsg` names one.
use crate::{CmdResult, Session};
use rustgis_data::{FieldType, Geometry, GeometryType, Measure, Value, raster::Crs};
use rustgis_geom::spherical_centre;
use serde_json::{Value as Json, json};

/// The properties a layer of `kind` can calculate, as `(key, label)` pairs.
pub fn properties(kind: GeometryType) -> &'static [(&'static str, &'static str)] {
    match kind {
        GeometryType::Polygon => &[("area", "Area"), ("perimeter", "Perimeter")],
        GeometryType::Polyline => &[("length", "Length")],
        GeometryType::Point => &[("x", "X coordinate"), ("y", "Y coordinate")],
        GeometryType::None => &[],
    }
}

/// The units `property` can be calculated in, as `(key, label)` pairs.
pub fn units(property: &str) -> &'static [(&'static str, &'static str)] {
    match property {
        "area" => &[
            ("m2", "Square metres"),
            ("km2", "Square kilometres"),
            ("ha", "Hectares"),
            ("ac", "Acres"),
            ("ft2", "Square feet"),
            ("mi2", "Square miles"),
        ],
        "length" | "perimeter" => &[("m", "Metres"), ("km", "Kilometres"), ("ft", "Feet"), ("mi", "Miles")],
        "x" | "y" => &[("deg", "Degrees (WGS84)"), ("projected", "Projected CRS units")],
        _ => &[],
    }
}

/// Runs `edit.calculateGeometry`: fills `field` (new or existing numeric) of the chosen features
/// with `property` in `unit`, as one undo step; on any error nothing changes. A feature with a
/// place that can't be given in longitude/latitude gets an empty value, and a notice counts them.
pub fn run(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no layer")?;
    let property = p.get("property").and_then(Json::as_str).ok_or("property is required")?;
    let unit = p.get("unit").and_then(Json::as_str).ok_or("unit is required")?;
    if !properties(l.geometry_type()).iter().any(|(k, _)| *k == property) {
        return Err("property does not match the layer geometry".into());
    }
    let accepted = units(property);
    if !accepted.iter().any(|(k, _)| *k == unit) {
        let valid = accepted.iter().map(|(key, _)| *key).collect::<Vec<_>>().join(", ");
        return Err(format!("unit does not match the property; valid units: {valid}"));
    }
    // `null` is no code, as the dialog sends when it has none.
    let epsg = p.get("epsg").filter(|v| !v.is_null());
    // A local engineering drawing (#1971) is measured on its own plane, in its metres: it has no
    // place on the globe for degrees or another system to give.
    let engineering = l.dataset.coord_crs() == Crs::Engineering;
    if engineering {
        if unit == "deg" {
            return Err(format!(
                "{} is a local engineering drawing, with no place on the globe: calculate X and Y in \"projected\" units, its own metres",
                l.dataset.name
            ));
        }
        if let Some(code) = epsg {
            let other = code.as_u64().and_then(|n| u32::try_from(n).ok()).and_then(Crs::from_epsg);
            return Err(other.and_then(|o| Crs::Engineering.engineering_mismatch(o)).unwrap_or_else(|| {
                format!("{} is a local engineering drawing, measured in its own metres: leave epsg out", l.dataset.name)
            }));
        }
    }
    let transformer = if unit == "projected" && !engineering {
        let code = epsg.and_then(Json::as_u64).and_then(|n| u32::try_from(n).ok()).ok_or("EPSG code is required")?;
        let crs = Crs::from_epsg(code).filter(|c| !c.is_geographic()).ok_or("choose a supported projected EPSG code")?;
        Some(crs.transformer()?)
    } else {
        None
    };
    // Area, perimeter and length are planar in the projected system `epsg` names, as ArcGIS Pro's
    // Area and QGIS's "None / Planimetric" ellipsoid; without it they stay on the WGS 84 ellipsoid
    // (#4050). Its transformer, metres per unit and label.
    let planar = match epsg {
        _ if engineering && matches!(property, "area" | "perimeter" | "length") => {
            Some((Crs::Engineering.transformer()?, 1.0, Crs::Engineering.label()))
        }
        Some(code) if matches!(property, "area" | "perimeter" | "length") => Some(planar_system(code, property)?),
        _ => None,
    };
    let field = p.get("field").and_then(Json::as_str).map(str::trim).filter(|n| !n.is_empty()).ok_or("field is required")?;
    let create = p.get("create").and_then(Json::as_bool).unwrap_or(false);
    // A new field may not match one ignoring case; an existing one is the field named ([`field_in`]).
    let existing = if create { l.dataset.field_index(field) } else { crate::cmd::edit::field_in(&l.dataset.fields, field)? };
    let ty = if create {
        if existing.is_some() {
            return Err("field already exists".into());
        }
        if field.chars().count() > 64 || !field.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err("field names use letters, digits and _ (at most 64)".into());
        }
        FieldType::Double
    } else {
        let ty = existing.and_then(|i| l.dataset.fields.get(i)).map(|f| f.ty).filter(|t| t.is_numeric()).ok_or("choose a numeric field")?;
        if p.get("overwrite").and_then(Json::as_bool) != Some(true) {
            return Err("confirm overwriting the existing field".into());
        }
        ty
    };
    let mut rows: Vec<usize> = match p.get("scope").and_then(Json::as_str) {
        Some("all") => (0..l.dataset.features.len()).collect(),
        Some("selected") if !l.selection.is_empty() => l.selection.clone(),
        Some("selected") => return Err("no features selected".into()),
        _ => return Err("scope must be all or selected".into()),
    };
    rows.sort_unstable();
    rows.dedup();
    if rows.is_empty() {
        return Err("no features to calculate".into());
    }
    // Read in longitude/latitude, where a ring through both poles is ambiguous; one with a place
    // that can't be given there is left empty below, and said, not refused.
    if property == "area"
        && planar.is_none()
        && let Ok(to) = l.dataset.lonlat_conversion()
        && let Some(message) = rustgis_data::ambiguous_area_message(
            rows.iter().filter_map(|&r| rustgis_data::Dataset::converted_to_lonlat(&to, l.dataset.features.geometry(r)?)),
        )
    {
        return Err(format!("{}: {message}", l.dataset.name));
    }
    let measure = Measure::from_key(property);
    let divisor = match measure {
        Some(m) => m.unit(unit).ok_or("unit does not match the property")?,
        None => 1.0,
    };
    let mut values = Vec::with_capacity(rows.len());
    let mut nulls = 0;
    // Those left empty as a place of theirs can't be given in longitude/latitude.
    let mut unplaced = 0usize;
    // Planar measures more than `DISTORTED` off the ellipsoid's.
    let mut distorted = 0usize;
    // Measured on the plane, so the notice that says so is said only when one was.
    let mut on_plane_count = 0usize;
    // Made at the first feature with a geometry, once for the layer.
    let mut conversion = None;
    for row in &rows {
        let f = l.dataset.features.row(*row).ok_or("selection contains a missing feature")?;
        let value = if let Some(g) = f.geometry() {
            if g.kind() != l.geometry_type() {
                return Err("feature geometry does not match the layer".into());
            }
            // A local engineering drawing is measured and placed in its own coordinates, its
            // metres, never through longitude/latitude.
            if engineering {
                let v = match (measure, g) {
                    (Some(m), g) if g.coord_count() > 0 => Some(g.planar_measure(m).ok_or("invalid geometry measurement")? / divisor),
                    (Some(_), _) => None,
                    (None, Geometry::Point(c)) => Some(if property == "x" { c.x } else { c.y }),
                    (None, Geometry::MultiPoint(v)) if !v.is_empty() => {
                        let n = v.len() as f64;
                        Some(v.iter().map(|c| if property == "x" { c.x } else { c.y }).sum::<f64>() / n)
                    }
                    (None, _) => None,
                };
                values.push((*row, calculated(v, property, ty, &mut nulls)?));
                continue;
            }
            // Measured and placed in longitude/latitude, from the layer's own coordinates through
            // WGS 84, whatever map it is shown on.
            let to = match &mut conversion {
                Some(to) => &*to,
                slot @ None => slot.insert(l.dataset.lonlat_conversion().map_err(|e| format!("feature {}: {e}", f.id()))?),
            };
            let Some(g) = rustgis_data::Dataset::converted_to_lonlat(to, g) else {
                unplaced += 1;
                nulls += 1;
                values.push((*row, Value::Null));
                continue;
            };
            let g = g.as_ref();
            // Lengths and areas use longitude differences, so a shape drawn or buffered across the
            // antimeridian may run past ±180°; a coordinate has to be a real longitude.
            let max_x = if matches!(property, "x" | "y") { 180.0 } else { 360.0 };
            let mut valid = true;
            g.for_each_coord(|c| {
                valid &= c.is_finite() && (-max_x..=max_x).contains(&c.x) && (-90.0..=90.0).contains(&c.y);
            });
            if !valid {
                return Err(format!("feature {} has invalid coordinates", f.id()));
            }
            if g.coord_count() == 0 {
                None
            } else if matches!(property, "x" | "y") {
                let c = match g {
                    Geometry::Point(c) => Some(*c),
                    Geometry::MultiPoint(v) => spherical_centre(v),
                    _ => None,
                };
                let c = match (c, &transformer) {
                    (Some(c), Some(t)) => Some(t.from_lonlat(c).ok_or_else(|| format!("feature {} cannot be projected", f.id()))?),
                    (c, _) => c,
                };
                c.map(|c| if property == "x" { c.x } else { c.y })
            } else if let (Some(m), Some((t, metres, label))) = (measure, &planar) {
                // A straight line on a plane can't follow the full-turn edge the ellipsoid counts as
                // a whole parallel; a polygon's short step or seam across ±180° is projected as it
                // is. A line's step of whole turns joins one place to itself on the ellipsoid, but a projection
                // cut at ±180° (a Lambert conic) puts its ends apart, so it is refused too, unless it
                // lies along a pole, a point on the plane as well.
                let turns = match g {
                    Geometry::Polygon(polys) => polys.iter().flatten().any(|r| rustgis_geom::ring_turns_off_pole(r)),
                    Geometry::Line(parts) => parts.iter().any(|part| {
                        // Ends at one place: whole turns apart, exactly (two places a few metres
                        // apart across ±180° are a short step).
                        part.windows(2).any(|w| {
                            let d = (w[1].x - w[0].x).abs();
                            d >= 360.0 && d.rem_euclid(360.0) == 0.0 && !w.iter().all(|c| c.y.abs() >= 90.0 - 1e-4)
                        })
                    }),
                    _ => false,
                };
                if turns {
                    return Err(format!(
                        "feature {} has an edge from -180° to 180°, which is no straight line in {label}: leave epsg out to measure it on the WGS 84 ellipsoid",
                        f.id()
                    ));
                }
                let projected = project(g, t).ok_or_else(|| format!("feature {} cannot be projected into {label}", f.id()))?;
                let on_plane = projected.planar_measure(m).ok_or("invalid geometry measurement")?
                    * metres.powi(if m == Measure::Area { 2 } else { 1 });
                // Far from where the system is true, the plane stretches the shape: counted, against
                // the ellipsoid, so a code meant for somewhere else doesn't pass unseen.
                if g.wgs84_measure(m).is_some_and(|e| e > 0.0 && (on_plane / e - 1.0).abs() > DISTORTED) {
                    distorted += 1;
                }
                on_plane_count += 1;
                Some(on_plane / divisor)
            } else {
                measure.and_then(|m| g.wgs84_measure(m)).map(|v| v / divisor)
            }
        } else {
            None
        };
        values.push((*row, calculated(value, property, ty, &mut nulls)?));
    }
    let l = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let fi = if create { l.dataset.ensure_field(field, FieldType::Double) } else { existing.ok_or("no field")? };
    // The reply names the field written as it is named, not as it was asked for.
    let written = l.dataset.fields.get(fi).map(|f| f.name.clone()).ok_or("no field")?;
    let mut changes = Vec::with_capacity(values.len());
    for (row, value) in values {
        let before = l.dataset.features.row(row).ok_or("no feature")?.to_feature();
        l.dataset.features.set_value(row, fi, value).ok_or("missing attribute cell")?;
        changes.push(crate::cmd::design::Change { before: Some(before), row: Some(row) });
    }
    crate::cmd::design::apply(s, id, changes)?;
    if unplaced > 0 {
        let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedCalculationResult,
            format!("{name}: {unplaced} feature(s) have a place that can't be given in longitude/latitude, so their {property} is left empty in {written}"),
        ));
    }
    // Said, as a task recorded before #4050 may carry the dialog's code with an area.
    if let Some((_, _, label)) = planar.as_ref().filter(|_| on_plane_count > 0) {
        let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
        s.notify(format!("{name}: {property} in {written} measured planar in {label}, not on the WGS 84 ellipsoid"), false);
        if distorted > 0 {
            s.notify(
                format!(
                    "{name}: {distorted} feature(s) measure more than {}% off the WGS 84 ellipsoid in {label}, which may be far from where they lie",
                    DISTORTED * 100.0
                ),
                false,
            );
        }
    }
    // X and Y in degrees are longitude and latitude, so a code has nothing to do there.
    if unit == "deg"
        && let Some(code) = epsg
    {
        s.notify(
            format!(
                "Calculate Geometry ignores 'epsg' ({code}) for {property} in degrees: use the unit projected to give {property} in it"
            ),
            false,
        );
    }
    let measured = match (&planar, measure) {
        (Some((_, _, label)), _) => json!(format!("planar in {label}")),
        (None, Some(_)) => json!("WGS 84 ellipsoid"),
        (None, None) => Json::Null,
    };
    Ok(json!({"rows": rows.len(), "nulls": nulls, "unplaced": unplaced, "field": written, "measured": measured}))
}

/// A calculated `value` of `property` as the cell written in a field of type `ty`, counting an
/// empty one in `nulls`; refused when it isn't a number or doesn't fit.
fn calculated(value: Option<f64>, property: &str, ty: FieldType, nulls: &mut usize) -> Result<Value, String> {
    Ok(match value {
        Some(v) if !v.is_finite() || (matches!(property, "area" | "length" | "perimeter") && v < 0.0) => {
            return Err("invalid geometry measurement".into());
        }
        Some(v) if ty == FieldType::Integer => {
            let n = v.round();
            if !(-9223372036854775808.0..9223372036854775808.0).contains(&n) {
                return Err("result exceeds the integer field range".into());
            }
            Value::Int(n as i64)
        }
        Some(v) => Value::Float(v),
        None => {
            *nulls += 1;
            Value::Null
        }
    })
}

/// How far, as a fraction, a planar measure may be from the ellipsoid's before it is said: inside
/// its zone, a UTM or State Plane system keeps areas well under 1% from it.
const DISTORTED: f64 = 0.02;

/// The projected system the code `epsg` names for a planar `property`: its transformer, metres
/// per unit and label. A geographic system is refused, as its degrees are no length, and so is one
/// the analysis tools don't work in as a plane ([`rustgis_analysis::works_in`]): Web Mercator and
/// the other world projections, geocentric systems and those without known units.
fn planar_system(epsg: &Json, property: &str) -> Result<(rustgis_data::raster::Transformer, f64, String), String> {
    let code = epsg.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("epsg must be an EPSG code, such as 31983")?;
    let crs = Crs::from_epsg(code).ok_or_else(|| format!("EPSG:{code} is not a supported coordinate system"))?;
    let leave_out = format!("leave epsg out for the {property} on the WGS 84 ellipsoid");
    if crs.is_geographic() {
        return Err(format!(
            "EPSG:{code} is geographic, in degrees: a planar {property} needs a projected EPSG code, such as a UTM zone; {leave_out}"
        ));
    }
    if !rustgis_analysis::works_in(crs) {
        return Err(format!(
            "EPSG:{code} is a world projection, a geocentric system or one without known units, so it has no plane to measure a {property} in; {leave_out}"
        ));
    }
    // `works_in` has made the conversion and found its parameters, the unit among them.
    Ok((crs.transformer()?, crs.metres_per_unit(), crs.label()))
}

/// `g`, in longitude/latitude, in the system of `t`; `None` when a place of it can't be given there.
fn project(g: &Geometry, t: &rustgis_data::raster::Transformer) -> Option<Geometry> {
    let mut out = g.clone();
    let mut placed = true;
    out.for_each_coord_mut(|c| match t.from_lonlat(*c) {
        Some(p) => *c = p,
        None => placed = false,
    });
    placed.then_some(out)
}
