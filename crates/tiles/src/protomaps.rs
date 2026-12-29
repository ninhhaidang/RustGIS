//! RustGIS basemaps for the Protomaps vector schema. A flavour supplies ordinary
//! style layers once, on Add; editing and rendering need no palette lookup.

use crate::pmtiles::Info;
use serde_json::{Value, json};

/// The style layers for a PMTiles basemap, from the ground up. White and black
/// leave the land plain so thematic overlays have an even background.
pub fn layers(flavour: &str) -> Result<Value, &'static str> {
    let [land, green, water, building, street, highway, border, ink] = match flavour {
        "light" => ["#f6f1e4", "#c2dfbd", "#98d7e8", "#d8cbbc", "#b0a599", "#c67336", "#917890", "#273440"],
        "dark" => ["#283542", "#244e46", "#101f33", "#435064", "#657687", "#f2b566", "#a292be", "#eff5ee"],
        "white" => ["#ffffff", "#ffffff", "#e4ebf0", "#eeeeee", "#d0d0d0", "#999999", "#8d9297", "#43474b"],
        "grayscale" => ["#eeeeee", "#d3d3d3", "#ababab", "#c4c4c4", "#999999", "#575757", "#757575", "#202020"],
        "black" => ["#000000", "#000000", "#181e24", "#212121", "#363636", "#686868", "#74797e", "#dedede"],
        _ => return Err("flavour must be light, dark, white, grayscale or black"),
    };
    // Protomaps renamed pmap:kind to kind in schema v4.
    let kind = json!(["coalesce", ["get", "kind"], ["get", "pmap:kind"]]);
    // Use earth polygons, not a canvas background: outside a regional archive
    // (and while its tiles load) the rest of the map must stay visible.
    Ok(json!([
        {"id":"land", "type":"fill", "source-layer":"earth", "metadata":{"rustgis:protomaps":true},
            "paint":{"fill-color":land}},
        {"id":"cover", "type":"fill", "source-layer":"landcover", "paint":{"fill-color":green,"fill-opacity":0.55}},
        {"id":"parks", "type":"fill", "source-layer":"landuse",
            "filter":["match",kind,["park","forest","nature_reserve","national_park","grass","wood"],true,false],
            "paint":{"fill-color":green}},
        {"id":"lakes", "type":"fill", "source-layer":"water", "filter":["==",["geometry-type"],"Polygon"],
            "paint":{"fill-color":water}},
        {"id":"streams", "type":"line", "source-layer":"water", "filter":["==",["geometry-type"],"LineString"],
            "paint":{"line-color":water,"line-width":["interpolate",["linear"],["zoom"],7,0.6,16,3]}},
        {"id":"buildings", "type":"fill", "source-layer":"buildings", "minzoom":13, "paint":{"fill-color":building}},
        {"id":"streets", "type":"line", "source-layer":"roads", "minzoom":11,
            "filter":["match",kind,["minor_road","path","other"],true,false],
            "paint":{"line-color":street,"line-width":["interpolate",["linear"],["zoom"],11,0.5,17,3]}},
        {"id":"routes", "type":"line", "source-layer":"roads",
            "filter":["match",kind,["highway","major_road","medium_road"],true,false],
            "layout":{"line-join":"round", "line-cap":"round"},
            "paint":{"line-color":highway,"line-width":["interpolate",["linear"],["zoom"],4,0.7,12,2.4,17,6]}},
        {"id":"borders", "type":"line", "source-layer":"boundaries",
            "paint":{"line-color":border,"line-width":1,"line-dasharray":[4,3]}},
        {"id":"names", "type":"symbol", "source-layer":"places",
            "layout":{"text-field":["coalesce",["get","name"],["get","name:en"]],
                      "text-size":["match",kind,"country",16,"region",14,12],
                      "symbol-sort-key":["coalesce",["get","min_zoom"],0]},
            "paint":{"text-color":ink,"text-halo-color":land,"text-halo-width":1.4}}
    ]))
}

/// A subset may have only water, or no layer list at all. Reject a definite
/// mismatch, not an inconclusive header.
pub fn check(info: &Info) -> Result<(), &'static str> {
    if !info.tile_type.is_vector() {
        return Err("a Protomaps basemap needs a vector PMTiles archive, not picture tiles");
    }
    let names = info.vector_layers();
    // Water, landuse and landcover are shared with other schemas. Their
    // presence alone does not outweigh incompatible roads, buildings or labels.
    if names.iter().any(|n| {
        matches!(n.as_str(), "transportation" | "transportation_name" | "building" | "place" | "boundary" | "streets" | "place_labels")
    }) {
        return Err("this archive uses a different basemap schema than Protomaps (use Automatic instead)");
    }
    if !names.is_empty()
        && !names
            .iter()
            .any(|n| matches!(n.as_str(), "earth" | "landcover" | "landuse" | "water" | "buildings" | "roads" | "boundaries" | "places"))
    {
        return Err("no Protomaps basemap source layers in this archive (use Automatic instead)");
    }
    Ok(())
}

/// A header can arrive after Add. Only a flavour opts into the schema check;
/// ordinary archive styles retain their previous behaviour on picture tiles.
pub(crate) fn requested(style: &str) -> bool {
    style.contains("rustgis:protomaps")
        && serde_json::from_str::<Vec<Value>>(style)
            .is_ok_and(|layers| layers.iter().any(|r| r.pointer("/metadata/rustgis:protomaps").and_then(Value::as_bool) == Some(true)))
}
