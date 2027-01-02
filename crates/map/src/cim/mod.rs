//! ArcGIS Pro layer and map documents. Independent implementation of the
//! Cartographic Information Model v2/v3 (https://github.com/Esri/cim-spec).
//! JSON and XML share the same borrowed view, type dispatch and coverage walk.
mod document;
mod quiet;
mod renderer;

use crate::qgis::{self, NoteKind, Project, ProjectGroup, ProjectLayer, Report, Source, Style};
use document::Item;
use rustgis_data::{GeometryType, loss::LossCode};
use std::collections::{HashMap, HashSet};

pub const MAX_BYTES: usize = 8 << 20;
pub const TOO_LARGE: &str = "ArcGIS Pro document exceeds the import limits. Simplify the document or export a smaller one.";

pub fn is_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("lyrx") || e.eq_ignore_ascii_case("mapx"))
}

fn check() -> Result<(), String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())
}

// Hand-selected type names from the CIM v2/v3 layer, rendering and popup
// specifications. These are the categories this reader distinguishes when
// an object is skipped, not a generated inventory of vendor types.
fn code(name: &str) -> LossCode {
    match name {
        "CIMPopupInfo" | "CIMPopupMediaInfo" => LossCode::DroppedArcgisPopup,
        "CIMExpressionInfo" | "CIMLabelClassExpressionEngine" => LossCode::DroppedArcgisExpression,
        "CIMFeatureLayer"
        | "CIMGroupLayer"
        | "CIMRasterLayer"
        | "CIMStandaloneTable"
        | "CIMStandardDataConnection"
        | "CIMFeatureDatasetDataConnection" => LossCode::DroppedArcgisLayer,
        "CIMSymbolReference"
        | "CIMSolidFill"
        | "CIMSolidStroke"
        | "CIMVectorMarker"
        | "CIMPictureMarker"
        | "CIMCharacterMarker"
        | "CIMSimpleRenderer"
        | "CIMUniqueValueRenderer"
        | "CIMClassBreaksRenderer" => LossCode::DroppedArcgisSymbol,
        _ => LossCode::DroppedArcgisSetting,
    }
}

struct Coverage<'a> {
    reference_scale: bool,
    name: String,
    report: &'a mut Report,
}

impl Coverage<'_> {
    fn lost(&mut self, code: LossCode, what: &str) {
        let kind = if code == LossCode::ApproximatedArcgisSymbol { NoteKind::Approximated } else { NoteKind::Skipped };
        self.report.lost(&self.name, kind, code, what.chars().take(120).collect::<String>());
    }

    /// Count each object of an omitted array. A skipped object owns its
    /// children, except expressions and pop-ups which get their own counts.
    fn omitted(&mut self, key: &str, item: Item<'_>) {
        let mut pending = vec![(key, item, false)];
        while let Some((key, v, inside)) = pending.pop() {
            // The enclosing reader propagates cancellation at its next boundary.
            if rustgis_data::progress::check().is_err() {
                return;
            }
            if !v.present() {
                continue;
            }
            let name = v.kind();
            let what = if name.starts_with("CIM") { name } else { key };
            let expression = key.eq_ignore_ascii_case("expression") || key.eq_ignore_ascii_case("valueExpression");
            let loss = if key == "layer" && !inside {
                LossCode::DroppedArcgisLayer
            } else if expression {
                LossCode::DroppedArcgisExpression
            } else {
                code(what)
            };
            let array = v.array();
            if !array && (!inside || matches!(loss, LossCode::DroppedArcgisExpression | LossCode::DroppedArcgisPopup)) {
                self.lost(loss, what);
            }
            if loss == LossCode::DroppedArcgisExpression {
                continue;
            }
            for (k, child) in v.children() {
                pending.push((if array { key } else { k }, child, inside || !array));
            }
        }
    }
    fn rest(&mut self, item: Item<'_>, used: &[&str]) {
        for (k, v) in item.children() {
            if !self.reference_scale && k.eq_ignore_ascii_case("scaleSymbols") && item.kind().ends_with("Layer") {
                continue;
            }
            if k == "type" || used.iter().any(|s| s.eq_ignore_ascii_case(k)) || quiet::quiet(item, k, v) {
                continue;
            }
            // CIM v2/v3 layer and symbol properties. Ignore only explicit
            // settings equivalent to the imported layer's own defaults.
            match item.kind() {
                "CIMFeatureLayer" | "CIMGroupLayer" if k.eq_ignore_ascii_case("refreshRate") && matches!(v.num(), Some(-1. | 0.)) => {
                    continue;
                }
                "CIMSymbolReference" if k.eq_ignore_ascii_case("minScale") || k.eq_ignore_ascii_case("maxScale") => {
                    if v.num() != Some(0.) && v.present() {
                        self.lost(LossCode::DroppedArcgisSymbol, k);
                    }
                }
                _ => self.omitted(k, v),
            }
        }
    }
}

