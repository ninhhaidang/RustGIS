//! A layer's measures and vertical system beside its GeoJSON, which has a place for neither, as
//! plugins are given them when they ask and give them back (#1969): a feature's `measures`, one for
//! each vertex in the order of its positions (`null` for one without), and the collection's
//! `verticalCrs`, what its heights are in.

use serde_json::{Value as Json, json};

use crate::crs_block::CrsBlock;
use crate::raster::Crs;
use crate::{DataError, Dataset, HeightsIn, ReadReport, Result, Zm};

/// Heights in a vertical system nobody gave.
const UNKNOWN: &str = "unknown";
/// Heights above the ellipsoid of the datum the coordinates are in.
const ELLIPSOIDAL: &str = "ellipsoidal";

/// What a plugin asks for beside a layer's GeoJSON.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// Each feature's `measures`.
    pub measures: bool,
    /// The collection's `verticalCrs`, given unasked where its `crs` alone would say another.
    pub vertical: bool,
}

/// What `ds` says its heights are in, without looking at whether it has any: an object with the
/// vertical system's `code` (`"EPSG:5773"`), `name`, `unitToMetre` and `direction` (`"up"`, or
/// `"down"` for depths), and its `projjson` when no code gives it; `"ellipsoidal"`; `"unknown"`; or
/// `None` when it says nothing.
pub fn vertical_of(ds: &Dataset) -> Option<Json> {
    block_of(ds).map(|block| said(&block))
}

/// What `ds` says its heights are in, as a [`CrsBlock`].
fn block_of(ds: &Dataset) -> Option<CrsBlock> {
    match &ds.crs_block {
        Some(block) => Some(block.clone()),
        None => block_by_code(ds.crs.unwrap_or(ds.held_in)),
    }
}

/// What the code of `crs` says heights in it are in, as a [`CrsBlock`].
fn block_by_code(crs: Crs) -> Option<CrsBlock> {
    Some(match HeightsIn::of_epsg(u32::from(crs.epsg()))? {
        HeightsIn::System(block) => block,
        HeightsIn::Ellipsoid(_) | HeightsIn::OwnEllipsoid(_) => CrsBlock::ellipsoidal(),
    })
}

/// `block` as [`vertical_of`] gives it.
fn said(block: &CrsBlock) -> Json {
    if block.is_ellipsoidal() {
        return ELLIPSOIDAL.into();
    }
    let Some(axis) = block.vertical_axis() else { return UNKNOWN.into() };
    let mut out = json!({
        "name": block.name(),
        "unitToMetre": axis.to_meter,
        "direction": if axis.down { "down" } else { "up" },
    });
    match block.epsg().filter(|code| CrsBlock::of_epsg(*code).is_some()) {
        Some(code) => out["code"] = format!("EPSG:{code}").into(),
        None => out["projjson"] = block.projjson().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default(),
    }
    out
}

/// Adds what is `asked` of `sent` to `gj`, its GeoJSON ([`crate::io::to_geojson`]), whose
/// coordinates are in `given`. `layer` is the layer `sent` was taken from, which says what the heights
/// are in: those in a vertical system keep their numbers in `given`, and those recorded as above the
/// ellipsoid are above that of its datum ([`Dataset::heights_to`]). Where the code of `given` says
/// another system than theirs (`EPSG:7415`, `EPSG:4979`), it is added unasked: a plugin that gives the
/// features back as they are would otherwise put the heights in that one ([`read`]).
pub fn add(gj: &mut Json, sent: &Dataset, layer: &Dataset, given: Crs, asked: Asked) {
    if asked.measures
        && let Some(features) = gj.get_mut("features").and_then(Json::as_array_mut)
    {
        for (feature, row) in features.iter_mut().zip(sent.features.rows()) {
            let zm = row.zm();
            if let (Some(object), Some(m)) = (feature.as_object_mut(), zm.as_deref().and_then(Zm::m)) {
                // JSON has no NaN: a vertex without a measure has null.
                object.insert("measures".into(), Json::from(m));
            }
        }
    }
    let by_crs = block_by_code(given);
    if (asked.vertical || by_crs.is_some())
        && sent.features.rows().any(crate::has_height)
        && let Some(object) = gj.as_object_mut()
    {
        // Above the ellipsoid by the code of its system alone (`EPSG:4979`), heights aren't converted
        // to another datum: they are above no ellipsoid of it.
        let unconverted = layer.crs_block.is_none() && {
            let own = layer.crs.unwrap_or(layer.held_in);
            own != given && (own.geographic_code().is_none() || own.geographic_code() != given.geographic_code())
        };
        let vertical = block_of(layer).filter(|v| !(unconverted && v.is_ellipsoidal())).unwrap_or_else(CrsBlock::unknown);
        if asked.vertical || by_crs.as_ref().is_some_and(|by_crs| !vertical.same_system(by_crs)) {
            object.insert("verticalCrs".into(), said(&vertical));
        }
    }
}

