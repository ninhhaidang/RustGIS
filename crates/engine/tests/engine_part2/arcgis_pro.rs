use super::new_session;
use base64::Engine;
use rustgis_engine::Project;
use rustgis_map::{Renderer, Rgba, cim, qgis::Report};
use serde_json::{Value, json};

#[path = "../common/arcgis_fixture.rs"]
mod arcgis_fixture;
use arcgis_fixture::{Folder, layer, symbol};

const ID: &str = "project.importArcgisPro";

fn params(folder: &Folder, layer: Value) -> Value {
    json!({"dir":folder.0,"text":json!({"type":"CIMLayerDocument","version":"3.2.0","layers":["CIMPATH=map/towns.json"],"layerDefinitions":[layer]}).to_string()})
}

#[test]
fn arcgis_no_renderer_opens_data_and_undo_removes_the_map() {
    let f = Folder::new("default");
    let mut s = new_session(Project::default());
    let maps = s.project.maps.len();
    let out = s.run(ID, &params(&f, layer())).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert_eq!(s.map().layer_by_name("Towns").unwrap().dataset.features.len(), 1);
    assert_eq!(s.project.maps.len(), maps + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.maps.len(), maps);
}

#[test]
fn arcgis_keeps_a_non_spatial_source_as_a_table() {
    let f = Folder::new("standalone-table");
    std::fs::write(f.0.join("towns.csv"), "name,population\nLima,7\n").unwrap();
    let mut towns = layer();
    towns["featureTable"]["dataConnection"]["dataset"] = json!("towns.csv");
    towns["featureTable"]["fieldDescriptions"] = json!([{"fieldName":"population","alias":"Residents","visible":false}]);
    let mut s = new_session(Project::default());
    let maps = s.project.maps.len();
    let out = s.run(ID, &params(&f, towns)).unwrap();
    assert_eq!(out["layers"], json!([]), "the table must not get a placeholder layer");
    assert!(s.map().layers.is_empty());
    assert_eq!(s.project.tables.len(), 1);
    let data = &s.project.tables[0].dataset;
    assert_eq!(data.features.len(), 1);
    assert_eq!(
        data.fields[data.field_index("population").unwrap()].alias.as_deref(),
        Some("Residents"),
        "the table should preserve the alias"
    );
    assert!(out["notes"].as_array().unwrap().iter().any(|note| {
        note["layer"] == "Towns" && note["loss"] == "dropped.arcgis-setting" && note["text"] == "hidden field" && note["count"] == 1
    }));
    assert!(out["notes"].as_array().unwrap().iter().any(|note| {
        note["layer"] == "Towns" && note["kind"] == "approximated" && note["text"].as_str().unwrap().contains("standalone table")
    }));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.maps.len(), maps);
    assert!(s.project.tables.is_empty());
}

#[test]
fn arcgis_feature_dataset_json() {
    let f = Folder::new("dataset-json");
    let mut towns = layer();
    let connection = &mut towns["featureTable"]["dataConnection"];
    connection["type"] = json!("CIMFeatureDatasetDataConnection");
    connection["featureDataset"] = json!("Places");
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert_eq!(s.map().layer_by_name("Towns").unwrap().dataset.features.len(), 1);

    let connection = &mut towns["featureTable"]["dataConnection"];
    connection["workspaceFactory"] = json!("FileGDB");
    connection["workspaceConnectionString"] = json!("DATABASE=missing.gdb");
    connection["dataset"] = json!("Towns");
    let out = s.run(ID, &params(&f, towns)).unwrap();
    assert_eq!(out["notes"].as_array().unwrap().len(), 1);
    assert!(out["notes"][0]["text"].as_str().unwrap().contains("error.file-not-found"));
}

#[test]
fn arcgis_feature_dataset_xml() {
    let f = Folder::new("dataset-xml");
    let xml = r#"<CIMLayerDocument xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <LayerDefinitions xsi:type="ArrayOfCIMLayer"><CIMLayer xsi:type="CIMFeatureLayer">
        <Name>Towns</Name><FeatureTable><DataConnection xsi:type="CIMFeatureDatasetDataConnection">
        <WorkspaceConnectionString>DATABASE=.</WorkspaceConnectionString><WorkspaceFactory>FileSystem</WorkspaceFactory>
        <FeatureDataset>Places</FeatureDataset><Dataset>towns.geojson</Dataset>
        </DataConnection></FeatureTable></CIMLayer></LayerDefinitions></CIMLayerDocument>"#;
    let mut s = new_session(Project::default());
    let out = s.run(ID, &json!({"text":xml,"dir":f.0})).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert_eq!(s.map().layer_by_name("Towns").unwrap().dataset.features.len(), 1);
}

#[test]
fn arcgis_xml_base64() {
    let f = Folder::new("xml");
    let xml = r#"<CIMLayerDocument xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <Version>2.9</Version><Layers xsi:type="ArrayOfString"><String>a</String></Layers>
        <LayerDefinitions xsi:type="ArrayOfCIMLayer"><CIMLayer xsi:type="CIMFeatureLayer">
        <URI>a</URI><Name>Towns</Name><FeatureTable><DataConnection xsi:type="CIMStandardDataConnection">
        <WorkspaceConnectionString>DATABASE=.</WorkspaceConnectionString><WorkspaceFactory>FileSystem</WorkspaceFactory>
        <Dataset>towns.geojson</Dataset></DataConnection></FeatureTable></CIMLayer></LayerDefinitions></CIMLayerDocument>"#;
    let mut s = new_session(Project::default());
    let out = s.run(ID, &json!({"data":base64::engine::general_purpose::STANDARD.encode(xml),"dir":f.0})).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert_eq!(s.map().layer_by_name("Towns").unwrap().dataset.features.len(), 1);
}

