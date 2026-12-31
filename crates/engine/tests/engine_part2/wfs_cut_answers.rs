//! A service's answer that holds only part of the features says so, with its loss code, on every
//! path that adds it.

use super::common::new_session;
use super::ogc_server::{Route, Server};
use rustgis_data::loss::LossCode;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

const QUERY: &str = "SERVICE=WFS&VERSION=2.0.0&REQUEST=GetFeature&TYPENAMES=x:p";

fn gml(attributes: &str) -> String {
    format!(
        r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:x="http://example.org/x" {attributes}><wfs:member><x:p gml:id="p.1"><x:geom><gml:Point srsName="urn:ogc:def:crs:OGC:1.3:CRS84"><gml:pos>1 1</gml:pos></gml:Point></x:geom></x:p></wfs:member></wfs:FeatureCollection>"#
    )
}

fn geojson() -> String {
    r#"{"type":"FeatureCollection","numberMatched":25,"numberReturned":1,"features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,1]}}]}"#.to_string()
}

/// The cut notices of adding `body` from a WFS address, by `command` with `params` added.
fn cuts(command: &str, path: &str, body: &str, params: Value) -> Vec<(String, Option<LossCode>)> {
    let route = format!("/{path}?{QUERY}");
    let server = Server::new(vec![Route::new(&route, body)]);
    let url = format!("{}{route}", server.base);
    let mut s = new_session(Project::default());
    let mut p = json!({"url": url, "name": "t"});
    for (k, v) in params.as_object().into_iter().flatten() {
        p[k] = v.clone();
    }
    if command == "layer.addDownload" {
        let id = s.download_started();
        assert!(s.download_landed(id, body.as_bytes().to_vec()));
        p["id"] = json!(id);
    }
    let mark = s.notice_mark();
    let r = s.run(command, &p).unwrap();
    assert_eq!(r["features"], 1, "{r}");
    s.notices_since(mark).iter().filter(|n| n.text.contains("aren't read")).map(|n| (n.text.clone(), n.loss())).collect()
}

#[test]
fn a_cut_wfs_answer_says_so_with_its_code_on_every_path() {
    let paths = [
        ("layer.addUrl", json!({})),
        ("layer.addUrl", json!({"allPages": true})),
        ("layer.addDownload", json!({})),
        ("layer.addDownload", json!({"service": true})),
    ];
    let cut = gml(r#"numberMatched="25" numberReturned="1""#);
    let whole = gml(r#"numberMatched="1" numberReturned="1""#);
    for (command, params) in paths {
        let mut answers = vec![("a.gml", cut.clone())];
        // The paged GeoJSON reader asks on past this answer; the app's download lands as it is.
        if command == "layer.addDownload" || params.get("allPages").is_none() {
            answers.push(("a.geojson", geojson()));
        }
        for (path, body) in answers {
            let said = cuts(command, path, &body, params.clone());
            assert_eq!(said.len(), 1, "{command} {params} {path}: {said:?}");
            assert!(said[0].0.starts_with("t: the server sent 1 of its 25 features"), "{said:?}");
            assert_eq!(said[0].1, Some(LossCode::DroppedOverLimit), "{command} {params} {path}");
        }
        assert_eq!(cuts(command, "a.gml", &whole, params.clone()), [], "{command} {params}");
    }
}

/// A service group that reads several cut answers says the kind once, with how many layers and
/// what each holds; one cut layer, or a single collection added, is said by its name.
#[test]
fn a_service_group_says_its_cut_layers_in_one_notice() {
    use super::ogc_server::{ITEMS, LINE_ITEMS, fixture_features, fixture_lines};
    let cut = |body: &str| body.replacen('{', r#"{"numberMatched":25,"#, 1);
    let said = |s: &Session, mark: u64| -> Vec<(String, Option<LossCode>)> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("aren't read")).map(|n| (n.text.clone(), n.loss())).collect()
    };
    let server = Server::group_fixture();
    server.set(ITEMS, &cut(fixture_features()));
    server.set(LINE_ITEMS, &cut(fixture_lines()));
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let group = s.run("service.import", &json!({"url": server.root()})).unwrap()["group"].clone();
    let notices = said(&s, mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    let (text, code) = &notices[0];
    assert_eq!(*code, Some(LossCode::DroppedOverLimit));
    assert!(text.starts_with("2 service layers are only partly read: "), "{text}");
    for l in &s.map().layers {
        assert!(text.contains(&format!("{}: the server sent", l.name)), "{text}");
    }
    // A refresh says it the same way, and one cut layer by its name.
    server.set(LINE_ITEMS, fixture_lines());
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"group": group})).unwrap();
    let notices = said(&s, mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].0.contains(": the server sent ") && !notices[0].0.contains("service layers"), "{notices:?}");
    // A single collection added from the service.
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("service.add", &json!({"url": server.root(), "layer": "places"})).unwrap();
    let notices = said(&s, mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].0.starts_with("Places: the server sent "), "{notices:?}");
    assert_eq!(notices[0].1, Some(LossCode::DroppedOverLimit));
}

/// The service path judges a GML answer by the request too: WFS 1.1 reaching its `MAXFEATURES`
/// may be cut, and a count asked for isn't.
#[test]
fn a_gml_service_download_is_judged_with_its_request() {
    let said = |query: &str, attributes: &str| -> Vec<(String, Option<LossCode>)> {
        let body = gml(attributes);
        let mut s = new_session(Project::default());
        let id = s.download_started();
        assert!(s.download_landed(id, body.into_bytes()));
        let url = format!("https://x.org/a.gml?SERVICE=WFS&REQUEST=GetFeature&TYPENAME=x:p&{query}");
        let mark = s.notice_mark();
        s.run("layer.addDownload", &json!({"id": id, "url": url, "name": "t", "service": true})).unwrap();
        s.notices_since(mark)
            .iter()
            .filter(|n| n.text.contains("aren't read") || n.text.contains("may be incomplete"))
            .map(|n| (n.text.clone(), n.loss()))
            .collect()
    };
    let legacy = said("VERSION=1.1.0&MAXFEATURES=1", r#"numberOfFeatures="1""#);
    assert_eq!(legacy.len(), 1, "{legacy:?}");
    assert!(legacy[0].0.contains("requested limit of 1 was reached"), "{legacy:?}");
    assert_eq!(legacy[0].1, Some(LossCode::DroppedOverLimit));
    assert_eq!(said("VERSION=1.1.0&MAXFEATURES=5", r#"numberOfFeatures="1""#), []);
    assert_eq!(said("VERSION=2.0.0&RESULTTYPE=hits", r#"numberMatched="25" numberReturned="0""#), []);
}
