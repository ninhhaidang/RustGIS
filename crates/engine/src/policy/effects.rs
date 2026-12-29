use crate::CommandSpec;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Edits,
    Files,
    Network,
    Plugin,
    Automation,
    Reserved,
    Replaces,
    History,
    Unreviewed,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects(u16);
impl Effects {
    pub const NONE: Self = Self(0);
    pub const UNREVIEWED: Self = Self::NONE.with(Effect::Unreviewed);
    /// Adds an effect without removing any previously declared reach.
    pub const fn with(self, effect: Effect) -> Self {
        Self(self.0 | 1 << effect as u16)
    }
    /// Tests one additive effect without treating the set as a trust level.
    pub const fn contains(self, effect: Effect) -> bool {
        self.0 & (1 << effect as u16) != 0
    }
    /// An effect that can reach beyond edits to the current in-memory project.
    pub(crate) const fn reaches_outside_project(self) -> bool {
        self.contains(Effect::Files)
            || self.contains(Effect::Network)
            || self.contains(Effect::Plugin)
            || self.contains(Effect::Automation)
            || self.contains(Effect::Reserved)
            || self.contains(Effect::Replaces)
            || self.contains(Effect::Unreviewed)
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) const fn without_files(self) -> Self {
        Self(self.0 & !(1 << Effect::Files as u16))
    }
    /// Combines reviewed effects from a command and its nested operations.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    /// Enumerates every declared effect so mixed Files/Network/Replaces remain additive.
    pub(super) fn iter(self) -> impl Iterator<Item = Effect> {
        [
            Effect::Edits,
            Effect::Files,
            Effect::Network,
            Effect::Plugin,
            Effect::Automation,
            Effect::Reserved,
            Effect::Replaces,
            Effect::History,
            Effect::Unreviewed,
        ]
        .into_iter()
        .filter(move |e| self.contains(*e))
    }
}
pub(crate) const PLACE_KEYS: &[&str] = &["path", "folder", "dir", "file", "url", "uri", "source", "output", "connection", "database"];
/// State-dependent additions to a reviewed declaration. Effects add; they never remove authority.
pub(super) fn declared(spec: &CommandSpec, params: &Value) -> Effects {
    let mut effects = spec.effects;
    if spec.mutates {
        effects = effects.with(Effect::Edits);
    }
    if let Some(extra) = spec.param_effects {
        effects = effects.union(extra(params));
    }
    let params = crate::cmd::items::layer_name_left_out(spec.id, params);
    // Commands declaring `null_path_in_memory` read an explicit null path as no output file.
    let params = if spec.null_path_in_memory && params.get("path") == Some(&Value::Null) {
        let mut given = params.into_owned();
        if let Some(o) = given.as_object_mut() {
            o.remove("path");
        }
        std::borrow::Cow::Owned(given)
    } else {
        params
    };
    if !effects.contains(Effect::Network) && crate::cmd::items::names_place(&params, PLACE_KEYS, 0) {
        effects = effects.with(Effect::Files);
    }
    effects
}
/// Adds only source reach of the actual current execution targets, without opening them.
pub(super) fn command(s: &crate::cmd::InputContext<'_>, spec: &CommandSpec, params: &Value, layer: Option<&rustgis_map::Layer>) -> Effects {
    let mut effects = declared(spec, params);
    // A result too large to hold, made a block at a time, is written to the results folder (#2865).
    #[cfg(not(target_arch = "wasm32"))]
    if crate::cmd::in_blocks::writes_file(s, spec.id, params) {
        effects = effects.with(Effect::Files);
    }
    effects = effects.union(match spec.id {
        "map.zoomToTiles" => crate::cmd::tiles::metadata_reach(s, params),
        "map.search" => crate::cmd::search::metadata_reach(s, params),
        "map.tiles" | "info.project" => crate::cmd::tiles::listing_reach(s.map()),
        "map.setTiles" => crate::cmd::tiles::set_reach(s, params),
        "s3.list" => crate::cmd::s3::list_reach(s, params),
        "time.export" => crate::cmd::time::export_reach(s, params),
        // A tile layer's export fetches its tiles (an archive, from its file).
        "share.exportRaster" => crate::cmd::tile_export::target(s, params)
            .ok()
            .flatten()
            .and_then(|i| s.map().tiles.get(i))
            .map_or(Effects::NONE, crate::cmd::tiles::tile_source_reach),
        _ => Effects::NONE,
    });
    if matches!(
        spec.id,
        "layout.export"
            | "report.export"
            | "presentation.export"
            | "share.exportMap"
            | "animation.export"
            | "map.exportOrbit"
            | "map.exportBlock"
            | "project.thumbnail"
            | "map.thumbnail"
    ) && let Some(select) = spec.inputs
        && let Ok(inputs) = select(s, params)
    {
        // Reuse the export owner's actual frame/page selection, never every project map.
        effects = effects.union(inputs.reach);
    }
    // Identify reads an in-place raster's pixel at full resolution. In `selectable` mode it does
    // so only when the click finds no feature, which the policy can't know before the hit test,
    // so the raster's reach is declared whenever one is among the inputs: a click on a feature
    // may ask approval for a read it doesn't make, never the other way round.
    if spec.id == "identify"
        && params.get("defer").and_then(crate::cmd::bool_value) != Some(true)
        && !(params.get("mode").and_then(Value::as_str).and_then(rustgis_map::PopupMode::from_code).unwrap_or(s.map().popup_mode)
            == rustgis_map::PopupMode::SelectedInContents
            && s.active_layer.and_then(|id| s.map().layer(id)).is_some_and(|layer| !layer.is_raster()))
        && let Some(select) = spec.inputs
        && let Ok(inputs) = select(s, params)
    {
        for (map, id) in inputs.layers {
            if let Some(layer) = s.project.maps.iter().find(|m| m.instance_id() == map).and_then(|m| m.layer(id))
                && layer.raster.as_ref().is_some_and(|r| r.reads_in_place())
                && let Some(path) = layer.raster.as_ref().and_then(|r| r.path.as_deref())
            {
                effects =
                    effects.with(if crate::render::rustgis_tiles::cog::is_local_file(path) { Effect::Files } else { Effect::Network });
            }
        }
    }
    // A named copy of a fitted scan is made from the scan's file (a `keepSource` declares its read by its parameters).
    if spec.id == "raster.georeference"
        && crate::cmd::imagery::is_named_copy(params)
        && let Ok(name) = crate::cmd::imagery::raster_name(s.map(), params)
        && s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.georef.is_some())
    {
        effects = effects.with(Effect::Files);
    }
    // A fit of a turned scan starts from its file, named copy or not (#5932; `warp_plan` reads it for any fit of one).
    if spec.id == "raster.georeference"
        && params.get("transform").is_some_and(|v| !v.is_null())
        && let Ok(name) = crate::cmd::imagery::raster_name(s.map(), params)
        && s.map()
            .layer_by_name(name)
            .and_then(|l| l.raster.as_ref())
            .is_some_and(|r| r.turn.is_some() && r.embedded.is_none() && r.path.as_deref().is_some_and(rustgis_map::paths::is_local))
    {
        effects = effects.with(Effect::Files);
    }
    // A turn is made again from the scan's own file (#5932), and so is going back from one.
    if spec.id == "raster.moveScan"
        && let Ok(name) = crate::cmd::imagery::raster_name(s.map(), params)
        && let Some(raster) = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref())
        && raster.embedded.is_none()
        && raster.path.as_deref().is_some_and(rustgis_map::paths::is_local)
        && crate::cmd::imagery::asked_moves_pixels(raster, params)
    {
        effects = effects.with(Effect::Files);
    }
    if spec.id == "raster.spectral"
        && let Ok(name) = crate::cmd::imagery::raster_name(s.map(), params)
        && let Some(raster) = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref())
        && raster.reads_in_place()
        && let Some(path) = raster.path.as_deref()
    {
        effects = effects.with(if crate::render::rustgis_tiles::cog::is_local_file(path) { Effect::Files } else { Effect::Network });
    }
    if crate::cmd::surface::COMMANDS.contains(&spec.id)
        && !(spec.id == "edit.addFeature" && params.get("table").is_some_and(|t| !t.is_null()))
        && let rustgis_map::design::Elevation::Surface(name) = &s.map().editing.settings.elevation
        && let Some(raster) = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref())
        && raster.reads_in_place()
        && let Some(path) = raster.path.as_deref()
    {
        effects = effects.with(if crate::render::rustgis_tiles::cog::is_local_file(path) { Effect::Files } else { Effect::Network });
    }
    if spec.id == "layer.loadAll"
        && let Some(source) = layer.and_then(|layer| layer.source.as_ref())
    {
        effects = effects.union(source_reach(source));
    }
    // A zoom to a layer read in place asks its database for the extent of the features its query
    // shows (#4301).
    if crate::cmd::shown::COMMANDS.contains(&spec.id) {
        for source in crate::cmd::shown::sources(s, spec.id, params) {
            effects = effects.union(source_reach(source));
        }
    }
    for source in crate::cmd::whole::layers_read_whole(s, spec.id, params).into_iter().filter_map(|l| l.source.as_ref()) {
        effects = effects.union(source_reach(source));
    }
    if crate::cmd::time::follows_sources(spec.id) {
        for (_, _, source) in crate::cmd::time::following_sources(s) {
            effects = effects.with(Effect::Files);
            if source.starts_with("https://") || source.starts_with("http://") {
                effects = effects.with(Effect::Network);
            }
        }
    }
    effects
}
/// Pure reach of a source the executor will read, without opening it.
pub(super) fn source_reach(source: &rustgis_map::source::SourceLayer) -> Effects {
    let mut effects = Effects::NONE;
    let remote = source.path.as_deref().is_some_and(rustgis_data::source::is_remote_name);
    if (source.path.is_some() && !remote) || source.gdal.is_some() || source.duckdb.is_some() {
        effects = effects.with(Effect::Files);
    }
    if remote
        || source.postgis.is_some()
        || source.mysql.is_some()
        || source.sqlserver.is_some()
        || source.gdal.is_some()
        || source.duckdb.is_some()
    {
        effects = effects.with(Effect::Network);
    }
    effects
}
/// Legacy imported-item deny heuristic, retained in addition to declared effects.
pub(super) fn imported(command: &str, params: &Value) -> bool {
    const KEYS: &[&str] =
        &["path", "folder", "dir", "file", "url", "uri", "source", "output", "connection", "database", "data", "text", "poster", "locator"];
    let id = command.to_ascii_lowercase();
    let verb = id.split('.').nth(1).unwrap_or("");
    ["script.", "notebook.", "model.", "project.", "task.", "share.", "offline.", "cache.", "locator."].iter().any(|p| id.starts_with(p))
        || ["import", "export", "open", "save", "add", "package", "upload", "download"].iter().any(|w| verb.starts_with(w))
        || id == "raster.mosaic"
        || crate::cmd::items::names_place(&crate::cmd::items::layer_name_left_out(command, params), KEYS, 0)
}