#[test]
fn arcgis_coverage_keeps_exact_count() {
    let f = Folder::new("extras");
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":symbol()});
    towns["extras"] = Value::Array(vec![json!({"type":"CIMUnknown"}); 10003]);
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns)).unwrap();
    assert_eq!(out["notes"].as_array().unwrap().len(), 1);
    assert_eq!(out["notes"][0]["count"], 10003);
    assert_eq!(out["notes"][0]["loss"], "dropped.arcgis-setting");
    assert_eq!(out["notes"][0]["layer"], "Towns");
}

#[test]
fn arcgis_popup_has_its_own_loss_code() {
    let f = Folder::new("count");
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":symbol()});
    towns["popupInfo"] = json!({"type":"CIMPopupInfo"});

    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["loss"], "dropped.arcgis-popup");
    assert_eq!(notes[0]["count"], 1);
    assert_eq!(notes[0]["layer"], "Towns");
    assert!(s.losses_given().iter().any(|(loss, _)| loss.spec().id == "dropped.arcgis-popup"));
}

#[test]
fn arcgis_classification_and_expressions() {
    let f = Folder::new("classes");
    let mut towns = layer();
    let mut s = new_session(Project::default());
    towns["renderer"] = json!({"type":"CIMClassBreaksRenderer","field":"n","minimumBreak":0,
        "breaks":[{"type":"CIMClassBreak","upperBound":5,"symbol":symbol()},{"type":"CIMClassBreak","upperBound":10,"symbol":symbol()}]});
    let out = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert!(matches!(&s.map().layer_by_name("Towns").unwrap().renderer,Renderer::Graduated{breaks,..} if breaks==&[5.,10.]));
    towns["renderer"] = json!({"type":"CIMUniqueValueRenderer","fields":["name"],"groups":[{"type":"CIMUniqueValueGroup","classes":[
        {"type":"CIMUniqueValueClass","values":[{"type":"CIMUniqueValue","fieldValues":["Lima"]}],"symbol":symbol()}]}]});
    for expr in [None, Some("$feature.name"), Some("$feature['name'] + '-' + $feature.n")] {
        if let Some(expr) = expr {
            towns["renderer"]["valueExpressionInfo"] = json!({"type":"CIMExpressionInfo","expression":expr})
        }
        let out = s.run(ID, &params(&f, towns.clone())).unwrap();
        assert_eq!(out["notes"], json!([]));
        let l = s.map().layer_by_name("Towns").unwrap();
        let Renderer::Unique { field, expression, classes, .. } = &l.renderer else { panic!("missing renderer") };
        assert_eq!(classes[0].0, "Lima");
        if expr.is_some_and(|e| e.contains('+')) {
            let value = rustgis_data::query::parse(expression.as_ref().unwrap(), &l.dataset).unwrap();
            assert_eq!(rustgis_data::query::value(&value, &l.dataset, 0, &Default::default()).to_string(), "Lima-7");
        } else {
            assert_eq!(field, "name")
        }
    }
    for expression in ["Upper($feature.name)", "$feature.n + $feature.n", "$feature.n + $feature.n + ' people'"] {
        towns["renderer"]["valueExpressionInfo"]["expression"] = json!(expression);
        let out = s.run(ID, &params(&f, towns.clone())).unwrap();
        assert!(
            out["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["layer"] == "Towns" && n["loss"] == "dropped.arcgis-expression" && n["count"] == 1)
        );
    }
}

#[test]
fn arcgis_cancels_between_layer_definitions_before_making_a_map() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    struct Stop(AtomicBool);
    impl rustgis_data::progress::Probe for Stop {
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {
            self.0.store(true, Ordering::SeqCst);
        }
        fn cancelled(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }
    let mut s = new_session(Project::default());
    let before = s.project.maps.len();
    let probe = Arc::new(Stop(AtomicBool::new(false)));
    let _installed = rustgis_data::progress::install(Some(probe.clone()));
    let doc = json!({"type":"CIMLayerDocument","layerDefinitions":[layer(),layer()]});
    let error = s.run(ID, &json!({"text":doc.to_string()})).unwrap_err();
    assert!(probe.0.load(Ordering::SeqCst));
    assert!(error.contains(&rustgis_data::DataError::Cancelled.to_string()), "{error}");
    assert_eq!(s.project.maps.len(), before);
}

#[test]
fn arcgis_missing_data_keeps_plain_line_and_polygon() {
    let mut s = new_session(Project::default());
    for (kind, paint) in [("CIMLineSymbol", "CIMSolidStroke"), ("CIMPolygonSymbol", "CIMSolidFill")] {
        let mut towns = layer();
        let mut part = json!({"type":paint,"color":{"type":"CIMRGBColor","values":[20,30,40,50]}});
        if paint == "CIMSolidStroke" {
            part["width"] = json!(3)
        }
        towns["renderer"] =
            json!({"type":"CIMSimpleRenderer","symbol":{"type":"CIMSymbolReference","symbol":{"type":kind,"symbolLayers":[part]}}});
        let doc = json!({"type":"CIMLayerDocument","layerDefinitions":[towns]});
        let out = s.run(ID, &json!({"text":doc.to_string()})).unwrap();
        assert_eq!(out["notes"][0]["loss"], "dropped.arcgis-layer");
        let l = s.map().layer_by_name("Towns").unwrap();
        assert_eq!(l.dataset.features.len(), 0);
        let sym = l.renderer.base_symbol();
        if kind == "CIMLineSymbol" {
            assert_eq!(sym.stroke_width, 4.);
            assert_eq!(sym.stroke, Rgba::new(20, 30, 40, 128));
        } else {
            assert_eq!(sym.fill, Rgba::new(20, 30, 40, 128))
        }
    }
}

#[test]
fn arcgis_unsupported_marker_and_clipped_size_are_counted() {
    let f = Folder::new("marker");
    let mut l = layer();
    let mut marker = symbol();
    marker["symbol"]["symbolLayers"][0]["size"] = json!(1e100);
    marker["symbol"]["symbolLayers"].as_array_mut().unwrap().push(json!({"type":"CIMPictureMarker"}));
    l["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":marker});
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, l)).unwrap();
    for code in ["approximated.arcgis-symbol", "dropped.arcgis-symbol"] {
        assert!(out["notes"].as_array().unwrap().iter().any(|n| n["layer"] == "Towns" && n["loss"] == code && n["count"] == 1));
    }
}

