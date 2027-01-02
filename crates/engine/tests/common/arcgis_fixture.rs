//! Hand-written examples from the CIM v2/v3 document and symbol specifications.
use serde_json::{Value, json};

pub struct Folder(pub std::path::PathBuf);
impl Folder {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-cim-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("towns.geojson"),r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Lima","n":7},"geometry":{"type":"Point","coordinates":[-77,-12]}}]}"#).unwrap();
        Self(dir)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn layer() -> Value {
    json!({"type":"CIMFeatureLayer","uRI":"CIMPATH=map/towns.json","name":"Towns","featureTable":{
        "type":"CIMFeatureTable","dataConnection":{"type":"CIMStandardDataConnection","workspaceFactory":"FileSystem","workspaceConnectionString":"DATABASE=.","dataset":"towns.geojson"}
    }})
}

pub fn symbol() -> Value {
    json!({"type":"CIMSymbolReference","symbol":{"type":"CIMPointSymbol","symbolLayers":[
        {"type":"CIMVectorMarker","enable":true,"size":9,"markerGraphics":[{"type":"CIMMarkerGraphic","symbol":{"type":"CIMPolygonSymbol","symbolLayers":[
            {"type":"CIMSolidFill","color":{"type":"CIMRGBColor","values":[20,60,120,100]}},
            {"type":"CIMSolidStroke","width":1.5,"color":{"type":"CIMRGBColor","values":[10,20,30,100]}}
        ]}}]}
    ]}})
}
