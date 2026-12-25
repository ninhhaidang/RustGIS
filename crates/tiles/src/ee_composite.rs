//! The expression of a common Google Earth Engine computation (#5550): one image made from a
//! collection's images in a date range, optionally over an area, with few clouds or with clouds
//! masked, and optionally as an index of two bands.
//!
//! The graph is the one Earth Engine's Python library writes for the same steps, in the REST API's
//! form ([`crate::ee_maps::Image::from_expression`]). Clouds are masked only where RustGIS knows how
//! the dataset marks them ([`CloudMask::of`]).

use serde_json::{Value, json};

/// How a collection's images become one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Method {
    Median,
    Mean,
    Min,
    Max,
    /// The last image on top.
    Mosaic,
}

impl Method {
    /// The method named `code`, in any case.
    pub fn from_code(code: &str) -> Option<Method> {
        match code.trim().to_ascii_lowercase().as_str() {
            "median" => Some(Method::Median),
            "mean" => Some(Method::Mean),
            "min" => Some(Method::Min),
            "max" => Some(Method::Max),
            "mosaic" => Some(Method::Mosaic),
            _ => None,
        }
    }

    /// The name [`Method::from_code`] reads.
    pub fn code(self) -> &'static str {
        match self {
            Method::Median => "median",
            Method::Mean => "mean",
            Method::Min => "min",
            Method::Max => "max",
            Method::Mosaic => "mosaic",
        }
    }

    fn function(self) -> &'static str {
        match self {
            Method::Median => "reduce.median",
            Method::Mean => "reduce.mean",
            Method::Min => "reduce.min",
            Method::Max => "reduce.max",
            Method::Mosaic => "ImageCollection.mosaic",
        }
    }
}

/// How a dataset marks its cloudy cells.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CloudMask {
    /// Sentinel-2 surface reflectance: the scene classification (`SCL`) of saturated cells (1),
    /// cloud shadows (3), clouds of medium and high probability (8, 9) and cirrus (10).
    SceneClass,
    /// Landsat Collection 2: bits 0 to 4 of `QA_PIXEL` (fill, dilated cloud, cirrus, cloud, cloud
    /// shadow).
    QaPixel,
}

/// The Landsat satellites with a Collection 2 level 2 collection, as their asset IDs name them.
const LANDSAT: [&str; 5] = ["LT04", "LT05", "LE07", "LC08", "LC09"];

/// The parts of a public collection's ID, also when it is given by its full name
/// (`projects/earthengine-public/assets/…`).
fn parts(collection: &str) -> Vec<&str> {
    collection.strip_prefix("projects/earthengine-public/assets/").unwrap_or(collection).split('/').collect()
}

impl CloudMask {
    /// How `collection` marks clouds, when RustGIS knows.
    pub fn of(collection: &str) -> Option<CloudMask> {
        match parts(collection).as_slice() {
            ["COPERNICUS", "S2_SR" | "S2_SR_HARMONIZED"] => Some(CloudMask::SceneClass),
            ["LANDSAT", satellite, "C02", _] if LANDSAT.contains(satellite) => Some(CloudMask::QaPixel),
            _ => None,
        }
    }
}

/// The property holding the percentage of an image under clouds, for a collection RustGIS knows.
pub fn cloud_property(collection: &str) -> Option<&'static str> {
    match parts(collection).as_slice() {
        ["COPERNICUS", "S2" | "S2_HARMONIZED" | "S2_SR" | "S2_SR_HARMONIZED"] => Some("CLOUDY_PIXEL_PERCENTAGE"),
        ["LANDSAT", satellite, "C02", _] if LANDSAT.contains(satellite) => Some("CLOUD_COVER"),
        _ => None,
    }
}

/// The collection to use in place of `collection` for a normalized difference, when its values are
/// stored with an offset that a ratio of them would keep: Landsat Level 2 reflectance (−0.2) and
/// Level 1 sensor values (scaled by image and band), and Sentinel-2's own collections, whose images
/// since 2022 have 1000 added.
pub fn offset_values(collection: &str) -> Option<String> {
    match parts(collection).as_slice() {
        ["LANDSAT", satellite, "C02", level @ ("T1_L2" | "T2_L2" | "T1" | "T1_RT" | "T2")] if LANDSAT.contains(satellite) => {
            Some(format!("LANDSAT/{satellite}/C02/{}_TOA", level.trim_end_matches("_L2")))
        }
        ["COPERNICUS", name @ ("S2" | "S2_SR")] => Some(format!("COPERNICUS/{name}_HARMONIZED")),
        _ => None,
    }
}