#[test]
fn arcgis_omitted_zero_is_a_break_but_invalid_bounds_are_not() {
    let f = Folder::new("bounds");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMClassBreaksRenderer","field":"n","minimumBreak":-10,
        "breaks":[{"type":"CIMClassBreak","label":"Nonpositive","symbol":symbol()},
                  {"type":"CIMClassBreak","upperBound":10,"symbol":symbol()}]});
    let out = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert!(matches!(&s.map().layer_by_name("Towns").unwrap().renderer,
        Renderer::Graduated{breaks,class_labels,..} if breaks == &[0.,10.] && class_labels[&0]=="Nonpositive"));
    for bad in [Value::Null, json!("unknown")] {
        towns["renderer"]["breaks"][0]["upperBound"] = bad;
        let out = s.run(ID, &params(&f, towns.clone())).unwrap();
        assert_eq!(out["notes"][0]["loss"], "dropped.arcgis-symbol");
        assert_eq!(out["notes"][0]["count"], 1);
        assert!(matches!(&s.map().layer_by_name("Towns").unwrap().renderer,
            Renderer::Graduated{breaks,..} if breaks == &[10.]));
    }
}

#[test]
fn arcgis_omitted_minimum_defaults_to_zero() {
    let f = Folder::new("min");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMClassBreaksRenderer","field":"n","breaks":[{"upperBound":10,"symbol":symbol()}]});
    let out = s.run(ID, &params(&f, towns)).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert!(matches!(&s.map().layer_by_name("Towns").unwrap().renderer,Renderer::Graduated{min,..} if *min==0.));
}

#[test]
fn arcgis_graduated_legend_heading_is_reported_when_left_out() {
    let f = Folder::new("graduated-heading");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMClassBreaksRenderer","field":"n","breaks":[{"upperBound":10,"symbol":symbol()}]});
    let clean = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(clean["notes"], json!([]));
    towns["renderer"]["heading"] = json!("Population range");
    let lossy = s.run(ID, &params(&f, towns)).unwrap();
    assert_eq!(
        lossy["notes"],
        json!([{
            "layer": "Towns", "kind": "skipped", "loss": "dropped.arcgis-setting", "count": 1, "text": "heading"
        }])
    );
}

fn check_visibility_notes(out: &Value, visible: bool) {
    let notes = out["notes"].as_array().unwrap();
    if visible {
        assert!(notes.is_empty(), "{notes:?}");
    } else {
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["layer"], "Towns");
        assert_eq!(notes[0]["count"], 1);
        assert_eq!(notes[0]["loss"], "approximated.arcgis-symbol");
    }
}

#[test]
fn arcgis_hidden_default_stays_hidden() {
    let f = Folder::new("fallback");
    let mut s = new_session(Project::default());
    for (use_it, visible, draws) in [
        (Some(true), Some(false), false),
        (Some(false), Some(true), false),
        (Some(true), Some(true), true),
        (Some(true), None, true),
        (None, Some(true), true),
        (None, None, false),
    ] {
        let mut towns = layer();
        let mut renderer = json!({"type":"CIMUniqueValueRenderer","fields":["name"],"groups":[{"classes":[
            {"values":[{"fieldValues":["Oslo"]}],"symbol":symbol()}]}],"defaultSymbol":symbol()});
        if let Some(use_it) = use_it {
            renderer["useDefaultSymbol"] = json!(use_it);
        }
        if let Some(visible) = visible {
            renderer["isDefaultSymbolVisible"] = json!(visible);
        }
        towns["renderer"] = renderer;
        let out = s.run(ID, &params(&f, towns)).unwrap();
        let layer = s.map().layer_by_name("Towns").unwrap();
        let paint = layer.renderer.symbol_for(&layer.dataset, 0);
        assert_eq!(paint.fill.a() > 0, draws, "unmatched fill for use={use_it:?}, visible={visible:?}");
        assert_eq!(paint.stroke.a() > 0, draws);
        check_visibility_notes(&out, draws);
    }
}

