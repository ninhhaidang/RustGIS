//! `ee.composite`: the image Earth Engine makes from a collection (#5550), as `ee.add` with an
//! expression RustGIS writes (`rustgis_tiles::ee_composite`). Not in the browser, which has no sign-in for it.

use rustgis_data::error::ErrorCode;
use serde_json::{Value, json};

use crate::cmd::{ps, required_parameter};
use crate::render::rustgis_tiles::ee_composite::{CloudMask, Composite, Method, cloud_property, offset_values};
use crate::render::rustgis_tiles::ee_maps;
use crate::{CmdResult, Session};

/// What `ee.composite` says of its dates.
const DATES: &str = "start and end are days as YYYY-MM-DD (text), the end the day after the last one taken, as in Earth Engine";
/// What it says of its index.
const INDEX: &str = "index is two band names, [first, second] (such as [\"B8\", \"B4\"], or one text, \"B8,B4\"): (first − second) / (first + second) is drawn";
/// What it says of its area.
const AREA: &str = "area is [west, south, east, north] in degrees, or \"view\": only images reaching into it are taken";

fn invalid(message: &str) -> String {
    ErrorCode::InvalidParameter.message(message)
}

/// The day `text` names (`YYYY-MM-DD`), as days since 1970.
fn day(text: &str) -> Option<i64> {
    use rustgis_data::date::{days_from_civil, days_in_month};
    let digits = text.bytes().enumerate().all(|(i, b)| if matches!(i, 4 | 7) { b == b'-' } else { b.is_ascii_digit() });
    if text.len() != 10 || !digits {
        return None;
    }
    let part = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (y, m, d) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    ((1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d)).then(|| days_from_civil(y, m, d))
}

/// `key`'s box, resolved now: `"view"` is the view the command was run with.
fn box_of(s: &Session, p: &Value, key: &str) -> Result<Option<[f64; 4]>, String> {
    let Some(asked) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let what = |e: String| invalid(&if key == "area" { format!("{AREA} ({e})") } else { e });
    crate::cmd::layer::window_box_of(s, &json!({"bbox": asked})).map(Some).map_err(what)
}

