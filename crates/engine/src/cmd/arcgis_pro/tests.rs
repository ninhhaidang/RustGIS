use super::*;
use crate::Project;
use rustgis_map::Rgba;
use serde_json::json;

#[path = "../../../tests/common/arcgis_fixture.rs"]
mod arcgis_fixture;
use arcgis_fixture::{Folder, layer, symbol};

#[test]
fn arcgis_map_groups_and_symbol_on_background_copy() {
    use crate::cmd::reads;
    use rustgis_analysis::control::Control;
    let f = Folder::new("map");
    let mut towns = layer();
    towns["renderer"] = json!({"type":"CIMSimpleRenderer","symbol":symbol()});
    let doc = json!({"type":"CIMMapDocument","mapDefinition":{"type":"CIMMap","name":"Places","layers":["CIMPATH=group"]},
        "layerDefinitions":[{"type":"CIMGroupLayer","name":"Places group","uRI":"CIMPATH=group","layers":["CIMPATH=map/towns.json"]},towns]});
    let path = f.0.join("Places.mapx");
    std::fs::write(&path, doc.to_string()).unwrap();
    let mut s = Session::new(Project::default());
    let p = json!({"path":path});
    let before = s.project.maps.len();
    let read = reads::read_ahead(&mut s, ID, &p).unwrap();
    assert!(read.reads());
    let done = read.run(&Control::new()).unwrap();
    assert_eq!(s.project.maps.len(), before);
    let out = reads::read_land(&mut s, done).unwrap();
    assert_eq!(out["notes"], json!([]));
    assert_eq!(s.map().name, "Places");
    assert_eq!(s.map().groups.len(), 1);
    let sym = s.map().layer_by_name("Towns").unwrap().renderer.base_symbol();
    assert_eq!(sym.fill, Rgba::rgb(20, 60, 120));
    assert_eq!(sym.stroke, Rgba::rgb(10, 20, 30));
    assert_eq!((sym.size, sym.stroke_width), (12., 2.));
    assert!(s.undo());
    assert_eq!(s.project.maps.len(), before);
    let read = reads::read_ahead(&mut s, ID, &p).unwrap();
    let control = Control::stoppable();
    control.cancel();
    assert!(read.run(&control).and_then(|done| reads::read_land(&mut s, done)).is_err());
    assert_eq!(s.project.maps.len(), before);
}

#[test]
fn arcgis_refuses_oversize_and_deep_documents() {
    let mut s = Session::new(Project::default());
    let maps = s.project.maps.len();
    for text in [" ".repeat(cim::MAX_BYTES + 1), "[".repeat(50), "<a>".repeat(50) + &"</a>".repeat(50)] {
        let p = json!({"text":text});
        if p["text"].as_str().unwrap().len() > cim::MAX_BYTES {
            assert!(matches!(crate::cmd::reads::read_ahead(&mut s,ID,&p),Err(e) if e.contains(cim::TOO_LARGE)));
        }
        assert!(s.run(ID, &p).unwrap_err().contains(cim::TOO_LARGE));
    }
    assert_eq!(s.project.maps.len(), maps);
}

#[test]
fn arcgis_notice_keeps_the_kind_of_an_uncoded_approximation() {
    let mut s = Session::new(Project::default());
    let mut report = Report::default();
    report.approximated("Towns", "a drawing setting");
    notify(&mut s, &report);
    assert_eq!(s.notices.len(), 1);
    assert_eq!(s.notices[0].loss(), Some(rustgis_data::loss::LossCode::ApproximatedArcgisSetting));
    assert!(s.notices[0].text.contains("approximated 1 setting in Towns"));
}