#[cfg(test)]
mod identify_tests {
    use serde_json::json;
    fn point_session() -> crate::Session {
        let raster = rustgis_data::raster::Raster::new(
            "pixel",
            1,
            1,
            vec![vec![7.]],
            rustgis_data::raster::GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut layer = rustgis_map::raster::RasterLayer::from_path(raster, "/point.tif");
        layer.in_place = true;
        let mut s = crate::Session::new(crate::Project::default());
        s.map_mut().add_raster("pixel", layer);
        s
    }

    #[test]
    fn identify_deferred_effects_use_the_handlers_boolean_parser() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let s = point_session();
        let spec = s.registry.get("identify").unwrap();
        for defer in [json!(true), json!("true"), json!("yes"), json!("on"), json!("1"), json!(1)] {
            let params = json!({"lon":10.025,"lat":45.995,"defer":defer});
            let reach = super::command(&s.input_context(), spec, &params, None);
            assert!(!reach.contains(Effect::Files), "{defer}: {reach:?}");
        }
    }

    #[test]
    fn identify_in_place_effects_follow_local_and_remote_cog_sources() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let mut s = point_session();
        let id = s.map().layer_by_name("pixel").unwrap().id;
        let params = json!({"lon":10.5,"lat":45.5});
        for path in ["/point.tif", "http://identify.example/image.tif", "https://identify.example/image.tif"] {
            s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some(path.into());
            let reach = super::command(&s.input_context(), s.registry.get("identify").unwrap(), &params, None);
            let remote = path.starts_with("http");
            assert_eq!(reach.contains(Effect::Network), remote, "{path}: {reach:?}");
            assert_eq!(reach.contains(Effect::Files), !remote, "{path}: {reach:?}");
        }
    }

    #[test]
    fn spectral_effects_follow_the_source_for_points_and_zones() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let mut s = point_session();
        let id = s.map().layer_by_name("pixel").unwrap().id;
        let params = json!({"layer":"pixel","points":[[10.5,45.5]]});
        let reach = |s: &crate::Session, p: &serde_json::Value| {
            super::command(&s.input_context(), s.registry.get("raster.spectral").unwrap(), p, None)
        };
        assert!(reach(&s, &params).contains(Effect::Files));
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some("https://spectral.example/image.tif".into());
        assert!(reach(&s, &params).contains(Effect::Network));
        assert!(!reach(&s, &params).contains(Effect::Files));
        s.run("layer.template", &json!({"template":"polygons","name":"zone"})).unwrap();
        let mut zone = params;
        zone["zone"] = json!("zone");
        assert!(reach(&s, &zone).contains(Effect::Network));
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().in_place = false;
        assert!(!reach(&s, &json!({"layer":"pixel","lon":10.5,"lat":45.5})).contains(Effect::Network));
    }

    #[test]
    fn identify_selected_vector_needs_no_raster_file_effect() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let mut s = point_session();
        let id = s
            .map_mut()
            .add_layer(rustgis_map::Layer::new(0, rustgis_data::Dataset::new("vector", rustgis_data::GeometryType::Point, vec![])));
        s.active_layer = Some(id);
        s.map_mut().popup_mode = rustgis_map::PopupMode::SelectedInContents;
        for mode in [None, Some("selectedInContents")] {
            let mut params = json!({"lon":10.025,"lat":45.995});
            if let Some(mode) = mode {
                params["mode"] = json!(mode);
            }
            let spec = s.registry.get("identify").unwrap();
            let reach = super::command(&s.input_context(), spec, &params, None);
            assert!(!reach.contains(Effect::Files), "{mode:?}: {reach:?}");
        }
        s.active_layer = None;
        let reach = super::command(&s.input_context(), s.registry.get("identify").unwrap(), &json!({"lon":10.025,"lat":45.995}), None);
        assert!(reach.contains(Effect::Files));
    }
    #[test]
    fn a_named_copy_of_a_fitted_scan_reads_its_file() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let mut s = point_session();
        let id = s.map().layer_by_name("pixel").unwrap().id;
        let copy = json!({"layer": "pixel", "transform": "affine", "points": [], "name": "copy"});
        let reach = |s: &crate::Session, p: &serde_json::Value| {
            super::command(&s.input_context(), s.registry.get("raster.georeference").unwrap(), p, None)
        };
        assert!(!reach(&s, &copy).contains(Effect::Files), "a scan never fitted is copied from its pixels");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef = Some(json!({}));
        assert!(reach(&s, &copy).contains(Effect::Files), "a fitted one is copied from its file");
        let mut saved = copy.clone();
        saved["path"] = json!("out.tif");
        assert!(reach(&s, &saved).contains(Effect::Files), "a named copy that writes its file reads and writes files");
        let mut p = copy.clone();
        p["transform"] = serde_json::Value::Null;
        assert!(!reach(&s, &p).contains(Effect::Files), "a null transform is not given: the call is refused");
        for blank in [json!(""), json!("  "), json!(5)] {
            let mut p = copy.clone();
            p["name"] = blank;
            assert!(!reach(&s, &p).contains(Effect::Files));
        }
    }
    #[test]
    fn a_turned_scan_is_made_from_its_file() {
        use crate::cmd::InputSource;
        use crate::policy::Effect;
        let mut s = point_session();
        let id = s.map().layer_by_name("pixel").unwrap().id;
        let reach = |s: &crate::Session, p: &serde_json::Value| {
            super::command(&s.input_context(), s.registry.get("raster.moveScan").unwrap(), p, None)
        };
        let moved = json!({"layer": "pixel", "extent": [0.0, 0.0, 1.0, 1.0]});
        let turned = json!({"layer": "pixel", "extent": [0.0, 0.0, 1.0, 1.0], "turn": 30});
        assert!(!reach(&s, &moved).contains(Effect::Files), "a move copies no pixel and reads no file");
        assert!(!reach(&s, &json!({"layer": "pixel", "extent": [0.0, 0.0, 1.0, 1.0], "turn": 360})).contains(Effect::Files));
        assert!(reach(&s, &turned).contains(Effect::Files), "a turn is made again from the file");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().turn = Some(30.0);
        assert!(reach(&s, &moved).contains(Effect::Files), "going back from a turn reads the file too");
        // A fit of a turned scan (a named copy or in place) starts from its file too; a null transform is no fit.
        let fit = json!({"layer": "pixel", "transform": "affine", "points": []});
        let fit_reach = |s: &crate::Session, p: &serde_json::Value| {
            super::command(&s.input_context(), s.registry.get("raster.georeference").unwrap(), p, None)
        };
        assert!(fit_reach(&s, &fit).contains(Effect::Files), "an in-place fit of a turned scan reads its file");
        assert!(fit_reach(&s, &json!({"layer": "pixel", "transform": "affine", "points": [], "name": "copy"})).contains(Effect::Files));
        assert!(!fit_reach(&s, &json!({"layer": "pixel", "transform": null, "points": []})).contains(Effect::Files));
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().turn = None;
        assert!(!fit_reach(&s, &fit).contains(Effect::Files), "a scan never turned is fitted from its pixels");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().turn = Some(30.0);
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().embedded = Some(Default::default());
        assert!(!fit_reach(&s, &fit).contains(Effect::Files), "held bytes are no file");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().embedded = None;
        // A web address is no file here, and the fit of it is refused: nothing to approve as a file read.
        let path = s.map().layer(id).unwrap().raster.as_ref().unwrap().path.clone();
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = Some("https://example.com/pixel.tif".into());
        assert!(!fit_reach(&s, &fit).contains(Effect::Files), "a web address is not a file read");
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().path = path;
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().turn = Some(30.0);
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().embedded = Some(Default::default());
        assert!(!reach(&s, &turned).contains(Effect::Files), "held bytes are no file");
    }
}