/// Reads the GeoJSON `gj` a plugin gives as [`crate::io::read_geojson`] does, with its features'
/// `measures` and what its `verticalCrs` says the heights are in: without one, what the code of its
/// `crs` says (`EPSG:7415`, `EPSG:4979`), else unknown.
///
/// # Errors
///
/// As [`crate::io::read_geojson`]'s, and for a feature whose measures aren't one for each vertex, or
/// a `verticalCrs` that can't be read.
pub fn read(gj: &Json, name: &str) -> Result<(Dataset, ReadReport)> {
    let stated =
        gj.get("verticalCrs").filter(|v| !v.is_null()).map(|v| stated(v).map_err(|e| DataError::Format(format!("verticalCrs: {e}"))));
    let stated = stated.transpose()?;
    let (mut ds, mut report) = crate::io::read_geojson_measured(&gj.to_string(), name)?;
    if let Some(stated) = stated
        && ds.features.rows().any(crate::has_height)
    {
        // As a file's: not above an ellipsoid that isn't converted to WGS 84's, or isn't the Earth's.
        let own = (!crate::io::lonlat_assumed(gj)).then_some(ds.held_in);
        let stated = crate::raster::heights::recordable(Some(stated), own, &mut report.messages);
        ds.record_vertical(stated);
    }
    Ok((ds, report))
}