/// The image made from a collection.
#[derive(Clone, Debug, PartialEq)]
pub struct Composite {
    /// The collection's asset ID ([`crate::ee_maps::valid_asset`]).
    pub collection: String,
    /// The first day, and the day after the last (`YYYY-MM-DD`).
    pub dates: (String, String),
    /// Only images reaching into this box (west, south, east, north, in degrees).
    pub area: Option<[f64; 4]>,
    /// Only images with at most this percentage of clouds, by the property that holds it.
    pub cloudiest: Option<(&'static str, f64)>,
    pub mask: Option<CloudMask>,
    pub method: Method,
    /// The normalized difference of two bands, (first − second) / (first + second), as band `nd`.
    pub index: Option<[String; 2]>,
}

/// `name` called with `arguments`.
fn call(name: &str, arguments: Value) -> Value {
    json!({"functionInvocationValue": {"functionName": name, "arguments": arguments}})
}

fn constant(value: impl Into<Value>) -> Value {
    json!({"constantValue": value.into()})
}

impl Composite {
    /// The expression Earth Engine computes the image from.
    pub fn graph(&self) -> Value {
        let mut values = serde_json::Map::new();
        let mut images = call("ImageCollection.load", json!({"id": constant(self.collection.as_str())}));
        let keep = |images: Value, filter: Value| call("Collection.filter", json!({"collection": images, "filter": filter}));
        if let Some(area) = self.area {
            let area = call("GeometryConstructors.Rectangle", json!({"coordinates": constant(json!(area)), "geodesic": constant(false)}));
            let area = call("Feature", json!({"geometry": area}));
            images = keep(images, call("Filter.intersects", json!({"leftField": constant(".all"), "rightValue": area})));
        }
        let (start, end) = (&self.dates.0, &self.dates.1);
        let range = call("DateRange", json!({"start": constant(start.as_str()), "end": constant(end.as_str())}));
        images = keep(images, call("Filter.dateRangeContains", json!({"leftValue": range, "rightField": constant("system:time_start")})));
        if let Some((property, most)) = self.cloudiest {
            let more = call("Filter.greaterThan", json!({"leftField": constant(property), "rightValue": constant(most)}));
            images = keep(images, call("Filter.not", json!({"filter": more})));
        }
        if let Some(mask) = self.mask {
            let image = json!({"argumentReference": "image"});
            let band = |name: &str| call("Image.select", json!({"input": image, "bandSelectors": constant(json!([name]))}));
            let clear = match mask {
                CloudMask::SceneClass => call(
                    "Image.remap",
                    json!({"image": band("SCL"), "from": constant(json!([1, 3, 8, 9, 10])), "to": constant(json!([0, 0, 0, 0, 0])), "defaultValue": constant(1)}),
                ),
                CloudMask::QaPixel => {
                    let number = |n: u32| call("Image.constant", json!({"value": constant(n)}));
                    let marked = call("Image.bitwiseAnd", json!({"image1": band("QA_PIXEL"), "image2": number(0b11111)}));
                    call("Image.eq", json!({"image1": marked, "image2": number(0)}))
                }
            };
            values.insert("1".into(), call("Image.updateMask", json!({"image": image, "mask": clear})));
            let masked = json!({"functionDefinitionValue": {"argumentNames": ["image"], "body": "1"}});
            images = call("Collection.map", json!({"collection": images, "baseAlgorithm": masked}));
        }
        let mut result = call(self.method.function(), json!({"collection": images}));
        if let Some(bands) = &self.index {
            result = call("Image.normalizedDifference", json!({"input": result, "bandNames": constant(json!(bands))}));
        }
        values.insert("0".into(), result);
        json!({"result": "0", "values": values})
    }
}

#[cfg(test)]
mod tests;