#[test]
fn arcgis_hidden_value_and_break_draw_no_ink() {
    let f = Folder::new("hidden");
    let mut s = new_session(Project::default());
    for visible in [false, true] {
        for renderer in [
            json!({"type":"CIMUniqueValueRenderer","fields":["name"],"groups":[{"classes":[
                {"visible":visible,"values":[{"fieldValues":["Lima"]}],"symbol":symbol()}]}]}),
            json!({"type":"CIMClassBreaksRenderer","field":"n","minimumBreak":0,
                "breaks":[{"upperBound":10,"visible":visible,"symbol":symbol()}]}),
        ] {
            let mut towns = layer();
            towns["renderer"] = renderer;
            let out = s.run(ID, &params(&f, towns)).unwrap();
            check_visibility_notes(&out, visible);
            let layer = s.map().layer_by_name("Towns").unwrap();
            let paint = layer.renderer.symbol_for(&layer.dataset, 0);
            assert_eq!(paint.fill.a() > 0, visible);
            assert_eq!(paint.stroke.a() > 0, visible);
        }
    }
}

#[test]
fn arcgis_only_reports_settings_that_affect_drawing() {
    let f = Folder::new("drawing");
    let mut towns = layer();
    towns["metadataURI"] = json!("CIMPATH=metadata/towns.xml");
    towns["expanded"] = json!(true);
    towns["featureTable"]["editable"] = json!(false);
    towns["featureTable"]["useSubtypeValue"] = json!(false);
    towns["featureTable"]["subtypeValue"] = json!(42);
    towns["labelVisibility"] = json!(false);
    towns["minScale"] = json!(0);
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","patch":"Default","symbol":symbol()});
    towns["renderer"]["symbol"]["symbol"]["symbolLayers"][0]["rotation"] = json!(0);
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));

    towns["minScale"] = json!(50000);
    towns["featureTable"]["definitionExpression"] = json!("n > 1");
    towns["renderer"]["symbol"]["symbol"]["symbolLayers"][0]["rotation"] = json!(45);
    let out = s.run(ID, &params(&f, towns)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    for key in ["minScale", "definitionExpression", "rotation"] {
        assert!(notes.iter().any(|n| n["text"] == key && n["count"] == 1 && n["loss"] == "dropped.arcgis-setting"), "{notes:?}");
    }
}

#[test]
fn arcgis_neutral_properties_and_active_settings() {
    let f = Folder::new("neutral");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["selectable"] = json!(true);
    towns["refreshRate"] = json!(0);
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":symbol()});
    towns["renderer"]["symbol"]["minScale"] = json!(0);
    let out = s.run(ID, &params(&f, towns.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));
    towns["selectable"] = json!(false);
    towns["refreshRate"] = json!(30);
    towns["renderer"]["symbol"]["minScale"] = json!(20);
    towns["vendorExtension"] = json!(false);
    let out = s.run(ID, &params(&f, towns)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 3);
    assert!(notes.iter().all(|n| n["text"] != "selectable"));
    for (property, code) in
        [("refreshRate", "dropped.arcgis-setting"), ("vendorExtension", "dropped.arcgis-setting"), ("minScale", "dropped.arcgis-symbol")]
    {
        assert!(notes.iter().any(|n| n["text"] == property && n["count"] == 1 && n["layer"] == "Towns" && n["loss"] == code), "{notes:?}");
    }
}