/// The vertical system a `verticalCrs` states, as [`vertical_of`] gives it, or by its EPSG code
/// alone. A unit or direction beside it has to be the system's own.
fn stated(v: &Json) -> std::result::Result<CrsBlock, String> {
    let of_code = |text: &str| {
        let text = text.trim();
        let digits = text.get(..5).filter(|p| p.eq_ignore_ascii_case("EPSG:")).and_then(|_| text.get(5..)).unwrap_or(text);
        let shown = crate::raster::wkt::clip(text);
        digits.parse().ok().and_then(CrsBlock::of_epsg).ok_or_else(|| format!("'{shown}' isn't the EPSG code of a vertical system"))
    };
    let object = match v {
        Json::String(s) if s == UNKNOWN => return Ok(CrsBlock::unknown()),
        Json::String(s) if s == ELLIPSOIDAL => return Ok(CrsBlock::ellipsoidal()),
        Json::String(s) => return of_code(s),
        Json::Object(object) => object,
        _ => return Err("give an EPSG code, \"unknown\", or the object host.features gives".into()),
    };
    let given = |key: &str| object.get(key).filter(|v| !v.is_null());
    let coded = given("code").map(|c| c.as_str().ok_or("its code isn't text").map_err(String::from).and_then(of_code)).transpose()?;
    let defined = given("projjson").map(|p| CrsBlock::vertical(&p.to_string())).transpose()?;
    let block = match (coded, defined) {
        (Some(a), Some(b)) if !a.same_system(&b) => return Err("its code and its projjson are different systems".into()),
        (Some(block), _) | (None, Some(block)) => block,
        (None, None) => return Err("it has neither a code nor a projjson".into()),
    };
    let axis = block.vertical_axis().ok_or("its unit can't be read")?;
    if let Some(unit) = given("unitToMetre") {
        let unit = unit.as_f64().ok_or("its unitToMetre isn't a number")?;
        if (unit - axis.to_meter).abs() > axis.to_meter.abs() * 1e-9 {
            return Err(format!("its unitToMetre is {unit}, but the system's unit is {} m", axis.to_meter));
        }
    }
    let direction = if axis.down { "down" } else { "up" };
    if given("direction").is_some_and(|d| d.as_str() != Some(direction)) {
        return Err(format!("its direction isn't the system's, which is \"{direction}\""));
    }
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, Geometry, GeometryType, Shape, ZmDrops};

    const ASKED: Asked = Asked { measures: true, vertical: true };

    fn layer(zm: Zm, block: Option<CrsBlock>) -> Dataset {
        let mut ds = Dataset::new("Route", GeometryType::Polyline, Vec::new());
        let line = Geometry::Line(vec![vec![Coord::new(1.0, 2.0), Coord::new(1.5, 2.0)]]);
        ds.push(Some(line.clone()), Vec::new());
        ds.features.set_shape(0, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
        ds.record_vertical(block);
        ds
    }

    fn sent(ds: &Dataset, asked: Asked) -> Json {
        let mut gj = crate::io::to_geojson(ds);
        add(&mut gj, ds, ds, ds.held_in, asked);
        gj
    }

    /// The case of #1969: one height changed, the measures and the vertical system given back.
    #[test]
    fn a_changed_height_keeps_the_measures_and_the_vertical_system() {
        let ds = layer(Zm::new(Some(vec![0.0, 105.0]), Some(vec![1200.0, 1215.0])).unwrap(), CrsBlock::of_epsg(5773));
        let mut gj = sent(&ds, ASKED);
        assert_eq!(gj["features"][0]["measures"], json!([1200.0, 1215.0]));
        assert_eq!(gj["verticalCrs"], json!({"code": "EPSG:5773", "name": "EGM96 height", "unitToMetre": 1.0, "direction": "up"}));
        gj["features"][0]["geometry"]["coordinates"][1][2] = json!(106);
        let (back, report) = read(&gj, "Route").unwrap();
        let zm = back.features.zm(0).unwrap();
        assert_eq!((zm.z(), zm.m()), (Some([0.0, 106.0].as_slice()), Some([1200.0, 1215.0].as_slice())));
        assert_eq!(back.crs_block, ds.crs_block);
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        // Not stated: unknown, never taken from the layer it came from.
        gj.as_object_mut().unwrap().remove("verticalCrs");
        assert_eq!(read(&gj, "Route").unwrap().0.crs_block, Some(CrsBlock::unknown()));
    }

    #[test]
    fn measures_without_heights_get_no_heights() {
        let ds = layer(Zm::new(None, Some(vec![1200.0, f64::NAN])).unwrap(), None);
        let gj = sent(&ds, ASKED);
        assert_eq!(gj["features"][0]["geometry"]["coordinates"], json!([[1.0, 2.0], [1.5, 2.0]]));
        assert_eq!(gj["features"][0]["measures"], json!([1200.0, null]));
        assert!(gj.get("verticalCrs").is_none());
        let (back, _) = read(&gj, "Route").unwrap();
        let zm = back.features.zm(0).unwrap();
        assert!(zm.z().is_none() && zm.m().is_some_and(|m| m[0] == 1200.0 && m[1].is_nan()));
        assert_eq!(back.crs_block, None);
    }

    #[test]
    fn neither_is_given_unasked() {
        let ds = layer(Zm::new(Some(vec![0.0, 105.0]), Some(vec![1.0, 2.0])).unwrap(), CrsBlock::of_epsg(5773));
        assert_eq!(sent(&ds, Asked::default()), crate::io::to_geojson(&ds));
    }

    /// Unasked, a plugin is told what heights are in where the `crs` it is given would say another, so
    /// that a layer it gives back as it was keeps its vertical system.
    #[test]
    fn a_crs_that_says_another_vertical_system_gives_the_layers_beside_it() {
        let zm = || Zm::new(Some(vec![0.0, 105.0]), None).unwrap();
        let (egm96, nap) = (CrsBlock::of_epsg(5773), CrsBlock::of_epsg(5709));
        assert!(egm96.is_some() && nap.is_some());
        let (rd_nap, wgs84_3d) = (Crs::Epsg(7415), Crs::Epsg(4979));
        for (block, given, added) in [
            (egm96.clone(), wgs84_3d, true),
            (egm96.clone(), rd_nap, true),
            (Some(CrsBlock::unknown()), wgs84_3d, true),
            (Some(CrsBlock::ellipsoidal()), rd_nap, true),
            (nap, rd_nap, false),
            (Some(CrsBlock::ellipsoidal()), wgs84_3d, false),
            (egm96, Crs::Epsg(32631), false),
        ] {
            let mut ds = layer(zm(), block.clone());
            ds.crs = Some(Crs::Epsg(32631));
            let mut gj = crate::io::to_geojson(&ds);
            add(&mut gj, &ds, &ds, given, Asked::default());
            gj["crs"] = crate::asked_crs::member(given);
            assert_eq!(gj.get("verticalCrs").is_some(), added, "{block:?} {given:?}");
            if given != Crs::Epsg(32631) {
                assert_eq!(read(&gj, "back").unwrap().0.crs_block, block, "{given:?}");
            }
        }
        let flat = layer(Zm::new(None, Some(vec![1.0, 2.0])).unwrap(), None);
        let mut gj = crate::io::to_geojson(&flat);
        add(&mut gj, &flat, &flat, wgs84_3d, Asked::default());
        assert!(gj.get("verticalCrs").is_none());

        // Equivalent vertical systems (a different display name, or the same definition without an
        // EPSG id) match the CRS's implied system and are omitted unasked.
        let nap_json: Json = serde_json::from_str(&CrsBlock::of_epsg(5709).unwrap().projjson().unwrap()).unwrap();
        let mut renamed = nap_json.clone();
        renamed["name"] = json!("NAP (custom name)");
        let mut without_id = nap_json.clone();
        without_id.as_object_mut().unwrap().remove("id");
        for equivalent in [renamed, without_id] {
            let block = CrsBlock::vertical(&equivalent.to_string()).unwrap();
            let mut ds = layer(zm(), Some(block));
            ds.crs = Some(Crs::Epsg(32631));
            let mut gj = crate::io::to_geojson(&ds);
            add(&mut gj, &ds, &ds, rd_nap, Asked::default());
            assert!(gj.get("verticalCrs").is_none(), "{equivalent}");
        }

        // A vertical definition retaining an EPSG code with a different unit (feet vs metres) is
        // emitted as projjson (not code) so unchanged plugin returns round-trip through `read`.
        for code in [5773u32, 5709u32] {
            let mut feet: Json = serde_json::from_str(&CrsBlock::of_epsg(code).unwrap().projjson().unwrap()).unwrap();
            feet["coordinate_system"]["axis"][0]["unit"] = json!({"type": "LinearUnit", "name": "foot", "conversion_factor": 0.3048});
            let block = CrsBlock::vertical(&feet.to_string()).unwrap();
            let mut ds = layer(zm(), Some(block.clone()));
            ds.crs = Some(Crs::Epsg(32631));
            let mut gj = crate::io::to_geojson(&ds);
            add(&mut gj, &ds, &ds, rd_nap, Asked::default());
            gj["crs"] = crate::asked_crs::member(rd_nap);
            let vc = gj.get("verticalCrs").expect("different unit must include verticalCrs");
            assert!(vc.get("code").is_none() && vc.get("projjson").is_some(), "{code}: {vc}");
            let back = read(&gj, "back").unwrap().0;
            assert_eq!(back.crs_block, Some(block), "{code}");
        }

        // A readable vertical definition whose EPSG id the registry doesn't resolve as a vertical
        // system (unknown or horizontal code) is emitted as projjson so plugin returns round-trip.
        for code in [0u32, 4326u32] {
            let mut unreg = nap_json.clone();
            unreg["id"] = json!({"authority": "EPSG", "code": code});
            let block = CrsBlock::vertical(&unreg.to_string()).unwrap();
            let mut ds = layer(zm(), Some(block.clone()));
            ds.crs = Some(Crs::Epsg(32631));
            let mut gj = crate::io::to_geojson(&ds);
            add(&mut gj, &ds, &ds, rd_nap, Asked::default());
            gj["crs"] = crate::asked_crs::member(rd_nap);
            let vc = gj.get("verticalCrs").expect("unresolvable EPSG code must include verticalCrs");
            assert!(vc.get("code").is_none() && vc.get("projjson").is_some(), "{code}: {vc}");
            let back = read(&gj, "back").unwrap().0;
            assert_eq!(back.crs_block, Some(block), "{code}");
        }
    }

    #[test]
    fn measures_that_are_not_one_for_each_vertex_are_refused() {
        let feature = |measures: Json, geometry: Json| {
            json!({"type": "FeatureCollection", "features": [
                {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}},
                {"type": "Feature", "properties": {}, "geometry": geometry, "measures": measures},
            ]})
        };
        let line = json!({"type": "LineString", "coordinates": [[1, 2], [3, 4]]});
        for (measures, says) in [
            (json!([1.0]), "feature 2 has 1 measures for 2 vertices"),
            (json!([1, 2, 3]), "feature 2 has 3 measures for 2 vertices"),
            (json!([1, "2"]), "feature 2 has a measure that isn't a number or null"),
            (json!(7), "feature 2 has measures that aren't a list"),
        ] {
            let e = read(&feature(measures, line.clone()), "x").unwrap_err().to_string();
            assert!(e.contains(says), "{e}");
        }
        let e = read(&feature(json!([1]), Json::Null), "x").unwrap_err().to_string();
        assert!(e.contains("feature 2 has 1 measures for 0 vertices"), "{e}");
        // None at all is none.
        for measures in [Json::Null, json!([null, null])] {
            let (ds, _) = read(&feature(measures, line.clone()), "x").unwrap();
            assert!(ds.features.zm(1).is_none());
        }
        // A single feature takes them too.
        let one = json!({"type": "Feature", "properties": {}, "geometry": line, "measures": [5, 6]});
        assert_eq!(read(&one, "x").unwrap().0.features.zm(0).as_deref().and_then(Zm::m), Some([5.0, 6.0].as_slice()));
    }

    /// Schemas that change along the way are read a second time: the measures come with them.
    #[test]
    fn measures_survive_a_field_that_changes_type() {
        let feature = |v: Json, m: f64| {
            json!({"type": "Feature", "properties": {"a": v}, "measures": [m],
            "geometry": {"type": "Point", "coordinates": [1, 2]}})
        };
        let gj = json!({"type": "FeatureCollection", "features": [feature(json!(1), 5.0), feature(json!("x"), 6.0)]});
        let (ds, _) = read(&gj, "x").unwrap();
        let m: Vec<_> = ds.features.rows().map(|r| r.zm().as_deref().and_then(Zm::m).map(<[f64]>::to_vec)).collect();
        assert_eq!(m, [Some(vec![5.0]), Some(vec![6.0])]);
    }

    #[test]
    fn a_vertical_system_is_stated_by_code_definition_or_as_unknown() {
        let ds = layer(Zm::new(Some(vec![0.0, 105.0]), None).unwrap(), None);
        let state = |v: Json| {
            let mut gj = crate::io::to_geojson(&ds);
            gj["verticalCrs"] = v;
            read(&gj, "x")
        };
        let block = CrsBlock::of_epsg(6360);
        assert!(block.is_some());
        for v in [json!("EPSG:6360"), json!("epsg:6360"), json!({"code": "EPSG:6360"})] {
            assert_eq!(state(v).unwrap().0.crs_block, block);
        }
        // One without a code goes by its definition, both ways.
        let mut custom: Json = serde_json::from_str(&CrsBlock::of_epsg(5703).unwrap().projjson().unwrap()).unwrap();
        custom.as_object_mut().unwrap().remove("id");
        custom["name"] = json!("Site datum height");
        let site = state(json!({"projjson": custom})).unwrap().0;
        let member = vertical_of(&site).unwrap();
        assert!(member.get("code").is_none() && member["name"] == "Site datum height" && member["projjson"].is_object(), "{member}");
        assert_eq!(state(member).unwrap().0.crs_block, site.crs_block);
        for (v, block) in
            [(json!("unknown"), CrsBlock::unknown()), (Json::Null, CrsBlock::unknown()), (json!("ellipsoidal"), CrsBlock::ellipsoidal())]
        {
            let (back, report) = state(v).unwrap();
            assert_eq!(back.crs_block, Some(block));
            assert!(report.messages.is_empty(), "{:?}", report.messages);
        }
        for (v, says) in [
            (json!("EPSG:4326"), "isn't the EPSG code of a vertical system"),
            (json!("NAVD88"), "isn't the EPSG code of a vertical system"),
            (json!(5703), "give an EPSG code"),
            (json!({"name": "NAVD88 height"}), "neither a code nor a projjson"),
            (json!({"code": "EPSG:6360", "unitToMetre": 1}), "its unitToMetre is 1"),
            (json!({"code": "EPSG:5703", "direction": "down"}), "its direction"),
            (json!({"code": "EPSG:5703", "projjson": custom}), "different systems"),
        ] {
            let e = state(v).unwrap_err().to_string();
            assert!(e.contains("verticalCrs: ") && e.contains(says), "{e}");
        }
    }

    /// Heights above the ellipsoid are given above that of the datum the coordinates are in, and
    /// what comes back is above it too: 600 m above WGS 84's is 550.378 m above that of CH1903+ in
    /// Bern (PROJ 9.9.1, as in `raster::heights`). By the code of a system alone they aren't
    /// converted, so in another datum they are in an unknown system.
    #[test]
    fn heights_above_the_ellipsoid_go_with_the_datum_they_are_given_in() {
        let lv95 = Crs::Epsg(2056);
        let bern = Geometry::Point(Coord::new(7.438_632_495, 46.951_082_877));
        let mut ds = Dataset::new("gps", GeometryType::Point, Vec::new());
        ds.push(Some(bern.clone()), Vec::new());
        let zm = Zm::new(Some(vec![600.0]), Some(vec![4.0])).unwrap();
        ds.features.set_shape(0, Some(Shape::with_zm(bern, zm).unwrap()), &mut ZmDrops::default());
        ds.record_vertical(Some(CrsBlock::ellipsoidal()));
        ds.hold_in(lv95).unwrap();
        let z = |ds: &Dataset| ds.features.zm(0).as_deref().and_then(Zm::z).unwrap()[0];
        for (target, height) in [(None, 600.0), (Some(lv95), 550.377863)] {
            let (sent, member) = crate::asked_crs::features_in(&ds, &[0], target).unwrap();
            let mut gj = crate::io::to_geojson(&sent);
            add(&mut gj, &sent, &ds, target.unwrap_or(Crs::LonLat), ASKED);
            gj["crs"] = member.unwrap_or_default();
            assert_eq!(gj["verticalCrs"], json!("ellipsoidal"));
            let (mut back, report) = read(&gj, "gps").unwrap();
            assert!(report.messages.is_empty(), "{:?}", report.messages);
            assert_eq!(back.crs_block, Some(CrsBlock::ellipsoidal()));
            assert!((z(&back) - height).abs() < 1e-5, "{target:?}: {}", z(&back));
            back.hold_in(lv95).unwrap();
            assert!((z(&back) - 550.377863).abs() < 1e-5, "{target:?}: {}", z(&back));
            assert_eq!(back.features.zm(0).as_deref().and_then(Zm::m), Some([4.0].as_slice()));
        }

        let mut by_code = layer(Zm::new(Some(vec![0.0, 1.0]), None).unwrap(), None);
        by_code.crs = Some(Crs::Epsg(4979));
        by_code.crs_block = None;
        for (given, says) in [(Crs::LonLat, "ellipsoidal"), (Crs::Epsg(32632), "ellipsoidal"), (lv95, "unknown")] {
            let mut gj = crate::io::to_geojson(&by_code);
            add(&mut gj, &by_code, &by_code, given, ASKED);
            assert_eq!(gj["verticalCrs"], json!(says), "{given:?}");
        }
    }

    /// Heights above the ellipsoid of a datum that isn't converted to WGS 84 are recorded as a file's
    /// are: nothing in CGCS2000's 3D system (`EPSG:4480`), whose code says it, and in an unknown one,
    /// which is said, in its system in x and y alone. Either is still given in longitude/latitude.
    #[test]
    fn heights_above_an_ellipsoid_not_converted_to_wgs84_are_recorded_as_in_a_file() {
        use crate::loss::LossCode::DroppedVerticalCrs;
        for (code, block, losses) in [(4480, None, vec![]), (4490, Some(CrsBlock::unknown()), vec![DroppedVerticalCrs])] {
            let gj = json!({
                "type": "FeatureCollection",
                "crs": {"type": "name", "properties": {"name": format!("EPSG:{code}")}},
                "verticalCrs": "ellipsoidal",
                "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [7.0, 47.0, 3.0]}}],
            });
            let (ds, report) = read(&gj, "gps").unwrap();
            assert_eq!((ds.held_in, &ds.crs_block), (Crs::Epsg(code), &block), "{code}");
            assert_eq!(report.messages.iter().filter_map(|n| n.loss).collect::<Vec<_>>(), losses, "{code}");
            assert!(ds.in_lonlat().is_ok(), "{code}");
        }
    }

    /// Nor are those of another body, or of a `crs` that isn't understood, above WGS 84's ellipsoid,
    /// though their places are read as longitude/latitude. Those of a collection without a `crs`, or
    /// in CRS84, are.
    #[test]
    fn heights_of_a_crs_only_read_as_longitude_latitude_are_in_an_unknown_system() {
        use crate::loss::LossCode::DroppedVerticalCrs;
        let ds = layer(Zm::new(Some(vec![0.0, 1.0]), None).unwrap(), None);
        let named = |name: &str| json!({"type": "name", "properties": {"name": name}});
        for (crs, block, dropped) in [
            (named("urn:ogc:def:crs:IAU_2015::49900"), CrsBlock::unknown(), 1),
            (named("EPSG:999999"), CrsBlock::unknown(), 1),
            (json!({"type": "link"}), CrsBlock::unknown(), 1),
            (Json::Null, CrsBlock::ellipsoidal(), 0),
            (named("urn:ogc:def:crs:OGC:1.3:CRS84"), CrsBlock::ellipsoidal(), 0),
        ] {
            let mut gj = sent(&ds, Asked::default());
            (gj["crs"], gj["verticalCrs"]) = (crs.clone(), json!("ellipsoidal"));
            let (back, report) = read(&gj, "gps").unwrap();
            let said = report.messages.iter().filter(|n| n.loss == Some(DroppedVerticalCrs)).count();
            assert_eq!((back.held_in, back.crs_block, said), (Crs::LonLat, Some(block), dropped), "{crs}");
        }
    }

    /// Without a `verticalCrs`, a geographic 3D `crs` says that heights are above the ellipsoid. A
    /// plugin whose heights aren't says so.
    #[test]
    fn a_3d_crs_says_what_heights_are_in_unless_the_plugin_does() {
        let ds = layer(Zm::new(Some(vec![0.0, 1.0]), None).unwrap(), None);
        let mut gj = sent(&ds, Asked::default());
        gj["crs"] = json!({"type": "name", "properties": {"name": "EPSG:4979"}});
        assert_eq!(read(&gj, "gps").unwrap().0.crs_block, Some(CrsBlock::ellipsoidal()));
        gj["verticalCrs"] = json!("unknown");
        assert_eq!(read(&gj, "gps").unwrap().0.crs_block, Some(CrsBlock::unknown()));
        gj["verticalCrs"] = json!("EPSG:5773");
        assert_eq!(read(&gj, "gps").unwrap().0.crs_block, CrsBlock::of_epsg(5773));
    }

    #[test]
    fn a_layer_says_what_its_heights_are_in() {
        let mut ds = layer(Zm::new(Some(vec![0.0, 1.0]), None).unwrap(), None);
        assert_eq!(vertical_of(&ds), Some(json!("unknown")));
        ds.crs_block = Some(CrsBlock::ellipsoidal());
        assert_eq!(vertical_of(&ds), Some(json!("ellipsoidal")));
        ds.crs_block = None;
        assert_eq!(vertical_of(&ds), None);
        ds.crs = Some(crate::raster::Crs::Epsg(4979));
        assert_eq!(vertical_of(&ds), Some(json!("ellipsoidal")));
    }
}