fn address(s: &str) -> String {
    let s = s.trim().replace('\\', "/").to_ascii_lowercase();
    s.strip_prefix("cimpath=").unwrap_or(&s).trim_start_matches('/').into()
}

// Web Mercator aliases follow RustGIS's existing ArcGIS service reader
// (rustgis_data::ogc). High vendor WKIDs are not EPSG identifiers.
fn epsg(crs: Item<'_>) -> Option<u32> {
    ["latestWkid", "wkid"].into_iter().find_map(|key| {
        let n = crs.get(key).num()?;
        if n.fract() != 0. {
            return None;
        }
        match n as u32 {
            102100 | 102113 | 900913 => Some(3857),
            code @ 1..=99999 => Some(code),
            _ => None,
        }
    })
}

pub fn read(bytes: &[u8], dir: &str, report: &mut Report) -> Result<Project, String> {
    document::parse(bytes, |root| {
        let mut c = Coverage { name: "ArcGIS Pro".into(), report, reference_scale: false };
        let map = match root.kind() {
            "CIMLayerDocument" => root,
            "CIMMapDocument" => root.get("mapDefinition"),
            _ => return Err("Expected a CIMLayerDocument or CIMMapDocument".into()),
        };
        let version = root.get("version").text();
        if !version.is_empty() && !matches!(version.split('.').next(), Some("2" | "3")) {
            return Err("Unsupported ArcGIS Pro document version".into());
        }
        if !map.present() {
            return Err("Missing map definition".into());
        }
        let mut project = Project::default();
        let title = map.get("name").text();
        if title.len() > 256 {
            return Err(TOO_LARGE.into());
        }
        project.title = if title.is_empty() { "ArcGIS Pro".into() } else { title.into() };
        c.name.clone_from(&project.title);
        if root.kind() == "CIMMapDocument" {
            c.rest(root, &["version", "mapDefinition", "layerDefinitions"]);
            c.reference_scale = map.get("referenceScale").num().is_some_and(|x| x > 0.);
            let crs = map.get("spatialReference");
            if let Some(wkid) = epsg(crs) {
                project.crs = Some(format!("EPSG:{wkid}"));
                // Horizontal grid metadata and the alternate spelling of the
                // resolved CRS. Datum transforms and vertical systems still count.
                c.rest(
                    crs,
                    &[
                        "latestWkid",
                        "wkid",
                        "wkt",
                        "wkt2",
                        "xOrigin",
                        "yOrigin",
                        "zOrigin",
                        "mOrigin",
                        "xyScale",
                        "zScale",
                        "mScale",
                        "xyTolerance",
                        "zTolerance",
                        "mTolerance",
                        "highPrecision",
                    ],
                );
            } else if crs.present() {
                project.crs_error = Some("the spatial reference does not name a supported coordinate system".into());
            }
            c.rest(map, &["name", "layers", "spatialReference"]);
        } else {
            c.rest(root, &["name", "layers", "version", "layerDefinitions"])
        }
        let layers = root.list("layerDefinitions");
        if layers.len() > 512 {
            return Err(TOO_LARGE.into());
        }
        let mut defs = HashMap::new();
        let mut order = Vec::new();
        let mut members = HashSet::new();
        rustgis_data::progress::begin(layers.len());
        for (i, v) in layers.into_iter().enumerate() {
            check()?;
            let uri = v.get("uRI").text();
            if uri.len() > 4096 || v.get("name").text().len() > 256 {
                return Err(TOO_LARGE.into());
            }
            let id = if uri.is_empty() { format!("#{i}") } else { address(uri) };
            if defs.insert(id.clone(), v).is_some() {
                return Err("Duplicate ArcGIS Pro layer address".into());
            }
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            order.push(id);
            if v.kind() == "CIMGroupLayer" {
                members.extend(v.list("layers").iter().map(|v| address(v.text())));
            }
        }
        let mut top: Vec<_> = map.list("layers").iter().map(|v| address(v.text())).collect();
        if top.is_empty() && root.kind() == "CIMLayerDocument" {
            top = order.iter().filter(|id| !members.contains(*id)).cloned().collect();
        }
        // Remove on first visit, so cycles and repeated references cannot expand.
        let mut todo: Vec<_> = top.into_iter().rev().map(|id| (id, None, true, 0usize)).collect();
        while let Some((id, parent, shown, depth)) = todo.pop() {
            check()?;
            let Some(v) = defs.remove(&id) else {
                c.name.clone_from(&project.title);
                c.lost(LossCode::DroppedArcgisLayer, &id);
                continue;
            };
            let name = v.get("name").text();
            c.name = if name.is_empty() { id.chars().take(100).collect() } else { name.into() };
            let checked = v.get("visibility").enabled();
            let visible = shown && checked;
            let transparency = v.get("transparency");
            let transparency = match transparency.num() {
                Some(n) => {
                    if !(0. ..=100.).contains(&n) {
                        c.report.lost(
                            &c.name,
                            NoteKind::Approximated,
                            LossCode::ApproximatedArcgisSetting,
                            "transparency limited to 0–100%",
                        );
                    }
                    Some(n.clamp(0., 100.) as f32)
                }
                None if transparency.present() => {
                    c.lost(LossCode::DroppedArcgisSetting, "unreadable transparency");
                    None
                }
                None => None,
            };
            match v.kind() {
                "CIMGroupLayer" => {
                    if depth >= crate::MAX_GROUP_DEPTH || project.groups.len() >= crate::MAX_GROUPS {
                        return Err(TOO_LARGE.into());
                    }
                    c.rest(v, &["uRI", "name", "visibility", "layers", "expanded", "transparency"]);
                    let group = project.groups.len();
                    project.groups.push(ProjectGroup {
                        name: c.name.clone(),
                        checked,
                        expanded: v.get("expanded").is_true(),
                        parent,
                        transparency,
                        min_scale: None,
                        max_scale: None,
                    });
                    for child in v.list("layers").into_iter().rev() {
                        todo.push((address(child.text()), Some(group), visible, depth + 1));
                    }
                }
                "CIMFeatureLayer" => {
                    c.rest(
                        v,
                        &["uRI", "name", "visibility", "renderer", "featureTable", "transparency", "labelClasses", "labelVisibility"],
                    );
                    for _ in v.list("labelClasses") {
                        check()?;
                        c.lost(LossCode::DroppedArcgisSetting, "label class");
                    }
                    let table = v.get("featureTable");
                    c.rest(table, &["dataConnection", "fieldDescriptions"]);
                    let render = v.get("renderer");
                    let renderer = renderer::read(render, &mut c)?;
                    let categories_by = renderer.as_ref().and_then(|r| {
                        r.expression().map(|e| qgis::CategoriesBy { qgis: e.to_owned(), first: Some((r.base_symbol(), vec![], vec![])) })
                    });
                    let geometry_hint = renderer_geometry(render);
                    let style = Style {
                        field_display: field_display(table, &mut c)?,
                        renderer,
                        categories_by,
                        transparency,
                        geometry_hint,
                        ..Default::default()
                    };
                    let source = connection(table.get("dataConnection"), dir, &mut c).unwrap_or_else(|| {
                        c.lost(LossCode::DroppedArcgisLayer, "dataConnection");
                        empty(geometry_hint.unwrap_or(GeometryType::Point))
                    });
                    project.layers.push(ProjectLayer {
                        id,
                        name: c.name.clone(),
                        provider: "ogr".into(),
                        source,
                        crs: None,
                        crs_authid: None,
                        crs_error: None,
                        crs_notes: vec![],
                        kind: "vector".into(),
                        vector: true,
                        visible,
                        group: parent,
                        checked,
                        definition_query: None,
                        style,
                        annotations: vec![],
                    });
                }
                _ => c.omitted("layer", v),
            }
        }
        for id in order {
            check()?;
            if let Some(v) = defs.get(&id) {
                c.name = v.get("name").text().into();
                c.omitted("layer", *v);
            }
        }
        check()?;
        if project.layers.is_empty() {
            return Err("No feature layers in this ArcGIS Pro document".into());
        }
        Ok(project)
    })
}