#[test]
fn arcgis_missing_file_geodatabase_has_a_specific_reason() {
    let f = Folder::new("missinggdb");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["featureTable"]["dataConnection"] = json!({"type":"CIMStandardDataConnection","workspaceFactory":"FileGDB",
        "workspaceConnectionString":"DATABASE=missing.gdb","dataset":"towns"});
    for missing in [true, false] {
        if !missing {
            std::fs::create_dir(f.0.join("missing.gdb")).unwrap();
        }
        let out = s.run(ID, &params(&f, towns.clone())).unwrap();
        let notes = out["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0]["layer"], "Towns");
        assert_eq!(notes[0]["count"], 1);
        assert_eq!(notes[0]["loss"], "dropped.arcgis-layer");
        assert_eq!(notes[0]["text"].as_str().unwrap().contains("error.file-not-found"), missing, "{notes:?}");
        assert!(s.map().layer_by_name("Towns").is_some());
    }
}

#[test]
fn arcgis_colour_models_preserve_alpha() {
    let f = Folder::new("colour-models");
    for (kind, values, want) in [
        ("CIMHSVColor", json!([210, 50, 80, 50]), Rgba::new(102, 153, 204, 128)),
        ("CIMHSVColor", json!([360, 100, 100, 0]), Rgba::new(255, 0, 0, 0)),
        ("CIMCMYKColor", json!([0, 50, 100, 20, 40]), Rgba::new(204, 102, 0, 102)),
        ("CIMLABColor", json!([50, 0, 0, 50]), Rgba::new(119, 119, 119, 128)),
        ("CIMGrayColor", json!([167, 80]), Rgba::new(167, 167, 167, 204)),
        ("CIMRGBColor", json!([5, 15, 25]), Rgba::rgb(5, 15, 25)),
    ] {
        let mut towns = layer();
        let mut marker = symbol();
        marker["symbol"]["symbolLayers"][0]["markerGraphics"][0]["symbol"]["symbolLayers"][0]["color"] =
            json!({"type":kind,"values":values});
        towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":marker});
        let mut s = new_session(Project::default());
        let out = s.run(ID, &params(&f, towns)).unwrap();
        assert_eq!(s.map().layer_by_name("Towns").unwrap().renderer.base_symbol().fill, want, "{kind}");
        assert_eq!(out["notes"], json!([]), "{kind}");
    }
}

#[test]
fn arcgis_xml_class_keys_remain_text() {
    let f = Folder::new("xml-keys");
    let xml = r#"<CIMLayerDocument xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
    <LayerDefinitions><CIMFeatureLayer><URI>one</URI><Name>Towns</Name>
    <FeatureTable><DataConnection><WorkspaceConnectionString>DATABASE=.</WorkspaceConnectionString>
    <Dataset>towns.geojson</Dataset></DataConnection></FeatureTable>
    <Renderer xsi:type="CIMUniqueValueRenderer"><Fields><String>name</String></Fields>
    <Groups><CIMUniqueValueGroup><Classes><CIMUniqueValueClass>
    <Values><CIMUniqueValue><FieldValues><String>007</String></FieldValues></CIMUniqueValue></Values>
    <Symbol><Symbol xsi:type="CIMPolygonSymbol"><SymbolLayers><CIMSolidFill><Color xsi:type="CIMRGBColor">
    <Values><Double>1</Double><Double>2</Double><Double>3</Double></Values></Color></CIMSolidFill></SymbolLayers></Symbol></Symbol>
    </CIMUniqueValueClass></Classes></CIMUniqueValueGroup></Groups></Renderer>
    </CIMFeatureLayer></LayerDefinitions></CIMLayerDocument>"#;
    let mut s = new_session(Project::default());
    let out = s.run(ID, &json!({"text":xml,"dir":f.0})).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert!(matches!(&s.map().layer_by_name("Towns").unwrap().renderer,Renderer::Unique{classes,..} if classes[0].0=="007"));
}

#[test]
fn arcgis_wkid_alias_and_unknown_system_keep_layers() {
    let f = Folder::new("wkid");
    for id in [102100, 102113, 999999] {
        let mut s = new_session(Project::default());
        let doc = json!({"type":"CIMMapDocument","mapDefinition":{"type":"CIMMap","name":"Places",
            "spatialReference":{"wkid":id},"layers":["CIMPATH=map/towns.json"]},"layerDefinitions":[layer()]});
        let out = s.run(ID, &json!({"text":doc.to_string(),"dir":f.0})).unwrap();
        assert_eq!(s.map().layer_by_name("Towns").unwrap().dataset.features.len(), 1);
        assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);
        if id == 999999 {
            let notes = out["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 1, "{out}");
            assert_eq!(notes[0]["loss"], "approximated.map-projection");
            assert_eq!(notes[0]["count"], 1);
            assert_eq!(notes[0]["layer"], "Places");
            assert!(notes[0]["text"].as_str().unwrap().contains("Web Mercator"));
            assert!(s.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedMapProjection)
                && n.text.contains("different map projection")
                && n.text.contains("Places")));
        } else {
            assert_eq!(out["notes"], json!([]), "{id}");
        }
    }
}

#[test]
fn arcgis_notices_explain_counts_and_name_layers() {
    let f = Folder::new("plain-notices");
    let mut towns = layer();
    towns["popups"] = json!([{"type":"CIMPopupInfo"},{"type":"CIMPopupInfo"}]);
    let mut marker = symbol();
    marker["symbol"]["symbolLayers"][0]["markerGraphics"][0]["symbol"]["symbolLayers"][0]["color"] =
        json!({"type":"CIMLabColor","values":[45,1,2,80]});
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":marker});
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns)).unwrap();
    for (id, phrase) in [("dropped.arcgis-popup", "2 pop-ups"), ("approximated.arcgis-symbol", "1 symbol")] {
        let notices: Vec<_> = s.notices.iter().filter(|n| n.loss().is_some_and(|code| code.spec().id == id)).collect();
        assert_eq!(notices.len(), 1, "{out}");
        let text = &notices[0].text;
        assert!(text.contains("Towns") && text.contains(phrase) && !text.contains(id), "{text}");
    }
}