/// `ee.add`'s parameters for the composite `p` asks for, its boxes resolved.
fn as_added(s: &Session, p: &Value) -> Result<(Value, super::Request), String> {
    let given = |key: &str| p.get(key).filter(|v| !v.is_null());
    let what = "collection is an Earth Engine image collection's ID (text, such as COPERNICUS/S2_SR_HARMONIZED)";
    let collection =
        ps(p, "collection").map(str::trim).filter(|v| !v.is_empty()).ok_or_else(|| required_parameter(p, "collection", what))?;
    if !ee_maps::valid_asset(collection) {
        return Err(invalid(&format!("{what}: {collection:?} isn't one")));
    }
    let date = |key: &str| {
        let text = ps(p, key).map(str::trim).ok_or_else(|| required_parameter(p, key, DATES))?;
        day(text).map(|n| (text.to_string(), n)).ok_or_else(|| invalid(&format!("{DATES}: {key} is {text:?}")))
    };
    let ((start, first), (end, after)) = (date("start")?, date("end")?);
    if first >= after {
        return Err(invalid(&format!("{DATES}: end ({end}) must be after start ({start})")));
    }
    let method = match given("method") {
        None => Method::Median,
        Some(m) => m.as_str().and_then(Method::from_code).ok_or_else(|| invalid("method is median, mean, min, max or mosaic"))?,
    };
    let cloudiest = match given("maxCloud") {
        None => None,
        Some(v) => {
            let most = v.as_f64().filter(|c| (0.0..=100.0).contains(c));
            let most = most.ok_or_else(|| invalid("maxCloud is the most cloud an image may have, in percent (0 to 100)"))?;
            let property = cloud_property(collection).ok_or_else(|| {
                invalid(&format!(
                    "RustGIS doesn't know which property of {collection} holds its images' clouds (it does for Sentinel-2, COPERNICUS/S2…, and Landsat 4 to 9 Collection 2, LANDSAT/…/C02/…): leave maxCloud out, or write the computation with Earth Engine's Python library and add it with ee.add"
                ))
            })?;
            Some((property, most))
        }
    };
    let mask = match given("maskClouds") {
        None | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(CloudMask::of(collection).ok_or_else(|| {
            invalid(&format!(
                "RustGIS doesn't know how {collection} marks its clouds (it does for COPERNICUS/S2_SR_HARMONIZED, COPERNICUS/S2_SR and Landsat 4 to 9 Collection 2, LANDSAT/…/C02/…): leave maskClouds out, or write the computation with Earth Engine's Python library and add it with ee.add"
            ))
        })?),
        Some(_) => return Err(invalid("maskClouds is true or false")),
    };
    let index = match given("index") {
        None => None,
        Some(v) => {
            let names: Option<Vec<String>> = match v {
                Value::String(one) => Some(one.split(',').map(|b| b.trim().to_string()).collect()),
                Value::Array(list) => list.iter().map(|b| b.as_str().map(|b| b.trim().to_string())).collect(),
                _ => None,
            };
            let bad = |b: &String| b.is_empty() || b.contains(',') || b.chars().any(char::is_whitespace);
            let bands: Option<[String; 2]> = names.filter(|n| !n.iter().any(bad)).and_then(|n| n.try_into().ok());
            let bands = bands.ok_or_else(|| invalid(INDEX))?;
            if let Some(instead) = offset_values(collection) {
                return Err(invalid(&format!(
                    "{collection} stores its values with an offset, which would make a normalized difference wrong: use {instead}, or write the computation with Earth Engine's Python library and add it with ee.add"
                )));
            }
            Some(bands)
        }
    };
    let bbox = box_of(s, p, "bbox")?;
    let area = box_of(s, p, "area")?.or(bbox);
    let (named, cut) = match given("name") {
        Some(name) => (name.clone(), false),
        None => {
            let last = collection.rsplit('/').next().unwrap_or(collection);
            let (name, cut) = super::derived_name(&format!("{last} {} {start} – {end}", method.code()));
            (json!(name), cut)
        }
    };
    let bands = given("bands").cloned().or_else(|| index.as_ref().map(|_| json!(["nd"])));
    if bbox.is_some() && bands.is_none() {
        return Err(invalid("with bbox, give bands to read or index to compute a normalized difference"));
    }
    let indexed = index.is_some();
    let composite = Composite { collection: collection.to_string(), dates: (start, end), area, cloudiest, mask, method, index };
    let mut add = json!({"expression": composite.graph(), "bands": bands, "bbox": bbox, "name": named});
    for key in ["min", "max", "palette", "cellSize"] {
        if let Some(v) = given(key) {
            add[key] = v.clone();
        }
    }
    // Said now, with the parameters, rather than after Earth Engine's work.
    let mut request = super::request(&add)?;
    request.name_cut = cut;
    if indexed && request.look.bands != ["nd"] {
        return Err(invalid("with index, the only output band is nd: omit bands or give [\"nd\"]"));
    }
    Ok((add, request))
}

/// Asks for the composite off the window's thread, as `ee.add`'s read ahead does, with its
/// requests, looks at Cancel and timeouts.
pub(super) fn prepare(s: &mut Session, p: &Value, _: crate::cmd::reads::ReadContext) -> Result<crate::cmd::reads::Preparation, String> {
    // Refused here, not left to the command: by then the view may be another.
    let (add, request) = as_added(s, p)?;
    let work = super::work(s, &add, &request)?;
    let ahead = move || -> super::Ahead { (request, work()) };
    Ok(Some(crate::cmd::reads::ahead("Add Earth Engine Composite", "ee.composite".into(), ahead)).into())
}

/// Adds the composite as `ee.add` adds an expression's image. One read ahead is added with the
/// boxes it was read with, the view having maybe moved since.
pub(super) fn add(s: &mut Session, p: &Value) -> CmdResult {
    let (request, made) = match crate::cmd::reads::take::<super::Ahead>(s, "ee.composite") {
        Some(ahead) => ahead,
        None => {
            let (add, request) = as_added(s, p)?;
            let work = super::work(s, &add, &request)?;
            (request, work())
        }
    };
    let added = super::add_made(s, &request, made?.made()?)?;
    if p.get("index").is_some_and(|v| !v.is_null()) {
        s.notify_text(
            crate::notice_text::NoticeText::format(
                "{name}: Earth Engine masks index cells where either input band is negative. It does not report how many.",
                [("name", request.name.into())],
            ),
            false,
        );
    }
    Ok(added)
}