// CIMVectorLayers, CIMFieldDescription. Like edit.fieldAlias, retain
// the physical name and limit display names to 255 characters.
fn field_display(table: Item<'_>, c: &mut Coverage<'_>) -> Result<std::collections::BTreeMap<String, qgis::FieldDisplay>, String> {
    let mut fields = std::collections::BTreeMap::<String, qgis::FieldDisplay>::new();
    for d in table.list("fieldDescriptions") {
        check()?;
        let field = d.get("fieldName").text();
        let alias = d.get("alias").text().trim();
        let renamed = !alias.is_empty() && alias != field;
        let hidden = !d.get("visible").enabled();
        if hidden || renamed {
            if field.is_empty() || field.len() > 4096 {
                if renamed {
                    c.lost(LossCode::DroppedArcgisSetting, "field alias");
                }
                if hidden {
                    c.lost(LossCode::DroppedArcgisSetting, "hidden field");
                }
            } else {
                let display = fields.entry(field.to_ascii_lowercase()).or_default();
                display.hidden |= hidden;
                if renamed {
                    if alias.chars().nth(255).is_some() || display.alias.is_some() {
                        c.lost(LossCode::DroppedArcgisSetting, "field alias");
                    } else {
                        display.alias = Some(alias.into());
                    }
                }
            }
        }
        let format = d.get("numberFormat");
        if format.present() && !quiet::plain_number(format) {
            c.lost(LossCode::DroppedArcgisSetting, "field number format");
        }
        c.rest(d, &["fieldName", "alias", "visible", "numberFormat"]);
    }
    Ok(fields)
}