#[test]
fn arcgis_fields_alias_hidden_and_format() {
    let f = Folder::new("fields");
    let mut s = new_session(Project::default());
    let mut l = layer();
    l["featureTable"]["fieldDescriptions"] =
        json!([{"type":"CIMFieldDescription","fieldName":"name","alias":"Place","visible":true},{"fieldName":"n","alias":"n"}]);
    let out = s.run(ID, &params(&f, l.clone())).unwrap();
    assert_eq!(out["notes"], json!([]));
    let d = &s.map().layer_by_name("Towns").unwrap().dataset;
    assert_eq!(d.fields[d.field_index("name").unwrap()].alias.as_deref(), Some("Place"));
    l["featureTable"]["fieldDescriptions"] = json!([{"fieldName":"n","visible":false,"numberFormat":{"type":"CIMNumericFormat","roundingValue":2}},{"fieldName":"name","visible":false}]);
    let out = s.run(ID, &params(&f, l)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{out}");
    assert!(notes.iter().all(|n| n["layer"] == "Towns" && n["loss"] == "dropped.arcgis-setting"));
    assert!(notes.iter().any(|n| n["text"] == "hidden field" && n["count"] == 2));
}

#[test]
fn arcgis_unused_settings_and_omitted_layers() {
    let f = Folder::new("omissions");
    let mut l = layer();
    l["scaleSymbols"] = json!(true);
    l["selectable"] = json!(false);
    l["featureTable"]["studyAreaSpatialRel"] = json!("Intersects");
    let mut doc = json!({"type":"CIMMapDocument","mapDefinition":{"type":"CIMMap","name":"Site","timeDisplay":{"type":"CIMMapTimeDisplay","timeValue":{"type":"TimeExtent","empty":false}},"spatialReference":{"wkid":4326,"WKT":"WGS84","XOrigin":-180,"XYTolerance":0.01,"HighPrecision":true},"layers":["CIMPATH=map/towns.json","base","anno"]},"layerDefinitions":[l,{"type":"CIMTiledServiceLayer","name":"Base","uRI":"base"},{"type":"CIMAnnotationLayer","name":"Street names","uRI":"anno"}]});
    let mut s = new_session(Project::default());
    let out = s.run(ID, &json!({"dir":f.0,"text":doc.to_string()})).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{out}");
    for name in ["Base", "Street names"] {
        assert!(notes.iter().any(|n| n["layer"] == name && n["loss"] == "dropped.arcgis-layer"));
    }
    doc["mapDefinition"]["timeDisplay"]["timeValue"]["startTime"] = json!("2026-01-01");
    let out = s.run(ID, &json!({"dir":f.0,"text":doc.to_string()})).unwrap();
    assert!(out["notes"].as_array().unwrap().iter().any(|n| n["text"] == "CIMMapTimeDisplay" && n["loss"] == "dropped.arcgis-setting"));
}

#[test]
fn arcgis_unique_heading_kept_for_one_group_and_counted_for_more() {
    let f = Folder::new("heading");
    let group = |heading: &str, value: &str| {
        json!({"type":"CIMUniqueValueGroup","heading":heading,"classes":[{"type":"CIMUniqueValueClass","label":value,"visible":true,
            "values":[{"type":"CIMUniqueValue","fieldValues":[value]}],"symbol":symbol()}]})
    };
    let long = "x".repeat(201);
    for (groups, heading, lost) in [
        (json!([group("Kinds of town", "Alpha")]), Some("Kinds of town"), 0),
        (json!([group("name", "Alpha")]), None, 0),
        (json!([group("", "Alpha"), group("Old", "Beta")]), Some("Old"), 0),
        (json!([group("New", "Alpha"), group("Old", "Beta")]), None, 2),
        (json!([group(&long, "Alpha")]), None, 1),
    ] {
        let mut l = layer();
        l["renderer"] = json!({"type":"CIMUniqueValueRenderer","fields":["name"],"groups":groups});
        let mut s = new_session(Project::default());
        let out = s.run(ID, &params(&f, l)).unwrap();
        assert_eq!(s.map().layer_by_name("Towns").unwrap().renderer.heading(), heading);
        let counted: u64 = out["notes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["loss"] == "dropped.arcgis-setting" && n["text"] == "class group heading")
            .map(|n| n["count"].as_u64().unwrap())
            .sum();
        assert_eq!(counted, lost, "{out}");
    }
}

#[test]
fn arcgis_unread_classes_counted_on_or_off() {
    let f = Folder::new("unread-labels");
    for enabled in [false, true] {
        let mut s = new_session(Project::default());
        let mut l = layer();
        l["labelVisibility"] = json!(enabled);
        l["labelClasses"] =
            json!([{"type":"CIMLabelClass","expression":"$feature.name"},{"type":"CIMLabelClass","expression":"$feature.n"}]);
        let out = s.run(ID, &params(&f, l)).unwrap();
        assert_eq!(out["notes"].as_array().unwrap().len(), 1, "{out}");
        assert_eq!(out["notes"][0]["count"], 2);
        assert_eq!(out["notes"][0]["loss"], "dropped.arcgis-setting");
        assert_eq!(out["notes"][0]["layer"], "Towns");
    }
}

#[test]
fn arcgis_lab_gamut_clipping_is_counted() {
    let f = Folder::new("lab");
    let mut l = layer();
    let mut m = symbol();
    m["symbol"]["symbolLayers"][0]["markerGraphics"][0]["symbol"]["symbolLayers"][0]["color"] =
        json!({"type":"CIMLABColor","values":[60,120,120,100]});
    l["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":m});
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, l)).unwrap();
    assert_eq!(out["notes"][0]["loss"], "approximated.arcgis-symbol");
    assert_eq!(s.map().layer_by_name("Towns").unwrap().renderer.base_symbol().fill, Rgba::rgb(255, 0, 0));
}

#[test]
fn arcgis_round_strokes_match_map_defaults() {
    let f = Folder::new("round-strokes");
    for (cap, join, expected) in [("Round", "Round", 0), ("Butt", "Round", 1), ("Round", "Bevel", 1), ("Square", "Miter", 2)] {
        let mut l = layer();
        let mut m = symbol();
        let stroke = &mut m["symbol"]["symbolLayers"][0]["markerGraphics"][0]["symbol"]["symbolLayers"][1];
        stroke["capStyle"] = json!(cap);
        stroke["joinStyle"] = json!(join);
        l["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":m});
        let mut s = new_session(Project::default());
        let out = s.run(ID, &params(&f, l)).unwrap();
        let notes = out["notes"].as_array().unwrap();
        assert_eq!(notes.len(), expected, "{out}");
        assert!(notes.iter().all(|n| n["loss"] == "dropped.arcgis-setting"));
    }
}

