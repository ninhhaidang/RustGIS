//! `stac.addMosaic`: the GeoTIFF tiles a STAC ItemCollection lists, on this computer, as one raster
//! layer (#4543). The layer keeps the list's path and the asset taken, so a saved project opens it
//! again from them (`rustgis_data::raster::mosaic`). It runs as a background raster command: off the
//! window, with progress by tile and Cancel between tiles.

use serde_json::Value;

use super::ps;
use super::workflows::Work;
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("stac.addMosaic", "Add Raster Mosaic", "Home › Add › Web Data › STAC Search", add_mosaic)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .raster("Add Raster Mosaic", mosaic_work)
            .params(
                r#"{"path": a STAC ItemCollection (a .json file listing items whose assets are GeoTIFF files on this computer, as stac.download saves them), "asset"?: key (the asset taken from each item, default its "data" asset or else its one GeoTIFF; matched exactly), "name"?: text (default the list's file name), "ran"?: (internal: a raster the app has worked out)} → one raster layer of every tile, read at the detail a screen needs (the first listed winning where tiles overlap); zooming in doesn't read the tiles again at full detail. Tiles must be in one coordinate system and agree in bands, colours, no-data value, cell type, bit depth, scales and band descriptions; a tile that can't be read, or an item of several GeoTIFFs and no data asset, is named in a notice"#,
            ),
    ]
}

/// `stac.addMosaic`, the raster [`mosaic_work`] makes: on its caller's thread, with what the app has
/// worked out when it is given.
fn add_mosaic(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "stac.addMosaic")
}

/// What `stac.addMosaic` reads of the session (nothing), and the work that reads the list and its
/// tiles and makes the layer.
pub(crate) fn mosaic_work(_: &Session, p: &Value) -> Result<Work, String> {
    if let Some(key) = ["asset", "name"].into_iter().find(|k| p.get(*k).is_some_and(|v| !v.is_null() && !v.is_string())) {
        return Err(format!("{key} is text"));
    }
    let given = |key: &str| ps(p, key).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let path = given("path").ok_or("path is a STAC ItemCollection: a .json file listing GeoTIFF tiles on this computer")?;
    // The asset's key as given, matched exactly: ` red ` isn't the `red` asset (#4766).
    let asset = ps(p, "asset").filter(|v| !v.trim().is_empty()).map(str::to_string);
    let name = given("name").map(|n| super::within("name", "the layer's name", &n, 200)).transpose()?;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (path, asset, name);
        Err("the web app can't read tile files on this computer; add the mosaic in the desktop app".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    Ok(Box::new(move || {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        // Absolute, as a raster file's path is kept, so a project saved elsewhere finds the list.
        let path = std::path::absolute(&path).map(|p| p.display().to_string()).unwrap_or(path);
        let mut raster = rustgis_data::raster::read_file_path_with(std::path::Path::new(&path), asset.as_deref(), None)
            .map_err(|e| e.with_context(&path))?;
        if let Some(name) = name {
            raster.name = name;
        }
        let tiles = raster.overview;
        let layer_name = raster.name.clone();
        let mut layer = rustgis_map::RasterLayer::from_path(raster, path);
        layer.subdataset = asset;
        let answer = serde_json::json!({"overview": tiles});
        Ok(super::workflows::made_layer(layer_name, layer, Some(answer), None))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_list_is_required() {
        let s = Session::new(crate::Project::default());
        assert!(mosaic_work(&s, &json!({})).err().is_some_and(|e| e.contains("path is a STAC ItemCollection")));
        assert!(mosaic_work(&s, &json!({"path": "   "})).is_err());
    }

    /// The asset's key is matched as given, not trimmed (#4766).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_asset_key_is_kept_as_given() {
        let dir = std::env::temp_dir().join(format!("rustgis-mosaic-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("area.json");
        std::fs::write(
            &list,
            json!({"type": "FeatureCollection", "features": [{"type": "Feature", "id": "a", "assets": {"red": {"href": "a.tif"}}}]})
                .to_string(),
        )
        .unwrap();
        let s = Session::new(crate::Project::default());
        let work = mosaic_work(&s, &json!({"path": list.display().to_string(), "asset": " red "})).unwrap();
        let why = work().err().unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(why.contains("no  red  asset"), "{why}");
    }
}