/// Missing data still leaves an editable layer, including on the web.
fn renderer_geometry(render: Item<'_>) -> Option<GeometryType> {
    let geometry = |owner: Item<'_>, key| match owner.get(key).get("symbol").kind() {
        "CIMPolygonSymbol" => Some(GeometryType::Polygon),
        "CIMLineSymbol" => Some(GeometryType::Polyline),
        "CIMPointSymbol" => Some(GeometryType::Point),
        _ => None,
    };
    match render.kind() {
        "CIMUniqueValueRenderer" => render
            .list("groups")
            .into_iter()
            .flat_map(|group| group.list("classes"))
            .find_map(|class| geometry(class, "symbol"))
            .or_else(|| geometry(render, "defaultSymbol")),
        "CIMClassBreaksRenderer" => render.list("breaks").into_iter().find_map(|class| geometry(class, "symbol")),
        _ => geometry(render, "symbol"),
    }
}

fn empty(geometry: GeometryType) -> Source {
    Source::Memory {
        geometry,
        crs: None,
        fields: vec![],
        as_text: Default::default(),
        cut: 0,
        unnamed: 0,
        taken: 0,
        zm: false,
        curved: None,
        unknown_geometry: None,
    }
}

/// Only local file workspaces. Never send a connection string to a provider
/// or include one in a notice (it can contain credentials).
fn connection(v: Item<'_>, dir: &str, c: &mut Coverage<'_>) -> Option<Source> {
    if cfg!(target_arch = "wasm32")
        || !matches!(v.kind(), "CIMStandardDataConnection" | "CIMFeatureDatasetDataConnection" | "DataConnection" | "")
    {
        return None;
    }
    // FileGDB resolves feature classes by their database-wide name. The
    // containing feature dataset is neither a path nor part of that name.
    if v.kind() == "CIMFeatureDatasetDataConnection" {
        c.rest(v, &["workspaceConnectionString", "workspaceFactory", "dataset", "datasetType", "featureDataset"]);
    } else {
        c.rest(v, &["workspaceConnectionString", "workspaceFactory", "dataset", "datasetType"]);
    }
    let mut database = "";
    for pair in v.get("workspaceConnectionString").text().split(';').filter(|s| !s.trim().is_empty()) {
        let (k, val) = pair.split_once('=')?;
        if !k.trim().eq_ignore_ascii_case("DATABASE") || !database.is_empty() {
            return None;
        }
        database = val.trim().trim_matches('"');
    }
    let dataset = v.get("dataset").text();
    if database.len() + dataset.len() > 4096 || dataset.contains(['/', '\\', ':']) || database.contains("://") {
        return None;
    }
    let mut path = database.replace('\\', "/");
    if path.starts_with("//") || path.contains('|') || dataset.contains('|') || qgis::is_drive_relative(&path) {
        return None;
    }
    if path.is_empty() || qgis::is_relative(&path) {
        if dir.is_empty() {
            return None;
        }
        path = std::path::Path::new(dir).join(path).to_string_lossy().into_owned();
    }
    let table = match v.get("workspaceFactory").text() {
        "FileGDB" | "SQLite" | "GeoPackage" => Some(dataset.to_owned()),
        factory @ ("Shapefile" | "FileSystem" | "DelimitedTextFile" | "") => {
            let lower_path = path.to_ascii_lowercase();
            let join_dataset = if factory == "Shapefile" {
                !lower_path.ends_with(".shp")
            } else {
                !lower_path.ends_with(&format!("/{}", dataset.to_ascii_lowercase()))
            };
            if !dataset.is_empty() && join_dataset {
                path = std::path::Path::new(&path).join(dataset).to_string_lossy().into_owned();
            }
            if factory == "Shapefile" && !path.to_ascii_lowercase().ends_with(".shp") {
                path.push_str(".shp")
            }
            None
        }
        _ => return None,
    };
    if !matches!(
        path.rsplit('.').next()?.to_ascii_lowercase().as_str(),
        "shp" | "geojson" | "json" | "gpkg" | "gdb" | "csv" | "fgb" | "sqlite" | "parquet"
    ) {
        return None;
    }
    Some(Source::File { path, layer: table, subset: None, ignored: vec![] })
}