#[test]
fn arcgis_plain_numbers_and_hidden_geometry_are_quiet() {
    let f = Folder::new("plain-numbers");
    let path = f.0.join("towns.geojson");
    let data = std::fs::read_to_string(&path).unwrap().replace(r#""n":7"#, r#""n":7.4"#);
    std::fs::write(path, data).unwrap();
    let plain = json!({"type":"CIMNumericFormat","alignmentOption":"esriAlignRight","alignmentWidth":0,"roundingOption":"esriRoundNumberOfDecimals","roundingValue":6,"showPlusSign":false,"useSeparator":false,"zeroPad":false});
    for (key, value, count) in [
        ("roundingValue", json!(6), 0),
        ("roundingValue", json!(0), 1),
        ("roundingValue", json!(2), 1),
        ("alignmentWidth", json!(12), 1),
        ("showPlusSign", json!(true), 1),
        ("useSeparator", json!(true), 1),
        ("zeroPad", json!(true), 1),
        ("alignmentOption", json!("esriAlignLeft"), 1),
    ] {
        let mut l = layer();
        let mut format = plain.clone();
        format[key] = value;
        l["featureTable"]["fieldDescriptions"] = json!([{"fieldName":"Shape","visible":false},{"fieldName":"n","numberFormat":format}]);
        let mut s = new_session(Project::default());
        let out = s.run(ID, &params(&f, l)).unwrap();
        let notes = out["notes"].as_array().unwrap();
        assert_eq!(notes.len(), count, "{out}");
        assert!(notes.iter().all(|n| n["loss"] == "dropped.arcgis-setting" && n["text"] == "field number format"));
    }
}

#[test]
fn arcgis_reports_field_display_lost_when_data_is_missing() {
    let f = Folder::new("missing-field-display");
    let mut towns = layer();
    towns["featureTable"]["dataConnection"]["dataset"] = json!("missing.geojson");
    towns["featureTable"]["fieldDescriptions"] = json!([{"fieldName":"n","alias":"Population","visible":false}]);
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    for what in ["field visibility", "field alias"] {
        let text = format!("{what} could not be applied because the data is unavailable");
        assert!(
            notes
                .iter()
                .any(|n| { n["text"] == text && n["layer"] == "Towns" && n["loss"] == "dropped.arcgis-setting" && n["count"] == 1 }),
            "{what} is missing from the report: {out}"
        );
    }
}

#[test]
fn arcgis_placeholders_keep_geometry_and_visibility() {
    let f = Folder::new("missing-geometry");
    let mut s = new_session(Project::default());
    let mut towns = layer();
    towns["visibility"] = json!(false);
    let polygon = json!({"type":"CIMSymbolReference","symbol":{"type":"CIMPolygonSymbol","symbolLayers":[
        {"type":"CIMSolidStroke","width":1,"color":{"type":"CIMRGBColor","values":[10,20,30,100]}}]}});
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":polygon});
    towns["featureTable"]["dataConnection"]["dataset"] = json!("missing.geojson");
    let result = s.run(ID, &params(&f, towns.clone())).unwrap();
    let imported = s.map().layer_by_name("Towns").unwrap();
    assert_eq!(imported.geometry_type(), rustgis_data::GeometryType::Polygon);
    assert!(!imported.visible);
    assert!(result["notes"].as_array().unwrap().iter().any(|n| n["loss"] == "dropped.arcgis-layer"));

    // A classified layer with an absent connection takes the geometry of its class symbol.
    towns["featureTable"]["dataConnection"] = Value::Null;
    towns["renderer"] = json!({"type":"CIMClassBreaksRenderer","field":"n",
        "breaks":[{"upperBound":10,"symbol":polygon}]});
    let result = s.run(ID, &params(&f, towns)).unwrap();
    let imported = s.map().layer_by_name("Towns").unwrap();
    assert_eq!(imported.geometry_type(), rustgis_data::GeometryType::Polygon);
    assert!(!imported.visible);
    assert!(result["notes"].as_array().unwrap().iter().any(|n| n["loss"] == "dropped.arcgis-layer"));
}

#[test]
fn arcgis_xml_whitespace_does_not_show_hidden_layers() {
    let f = Folder::new("xml-hidden");
    let mut s = new_session(Project::default());
    let xml = r#"<CIMLayerDocument><LayerDefinitions><CIMFeatureLayer>
        <Name>Towns</Name><Visibility> false </Visibility>
        <FeatureTable><DataConnection><WorkspaceFactory>FileSystem</WorkspaceFactory>
        <WorkspaceConnectionString>DATABASE=.</WorkspaceConnectionString><Dataset>towns.geojson</Dataset>
        </DataConnection></FeatureTable></CIMFeatureLayer></LayerDefinitions></CIMLayerDocument>"#;
    let result = s.run(ID, &json!({"text":xml,"dir":f.0})).unwrap();
    let imported = s.map().layer_by_name("Towns").unwrap();
    assert_eq!(imported.dataset.features.len(), 1, "{result}");
    assert!(!imported.visible);
}

#[test]
fn arcgis_groups_open_only_when_explicitly_expanded() {
    let f = Folder::new("collapsed-group");
    let mut s = new_session(Project::default());
    let mut group = json!({"type":"CIMGroupLayer","name":"Cities","uRI":"group","layers":["CIMPATH=map/towns.json"]});
    for expanded in [false, true] {
        if expanded {
            group["expanded"] = json!(true);
        }
        let doc = json!({"type":"CIMLayerDocument","layers":["group"],"layerDefinitions":[group,layer()]});
        s.run(ID, &json!({"text":doc.to_string(),"dir":f.0})).unwrap();
        assert_eq!(s.map().groups[0].expanded, expanded);
    }
}

#[test]
fn arcgis_shapefile_connection_accepts_a_folder_or_a_file() {
    let f = Folder::new("shapefile-connection");
    for (database, expected) in [("towns", "towns/towns.shp"), ("towns.shp", "towns.shp"), ("towns.SHP", "towns.SHP")] {
        let mut towns = layer();
        towns["featureTable"]["dataConnection"] = json!({"type":"CIMStandardDataConnection",
            "workspaceFactory":"Shapefile","workspaceConnectionString":format!("DATABASE={database}"),"dataset":"towns"});
        let mut notes = Report::default();
        let doc = json!({"type":"CIMLayerDocument","layerDefinitions":[towns]});
        let parsed = cim::read(doc.to_string().as_bytes(), &f.0.to_string_lossy(), &mut notes).unwrap();
        let rustgis_map::qgis::Source::File { path, .. } = &parsed.layers[0].source else {
            panic!("expected Shapefile source for {database}");
        };
        assert_eq!(std::path::Path::new(path), f.0.join(expected), "{database}");
    }
}

#[test]
fn arcgis_size_refusal_ends_the_pending_undo_merge() {
    let f = Folder::new("size-refusal-undo");
    let mut s = new_session(Project::default());
    s.run(ID, &params(&f, layer())).unwrap();
    let id = s.map().layer_by_name("Towns").unwrap().id;
    s.merge_undo("rename");
    s.run("layer.rename", &json!({"layer":id,"name":"First"})).unwrap();
    s.merge_undo("rename");
    assert!(s.run(ID, &json!({"path":"a".repeat(4097)})).is_err());
    s.run("layer.rename", &json!({"layer":id,"name":"Second"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("First").is_some());
}

#[test]
fn arcgis_clamps_transparency_and_imports_the_other_layers() {
    let f = Folder::new("transparency");
    let mut s = new_session(Project::default());
    let mut other = layer();
    other["name"] = json!("Other towns");
    other["uRI"] = json!("other");
    let mut towns = layer();
    for (input, kept) in [(25., 25.), (-5., 0.), (120., 100.)] {
        towns["transparency"] = json!(input);
        let doc = json!({"type":"CIMLayerDocument","layers":["CIMPATH=map/towns.json","other"],
            "layerDefinitions":[towns,other]});
        let out = s.run(ID, &json!({"dir":f.0,"text":doc.to_string()})).unwrap();
        let map = s.map();
        assert_eq!(map.layer_by_name("Towns").unwrap().transparency, kept);
        assert_eq!(map.layer_by_name("Other towns").unwrap().dataset.features.len(), 1);
        if input == f64::from(kept) {
            assert_eq!(out["notes"], json!([]));
        } else {
            assert_eq!(
                out["notes"],
                json!([{
                    "layer":"Towns","kind":"approximated","loss":"approximated.arcgis-setting",
                    "text":"transparency limited to 0–100%","count":1
                }])
            );
        }
    }
}

#[test]
fn arcgis_disabled_symbol_parts_draw_no_ink() {
    let f = Folder::new("disabled-symbol-parts");
    for (outer, inner, expected_fill, expected_stroke) in [
        (true, true, Rgba::rgb(20, 60, 120), Rgba::rgb(10, 20, 30)),
        (false, true, Rgba::TRANSPARENT, Rgba::TRANSPARENT),
        (true, false, Rgba::TRANSPARENT, Rgba::TRANSPARENT),
    ] {
        let mut marker = symbol();
        let marker_layer = &mut marker["symbol"]["symbolLayers"][0];
        marker_layer["enable"] = json!(outer);
        let graphic = &mut marker_layer["markerGraphics"][0];
        if !inner {
            graphic["geometry"] = json!({"rings":[[[0,0],[1,0],[1,1],[0,0]]]});
        }
        for part in graphic["symbol"]["symbolLayers"].as_array_mut().unwrap() {
            part["enable"] = json!(inner);
        }
        let mut towns = layer();
        towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":marker});
        let mut s = new_session(Project::default());
        let out = s.run(ID, &params(&f, towns)).unwrap();
        assert_eq!(out["notes"], json!([]));
        let symbol = s.map().layer_by_name("Towns").unwrap().renderer.base_symbol();
        assert_eq!((symbol.fill, symbol.stroke), (expected_fill, expected_stroke));
    }
}

#[test]
fn arcgis_marker_with_unsupported_enabled_part_keeps_counted_fallback() {
    let f = Folder::new("unsupported-marker-part");
    let mut marker = symbol();
    let inner = &mut marker["symbol"]["symbolLayers"][0]["markerGraphics"][0]["symbol"]["symbolLayers"];
    *inner = json!([
        {"type":"CIMSolidFill","enable":false},
        {"type":"CIMSolidStroke","enable":false},
        {"type":"CIMGradientFill","enable":true}
    ]);
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":marker});
    let mut s = new_session(Project::default());
    let out = s.run(ID, &params(&f, towns)).unwrap();
    let notes = out["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{out}");
    for (code, label) in [("dropped.arcgis-symbol", "CIMGradientFill"), ("approximated.arcgis-symbol", "marker fill")] {
        assert!(notes.iter().any(|n| n["loss"] == code && n["text"] == label && n["count"] == 1), "{out}");
    }
    let symbol = s.map().layer_by_name("Towns").unwrap().renderer.base_symbol();
    assert_eq!(symbol.fill, Rgba::rgb(96, 96, 96));
}
